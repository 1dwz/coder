//! Agent 循环：LLM 决策 → 工具调用（内置工具集）→ 结果回填 → 继续对话。
//! 事件通过任务事件日志（run_events 表）持久化 + 内存广播投递：delta / tool_start / tool_result /
//! done / error / cancelled。
//! 前端经 /api/runs/:id/events 先重放 DB（since 断点）再实时订阅；**任务生命周期与 SSE 连接解耦**——
//! 事件先落库再广播，连接断开（刷新/切换会话/断网）不影响任务，进程重启后自动恢复执行。
//!
//! 集成的模块：
//! - `prompt_render`：system 装配（minijinja 模板 + 七个变量；内置正文见 `prompt_builtin`）
//! - `system_prompt`：上下文段构造（技能清单 / lazy MCP 清单 / 工作区不存在提示；
//!   每轮进 `<capabilities>`，不在此组装 system）
//! - `llm`：chat_stream_with_retry 流式调用（mpsc 事件流）+ chat_with_retry 摘要调用
//! - `context`：上下文压缩（needs_compaction / compact / trim_hard_report / SUMMARY_PROMPT）
//! - 溢出自恢复：LLM 返回 Overflow 或流中断错误时，强制压缩后重试（仅一次）

use crate::context;
use crate::db::NewMessage;
use crate::llm::{ChatMessage, ImagePart, LlmConfig, TokenUsage};
use crate::runs::RunSink;
use crate::state::{AppState, SharedState};

/// 主会话入口：由 HTTP 提交（routes::chat）与进程重启恢复统一调用；
/// 执行完成后 run 终态落库（done/error/cancelled）并通过事件日志广播终态事件。
/// 返回最终文本（None 表示失败/取消/客户端中断以外的终止，错误已写入 run.error）。
pub async fn run_chat(state: SharedState, run_id: String) -> Option<String> {
    run_dispatch(state, run_id).await
}

/// 后台派发一次任务执行，并**兜住任何 panic**。
///
/// 为什么需要兜 panic：`coder.exe` 是 7x24 常驻服务，任务执行跑在裸 `tokio::spawn` 上。
/// 一旦 `run_exec` 里某处 panic（例如 `debug_assert` 不变量被打破、unwrap 遇上意外 None、
/// 外部工具实现内部 panic），整个任务 future 会被 abort：
/// - `finalize_run` 再也执行不到 → `runs.status` 永久停在 `running`；
/// - `RunManager.active` 里的 entry 永不释放 → `active_count()` 只增不减；
/// - 部分唯一索引 `idx_runs_one_active`（每会话至多一个活跃 run）**永久**拦住该会话的
///   后续任务，前端只会看到「执行中」转圈——用户既取消不了（`request_cancel` 落到无
///   entry 分支时仍会落库，但若是 entry 泄漏则取消信号无人接收），也提交不了新任务。
///
/// 因此所有「启动一个 run」的调用点都必须经由此函数：它等价于
/// `tokio::spawn(run_chat)`，但在 future panic 时补一次**终态收尾**
/// （error 事件 → 写 `runs.error` → 释放活跃 entry），把「僵尸任务」变成一条可解释的失败记录。
///
/// 返回 `JoinHandle`：调用方可忽略（fire-and-forget），也可 await（测试）。
pub fn spawn_run(state: SharedState, run_id: String) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // `futures_util::FutureExt::catch_unwind`：await 点上的 panic 会被捕获为 Err，
        // 而不是 abort 整个任务（裸 spawn 下 panic 只会在 JoinHandle 里留下 JoinError，
        // 且无人观察时静默消失）。局部 use 避免污染本模块的顶层导入。
        use futures_util::FutureExt as _;
        let st = state.clone();
        let rid = run_id.clone();
        let fut = async move {
            run_chat(st, rid).await;
        };
        // `AssertUnwindSafe`：future 内部状态（sink / messages）在 panic 后不再被使用，
        // 我们只用捕获到的 panic 载荷做终态收尾，不依赖其内部一致性。
        let caught = std::panic::AssertUnwindSafe(fut).catch_unwind().await;
        if let Err(panic) = caught {
            let reason = panic_message(&panic);
            // 位置来自进程启动时安装的 hook（见 `install_panic_location_hook`）：
            // catch_unwind 的载荷**只有消息文本、没有位置**，而默认 hook 的 location
            // 只打到 stderr（本服务无 stderr 收集）。实测教训：线上 6 次 panic 落库
            // 全是一句 `start/end of range should be a character boundary`，无位置信息
            // → 排查只能靠猜，曾误判为 frontmatter 切片。
            //
            // 走 `take_panic_location()` 而不是直接读 thread-local：取用即清空这条语义
            // 只该有一处实现（两处各写一次必然分叉——一处忘了 take，位置就会串到下一轮）。
            let location = take_panic_location();
            let detail = match &location {
                Some(loc) => format!("任务执行内部错误（panic）: {reason}（位置 {loc}）"),
                None => format!("任务执行内部错误（panic）: {reason}"),
            };
            tracing::error!(run = %run_id, location = ?location, "任务执行 panic，已强制收尾为 error: {reason}");
            // 尽力而为的收尾：recover 路径要求 entry 已注册才拿得到 sink；
            // 若 panic 发生在 `ensure_active` 之前，则没有 sink 可发事件，直接落库。
            if let Some(sink) = state.runs.sink_for_run(&run_id) {
                let _ = sink.emit(&ChatEvent::error(format!(
                    "任务执行时发生内部错误（panic），已中止：{reason}。这是宿主缺陷，请附上该任务 id 反馈"
                )));
            }
            state.db.finish_run_or_log(&run_id, "error", Some(&detail));
            // 释放活跃 entry：保证 idx_runs_one_active 放行、active_count 回落
            state.runs.finish(&run_id);
        }
    })
}

// panic 位置捕获已抽到 `crate::panic_guard`（进程级诊断基础设施，与 agent 循环无关）。
// 这里只转出，保证既有调用点（`agent::*`）与测试一字不改。
pub use crate::panic_guard::{install_panic_location_hook, panic_message, take_panic_location};

/// 统一执行入口：加载 run → 注册活跃 entry → 幂等插入 user 消息 → 执行 → 终态落库。
async fn run_dispatch(state: SharedState, run_id: String) -> Option<String> {
    let Ok(Some(run)) = state.db.get_run(&run_id) else {
        tracing::warn!(run = %run_id, "任务不存在，跳过执行");
        return None;
    };
    // 停止按钮可能先于后台 spawn 生效；已取消的 pending run 不得再启动。
    if run.status == "cancelled" {
        tracing::info!(run = %run_id, "任务在启动前已被取消，跳过执行");
        return None;
    }
    // 防重复执行：另一执行者已注册（如双重恢复调度）→ 静默让位，不重复跑
    let Some(sink) = state.runs.ensure_active(&run_id, &run.session_id) else {
        tracing::warn!(run = %run_id, "任务已在执行中，跳过重复调度");
        return None;
    };
    // 覆盖「首次读取 pending → cancel_run 落库 → ensure_active 注册」竞态。
    // 此时主动发送一次信号，下面的 finalize 会发 cancelled 事件并释放 entry。
    // 读失败按「没被取消」继续（2026-11-24 加日志）：这里判的是**竞态窗口**——
    // 「首次读取 pending → cancel_run 落库 → ensure_active 注册」之间的取消。读不出来
    // 时不能当成「已取消」（那会把一个正常任务直接终结），但也不能毫无痕迹：记 warn
    // 让「取消了却没生效」有据可查，随后 `finalize_run` 的终态由正常路径决定。
    let cancelled_before_start = match state.db.get_run(&run_id) {
        Ok(Some(r)) => r.status == "cancelled",
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(run = %run_id, "启动前读取任务状态失败，按未取消继续: {e:#}");
            false
        }
    };
    if cancelled_before_start {
        state.runs.request_cancel(&run_id);
        return finalize_run(&state, &run_id, &sink, None, &run.session_id).await;
    }
    if let Err(e) = state.db.update_run_status(&run_id, "running") {
        tracing::error!(run = %run_id, "任务状态更新失败: {e:#}");
    }
    // 幂等插入 user 消息：pending 阶段进程重启时尚未插入；running 恢复时已插入则跳过
    if run.user_message_id.is_none() {
        // 这条 user 消息是不是**宿主提示语**：决定 `messages.kind`，前端据此把它渲染成
        // 默认折叠的卡片而不是右侧大气泡。判据是前缀（不做「该会话开了某功能」的推断——
        // 那会把真实用户输入一起标进去，症状相反：用户自己的话从气泡里消失）。
        let goal_continuation = crate::goal::is_continuation_prompt(&run.user_content);
        let kind = if goal_continuation {
            Some(crate::goal::CONTINUATION_KIND)
        } else {
            None
        };
        match state.db.insert_message(
            &run.session_id,
            NewMessage {
                kind,
                ..NewMessage::user(&run.user_content).with_images(run.images.as_deref())
            },
        ) {
            Ok(m) => {
                // **首条 user 消息落库即锁定角色**：把当前全局默认快照进本会话，
                // 此后本会话只认这个绑定（`POST /api/models/select` 对它返 409）。
                // 位置必须在这里而不是 `create_with_images`：建会话不锁（用户可能还没选完），
                // 真正开始才是锁点。幂等：已有绑定行就不动。
                crate::session_presets::bind_on_first_message(&state.db, &run.session_id);
                if let Err(e) = state.db.set_run_user_message(&run_id, m.id) {
                    tracing::warn!(run = %run_id, "回填 user 消息 id 失败: {e:#}");
                }
            }
            Err(e) => {
                tracing::error!(run = %run_id, "插入 user 消息失败: {e:#}");
                sink.emit(&ChatEvent::error(format!("保存消息失败: {e}")));
                state
                    .db
                    .finish_run_or_log(&run_id, "error", Some("保存消息失败"));
                state.runs.finish(&run_id);
                return None;
            }
        }
        // 不吞失败（`let _ =` 已删，2026-11-24）：`updated_at` 是侧栏 `ORDER BY` 的依据
        // （`db/sessions.rs` 的 `list_sessions`），静默失败的表现是「这条会话不再上浮」，
        // 没有任何读数说明为什么。`.coder/rules/长期维护规程.md` 三禁止 `let _ = db.xxx(...)`。
        if let Err(e) = state.db.touch_session(&run.session_id) {
            tracing::warn!(session = %run.session_id, "刷新会话 updated_at 失败: {e:#}");
        }
        // 首轮用户消息落地后，后台生成会话标题。
        // 仅当会话仍是默认标题时才生成（见 title 模块），且失败不影响主任务。
        //
        // **宿主写的提示语不参与标题生成**（2026-11-05）：目标续跑那一轮的 user 正文是
        // 「[目标续跑] 继续推进当前目标。」。
        // 一个**新建且从未取过标题**的会话被续跑时，`count <= 1` 成立、
        // 标题仍是默认值，于是标题会被生成为那句宿主提示语——之后即使真有正常对话，
        // 也因为「已不是默认标题」而永远不再生成。侧栏从此只剩一句「目标续跑」。
        let first_round_is_host_prompt = goal_continuation;
        // **正文为空（只有图片 / 只有空白的首轮）不生成标题**（2026-11 实测）：标题模型
        // 拿到的是一段空正文，它只能对着自己的 system（「你是一个会话标题生成器」）编
        // 一个名字——实测把一个纯图片会话命名为「**会话标题生成器**」。而名字一旦写成
        // 就不再生成（条件要求「仍是默认标题」），于是那个垃圾标题永久留在侧栏。
        // 纯图片消息没有文字可取，保留建会话时的目录名准确得多。
        let first_round_has_text = !run.user_content.trim().is_empty();
        if !first_round_is_host_prompt
            && first_round_has_text
            && state
                .db
                .count_messages_by_role(&run.session_id, "user")
                .unwrap_or(0)
                <= 1
        {
            let st = state.clone();
            let sid = run.session_id.clone();
            let content = run.user_content.clone();
            tokio::spawn(async move {
                if crate::title::generate_for_session(&st, &sid, &content)
                    .await
                    .is_some()
                {
                    // 通知已订阅该 run 的前端刷新会话列表，即时显示新标题。
                    if let Some(sink) = st.runs.sink_for_session(&sid) {
                        sink.emit(&ChatEvent::SessionTitle {
                            session_id: sid.clone(),
                        });
                    }
                }
            });
        }
    }
    // 恢复上次运行中未消费完的补入输入：进程重启（含自迭代构建触发的看门狗重启）后，
    // 内存队列丢失，但库里 `run_inputs` 仍在。取出「未消费」与「已标记但未插进消息」两类
    // 放回内存队列，让它们在本轮执行中被正常注入——否则用户的纠偏输入静默消失。
    //
    // 关键：先**丢弃**本 run 残留的未确认条目再重取。`take_pending_run_inputs` 取的是
    // `consumed=0 OR message_id IS NULL`，而崩溃前被 `take_inputs` 排空的那批仍是
    // `consumed=0`；若直接重注入，用户会在对话里看到重复的一条。重启即回滚到「从未插入」
    // 的语义（`pending-input` 计划会提示前端重发）。
    if let Err(e) = state.db.discard_unconfirmed_run_inputs(&run_id) {
        tracing::warn!(run = %run_id, "清理未确认补入输入失败: {e:#}");
    }
    match state.db.take_pending_run_inputs(&run_id) {
        Ok(rows) if !rows.is_empty() => {
            tracing::info!(
                run = %run_id,
                count = rows.len(),
                "恢复重启前未消费的补入输入"
            );
            sink.restore_inputs(
                rows.into_iter()
                    .map(|r| crate::runs::PendingInput {
                        id: r.id,
                        content: r.content,
                        images: r.images,
                        kind: r.kind,
                    })
                    .collect(),
            );
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(run = %run_id, "读取补入输入失败: {e:#}"),
    }
    let text = run_loop::run_exec(&state, &run.session_id, &run.user_content, &sink).await;
    finalize_run(&state, &run_id, &sink, text, &run.session_id).await
}

/// 完成当前任务后自动开始会话队列中的下一个任务（FIFO）；无排队任务则什么都不做。
///
/// **同步函数**：内部只做 DB 读写与 `tokio::spawn`，无 await 点。
/// 保持同步是刻意的——`run_dispatch` 与队列推进互相调用，任何一方是 async 都会让编译器
/// 在计算 future 的 auto trait 边界时陷入类型循环（E0391），或推断不出 Send。
///
/// 「取出即出队」（[`crate::db::Db::dequeue_run`] 单事务删除）保证并发/重启下同一条不会被提交两次。
///
/// **创建失败必须把该条放回队列**：`/api/sessions/:id/queue` 对用户的承诺是
/// 「当前任务完成后自动执行」，因此队列条目丢失 = 功能回归（用户提交的任务凭空消失，
/// 且没有任何可察觉的失败提示）。失败只在两种窄窗口发生，都值得原样重排而非丢弃：
/// ① 并发 `/api/chat` 在我们「查活跃」与「建 run」之间抢先占用了活跃位（TOCTOU）；
/// ② DB 瞬时错误。放回是安全的：`dequeue_run` 已原子删除了原条目，不会产生重复。
/// 代价仅是「可能排到队尾」（顺序变化），远小于「任务丢失」。
/// 放回自身失败（如队列恰好被灌满）只能记 error 日志——此时已无更好的退路。
/// 返回是否真的出队并启动了下一个任务。
///
/// 两个消费者，语义各不相同：
/// - `finalize_run` 用它决定**目标要不要续跑**——用户显式排队的任务优先于自动续跑，
///   队列真的动了答案就是「不续」；
/// - `POST /api/sessions/:id/queue`（`routes/runs.rs::queue_run`）用它解决「排进队列却
///   没人推动」：会话此刻空闲时立刻出队执行。两者都是「刚有空闲位，试一次」，因此
///   共用一个函数而不是各写一份。
pub fn promote_queued_run(state: &SharedState, session_id: &str) -> bool {
    // 已有活跃 run（例如用户手动提交抢先）→ 留给那次运行结束后再出队
    if state.runs.active_run_for_session(session_id).is_some() {
        return false;
    }
    let next = match state.db.dequeue_run(session_id) {
        Ok(Some(q)) => q,
        Ok(None) => return false,
        Err(e) => {
            tracing::error!(session = %session_id, "读取任务队列失败: {e:#}");
            return false;
        }
    };
    let new_run =
        match state
            .runs
            .create_with_images(session_id, &next.content, next.images.as_deref())
        {
            Ok(r) => r,
            Err(e) => {
                // 放回队列，避免「用户提交的任务凭空消失」（见函数文档）
                match state
                    .db
                    .enqueue_run(session_id, &next.content, next.images.as_deref())
                {
                    Ok(_) => tracing::warn!(
                        session = %session_id,
                        "队列任务提交失败，已放回队列待重试: {e}"
                    ),
                    Err(e2) => tracing::error!(
                        session = %session_id,
                        "队列任务提交失败且放回失败，该条已丢失: create={e}; requeue={e2}"
                    ),
                }
                return false;
            }
        };
    let remaining = state
        .db
        .list_queued_runs(session_id)
        .map(|v| v.len())
        .unwrap_or(0);
    tracing::info!(
        session = %session_id,
        run = %new_run.id,
        remaining,
        "已开始执行队列中的下一个任务"
    );
    let st = state.clone();
    let rid = new_run.id.clone();
    spawn_run(st, rid);
    true
}

/// 任务终态收尾：广播终态事件（done/cancelled）→ DB 终态落库 → **推进会话队列** →
/// 释放活跃 entry。
///
/// `session_id` 用于推进队列（队列是**按会话**的）。
async fn finalize_run(
    state: &SharedState,
    run_id: &str,
    sink: &RunSink,
    text: Option<String>,
    session_id: &str,
) -> Option<String> {
    let (status, error): (&str, Option<String>) = match &text {
        Some(_) => ("done", None),
        None => {
            if sink.cancelled() {
                ("cancelled", None)
            } else {
                // 落库失败原因：事件流里有 Error，但 run 记录此前只写 status=error、
                // error=NULL，重启/会话列表都看不出「为何失败」。取最近一条 Error 事件文案落库。
                ("error", sink.last_error())
            }
        }
    };
    // **目标记账与状态迁移要先于终态事件**：它们也往本 run 的事件流里写 `GoalUpdated`，
    // 而 `finish_run` 会把重型事件裁掉、只留 outcome 摘要——终态之后写的目标事件会落在
    // 「终态已宣告、事件还在继续」的非法时序上（重放时终态之后的帧会被前端忽略）。
    //
    // 返回值只回答「目标还 active 吗」；真正续跑必须等活跃 entry 释放之后。
    let error_kind = sink.last_retry_kind();
    let goal_may_continue = crate::goal::engine::after_run(
        state,
        session_id,
        status,
        error_kind.as_deref(),
        sink.elapsed_secs(),
        sink,
    )
    .await;
    match &text {
        Some(t) => {
            sink.emit(&ChatEvent::Done { text: t.clone() });
        }
        None if sink.cancelled() => {
            sink.emit(&ChatEvent::Cancelled);
        }
        None => {}
    }
    state.db.finish_run_or_log(run_id, status, error.as_deref());
    tracing::info!(run = %run_id, status, "任务结束");
    // **释放本 run 的活跃 entry 必须先于队列推进**：`promote_queued_run` 的第一道守卫是
    // 「本会话已有活跃 run 则让位」（`active_run_for_session` 读的是**内存 entry**），
    // 若 entry 未释放就推进，新任务会被这道守卫静默跳过——队列永远不动、标记一直亮着。
    state.runs.finish(run_id);
    // 任务终态后：若该会话队列还有待执行任务，自动提交下一个（FIFO）。
    // 队列为空且目标仍 active → 自动续跑目标（用户显式排队的任务优先）。
    if !promote_queued_run(state, session_id) && goal_may_continue {
        crate::goal::engine::continue_if_idle(state, session_id);
    }
    text
}

/// 供 mock 回复列出的可用工具名单：与真实下发**同源**地汇总全部工具
/// （内置 + MCP + 插件 + 条件性内置），再按项目级开关过滤，去重排序。
///
/// 为何必须同源：mock 回复是用户核对「工具装配是否正常」的第一处可见反馈。若它与真实下发
/// 各写一份装配逻辑（历史形态），改一处忘另一处就会让「列出的工具」与「实际可调用
/// 的工具」不一致。
///
/// 一个 run 内的「能力边界快照」：只含**能被外部改动**的那两项
/// （工作区目录是否存在、MCP 工具集合代次）。
///
/// 为什么要这个东西：工作区目录的存在性与 MCP 工具集合都是**外部可变状态**——用户随时能
/// 在文件管理器里把目录删掉、或用 `mcp_reconnect` 加载新 server。而「改完立即生效」要求
/// agent 每轮都重新确认边界，每轮重建下发集合的代价
/// （克隆全部 MCP/插件定义 + 序列化缓存键）却不能每轮付一次。
///
/// 判定用（mtime, 大小）+ 一次目录存在性检查：两者都是 `metadata`，**不读盘不解析**，
/// 稳态下每轮的开销可忽略；只有真变了才重建。
///
/// 用指纹而不是「解析后比较策略值」：指纹变化时**多重建一次**只是多一次克隆，
/// 而漏掉变化会让「改开关不生效」（本类正确性优先于那点开销）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CapabilitySnapshot {
    /// 工作区目录是否存在（不存在 ⇒ 写类工具既不下发也不执行，见
    /// [`crate::pipeline::Pipeline`]）。
    pub(super) workspace_exists: bool,
    /// MCP 工具集合代次（`McpManager::revision`）。
    ///
    /// 为什么必须在这里：模型在**本轮**调用 `mcp_reconnect` 加载一个 server 后，它的工具
    /// 必须从**下一轮**就能用。没有这一项，工具集合只有「下一个 run」才会刷新——模型刚
    /// 加载完却看不到自己声明的工具，只能对着结果空转，直到用户再发一条消息。
    /// 代价是一次无锁读；代次不变时不触发任何重建。
    pub(super) mcp_revision: u64,
}

impl CapabilitySnapshot {
    pub(super) fn of(cwd: &str, mcp_revision: u64) -> Self {
        Self {
            workspace_exists: crate::workspaces::dir_exists(cwd),
            mcp_revision,
        }
    }
}

/// 组装本次请求真正下发的 tools schema（已过工作区只读闸门）。
///
/// 与 [`build_tool_defs`] 拆开只为去掉调用点重复的缓存调用样板：装配与缓存键的
/// 入参（defs / skills / commands）必须处处一致。
pub(super) async fn build_round_tools(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> std::sync::Arc<Vec<crate::llm::ToolSchema>> {
    let (defs, skill_names, command_names) = build_tool_defs(state, cwd, session).await;
    state
        .tool_schema_cache
        .get_or_build(defs, &skill_names, &command_names)
}

/// 装配本轮的完整工具定义（内置 + MCP + 插件 + 条件性内置），并返回技能名清单。
///
/// 为什么必须只有一处：工具集合有**两个消费者**——真实下发给模型（`run_exec`）与
/// 只列举名字给人看（`collect_available_tool_names`，mock 回复 / 工具弹窗）。
/// 两者若各自拼装，任一处漏加/多加一类，就会出现「能调用的工具在列表里找不到」
/// 或反之的静默不一致。
///
/// 工具限制的**唯一轴**：工作区目录不存在 ⇒ 写类工具既不下发也不执行
/// （判据在 [`crate::pipeline::Pipeline`]）。
pub(crate) async fn build_tool_defs(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> (Vec<common::ToolDef>, Vec<String>, Vec<String>) {
    let (mut defs, skill_names, command_names) = assemble_tool_defs(state, cwd, session).await;
    crate::tool_assembly::apply_pipeline(&mut defs, cwd);
    (defs, skill_names, command_names)
}

/// **装配**本轮的工具定义全集（内置 + MCP + 插件 + 条件性内置），**未过任何闸门**。
///
/// 与 [`build_tool_defs`] 的关系：后者 = 本函数 + [`crate::tool_assembly::apply_pipeline`]。
/// 拆出来只有一个理由：让「装配」与「过滤」两个步骤各自可读、可测。
///
/// 调用方**必须**在拿到结果后自行过滤：本函数不做任何裁剪，直接把全集交给模型等于取消所有门禁。
pub(crate) async fn assemble_tool_defs(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> (Vec<common::ToolDef>, Vec<String>, Vec<String>) {
    // 技能作用域：工作区 `.coder/skills` / `.pi/skills` + 全局（`skills_dir` 可覆盖全局那一层）。
    // 预设层跟着**会话级角色绑定**走（`session`）：技能必须与本轮身份同一个预设。
    let scope = crate::skills::resolve_scope(&state.db, cwd, session);
    let skill_names: Vec<String> = crate::skills::list_in_dirs(&scope)
        .into_iter()
        .map(|s| s.name)
        .collect();
    // 命令清单：内置命令随版本发布，工作区/全局目录里的命令叠加在它之上。
    let command_names: Vec<String> = crate::commands::available(cwd)
        .into_iter()
        .map(|c| c.name)
        .collect();
    let mut defs = state.tools.registered_defs();
    defs.extend(state.mcp.tool_defs(cwd).await);
    defs.extend(state.plugins.tool_defs().await);
    // 条件性内置工具（use_skill / mcp_reconnect / todo_write / finish_task）
    // 也并入 defs，使它们与其余工具同处一条流水线，经同一处装配后下发。
    // `use_skill` 的追加判据是「技能清单非空」——工作区与全局都为空时自动不追加
    //（模型看不到 `use_skill`，也就不会去试一个注定失败的调用）。
    crate::tool_assembly::append_conditional_defs(&mut defs, &skill_names, &command_names);
    // 目标工具：判据唯一实现在 `goal::enabled`（与续跑、用户命令同一函数）。
    crate::tool_assembly::append_goal_defs(&mut defs, crate::goal::enabled(&state.db));
    // **不做任何裁剪**：`apply_pipeline` 由调用方（[`build_tool_defs`]）执行。
    (defs, skill_names, command_names)
}

/// 本轮**可用**的工具名清单（去重排序，确定性输出）。
///
/// 与[`build_tool_defs`]同源，只取名字——两者必须同源，否则会出「模型被告知有这个工具、
/// 实际调用被拦」这类自相矛盾。
pub(super) async fn collect_available_tool_names(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> Vec<String> {
    let (defs, _skills, _commands) = build_tool_defs(state, cwd, session).await;
    let mut names: Vec<String> = defs.into_iter().map(|d| d.name).collect();
    // 外部工具可能同时出现在两条来源里，去重后排序，给出确定性的清单
    names.sort();
    names.dedup();
    names
}

/// 从 DB 历史重建完整上下文序列 `(messages, msg_ids)`。
///
/// 三步不可调换顺序：
/// 1. **重放**历史行（摘要检查点在前，其余正文在后）；
/// 2. **归位**夹在工具块中间的非 tool 消息（见 [`hoist_tool_block_interlopers`]）——
///    必须早于第 3 步，否则 heal 会误删被夹住的内容；
/// 3. **自愈**真孤儿（有 tool_calls 无结果）——上游会校验并返回 400
///    「tool calls and tool results do not match」，必须就地补占位。
///
/// 返回的 `msg_ids` 与 `messages` 严格等长，供压缩落库时把位置翻译成真实 DB 行 id。
///
/// 第三个返回值是**本次新注入**的上下文段消息 id（已注入过 / 无上下文段 / 落库失败均为 None）。
/// 调用方靠它发 `ContextInjected` 事件：那一行是此刻才进 DB 的，不告诉前端，
/// 「工作区上下文」卡就只能等用户刷新（F5）才出现（实测）。
pub(super) fn rebuild_messages_from_history(
    state: &AppState,
    session_id: &str,
    history: &[crate::db::Message],
    cwd: &str,
    system_text: String,
    context_text: &str,
) -> (Vec<ChatMessage>, Vec<Option<i64>>, Option<i64>) {
    let mut messages = vec![ChatMessage {
        role: "system".into(),
        content: Some(system_text),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }];
    // 与 `messages` 严格等长：每条消息对应的 messages.id（system 与临时/占位消息为 None）。
    // 压缩落库时靠它把「被替换的后缀区间（位置）」翻译成真实的 DB 行 id 来打 superseded 标记。
    let mut msg_ids: Vec<Option<i64>> = vec![None];

    // 上下文段（可用技能 / 项目规则）：作为**首轮 user 消息**注入并落库，
    // 之后进入历史自然复用，不再重复。空则不发。
    //
    // 判据：历史中已存在 `kind='context'` 的消息（或库里有）→ 已注入过，跳过。
    //
    // 查库失败时**按「已注入过」处理**（`unwrap_or(true)`，不是 `false`）：`false` 的含义是
    // 「这个会话还没有上下文段」，于是会**再注入一份**——若随后写入成功（瞬时错误、锁竞争），
    // 库里就有两条 `kind='context'` 行，F5 后用户看到两遍，模型上下文也重复一份。
    // 两个方向不对称：少一段上下文只是本轮少些提示（下一轮还会再判断），
    // 多一份会**持久化**进历史且无法自动消除。
    let already_injected = history
        .iter()
        .any(|m| m.kind.as_deref() == Some(CONTEXT_KIND))
        || state.db.has_context_message(session_id).unwrap_or(true);
    let mut injected_id = None;
    if !context_text.is_empty() && !already_injected {
        injected_id =
            inject_context_segment(state, session_id, context_text, &mut messages, &mut msg_ids);
    }
    // 工作区根目录清单：**一次性注入为一次 `list_dir` 工具调用 + 结果**（不是文字段）。
    // 判据与上下文段同源（`kind` 结构化标记，不做正文嗅探），读失败的处理也同源
    // （`unwrap_or(true)`：宁可少一次，不要多一份持久化进历史）。
    let ws_files_injected = history
        .iter()
        .any(|m| m.kind.as_deref() == Some(WORKSPACE_FILES_KIND))
        || state
            .db
            .has_kind_message(session_id, WORKSPACE_FILES_KIND)
            .unwrap_or(true);
    if !ws_files_injected {
        inject_workspace_files(state, session_id, cwd, &mut messages, &mut msg_ids);
    }
    replay_history(history, &mut messages, &mut msg_ids);
    hoist_tool_block_interlopers(&mut messages, &mut msg_ids);
    heal_orphan_tool_calls(&mut messages, &mut msg_ids);
    (messages, msg_ids, injected_id)
}

/// 把 DB 历史行转换成 `(ChatMessage, row_id)` 序列，并归位到 `messages` / `msg_ids`。
///
/// 两段顺序很关键：**先所有摘要检查点，再其余正文**。压缩采用「替换语义」，
/// 摘要代表被裁掉的早期上下文，必须紧跟在 system 之后、位于保留尾部之前，
/// 否则模型看到的时序会颠倒（先看后文再看摘要）。
fn replay_history(
    history: &[crate::db::Message],
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    let mut summary_messages: Vec<(ChatMessage, i64)> = Vec::new();
    let mut body_messages: Vec<(ChatMessage, i64)> = Vec::new();
    for m in history {
        match m.role.as_str() {
            "summary" => {
                // 历史压缩检查点：重建到最前（紧跟 system），供 LLM 了解被裁掉的早期上下文
                if let Some(cm) = parse_summary_message(m) {
                    summary_messages.push((cm, m.id));
                }
            }
            "user" => body_messages.push((
                ChatMessage {
                    role: "user".into(),
                    content: m.content.clone(),
                    tool_calls: None,
                    tool_call_id: None,
                    // 历史重建带回图片：多模态上下文在重开/重启后仍可见
                    images: parse_message_images(m.images.as_deref()),
                    reasoning: None,
                },
                m.id,
            )),
            "assistant" => body_messages.push((
                ChatMessage {
                    role: "assistant".into(),
                    content: m.content.clone(),
                    tool_calls: m
                        .tool_calls
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok()),
                    tool_call_id: None,
                    images: Vec::new(),
                    // 思考随历史回放：DeepSeek 思考模式要求此前每一轮的思考原样送回，
                    // 带 tool_calls 却缺它的一轮会让整份请求 400。是否真的写进请求体
                    // 由 `llm::http::message_to_json` 按上游判定，这里只带回事实。
                    reasoning: m.reasoning.clone(),
                },
                m.id,
            )),
            "tool" => body_messages.push((
                ChatMessage {
                    role: "tool".into(),
                    content: m.tool_result.clone(),
                    tool_calls: None,
                    tool_call_id: m.tool_call_id.clone(),
                    images: Vec::new(),
                    reasoning: None,
                },
                m.id,
            )),
            _ => {}
        }
    }
    for (cm, id) in summary_messages {
        messages.push(cm);
        msg_ids.push(Some(id));
    }
    for (cm, id) in body_messages {
        messages.push(cm);
        msg_ids.push(Some(id));
    }
}

/// 首轮动态上下文段（技能 / MCP / 工作区文件清单等）作为首轮 user 消息注入并落库。
///
/// 判据用**结构化标记**（`kind='context'`）而非正文前缀嗅探：用户粘贴 `⟦ctx⟧` 开头的
/// 文本不会被误判为「已注入」而让整段上下文被静默跳过。
///
/// 返回落库后的消息 id（DB 写失败时为 None：那一行只存在于内存里）。调用方拿它发
/// `ContextInjected` 事件，让「工作区上下文」卡在任务开始时就出现，而不是等用户刷新。
fn inject_context_segment(
    state: &AppState,
    session_id: &str,
    context_text: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> Option<i64> {
    let ctx_msg = format!("{CONTEXT_MARK_PREFIX}\n{context_text}");
    let id = match state.db.insert_context_message(session_id, &ctx_msg) {
        Ok(m) => Some(m.id),
        Err(e) => {
            tracing::warn!("上下文段落库失败（本轮仅内存生效）: {e:#}");
            None
        }
    };
    messages.push(ChatMessage {
        role: "user".into(),
        content: Some(ctx_msg),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    });
    msg_ids.push(id);
    id
}

/// 工作区根目录一层清单：**一次性注入为一次 `list_dir` 工具调用 + 结果**并落库。
///
/// 为什么是工具对而不是文字段：这段内容的用途就是「省掉模型先 `list_dir` 摸清结构的第一步」，
/// 而模型自己调 `list_dir` 时拿到的是**工具结果**。把它写成一段散文会让模型面对两种形态的同源
/// 信息（自己调一次得到的 JSON 行 vs. 上下文里的一段 markdown 列表），既占上下文又容易被忽略；
/// 注入成工具对后，模型看到的与它亲自调用的结果**逐字同形**，且天然带 `tool_call_id` 配对。
///
/// 落库成 `assistant(tool_calls) + tool(result)` 两行：历史重建时按真实工具调用回放，
/// 与 `heal_orphan_tool_calls` / 压缩逻辑的既有配对假设一致（见 [`build_placeholders`]）。
/// `kind` 标记写在 assistant 那一行上（判据只需查一次）。
///
/// 目录不存在/不可读 → `collect_root_files` 返回空 → **不注入**（工作区目录不存在的场景
/// 另有专门的「工作区」段说明，不在这里重复）。
fn inject_workspace_files(
    state: &AppState,
    session_id: &str,
    cwd: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    let names = crate::rules::collect_root_files(cwd);
    if names.is_empty() {
        return;
    }
    let args = serde_json::json!({ "path": "." });
    let tool_calls = serde_json::json!([{
        "id": WORKSPACE_FILES_CALL_ID,
        "type": "function",
        "function": { "name": WORKSPACE_FILES_TOOL, "arguments": args.to_string() }
    }])
    .to_string();
    let result = crate::rules::render_root_files(&names);
    // 与两侧内存消息同源的落库：assistant 行带 kind 标记（判据只需查一次），tool 行不带。
    let assistant_id = state
        .db
        .insert_message(
            session_id,
            crate::db::NewMessage {
                kind: Some(WORKSPACE_FILES_KIND),
                ..crate::db::NewMessage::assistant_calls(None, &tool_calls)
            },
        )
        .map(|m| m.id)
        .map_err(|e| tracing::warn!("工作区文件清单落库失败（本轮仅内存生效）: {e:#}"))
        .ok();
    let tool_id = state
        .db
        .insert_message(
            session_id,
            crate::db::NewMessage::tool_result(
                WORKSPACE_FILES_CALL_ID,
                WORKSPACE_FILES_TOOL,
                &args.to_string(),
                &result,
            ),
        )
        .map(|m| m.id)
        .map_err(|e| tracing::warn!("工作区文件清单落库失败（本轮仅内存生效）: {e:#}"))
        .ok();
    messages.push(ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: serde_json::from_str(&tool_calls).ok(),
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    });
    msg_ids.push(assistant_id);
    messages.push(ChatMessage {
        role: "tool".into(),
        content: Some(result),
        tool_calls: None,
        tool_call_id: Some(WORKSPACE_FILES_CALL_ID.into()),
        images: Vec::new(),
        reasoning: None,
    });
    msg_ids.push(tool_id);
}

mod compaction;
/// 手动压缩上下文（`POST /api/sessions/:id/compact`）：与自动压缩共用摘要链路与落库入口。
mod manual_compaction;
#[cfg(test)]
pub(crate) use compaction::rebuild_ids_after_compaction;
use compaction::{apply_compaction, apply_hard_trim, compact_with_llm, degrade_trim, try_recover};
/// 带时限的手动压缩：**只给用例**（生产入口 [`manual_compact`] 用常量）。
#[cfg(test)]
pub(crate) use manual_compaction::compact_session_within as manual_compact_within;
pub(crate) use manual_compaction::{
    compact_session as manual_compact, preview as manual_compact_preview,
};

/// 把运行中补入的用户消息落到当前上下文（轮边界调用）。
///
/// 行为与首轮 user 消息完全一致：`insert_message` 落库 + push 进 `messages`/`msg_ids`，
/// 因此重启后由 `load_history` 自然重建，不存在「内存有、库里没有」的分叉。
/// 内容同样过 `augment_with_mode`（@文件 / /技能 / /命令 增强），DB 仍存原文。
///
/// 返回 `false` 表示 DB 故障（已 emit error），调用方应终止任务——与其它入库失败路径一致。
///
/// 消息带 `kind='input'` 标记：前端据此区分「任务中途补入」的气泡，模型侧不受影响。
pub(super) fn inject_pending_inputs(
    state: &AppState,
    session_id: &str,
    cwd: &str,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    let pending = sink.take_inputs();
    for input in pending {
        // 落位：此刻处于轮边界（上一轮的全部消息已落库、下一轮尚未开始），
        // 作为普通消息追加（surface_seq 为空、按 id 排序）即精确落在真实时间线位置——
        // 上一轮输出之后、下一轮输出之前。既不会漂到任务末尾之后，也不会锚回首轮提问顶部。
        //
        // kind 由条目自带（`input` = 用户纠偏，`background_task` = 后台任务回注）；
        // 未指定时退化为 `input`，与历史行为一致。回落判据住在 `db::resolve_message_kind`，
        // 与 `finish_run`、「待生效」回读三条路径共用（不得在此处再写一份 `unwrap_or`）。
        let kind = crate::db::resolve_message_kind(input.kind.as_deref());
        let msg = state.db.insert_message(
            session_id,
            NewMessage {
                kind: Some(kind),
                ..NewMessage::user(&input.content).with_images(input.images.as_deref())
            },
        );
        let msg_id = match msg {
            Ok(m) => m.id,
            Err(e) => {
                tracing::error!(run = %sink.run_id(), "补入输入落库失败: {e:#}");
                let _ = sink.emit(&ChatEvent::error(format!("保存插入消息失败: {e}")));
                return false;
            }
        };
        // 回填 input ↔ message 关联：崩溃窗口内未回填的条目由 run_dispatch 的恢复逻辑重放
        if input.id != 0 {
            if let Err(e) = state.db.mark_run_input_consumed(input.id, msg_id) {
                tracing::warn!(run = %sink.run_id(), "回填补入输入关联失败: {e:#}");
            }
        }
        // 发给模型的是增强版（@文件 / /技能 / /命令），DB 存原文——与首轮 user 消息的处理一致。
        // `/技能名` 只能命中本轮作用域内的技能，`/命令名` 同理（判据与下发侧同源）。
        let scope = crate::skills::resolve_scope(&state.db, cwd, Some(session_id));
        let enhanced = augment_user_content(&scope, cwd, &input.content);
        messages.push(ChatMessage {
            role: "user".into(),
            content: Some(enhanced),
            tool_calls: None,
            tool_call_id: None,
            images: parse_message_images(input.images.as_deref()),
            reasoning: None,
        });
        msg_ids.push(Some(msg_id));
        tracing::info!(run = %sink.run_id(), input_id = input.id, "已并入补入的用户消息");
        if !sink.emit(&ChatEvent::InputInserted {
            message_id: msg_id,
            input_id: input.id,
            content: input.content.clone(),
            images: input.images.clone(),
            // 与上面落库用的 kind 同源：前端据此分流渲染（卡片 / 插入气泡）。
            kind: kind.to_string(),
        }) {
            return false;
        }
        // 同上：静默失败会让会话不再按「最近活动」上浮，且无从诊断。
        if let Err(e) = state.db.touch_session(session_id) {
            tracing::warn!(session = %session_id, "刷新会话 updated_at 失败: {e:#}");
        }
    }
    debug_assert_eq!(
        messages.len(),
        msg_ids.len(),
        "messages 与 msg_ids 必须等长"
    );
    true
}

/// 一次工具调用的 live 块 id（`block_start` 与 `block_done` 两处共用）。
///
/// 与 `stream_round::round_block_ids` 同一理由：id 在**下发**与**落库声明**两边都要用，
/// 各拼一次字符串必然有漂移的一天，而漂移不会报错——只会让「工具卡已落库」的声明指向
/// 一个不存在的块，于是前端既留着 live 卡、又渲染了历史行（同一调用两张卡）。
pub(super) fn tool_block_id(run_id: &str, call_id: &str) -> String {
    format!("run:{run_id}:tool:{call_id}")
}

/// 广播「这些 live 块的内容**已经落成消息行**」（`ChatEvent::BlockPersisted`）。
///
/// 为什么抽成一处：这条声明必须与落库**同源同刻**——拿到 `Message.id` 立刻发，
/// 而落库点有四处（assistant 带 tool_calls 的行、纯文本轮的行、终态结论行、
/// 每条 tool 结果行）。各写一遍 `sink.emit(&ChatEvent::BlockPersisted { .. })`，
/// 漏掉一处**不会有任何报错**，症状是那一块内容在界面上出现两遍
/// （live 副本在 `rows` 之后，历史行在正确位置，中间夹着插入的气泡）。
///
/// 发送失败只丢一次 UI 通知，不终止任务：真正的权威数据是 DB 行，
/// 前端在下一个落库事件或终态重拉时自会对齐。
pub(super) fn emit_block_persisted(sink: &RunSink, message_id: i64, block_ids: &[String]) {
    if block_ids.is_empty() {
        return;
    }
    let _ = sink.emit(&ChatEvent::BlockPersisted {
        message_id,
        block_ids: block_ids.to_vec(),
    });
}

/// 把本轮 LLM 返回的真实 usage 记到 assistant 消息上（会话累计 token 的历史来源），
/// 并把它记到会话目标头上（`/goal` 的预算判据）。
///
/// 返回 `Some(提示)` 表示这一笔记账**刚好**把目标推成 `budget_limited`：调用方要在
/// 下一个轮边界把提示注入上下文（不能就地注入——见 `run_loop` 里 `goal_steer` 的说明）。
///
/// usage 缺失（上游未返回）时两件事都跳过，不影响主流程。消息入库失败只影响
/// 「会话累计 token」那一列，目标记账仍照常（预算是真实花掉的）。
pub(super) fn persist_usage(
    state: &SharedState,
    session_id: &str,
    usage: Option<&TokenUsage>,
    msg: Option<&crate::db::Message>,
    sink: &RunSink,
) -> Option<String> {
    let u = usage?;
    if let Some(m) = msg {
        let p = u.prompt_tokens as i64;
        let c = u.completion_tokens as i64;
        let total = u.total_tokens as i64;
        let cache_read = u.cache_read_tokens as i64;
        let cache_write = u.cache_write_tokens as i64;
        if let Err(e) = state
            .db
            .set_message_usage(m.id, p, c, total, cache_read, cache_write)
        {
            tracing::warn!("记录消息 token 用量失败: {e}");
        }
    }
    crate::goal::engine::account_round_usage(state, session_id, u, sink)
}

/// 历史重建：把 messages.images 列的 JSON 数组解析为图片列表（解析失败或空 → 空列表）。
/// 用于多模态上下文重建：重开会话/重启后 user 消息的图片仍随之发给模型。
fn parse_message_images(raw: Option<&str>) -> Vec<ImagePart> {
    let Some(s) = raw.filter(|s| !s.trim().is_empty()) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<ImagePart>>(s).unwrap_or_default()
}

/// 历史重建：把 role=="summary" 的消息解析回摘要 user 消息（前缀与 compact 生成时一致）。
/// 兼容纯文本摘要（JSON 解析失败时把 content 原样当摘要）。
/// 解析一条 `role="summary"` 的消息为检查点。
///
/// **只认当前信封形状**（2026-11-17，随整库重建一起收紧）：`{ "checkpoint": "<全文>" }`。
/// 旧实现还有两级兜底（缺 `checkpoint` 时取 `summary` 重新拼、再不行把整段当纯文本），
/// 那是为「同一实例里更早写下的检查点」服务的——而现在库里的数据只可能由当前代码写出
/// （SCHEMA_VERSION=2 之后任何旧库都会在启动时重建），这两级再也走不到。
///
/// 解析失败返回 `None`（该行不进上下文）：宁可让一次检查点丢失，也不把一段
/// 形状不明的 JSON / 纯文本当检查点塞进请求——那会让模型"读到"一份它无法信任的摘要。
fn parse_summary_message(m: &crate::db::Message) -> Option<ChatMessage> {
    let content = m.content.as_deref()?;
    let text = serde_json::from_str::<serde_json::Value>(content)
        .ok()?
        .get("checkpoint")?
        .as_str()?
        .to_string();
    if text.trim().is_empty() {
        return None;
    }
    Some(ChatMessage {
        role: "user".into(),
        content: Some(text),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    })
}

// `mcp_reconnect` 的定义住在工具层（`crate::tools::mcp_reconnect`）：定义属于工具、
// 执行器只负责分发。agent 侧不再重导出——需要它的地方直接引工具层。

pub(crate) use tool_names::{
    cap_tool_result_text, inherited_stored, normalize_fs_tool_name, resolve_builtin_tool,
};
// system 装配的入口住在 `system_assembly`：`run_loop`（真实运行）与 `manual_compaction`
// 都经 `use super::*` 取它，重导出保证调用点不变。
pub(crate) use augment::augment_user_content;
pub(crate) use system_assembly::build_system_text;
pub(crate) use system_assembly::{build_system_prompt, touched_paths, ContextHits};
// 下面两组只有**测试**在消费（生产路径已直接走 `round_support` / `tool_round` 内部）。
// 保留转出是因为 `agent/tests.rs` 用它们钉「工具结果上限」的边界判据；删了等于拆护栏。
#[cfg(test)]
pub(crate) use augment::is_skill_token;
/// `agent/tests.rs` 用的工具结果上限常量：**唯一来源**是 `tools::spill`，
/// 这里只做转出（不再自带一份 512 KiB 的影子常量——那正是「两处各写一个数字」的形态）。
#[cfg(test)]
pub(crate) const MAX_TOOL_RESULT_BYTES: usize = crate::tools::spill::MAX_BYTES;
/// 上下文段（首轮注入的 user 消息：技能 / MCP / 工作区文件清单等）的展示标记前缀。
/// 仅用于界面/历史可读性；「是否已注入」的判据是 `messages.kind='context'`（见 [`CONTEXT_KIND`]），
/// 不做正文前缀嗅探。
pub(super) const CONTEXT_MARK_PREFIX: &str = "⟦ctx⟧";

/// `messages.kind` 的上下文段取值：首轮注入的上下文段 user 消息。
pub(super) const CONTEXT_KIND: &str = "context";

/// `messages.kind` 的工作区文件清单取值：首轮注入的 `list_dir` 工具调用 + 结果。
///
/// 与 [`CONTEXT_KIND`] 同为**结构化标记**：它让「这份清单是否已注入」可查库判定，
/// 而不是靠「历史里有没有一条 list_dir 调用」这种会被模型真实调用误伤的内容嗅探。
pub(super) const WORKSPACE_FILES_KIND: &str = "workspace_files";

/// 注入工作区文件清单所用的工具名与调用 id。
///
/// 用一个**固定且不与模型生成 id 撞车**的 call_id：模型生成的 id 形如 `call_xxx`，
/// 这里加 `ws-` 前缀即可保证唯一；`heal_orphan_tool_calls` 按 call_id 配对，
/// 固定的 id 让这一对在历史里天然是合法的「调用 + 结果」。
pub(super) const WORKSPACE_FILES_TOOL: &str = "list_dir";
pub(super) const WORKSPACE_FILES_CALL_ID: &str = "ws-files-list-dir";

pub(super) use tool_calls::{heal_orphan_tool_calls, hoist_tool_block_interlopers};
// 配套判据住在 `round_support`（见那里的模块文档）。子模块一律 `use super::*`，
// 所以这里重导出——否则 `run_loop` / `stream_round` 一行都编译不过。
pub(crate) use round_support::{
    last_finish_summary, load_llm_config, persist_finish_summary, reasoning_only_finish,
    run_mcp_reconnect,
};
// 常量只在本模块树内使用：普通 `use` 就够了——子模块的 `use super::*` 能拿到父模块的
// 私有绑定，不需要（也不应该）再放宽可见性。
use round_support::{
    EMPTY_ROUND_HINT, FINISH_NUDGE_HINT, INCOMPLETE_REASON, MAX_CONTINUES, MAX_REASONING_CONTINUES,
    MAX_STREAM_CONTINUES, REASONING_ONLY_HINT, REASONING_ONLY_REASON, STREAM_BREAK_HINT,
    TRUNCATION_HINT,
};

// 轮次执行（P2 第二期按关心点再切：主循环 / 工具轮 / 流式调用各自成文件）。
// 三者单向引用（主循环 → 另两个）：被调方 `pub(super)`，调用方 `use super::<mod>::<fn>`。
/// 用户输入的增量装配（技能 / 命令）。
mod augment;
/// 消息行的**呈现意图**（折叠 / 结论回声 / 展示器键）——服务端权威，读时投影。
///
/// `pub(crate)`：`routes::sessions::list_messages` 要给每行附上意图。
pub(crate) mod message_view;
/// 历史配对自愈（孤儿 tool 消息 / 缺失结果）。
mod tool_calls;
/// 模型从「工具名幻觉变体」到规范名的唯一归一实现。
mod tool_names;

/// 轮次循环的配套判据（续写提示 / 结论摘要 / 注入标记），见模块文档。
mod round_support;
mod run_loop;
/// 文件触发的技能注入（读到 `.ahk` 之类 → 补一条真实的 `use_skill` 调用对）。
mod skill_inject;
mod stream_round;
/// system 提示词与首轮上下文的装配入口（预览与真实运行共用）。
mod system_assembly;
/// 工具结果的收尾：广播 / 落库 / 回填 / 图片回收（从本文件抽出，见模块文档）。
mod tool_results;
mod tool_round;

/// 轮边界调用：命中 `SKILL.md` 的 `globs` 且会话里还没有完整的 `use_skill` 调用对时补一条。
pub(super) use skill_inject::inject_triggered_skills;

/// 事件契约住在 crate 根（见 `crate::event` 的模块文档）：agent 只是它的生产者之一，
/// 不是它的家。这里重导出只为让本模块内的既有点位少改一行；新代码请直接 `use crate::event::ChatEvent`。
pub use crate::event::ChatEvent;

/// 模型不支持图片输入时，把工具结果里的 `images` 摘掉并留一句可读说明。
///
/// 为什么要这一层（而不是「让上游忽略未知内容块」）：不支持视觉的模型收到
/// `image_url` 内容块会直接 **400**，把整轮请求打掉——用户看到的是「工具调完之后
/// 任务失败」，而工具本身是成功的。内置 `read_file` 一直有这个判据
/// （`fs::read_image_file(full, vision)`），MCP 的图片路径必须同口径：
/// 一处漏判就等于多一条静默失败路径。
///
/// 抽成独立函数是为了**可测**：`vision=true` 必须原样返回（连键顺序都不动），
/// `vision=false` 必须摘键且补说明。这条判据出错时不会有任何编译期或运行期报错，
/// 只会在真正遇到不支持视觉的模型时表现为「工具一调完就 400」。
pub(super) fn strip_images_if_no_vision(
    mut v: serde_json::Value,
    vision: bool,
) -> serde_json::Value {
    if vision {
        return v;
    }
    let Some(obj) = v.as_object_mut() else {
        return v;
    };
    let Some(imgs) = obj.remove("images") else {
        // 本来就没图：什么都不做（保持结果 JSON 形状逐字节不变）
        return v;
    };
    let n = imgs.as_array().map(|a| a.len()).unwrap_or(0);
    let note =
        format!("（当前模型不支持图片输入，收到 {n} 张图片已省略；如需查看请改用支持图片的模型）");
    match obj.get("output").and_then(|o| o.as_str()) {
        Some(out) => {
            let merged = format!("{out}\n{note}");
            obj.insert("output".into(), serde_json::Value::String(merged));
        }
        // 结果没有 output（纯结构化返回）：写进独立的 `images_note`，
        // 不要凭空造一个 output 键——那会让「有没有正文」这件事变假。
        None => {
            obj.insert("images_note".into(), serde_json::Value::String(note));
        }
    }
    v
}

/// 阶段三：工具结果广播 + 落库 + 回填（见 `tool_results` 模块）。
pub(super) use tool_results::persist_tool_results;

#[cfg(test)]
mod tests;
