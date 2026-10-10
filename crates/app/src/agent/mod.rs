//! Agent 循环：LLM 决策 → 工具调用（内置工具集）→ 结果回填 → 继续对话。
//! 事件通过任务事件日志（run_events 表）持久化 + 内存广播投递：delta / tool_start / tool_result /
//! done / error / cancelled 与子代理进度事件（subagent_start / subagent_done）。
//! 前端经 /api/runs/:id/events 先重放 DB（since 断点）再实时订阅；**任务生命周期与 SSE 连接解耦**——
//! 事件先落库再广播，连接断开（刷新/切换会话/断网）不影响任务，进程重启后自动恢复执行。
//!
//! 子代理（限深 1）：`run_chat`（allow_subagents=true）在 runner 已注册时暴露内置工具
//! `spawn_subagent`，同轮多个派发调用并发执行、普通工具保持顺序；`run_subagent`
//! （allow_subagents=false）作为子代理执行入口，不暴露该工具——子代理不能再派生子代理。
//!
//! 集成的模块：
//! - `system_prompt`：SystemPromptBuilder 结构化系统提示词（固定文案来自内置 system-instruction.md）
//! - `system_instruction`：内置系统指令 markdown 的分段解析（source of truth）
//! - `llm`：chat_stream_with_retry 流式调用（mpsc 事件流）+ chat_with_retry 摘要调用
//! - `context`：上下文压缩（needs_compaction / compact / trim_hard_report / SUMMARY_PROMPT）
//! - 溢出自恢复：LLM 返回 Overflow 或流中断错误时，强制压缩后重试（仅一次）

use crate::context::{self, CompactionConfig};
use crate::db::{NewMessage, INPUT_MESSAGE_KIND};
use crate::llm::{
    ChatMessage, ImagePart, LlmConfig, LlmError, StreamEvent, TokenUsage, ToolSchema,
};
use crate::runs::RunSink;
use crate::state::{AppState, SharedState};
use crate::system_prompt::Priority;
use crate::text::truncate_chars;

/// 主会话入口：允许派发子代理（allow_subagents = true）。
/// 由 HTTP 提交（routes::chat）、autopilot runner、进程重启恢复统一调用；
/// 执行完成后 run 终态落库（done/error/cancelled）并通过事件日志广播终态事件。
/// 返回最终文本（None 表示失败/取消/客户端中断以外的终止，错误已写入 run.error）。
pub async fn run_chat(state: SharedState, run_id: String) -> Option<String> {
    run_dispatch(state, run_id, true, None, None).await
}

/// 子代理入口：由 `subagent::SubagentRunner` 包装调用。
/// `allow_subagents = false` → 不注册 spawn_subagent 工具，子代理不能再派生子代理（限深 1）。
///
/// `tool_limit` 是该**子代理类型**的 `tools` 白名单（`None` = 不限制）——它是真门禁：
/// 白名单外的工具既不下发也不可执行。**注意它与父任务的运行模式无关**：父模式只约束主任务，
/// 子代理的能力边界由它自己的类型决定（用户明确要求「父只读、子代理由类型决定」）。
///
/// `model_override` 为**执行期**的模型覆盖（子代理类型专属 / 子代理默认 / 父会话级指定，
/// 由 `settings::subagent_model_override` 一次性解析）：`None` = 无覆盖，走默认链条。
/// 它是参数而不是写进库的会话状态——`session_models` 存的是「用户对该会话的显式选择」，
/// 把子代理的内部决定写进去会污染用户可见状态，而且子会话是保留的历史数据，
/// 「每个终态出口都记得清理」的有界性迟早会漏。
pub async fn run_subagent(
    state: SharedState,
    run_id: String,
    tool_limit: Option<Vec<String>>,
    model_override: Option<String>,
) -> Option<String> {
    run_dispatch(state, run_id, false, tool_limit, model_override).await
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
/// `tokio::spawn(run_chat/run_subagent)`，但在 future panic 时补一次**终态收尾**
/// （error 事件 → 写 `runs.error` → 释放活跃 entry），把「僵尸任务」变成一条可解释的失败记录。
///
/// 返回 `JoinHandle`：调用方可忽略（fire-and-forget），也可 await（测试）。
pub fn spawn_run(
    state: SharedState,
    run_id: String,
    allow_subagents: bool,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // `futures_util::FutureExt::catch_unwind`：await 点上的 panic 会被捕获为 Err，
        // 而不是 abort 整个任务（裸 spawn 下 panic 只会在 JoinHandle 里留下 JoinError，
        // 且无人观察时静默消失）。局部 use 避免污染本模块的顶层导入。
        use futures_util::FutureExt as _;
        let st = state.clone();
        let rid = run_id.clone();
        let fut = async move {
            if allow_subagents {
                run_chat(st, rid).await;
            } else {
                // `spawn_run` 只给非子代理路径用（子代理走 `SubagentRunner`），
                // 因此这里不需要模型覆盖。
                run_subagent(st, rid, None, None).await;
            }
        };
        // `AssertUnwindSafe`：future 内部状态（sink / messages）在 panic 后不再被使用，
        // 我们只用捕获到的 panic 载荷做终态收尾，不依赖其内部一致性。
        let caught = std::panic::AssertUnwindSafe(fut).catch_unwind().await;
        if let Err(panic) = caught {
            let reason = panic_message(&panic);
            // 位置来自 `main.rs::install_panic_location_hook`（进程启动时安装一次）：
            // catch_unwind 的载荷**只有消息文本、没有位置**，而默认 hook 的 location
            // 只打到 stderr（本服务无 stderr 收集）。实测教训：线上 6 次 panic 落库
            // 全是一句 `start/end of range should be a character boundary`，无位置信息
            // → 排查只能靠猜，曾误判为 frontmatter 切片。
            let location = PANIC_LOCATION.with(|c| c.borrow_mut().take());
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

// panic 位置（`文件:行:列`）的线程本地缓存，由进程启动时安装的 hook 写入
// （见 `install_panic_location_hook`），`spawn_run` 的收尾路径读出并落进 `runs.error`。
//
// 为何用线程本地而非全局：`catch_unwind` 捕获的载荷不含位置，只能靠 hook 在 panic
// 发生的那一刻取 `panic_info.location()`；ThreadLocal 避免多 run 并发时位置串味。
thread_local! {
    static PANIC_LOCATION: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// 安装 panic hook：在 panic 发生瞬间记下 `文件:行:列`，供各收尾路径读取。
///
/// **进程启动时调用一次**（`main.rs`）。不要放进 `spawn_run`：那里每个 run 都
/// `take_hook`/`set_hook` 会在并发 run 之间互相覆盖、恢复错 hook（且 take 全局 hook
/// 与并行 await 天然不匹配）。hook 只额外记录位置，随后仍调用原 hook——
/// 默认 hook 的输出（含 backtrace）行为不变。
pub fn install_panic_location_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let _ = PANIC_LOCATION.try_with(|c| {
            if let Ok(mut slot) = c.try_borrow_mut() {
                *slot = loc;
            }
        });
        prev(info);
    }));
}

/// 取出并清除本线程最近一次 panic 的位置（`文件:行:列`）。
///
/// 取用即清空（`take`），避免上一个 run 的位置残留、误配给下一个 run。
pub fn take_panic_location() -> Option<String> {
    PANIC_LOCATION.with(|c| c.borrow_mut().take())
}

/// 从 `catch_unwind` 的 panic 载荷中提取可读文案（`&str` / `String` 两种常见形态）。
/// 对其它载荷类型（自定义 panic 值）返回占位文案——**不**尝试 Debug 格式化，
/// 因为 panic 载荷可能不实现 `Debug`，格式化本身会引发二次 panic。
pub fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知 panic 载荷".to_string()
    }
}

/// 统一执行入口：加载 run → 注册活跃 entry → 幂等插入 user 消息 → 执行 → 终态落库。
///
/// `tool_limit` 是**本轮额外的工具白名单**（`None` = 无额外限制），当前唯一来源是
/// 「子代理类型的 `tools`」（见 `subagent::child_tools`）。它叠在运行模式的 roster 之上，
/// 与执行期 `Pipeline` 共用同一条判定链。
async fn run_dispatch(
    state: SharedState,
    run_id: String,
    allow_subagents: bool,
    tool_limit: Option<Vec<String>>,
    model_override: Option<String>,
) -> Option<String> {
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
    if state
        .db
        .get_run(&run_id)
        .ok()
        .flatten()
        .is_some_and(|r| r.status == "cancelled")
    {
        state.runs.request_cancel(&run_id);
        return finalize_run(
            &state,
            &run_id,
            &sink,
            None,
            &run.session_id,
            allow_subagents,
        )
        .await;
    }
    if let Err(e) = state.db.update_run_status(&run_id, "running") {
        tracing::error!(run = %run_id, "任务状态更新失败: {e:#}");
    }
    // 幂等插入 user 消息：pending 阶段进程重启时尚未插入；running 恢复时已插入则跳过
    if run.user_message_id.is_none() {
        match state.db.insert_message(
            &run.session_id,
            NewMessage::user(&run.user_content).with_images(run.images.as_deref()),
        ) {
            Ok(m) => {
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
        let _ = state.db.touch_session(&run.session_id);
        // 首轮用户消息落地后，后台生成会话标题（仅主 agent；子代理子会话标题另有专属写法）。
        // 仅当会话仍是默认标题时才生成（见 title 模块），且失败不影响主任务。
        if allow_subagents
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
                        // 重启恢复时锚点已无从得知；注入点自己定位到末尾真实用户消息。
                        anchor_message_id: None,
                    })
                    .collect(),
            );
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(run = %run_id, "读取补入输入失败: {e:#}"),
    }
    let text = run_exec(
        &state,
        &run.session_id,
        &run.user_content,
        &sink,
        allow_subagents,
        // 模式随 run 行落库（创建时已按当时的 cwd 解析并锁定），因此进程重启后由
        // `recover_runs` 续跑的任务**仍是同一模式**。
        //
        // 用 `parse_stored(cwd, ..)` 而非 `parse`：后者只看内置模式，会把工作区自定义模式
        //（`.coder/modes/*.md`）静默降级成默认。取不到会话（并发删除）时退化为空 cwd，
        // 此时自定义模式名按默认处理——与 `parse` 的宽容口径一致。
        crate::run_mode::RunMode::parse_stored(
            &state
                .db
                .get_session(&run.session_id)
                .ok()
                .flatten()
                .map(|s| s.cwd)
                .unwrap_or_default(),
            run.mode.as_deref(),
        ),
        tool_limit,
        model_override.as_deref(),
    )
    .await;
    let out = finalize_run(
        &state,
        &run_id,
        &sink,
        text,
        &run.session_id,
        allow_subagents,
    )
    .await;
    out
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
pub fn promote_queued_now(state: &SharedState, session_id: &str) {
    promote_queued_run(state, session_id, true)
}

fn promote_queued_run(state: &SharedState, session_id: &str, allow_subagents: bool) {
    // 已有活跃 run（例如用户手动提交抢先）→ 留给那次运行结束后再出队
    if state.runs.active_run_for_session(session_id).is_some() {
        return;
    }
    let next = match state.db.dequeue_run(session_id) {
        Ok(Some(q)) => q,
        Ok(None) => return,
        Err(e) => {
            tracing::error!(session = %session_id, "读取任务队列失败: {e:#}");
            return;
        }
    };
    let new_run = match state.runs.create_with_mode(
        session_id,
        &next.content,
        // 模式必须随队列一起落地：少了它，只读模式排队的任务出队时会静默变成全能力
        next.mode.as_deref(),
        next.images.as_deref(),
    ) {
        Ok(r) => r,
        Err(e) => {
            // 放回队列，避免「用户提交的任务凭空消失」（见函数文档）
            match state.db.enqueue_run(
                session_id,
                &next.content,
                next.images.as_deref(),
                next.mode.as_deref(),
            ) {
                Ok(_) => tracing::warn!(
                    session = %session_id,
                    "队列任务提交失败，已放回队列待重试: {e}"
                ),
                Err(e2) => tracing::error!(
                    session = %session_id,
                    "队列任务提交失败且放回失败，该条已丢失: create={e}; requeue={e2}"
                ),
            }
            return;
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
    spawn_run(st, rid, allow_subagents);
}

/// 任务终态收尾：广播终态事件（done/cancelled）→ DB 终态落库 → **长期目标推进** →
/// **推进会话队列** → 释放活跃 entry。
///
/// `allow_subagents` 透传给队列推进（下一条任务沿用本会话的派生子代理权限）；
/// `session_id` 用于推进队列（队列是**按会话**的）。
async fn finalize_run(
    state: &SharedState,
    run_id: &str,
    sink: &RunSink,
    text: Option<String>,
    session_id: &str,
    allow_subagents: bool,
) -> Option<String> {
    let (status, error): (&str, Option<String>) = match &text {
        Some(t) => {
            sink.emit(&ChatEvent::Done { text: t.clone() });
            ("done", None)
        }
        None => {
            if sink.cancelled() {
                sink.emit(&ChatEvent::Cancelled);
                ("cancelled", None)
            } else {
                // 落库失败原因：事件流里有 Error，但 run 记录此前只写 status=error、
                // error=NULL，重启/会话列表都看不出「为何失败」。取最近一条 Error 事件文案落库。
                ("error", sink.last_error())
            }
        }
    };
    state.db.finish_run_or_log(run_id, status, error.as_deref());
    tracing::info!(run = %run_id, status, "任务结束");
    // **释放本 run 的活跃 entry 必须先于队列推进**：`promote_queued_run` 的第一道守卫是
    // 「本会话已有活跃 run 则让位」（`active_run_for_session` 读的是**内存 entry**），
    // 若 entry 未释放就推进，新任务会被这道守卫静默跳过——队列永远不动、标记一直亮着。
    state.runs.finish(run_id);
    // 长期目标推进：goal 活跃期间它**拥有**会话的活跃位（续跑 run 先建），因此必须
    // 先于队列推进调用——顺序反了会让队列任务抢占活跃位，goal 的下一轮永远建不出来。
    // 同步调用（与 promote_queued_run 同理：互相调用链上有类型循环风险，且只有 DB 读写）。
    crate::goal::supervise(
        state,
        session_id,
        run_id,
        status,
        text.as_deref(),
        error.as_deref(),
    );
    // 任务终态后：若该会话队列还有待执行任务，自动提交下一个（FIFO）。
    // goal 续跑已建 run 时这里的第一道守卫会让位（排队任务顺延到目标结束后执行）。
    promote_queued_run(state, session_id, allow_subagents);
    text
}

/// 供 mock 回复列出的可用工具名单：与真实下发**同源**地汇总全部工具
/// （内置 + MCP + 插件 + 条件性内置），再按项目级开关过滤，去重排序。
///
/// 为何必须同源：mock 回复是用户核对「工具装配是否正常」的第一处可见反馈。若它与真实下发
/// 各写一份装配逻辑（历史形态），改一处忘另一处就会让「列出的工具」与「实际可调用
/// 的工具」不一致。
///
/// 注释：`allow_subagents` 与子代理 runner 状态参与条件性工具（use_skill /
/// spawn_subagent / mcp_reconnect）的取舍，与真实下发保持同一判据。
/// 一个 run 内的「能力边界快照」：只含**能被用户改动**的那两项。
///
/// 为什么要这个东西：运行模式（`.coder/modes/*.md` 的 `tools` 白名单 / `read_only` / `external`）
/// 与工作区目录的存在性都是
/// **外部可变状态**——用户随时能在设置页里改、或在文件管理器里把目录删掉。
/// 而「改完立即生效」要求 agent 每轮都重新确认边界，每轮重建下发集合的代价
/// （克隆全部 MCP/插件定义 + 序列化缓存键）却不能每轮付一次。
///
/// 判定用（mtime, 大小）+ 一次目录存在性检查：两者都是 `metadata`，**不读盘不解析**，
/// 稳态下每轮的开销可忽略；只有真变了才重建。
///
/// 用指纹而不是「解析后比较策略值」：指纹变化时**多重建一次**只是多一次克隆，
/// 而漏掉变化会让「改开关不生效」（本类正确性优先于那点开销）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CapabilitySnapshot {
    /// 工作区目录是否存在（不存在 ⇒ 强制只读，见 [`crate::run_mode::RunMode::effective`]）。
    workspace_exists: bool,
    /// `.coder/modes/` 下**每个模式容器内定义文件的指纹**（存在性 + mtime + 大小）。
    ///
    /// 为什么不是「目录的指纹」：目录的 `mtime` 只在**增删条目**时变，**改写现有文件内容
    /// 不动它**——而设置页保存走的正是「改写 `<模式名>/mode.md`」。用目录指纹会让「改完模式
    /// 定义下一轮立即生效」这个保证在实际使用中失效（只有新建/删除模式才生效），而症状是
    /// 「我改了但工具没变」，不报错。因此指纹必须覆盖每个文件本身。
    ///
    /// 为什么指纹的是**容器内文件**而不是容器目录：容器目录同样是目录，同样的 mtime 陷阱
    /// 存在（改写 `mode.md` 不动容器目录的 mtime）。名字带容器名前缀，使两个容器里的同名
    /// 文件不会撞成同一条记录（那会让「A 改名成 B 用的同一文件」被误判为无变化）。
    ///
    /// 存在性也要入指纹：`.coder/modes` 从无到有（第一次建自定义模式）时必须在同一轮内被发现。
    ///
    /// 定长：`Vec` 形状只取决于该目录下的容器个数与名字，与文件内容无关（内容变化体现在
    /// mtime/大小上），因此不会把模式正文带进每个工具轮的比较里。
    modes: Vec<(String, crate::hot_reload::FileFingerprint)>,
}

impl CapabilitySnapshot {
    fn of(cwd: &str) -> Self {
        Self {
            workspace_exists: crate::workspaces::dir_exists(cwd),
            modes: modes_snapshot(cwd),
        }
    }
}

/// 列出 `.coder/modes/` 下每个模式**容器内定义文件**的（名字, 指纹），按名字排序
/// （顺序稳定才能做相等比较）。
///
/// 逐项独立：读目录失败（目录不存在）返回空表——那是正常状态（本工作区没有自定义模式）。
/// 容器内没有 `mode.md`（用户手工建的半成品目录）时跳过：它不会被解析成模式，
/// 也就不该参与边界变化的判定。
fn modes_snapshot(cwd: &str) -> Vec<(String, crate::hot_reload::FileFingerprint)> {
    let dir = std::path::Path::new(cwd).join(crate::modes::MODES_DIR);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, crate::hot_reload::FileFingerprint)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|container| {
            let name = container.file_name()?.to_string_lossy().to_string();
            let mode_file = container.join(crate::modes::MODE_FILE);
            // 只收录容器内的定义文件；无 mode.md 的目录不是模式。
            mode_file
                .is_file()
                .then(|| (name, crate::hot_reload::fingerprint_of(&mode_file)))
        })
        .collect();
    out.sort();
    out
}

/// 迁移本会话工作区的模式布局（旧扁平 → 容器）。幂等；两层都由 `modes::migrate_all` 处理。
///
/// 为什么每个 run 都要调一次而不是只在启动时调：启动那一刻只知道**进程的工作目录**，
/// 而会话按目录划分——另一个目录的会话不会被启动迁移覆盖。放在 run 开头（且在任何
/// `modes::collect` 之前）是唯一能保证「本轮读到的就是新布局」的时机。
fn migrate_workspace_modes(cwd: &str) {
    if cwd.trim().is_empty() {
        return; // 无工作区：该项目层不存在，也没有可迁的东西
    }
    crate::modes::migrate_all(std::path::Path::new(cwd));
}

/// 重新解析本轮真正生效的运行模式（含「工作区目录不存在 ⇒ 只读」）。
///
/// **下发侧与执行侧必须用同一份返回值**（而不是各自调一次）：否则同一轮内可能出现
/// 「下发集合按新模式、执行拒绝按旧模式」（或反之）的分裂。
/// 调用点只有两处：run 开头一次，以及每个工具轮检测到边界变化时一次。
fn capability_now(cwd: &str, stored_mode: crate::run_mode::RunMode) -> crate::run_mode::RunMode {
    stored_mode.effective(cwd)
}

/// 组装本次请求真正下发的 tools schema（已过运行模式与子代理类型白名单两道闸门）。
///
/// 与 [`build_tool_defs`] 拆开只为去掉调用点重复的缓存调用样板：装配与缓存键的
/// 入参（defs / skills / allow_subagents / runner 可用性 / goal 活跃 / tool_limit）必须处处一致。
///
/// `tool_limit` 参与**缓存键**（经 `defs` 传递：它把被剔除的项从 `defs` 里去掉，
/// 因此不同白名单天然产生不同的键）。这一点必须成立——否则一个子代理类型裁剪过的 schema
/// 会被另一个类型的请求复用（`ToolSchemaCache` 以 defs 为键）。
async fn build_round_tools(
    state: &AppState,
    cwd: &str,
    allow_subagents: bool,
    mode: &crate::run_mode::RunMode,
    goal_active: bool,
    tool_limit: Option<&[String]>,
) -> std::sync::Arc<Vec<crate::llm::ToolSchema>> {
    let (defs, skill_names) =
        build_tool_defs(state, cwd, allow_subagents, mode, goal_active, tool_limit).await;
    state.tool_schema_cache.get_or_build(
        defs,
        &skill_names,
        allow_subagents,
        crate::subagent::has_runner(),
    )
}

/// 本轮是否接入**外部扩展**（MCP 工具 / 插件工具与指令 / 技能清单与 `use_skill`）。
///
/// 判据是任务的运行模式（`RunMode::external_at`）：极简模式据此做到「不加载 MCP、插件、技能」。
/// 与 [`build_tool_defs`] 共用同一判据，因此**下发、上下文段注入、连接尝试**三者永远同值——
/// 只改其中一处会得到「提示词里没有 MCP、请求的 tools 里却有」这类自相矛盾的组合。
///
/// **这是比 `skills` 更早的一道闸**：`false` 时技能连目录都不扫（[`crate::skills::resolve_scope`]
/// 直接返回空作用域），`skills` 的三态在它之上才起作用。
pub(crate) fn external_enabled(cwd: &str, mode: &crate::run_mode::RunMode) -> bool {
    mode.external_at(cwd)
}

/// 装配本轮的完整工具定义（内置 + MCP + 插件 + 条件性内置），并返回技能名清单。
///
/// 为什么必须只有一处：工具集合有**两个消费者**——真实下发给模型（`run_exec`）与
/// 只列举名字给人看（`collect_available_tool_names`，mock 回复 / 工具弹窗）。
/// 两者若各自拼装，任一处漏加/多加一类，就会出现「能调用的工具在列表里找不到」
/// 或反之的静默不一致。
///
/// `mode` 决定最终集合：只读模式下写类工具被整体剔除，模式的 `tools` 白名单剔除名单外的一切
/// （见 [`tool_catalog::apply_pipeline`]），与系统提示词里「本次任务是…模式」那段同一判据。
///
/// 工具限制的**两条轴**：① 任务级 = 运行模式（项目级工具开关 `.coder/tools.json` 已于
/// 2026-10-08 整份删除）；② `tool_limit` = **子代理类型自己的 `tools`**（仅子代理非空，
/// 主任务恒为 `None`）。两层都是白名单求交，共用 `apply_pipeline` 的同一判定链。
///
/// `tool_limit` 是**叠加在其上的第二层**（子代理类型自己的 `tools`）：非 `None` 时取两者交集。
/// 它只对子代理非空——主任务的 `tool_limit` 恒为 `None`。两层都是「先追加再过滤」的同一实现
/// （`apply_pipeline`），因此不会出现「一层说能、一层说不能」的分裂判据。
///
/// `goal_active` = 本 run 是某个活跃目标的当前轮：追加 `finish_goal`
/// （普通对话不下发，见 [`tool_catalog::append_conditional_defs`]）。
///
/// `cwd` 必须传入：工作区自定义模式（`.coder/modes/*.md`）的 roster 只能靠 cwd 解析。
pub(crate) async fn build_tool_defs(
    state: &AppState,
    cwd: &str,
    allow_subagents: bool,
    mode: &crate::run_mode::RunMode,
    goal_active: bool,
    tool_limit: Option<&[String]>,
) -> (Vec<common::ToolDef>, Vec<String>) {
    let (mut defs, skill_names) =
        assemble_tool_defs(state, cwd, allow_subagents, mode, goal_active).await;
    crate::tool_catalog::apply_pipeline(&mut defs, cwd, mode, tool_limit);
    (defs, skill_names)
}

/// **装配**本轮的工具定义全集（内置 + MCP + 插件 + 条件性内置），**未过任何闸门**。
///
/// 与 [`build_tool_defs`] 的关系：后者 = 本函数 + [`tool_catalog::apply_pipeline`]。
/// 拆出来只有一个理由——「生效预览」端点（`routes::modes_admin::mode_effective`）要拿到
/// **过滤前**的候选集合，再用**同一个** `Pipeline` 逐名归因出「放行 / 被模式拦 / 被子代理类型拦」。
/// 预览若自己拼一份候选集，它与真实下发集合的差异（少列一类来源、漏掉条件性内置）会在
/// 用户看不见的地方累积，而症状恰好是「预览说能用、实际不行」这种最难归因的一类。
///
/// 调用方**必须**在拿到结果后自行过滤：本函数不做任何裁剪，直接把全集交给模型等于取消所有门禁。
pub(crate) async fn assemble_tool_defs(
    state: &AppState,
    cwd: &str,
    allow_subagents: bool,
    mode: &crate::run_mode::RunMode,
    goal_active: bool,
) -> (Vec<common::ToolDef>, Vec<String>) {
    // 技能作用域：由模式的 `skills` frontmatter 决定（全局目录 + 模式专属目录，或只留几个名字）。
    // 判据唯一实现在 `skills::resolve_scope`——它同时管住「极简不加载外部」「skills: none」
    // 「skills: [a,b]」三种收窄，且必须与本函数下发给模型的清单、`execute_use_skill` 的执行
    // 集合三者同源。三处各判一次必然漂移，症状是「清单里列着但调用被拒」。
    let scope = crate::skills::resolve_scope(&state.db, cwd, mode);
    let skill_names: Vec<String> = crate::skills::list_in_dirs(&scope)
        .into_iter()
        .map(|s| s.name)
        .collect();
    let external = external_enabled(cwd, mode);
    let mut defs = state.tools.registered_defs();
    if external {
        defs.extend(state.mcp.tool_defs().await);
        defs.extend(state.plugins.tool_defs().await);
    }
    // 条件性内置工具（use_skill / spawn_subagent / mcp_reconnect / update_plan / finish_task /
    // finish_goal）也并入 defs，使它们与其余工具同处一条流水线，经同一处装配后下发。
    // `use_skill` 的追加判据是「技能清单非空」——`skills: none` 或外部扩展关闭时清单已为空，
    // 自动不追加（模型看不到 `use_skill`，也就不会去试一个注定失败的调用）。
    crate::tool_catalog::append_conditional_defs(
        &mut defs,
        &skill_names,
        allow_subagents,
        crate::subagent::has_runner(),
        goal_active,
    );
    // **不做任何裁剪**：`apply_pipeline` 由调用方（[`build_tool_defs`]）执行——预览端点要用
    // 过滤前的全集做归因，见本函数文档。
    (defs, skill_names)
}

/// 本轮**可用**的工具名清单（去重排序，确定性输出）。
///
/// 与[`build_tool_defs`]同源，只取名字。`tool_limit` 必须一起传：
/// mock 回复 / 工具弹窗列出的清单若忽略子代理白名单，会出现「模型被告知有这个工具、
/// 实际调用被拦」这种自相矛盾（那正是本函数与 `build_tool_defs` 必须同源的理由）。
async fn collect_available_tool_names(
    state: &AppState,
    cwd: &str,
    allow_subagents: bool,
    mode: &crate::run_mode::RunMode,
    goal_active: bool,
    tool_limit: Option<&[String]>,
) -> Vec<String> {
    let (defs, _skills) =
        build_tool_defs(state, cwd, allow_subagents, mode, goal_active, tool_limit).await;
    let mut names: Vec<String> = defs.into_iter().map(|d| d.name).collect();
    // 外部工具可能同时出现在两条来源里，去重后排序，给出确定性的清单
    names.sort();
    names.dedup();
    names
}

/// 从 DB 历史重建完整上下文序列 `(messages, msg_ids)`。
///
/// 四步不可调换顺序：
/// 1. **重放**历史行（摘要检查点在前，其余正文在后）；
/// 2. **归位**夹在工具块中间的非 tool 消息（见 [`hoist_tool_block_interlopers`]）——
///    必须早于第 3 步，否则子代理结果的插入点会落在夹层之前、heal 又会误删真实结果；
/// 3. **恢复**已落库的子代理结果——子任务已完成、但父进程尚未来得及写 tool result 时，
///    不能把它们当成普通孤儿而再次派发；
/// 4. **自愈**真孤儿（有 tool_calls 无结果）——上游会校验并返回 400
///    「tool calls and tool results do not match」，必须就地补占位。
///
/// 返回的 `msg_ids` 与 `messages` 严格等长，供压缩落库时把位置翻译成真实 DB 行 id。
///
/// 第三个返回值是**本次新注入**的上下文段消息 id（已注入过 / 无上下文段 / 落库失败均为 None）。
/// 调用方靠它发 `ContextInjected` 事件：那一行是此刻才进 DB 的，不告诉前端，
/// 「工作区上下文」卡就只能等用户刷新（F5）才出现（实测）。
fn rebuild_messages_from_history(
    state: &AppState,
    session_id: &str,
    run_id: &str,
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
    }];
    // 与 `messages` 严格等长：每条消息对应的 messages.id（system 与临时/占位消息为 None）。
    // 压缩落库时靠它把「被替换的后缀区间（位置）」翻译成真实的 DB 行 id 来打 superseded 标记。
    let mut msg_ids: Vec<Option<i64>> = vec![None];

    // 上下文段（可用技能 / 项目规则 / 子代理协作）：作为**首轮 user 消息**注入并落库，
    // 之后进入历史自然复用，不再重复。空则不发。
    //
    // 判据：历史中已存在 `kind='context'` 的消息（或库里有）→ 已注入过，跳过。
    let already_injected = history
        .iter()
        .any(|m| m.kind.as_deref() == Some(CONTEXT_KIND))
        || state.db.has_context_message(session_id).unwrap_or(false);
    let mut injected_id = None;
    if !context_text.is_empty() && !already_injected {
        injected_id =
            inject_context_segment(state, session_id, context_text, &mut messages, &mut msg_ids);
    }
    // 工作区根目录清单：**一次性注入为一次 `list_dir` 工具调用 + 结果**（不是文字段）。
    // 判据与上下文段同源（`kind` 结构化标记，不做正文嗅探）。
    let ws_files_injected = history
        .iter()
        .any(|m| m.kind.as_deref() == Some(WORKSPACE_FILES_KIND))
        || state
            .db
            .has_kind_message(session_id, WORKSPACE_FILES_KIND)
            .unwrap_or(false);
    if !ws_files_injected {
        inject_workspace_files(state, session_id, cwd, &mut messages, &mut msg_ids);
    }
    replay_history(history, &mut messages, &mut msg_ids);
    hoist_tool_block_interlopers(&mut messages, &mut msg_ids);
    recover_subagent_results(state, session_id, run_id, &mut messages, &mut msg_ids);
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

/// 上下文段（技能/规则/子代理协作）作为首轮 user 消息注入并落库。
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
    });
    msg_ids.push(assistant_id);
    messages.push(ChatMessage {
        role: "tool".into(),
        content: Some(result),
        tool_calls: None,
        tool_call_id: Some(WORKSPACE_FILES_CALL_ID.into()),
        images: Vec::new(),
    });
    msg_ids.push(tool_id);
}

// 参数是「一轮执行所需的全部上下文」；抽成结构体只会把同一批借用再包一层，调用点更冗长。
#[allow(clippy::too_many_arguments)]
async fn run_exec(
    state: &SharedState,
    session_id: &str,
    user_content: &str,
    sink: &RunSink,
    allow_subagents: bool,
    mode: crate::run_mode::RunMode,
    // 见 `execute_tool_round` 的同名参数：子代理类型自己的工具白名单（`None` = 不限制）。
    // 它由 `run_dispatch` 从 runner 透传过来，与模式层求交。
    tool_limit: Option<Vec<String>>,
    model_override: Option<&str>,
) -> Option<String> {
    let session = match state.db.get_session(session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let _ = sink.emit(&ChatEvent::error(format!("会话不存在: {session_id}")));
            return None;
        }
        Err(e) => {
            let _ = sink.emit(&ChatEvent::error(format!("读取会话失败: {e}")));
            return None;
        }
    };
    let cwd = session.cwd.clone();
    // 工作区目录不存在 ⇒ 本轮只读（判据唯一实现见 `RunMode::effective`）。
    // 创建时（`RunManager::create_with_mode`）已判过一次，这里再判一次覆盖两类漏网：
    // ① 任务**创建后被删**（排队中的任务、跑了一半的工作区）；② 本次改动之前落库、
    // 又要被 `recover_runs` 续跑的旧 run。只判一处时，这些任务的相对路径基准已经失效，
    // 却仍握着写类工具——`write_file` 的 `create_dir_all(parent)` 会把目录骨架静默重建出来。
    let stored_mode = mode;
    // 模式磁盘布局迁移：本会话的工作区可能不是进程启动时的那个（会话按目录划分），
    // 因此在这里再跑一次**项目级**迁移——幂等，已迁过的层不做任何事。
    // 必须在下面任何 `modes::collect`（`CapabilitySnapshot` / `capability_now`）之前：
    // 否则本轮的边界判定会读到尚未迁移的旧布局（模式看起来「不存在」而回落内置表）。
    migrate_workspace_modes(&cwd);
    // 能力边界（真正生效的运行模式 + 工作区目录存在性）：**每个工具轮重新确认**，改完立即生效。
    //
    // 曾经的实现是「run 开始时解析一次、整轮冻结」，理由写在 `build_tool_defs` 的文档里：
    // 避免「工具还在下发、下一句就被拒」的分裂。**那个取舍是错的**：模式白名单是行为护栏，
    // 用户看到 AI 在跑 `run_command` 时，在设置页把它从模式白名单里去掉（或切到只读模式），期望的是立刻止血；整轮冻结会让这个动作
    // 在本任务内完全无效（AI 继续跑命令直到任务结束）——护栏最糟的失效方式就是
    // 「用户以为已经关掉了」。而所谓分裂的代价极小：执行侧会给出拒绝理由与当前可用清单，
    // 模型据此换方案即可（见 `execute_tool_round`）。
    //
    // 变更检测用 [`CapabilitySnapshot`]（两次 `metadata`，不读盘）：稳态下每轮几乎零成本，
    // 只有真变了才重建下发集合。
    let mut caps = CapabilitySnapshot::of(&cwd);
    let mut mode = capability_now(&cwd, stored_mode.clone());
    if mode != stored_mode {
        tracing::warn!(
            session = %session_id,
            cwd = %cwd,
            "工作区目录不存在，本轮强制只读（写类工具既不下发也不执行）"
        );
    }

    // **中断缺口落盘（入口处，先于任何 early-return）**：工具循环里 assistant(tool_calls)
    // 先入库、tool 结果后入库，进程在两者之间被杀（本项目自迭代构建时看门狗重启正是这种
    // 情形）会在 DB 留下「有调用无结果」缺口。
    //
    // 必须放在 `run_exec` 入口而非 `load_history` 之前——mock 分支（未配置 LLM）会在
    // 历史重建前就 `return`，放在后面则该路径永远不落盘。
    if let Err(e) = state
        .db
        .backfill_dangling_tool_results(session_id, "上次任务中断（进程重启/看门狗重启）")
    {
        // 补写失败不阻断本轮：内存自愈（heal_orphan_tool_calls）仍能修复本次序列，
        // 只是缺口不会落盘成持久事实。告警便于排查 DB 故障。
        tracing::warn!(session = %session_id, "中断缺口落盘失败（本轮仍由内存自愈兜底）: {e:#}");
    }

    // MCP / 插件：任务开始时确保 lazy / 此前失败的 server 已连接（本轮才能注入其工具）。
    //
    // **模式说不加载外部扩展时连这一步都跳过**：去连一个注定不会下发给模型的 MCP server
    // 不只是白花时间——它会拉起外部进程、写入连接状态，而用户在极简模式里的预期是
    // 「这个任务不碰外部服务」。连接失败还会在日志与 MCP 状态里留下与本轮无关的告警。
    if external_enabled(&cwd, &mode) {
        state.mcp.ensure_all_connected().await;
        state.plugins.ensure_all_connected().await;
    } else {
        tracing::debug!(
            session = %session_id,
            "本模式的 external=false：不接入 MCP / 插件，跳过连接尝试"
        );
    }

    // 未配置 LLM → mock 回复，保证开箱可跑
    let llm_cfg = load_llm_config(state, session_id, model_override).await;
    let Some(mut cfg) = llm_cfg else {
        // 工具清单与真实下发**同源**（同一函数）：mock 回复是用户核对「工具装配是否正常」的第一处
        // 可见反馈，若这里列出被禁工具、或漏掉条件性工具，用户会以为开关没生效/工具缺失
        // （而真实请求里两者并不一致）。
        let goal_active = crate::goal::active_for_session(&state.db, session_id).is_some();
        let tools = collect_available_tool_names(
            state,
            &cwd,
            allow_subagents,
            &mode,
            goal_active,
            tool_limit.as_deref(),
        )
        .await;
        let reply = format!(
            "[mock 模式] 未配置 LLM。会话工作目录: {cwd}\n已注册工具: {}",
            if tools.is_empty() {
                "(无)".into()
            } else {
                tools.join(", ")
            },
        );
        let _ = state
            .db
            .insert_message(session_id, NewMessage::assistant(&reply));
        return Some(reply);
    };
    // 会话粘性：把会话 id 随每次 LLM 请求发给上游（`X-Session-Id`），让中转把本会话
    // 固定路由到同一渠道——否则渠道漂移会让上游前缀缓存整段落空。会话 id 在 run 期间
    // 恒定，写入一次即可覆盖本轮全部子调用（主轮 / 强制压缩摘要 / 降级重试）。
    cfg.session_id = session_id.to_string();

    // 本 run 是否为某个活跃目标的当前轮：goal 状态只在 run 之间变化（supervise 在
    // finalize 推进），run 生命周期内读一次即为恒定值；据此决定是否下发 finish_goal。
    let goal_active = crate::goal::active_for_session(&state.db, session_id).is_some();
    if goal_active {
        tracing::info!(
            run = %sink.run_id(),
            "长期目标轮：工具集追加 finish_goal，提问超时改用 goal 短时限"
        );
    }
    let mut schemas = build_round_tools(
        state,
        &cwd,
        allow_subagents,
        &mode,
        goal_active,
        tool_limit.as_deref(),
    )
    .await;

    // 组装会话历史：[system, 历史压缩检查点(role=summary), 其余未被取代的消息]
    //
    // **替换语义**：`load_history` 只返回 `superseded_by IS NULL` 的行，所以被压缩过的历史
    // 天然不会回到上下文——重启重建得到的正是 [摘要 + 保留尾部]，不会「全量旧消息 + 摘要」双重膨胀。
    let history = match state.db.load_history(session_id) {
        Ok(msgs) => msgs,
        Err(e) => {
            let _ = sink.emit(&ChatEvent::error(format!("读取历史失败: {e}")));
            return None;
        }
    };
    let (system_text, context_text) =
        build_system_prompt(&cwd, state, allow_subagents, &mode).await;
    let (mut messages, mut msg_ids, injected_ctx_id) = rebuild_messages_from_history(
        state,
        session_id,
        sink.run_id(),
        &history,
        &cwd,
        system_text,
        &context_text,
    );
    // 上下文段刚被注入并落库 → 通知前端重拉消息列表，让「工作区上下文」卡立刻出现。
    //
    // 只在**真的落库成功**时发：DB 写失败时那一行只存在于内存，前端重拉什么也拿不到，
    // 报一条「已注入」再去拉一个空，等于用一次无益请求换一个假信号。
    if let Some(message_id) = injected_ctx_id {
        let _ = sink.emit(&ChatEvent::ContextInjected {
            session_id: session_id.to_string(),
            message_id: Some(message_id),
        });
    }
    // 最后一条 user 是刚入库的原文；发给 LLM 时替换为带 @文件/@技能 上下文的增强版
    if let Some(m) = messages.iter_mut().rev().find(|m| m.role == "user") {
        if m.content.as_deref() == Some(user_content) {
            let scope = crate::skills::resolve_scope(&state.db, &cwd, &mode);
            m.content = Some(augment_user_content(&scope, &cwd, user_content));
        }
    }

    let compaction_cfg = CompactionConfig::default();
    // 自动压缩被关闭时，保留旧行为：按上下文窗口硬裁剪一次（context_window=0 表示不限制）。
    // 裁剪同样按替换语义落库，否则重启后「全量历史 + 裁剪结果」双重膨胀。
    if cfg.context_window > 0 && !compaction_cfg.enabled {
        let (trimmed, dropped) = context::trim_hard_report(&messages, cfg.context_window);
        if dropped > 0 {
            apply_hard_trim(
                state,
                session_id,
                trimmed,
                dropped,
                sink,
                &mut messages,
                &mut msg_ids,
            );
        } else {
            messages = trimmed;
        }
    }

    // 溢出/中断自恢复配额：两档各自一次（见 `RecoveryBudget`）
    let mut recovery = compaction::RecoveryBudget::default();
    // 输出未完成时的「续写」预算（截断与流中断共用，整轮对话内最多 `MAX_CONTINUES` 次）
    let mut continues_used: u32 = 0;
    // 续写前已交付的半截正文。交付与落库的是「半截 + 续写」拼起来的**完整内容**：
    // 旧实现只交付续写那一段，前半段只存在于事件流里（终态一回收就彻底消失），
    // 用户看到的就是「回答从中途开始」——与「输出一半就没有了」是同一类缺陷。
    let mut carry = String::new();
    // 空轮（无工具调用且无正文）追问标记：整轮对话内仅允许一次，防止与模型互相空转
    let mut empty_round_retried = false;
    // 模型只吐正文、未调用 finish_task 就停下来：追问一次，要求它继续干活或显式结束。
    // 整轮限一次，防止模型反复拒绝 finish 时与宿主互相空转。
    let mut finish_nudge_retried = false;

    loop {
        // 每轮 LLM 调用前的自动压缩检查
        if context::needs_compaction(&messages, cfg.context_window, &compaction_cfg) {
            // 自动摘要也是 LLM 请求，停止按钮必须能打断它，不能等摘要完成后才检查取消。
            let compact_result = tokio::select! {
                result = compact_with_llm(state, &cfg, &messages, &schemas) => result,
                _ = sink.cancelled_changed() => {
                    tracing::info!(run = %sink.run_id(), "任务在上下文压缩期间被取消");
                    return None;
                }
            };
            match compact_result {
                Ok(res) if res.dropped_count > 0 => {
                    apply_compaction(state, session_id, &res, sink, &mut messages, &mut msg_ids);
                }
                Ok(_) => degrade_trim(state, session_id, &cfg, sink, &mut messages, &mut msg_ids),
                Err(e) => {
                    tracing::warn!("自动压缩失败，降级为硬裁剪: {e:#}");
                    degrade_trim(state, session_id, &cfg, sink, &mut messages, &mut msg_ids);
                }
            }
        }

        // 协作式取消：每轮 LLM 调用前检查（当前工具执行完成后、下轮边界优雅停止）
        if sink.cancelled() {
            tracing::info!(run = %sink.run_id(), "任务被取消，停止执行");
            return None;
        }
        // 运行中补入的用户消息：在**轮边界**注入（上一轮 assistant 已完成、工具结果已全部
        // 入库并 push 进 messages/msg_ids，此刻追加 user 消息不会破坏配对与位置对齐）。
        // 绝不插在工具轮中间——那会插进 assistant(tool_calls) 与 tool 结果之间，破坏配对。
        if !inject_pending_inputs(
            state,
            session_id,
            &cwd,
            &mode,
            sink,
            &mut messages,
            &mut msg_ids,
        ) {
            return None; // DB 故障：以 error 收尾
        }
        // 能力边界**每个工具轮重新确认**：改了模式（设置页「模式」分区保存也算）、工作区被删，
        // 从这一轮起立即生效——下发集合与执行拒绝同时收紧。
        // 位置在注入之后、组装请求之前：此刻重建的 `schemas` 才是本次请求真正下发的那一份。
        let now = CapabilitySnapshot::of(&cwd);
        if now != caps {
            caps = now;
            mode = capability_now(&cwd, stored_mode.clone());
            schemas = build_round_tools(
                state,
                &cwd,
                allow_subagents,
                &mode,
                goal_active,
                tool_limit.as_deref(),
            )
            .await;
            tracing::info!(
                run = %sink.run_id(),
                cwd = %cwd,
                read_only = mode.readonly_at(&cwd),
                tools = schemas.len(),
                "能力边界已变化（模式定义 / 工作区状态），本轮起即时生效"
            );
        }
        let (message, finish_reason, usage) = match stream_round(
            state,
            &cfg,
            session_id,
            &mut messages,
            &mut msg_ids,
            &schemas,
            sink,
            &mut recovery,
        )
        .await
        {
            Some(m) => m,
            None => return None, // DB 故障或错误已上报
        };
        let truncated = finish_reason.as_deref() == Some("length");
        // 上游没给出结束信号就断流（`llm::spawn_stream_reader` 投递 Incomplete）。
        // 与截断同类处置（都不能当成模型说完了），但提示文案不同：
        // 截断是本地 max_tokens 小了，断流是链路被掐断，模型该做的事不一样。
        let broken = finish_reason.as_deref() == Some(INCOMPLETE_REASON);
        // 正常结束但只有思考、没有正文（推理模型把预算花在思考上，或上游在思考阶段收尾）。
        // 旧实现把它当「空轮」，追问文案是「你没有输出任何内容」——与模型看到的事实不符
        // （它明明写了很长的思考），于是往往再想一遍还是不写正文。
        let reasoning_only = finish_reason.as_deref() == Some(REASONING_ONLY_REASON);
        // 本轮「模型还没说完」：三者共用「把已收到的内容留下 + 追问续写」的处置。
        let unfinished = truncated || broken || reasoning_only;
        // 对应的续写提示（按原因分开：同一句话不能在两种故障下都成立）
        let continue_hint = if broken {
            STREAM_BREAK_HINT
        } else if reasoning_only {
            REASONING_ONLY_HINT
        } else {
            TRUNCATION_HINT
        };

        if let Some(calls) = &message.tool_calls {
            if !calls.is_empty() {
                // 截断/中断的工具调用参数不可信（JSON 可能被切断）：不执行，提示模型精简后重发（整轮限次）
                if truncated || broken {
                    if continues_used >= MAX_CONTINUES {
                        let msg = "模型输出因 max_tokens 上限或上游中断而未完成，工具调用不完整，已停止。请调大模型 max_tokens 配置、或检查上游服务后重试";
                        let _ = sink.emit(&ChatEvent::error(msg));
                        return None;
                    }
                    continues_used += 1;
                    // 本轮已吐出的正文同样属于「已交付内容」，进 carry（不能只丢工具调用而忘正文）
                    carry.push_str(message.content.as_deref().unwrap_or(""));
                    tracing::warn!(
                        run = %sink.run_id(),
                        broken,
                        used = continues_used,
                        "工具调用未完成（截断/上游中断），丢弃不完整调用并提示模型重发"
                    );
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(continue_hint.into()),
                        tool_calls: None,
                        tool_call_id: None,
                        images: Vec::new(),
                    });
                    msg_ids.push(None); // 临时提示消息不入库
                    continue;
                }
                // 序列化 assistant 的 tool_calls：失败绝不能静默写空串——
                // 空串落库后历史重建时 `from_str("")` 必失败，assistant 丢掉它声明的
                // tool_calls 而 tool 结果行还在，变成只能靠 heal_orphan_tool_calls 删除的孤儿。
                // 这里是内部数据序列化，失败即代表不变量被破坏，直接报错终止本轮。
                let calls_json = match serde_json::to_string(&calls) {
                    Ok(j) => j,
                    Err(e) => {
                        tracing::error!(run = %sink.run_id(), "tool_calls 序列化失败（不变量被破坏）: {e}");
                        let _ = sink.emit(&ChatEvent::error(format!(
                            "工具调用序列化失败，已中止本轮以避免写入损坏历史: {e}"
                        )));
                        return None;
                    }
                };
                let assistant_msg = state.db.insert_message(
                    session_id,
                    NewMessage::assistant_calls(message.content.as_deref(), &calls_json),
                );
                if let Err(e) = &assistant_msg {
                    // 入库失败：内存 messages 仍回填，但后续 tool 结果入库后 DB 里只有 tool 无 assistant
                    // （游离 tool），下次会话将由 heal_orphan_tool_calls 自愈删除；此处告警便于排查。
                    tracing::error!(
                        "assistant(tool_calls) 入库失败（DB 故障？），下次会话将自愈游离 tool: {e}"
                    );
                }
                persist_usage(state, usage.as_ref(), assistant_msg.as_ref().ok());
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: message.content.clone(),
                    tool_calls: message.tool_calls.clone(),
                    tool_call_id: None,
                    images: Vec::new(),
                });
                msg_ids.push(assistant_msg.as_ref().ok().map(|m| m.id));
                // 阶段一：解析参数并按顺序广播全部 ToolStart
                //
                // 关键（2026-09-12 重构）：**不再**往工具参数 args 里注入 cwd / _vision。
                // 这两项走带外执行上下文 `ToolContext`，只交给内置工具；外部 MCP 工具的 args
                // 原样透传（server 的 zod `.strict()` schema 会拒绝未知键，实测 `_vision` 报错）。
                // 旧实现「无条件注入 + mcp.rs 事后剥离」是两处对立补丁，现已从结构上消除。
                if !execute_tool_round(
                    state,
                    session_id,
                    &cwd,
                    sink,
                    allow_subagents,
                    calls,
                    cfg.vision,
                    &mode,
                    tool_limit.as_deref(),
                    &mut messages,
                    &mut msg_ids,
                )
                .await
                {
                    return None; // DB 故障：以 error 收尾
                }
                // finish_goal 优先于 finish_task：模型同轮两者都调时，「整个目标完成」
                // 是更强的信号（finish_task 只结束本轮，supervise 会再开下一轮——
                // 而 finish_claimed 已写入，下一轮的 supervise 会直接归档）。
                if let Some(report) = last_goal_report(&messages) {
                    let body = message.content.clone().unwrap_or_default();
                    let text = if report.trim().is_empty() {
                        body.clone()
                    } else {
                        report
                    };
                    persist_finish_summary(state, session_id, &text, &body);
                    return Some(text);
                }
                if let Some(summary) = last_finish_summary(&messages) {
                    // 显式且成功的 finish_task：非空 summary 优先，否则回落到本轮正文。
                    let body = message.content.clone().unwrap_or_default();
                    let text = if summary.trim().is_empty() {
                        body.clone()
                    } else {
                        summary
                    };
                    persist_finish_summary(state, session_id, &text, &body);
                    return Some(text);
                }
                continue; // 带着工具结果继续问 LLM
            }
        }

        // 空轮护栏：既没有工具调用、又没有**任何正文**，说明这一轮什么都没产生
        // （上游流异常收尾、`content=None`、或模型只发了一个空 delta）。
        //
        // 若直接把它当成"最终回答"，任务会以 status=done 静默结束，而界面上只留下
        // 一句开场白或干脆空白——用户看到的就是"任务莫名中断、什么都没做"。
        // 这是本宿主最隐蔽的一类逻辑错误：终态写入是成功的，一切日志都显示正常。
        //
        // 处理：先原地重问一次（把空轮如实记进上下文，让模型接着产出）；仍然空轮则
        // 明确以 error 收尾，让前端显示失败原因而不是伪装成完成。
        if message.content.as_deref().unwrap_or("").trim().is_empty() && !unfinished {
            if !empty_round_retried {
                empty_round_retried = true;
                tracing::warn!(
                    run = %sink.run_id(),
                    "本轮既无工具调用也无正文（空轮），追问模型续写（仅一次）"
                );
                messages.push(ChatMessage {
                    role: "user".into(),
                    content: Some(EMPTY_ROUND_HINT.into()),
                    tool_calls: None,
                    tool_call_id: None,
                    images: Vec::new(),
                });
                msg_ids.push(None); // 临时提示不入库
                continue;
            }
            let msg =
                "模型本轮既未调用工具、也未输出任何正文（疑似上游流异常收尾），任务无法继续。\
                       请重试；若反复出现，请检查模型配置或上游服务状态";
            let _ = sink.emit(&ChatEvent::error(msg));
            return None;
        }

        // 无工具调用：这不再是「最终回答」。模型必须显式调用 finish_task 才能结束。
        // 正文仍要落库（用户已经在流式阶段看到了），然后追问它继续干活或 finish。
        let text = message.content.unwrap_or_default();
        // 追问次数已用尽却仍「没说完整」：**以失败收尾**，不再落入下面的「按完成结束」。
        //
        // 为何不能继续往下走：下端默认把正文当交付物（`return Some(text)`），而此时
        // `text` 要么是半截、要么是空串——前者会把截断当成功，后者会给出一个
        // **空白且状态为 done** 的任务（用户什么也看不到，日志一切正常）。
        let mut exhausted = false;
        if unfinished {
            if continues_used < MAX_CONTINUES {
                continues_used += 1;
                // 半截正文先进 carry：交付与落库必须是拼起来的完整内容（见 carry 声明处）。
                // 只有思考内容时 `text` 为空——那就什么都不带，只把追问交给模型。
                if !text.is_empty() {
                    carry.push_str(&text);
                    messages.push(ChatMessage {
                        role: "assistant".into(),
                        content: Some(text.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                        images: Vec::new(),
                    });
                    msg_ids.push(None);
                }
                tracing::warn!(
                    run = %sink.run_id(),
                    truncated,
                    broken,
                    reasoning_only,
                    used = continues_used,
                    max = MAX_CONTINUES,
                    "本轮输出未完成，已提示模型接着写"
                );
                messages.push(ChatMessage {
                    role: "user".into(),
                    content: Some(continue_hint.into()),
                    tool_calls: None,
                    tool_call_id: None,
                    images: Vec::new(),
                });
                msg_ids.push(None);
                continue;
            }
            exhausted = true;
            let _ = sink.emit(&ChatEvent::error(if broken {
                "上游连续在未给出结束信号（finish_reason / [DONE]）前断开连接，已交付目前收到的内容；回复可能不完整。请重试，或检查上游服务状态"
            } else if reasoning_only {
                "模型只输出了思考内容、没有正文（已自动追问仍未改善）。请重试，或检查该模型/上游对本次请求的支持情况"
            } else {
                "模型输出因 max_tokens 上限被截断（finish_reason=length），回复可能不完整。请调大模型 max_tokens 配置"
            }));
        }
        // 与续写拼接后才交付与落库（carry 为空时逐字节等同旧行为）。
        //
        // 注：`messages` 里保留的是「半截正文单独一条 assistant + 续写提示」
        //（模型的上下文据此知道从哪里接着写），而 DB 行与返回给前端的是拼接结果——
        // 两者只有这一点差异，且刷新后（由 DB 重建）看到的正是拼接后的完整正文。
        let text = if carry.is_empty() {
            text
        } else {
            format!("{carry}{text}")
        };
        // 空内容不得落成一条 assistant 行：DB 里多一条空行不会让用户看到任何东西，
        // 却会让「已交付」与「什么都没说」在历史里变得一样（排查时无法区分）。
        let assistant_msg = if text.is_empty() {
            Ok(None)
        } else {
            state
                .db
                .insert_message(
                    session_id,
                    NewMessage {
                        role: "assistant",
                        content: Some(&text),
                        ..NewMessage::default()
                    },
                )
                .map(Some)
        };
        // 空内容时不落库（`Ok(None)`）——因此取 `Message` 引用要先展平两层 `Option`。
        persist_usage(
            state,
            usage.as_ref(),
            assistant_msg.as_ref().ok().and_then(|m| m.as_ref()),
        );
        messages.push(ChatMessage {
            role: "assistant".into(),
            content: Some(text.clone()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        });
        msg_ids.push(
            assistant_msg
                .as_ref()
                .ok()
                .and_then(|m| m.as_ref().map(|m| m.id)),
        );
        // 续写次数用尽仍未完成：不落入下端的「按完成结束」（那会把半截/空内容当交付物）。
        if exhausted {
            return None;
        }
        if !finish_nudge_retried {
            finish_nudge_retried = true;
            tracing::info!(
                run = %sink.run_id(),
                "本轮无工具调用（未调用 finish_task），追问模型继续或显式结束（仅一次）"
            );
            messages.push(ChatMessage {
                role: "user".into(),
                content: Some(FINISH_NUDGE_HINT.into()),
                tool_calls: None,
                tool_call_id: None,
                images: Vec::new(),
            });
            msg_ids.push(None);
            continue;
        }
        // 追问过一次，模型仍然只吐正文、不调用 `finish_task` —— **按完成收尾**，不再记 error。
        //
        // 为什么改（2026-09-25 实测）：只读模式的两条真实任务都栽在旧行为上。模型给出完整、
        // 正确的结论后被追问，逐字复述同一段正文，于是任务被记成 `error`
        // 「模型连续两轮都没有调用 finish_task」——而用户已经在流式视图里看到了答案。
        // 那既不是失败也没法恢复（「请重试」只会让人重跑一次已经成功的任务）。
        //
        // 保留追问那一轮的理由：它能拉回真正中途停下的模型（只吐一句开场白就结束）。
        // 拉不回来的情况按「模型以正文交付」处理——这与 codex 的 end-of-turn 语义一致。
        tracing::info!(
            run = %sink.run_id(),
            "追问后模型仍以正文收尾（未调用 finish_task），按完成结束任务"
        );
        return Some(text);
    }

    // 循环内所有退出都是 `return`（不设迭代上限、无 `break`），
    // 故此处不可达；保留一个带原因的收尾以防未来引入 `break` 时静默停住任务。
    #[allow(unreachable_code)]
    {
        let _ = sink.emit(&ChatEvent::error(
            "迭代循环异常退出（循环已无 break 路径，出现此消息说明代码被改动）",
        ));
        None
    }
}
/// 执行一轮工具调用（阶段一广播 → 阶段二并发/顺序执行 → 阶段三落盘回填）。
///
/// 从 `run_exec` 抽出：这是「一轮工具」的完整闭环（约 280 行），与 LLM 轮次循环
/// 是**两层不同的逻辑**——前者关心模型说了什么、要不要继续，后者关心工具怎么跑、
/// 结果怎么落库。混在一起时 `run_exec` 的轮次主线被工具细节湮没。
///
/// 返回 `false` = 广播失败（DB 故障），调用方应以 error 收尾。
#[allow(clippy::too_many_arguments)]
async fn execute_tool_round(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
    sink: &RunSink,
    allow_subagents: bool,
    calls: &[crate::llm::ToolCall],
    vision: bool,
    mode: &crate::run_mode::RunMode,
    // 子代理类型自己的工具白名单（`None` = 不限制）。与下发侧 `apply_pipeline` 同一条判据链，
    // 执行期必须再问一次同一个 `Pipeline`——否则「下发侧拦了但执行侧没拦」就是一个旁路
    // （模型幻觉出一个未下发的工具名即可打到远端）。
    tool_limit: Option<&[String]>,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    let tool_ctx = crate::tools::ToolContext::new(cwd, vision).with_cancel(sink.cancel_receiver());
    // 技能作用域：与下发侧、上下文段**同一个判据**（`skills::resolve_scope`）。
    // 执行期必须再算一次而不是信任下发侧：`use_skill` 的名字由模型给出，而作用域可能在
    // 任务中途被用户改（换了模式定义）。这里算出的集合既是「能读到的技能」也是拒绝文案
    // 里列出的「可用技能」——两处同源，才不会出现「提示里列了它、调用却说没有」。
    let skill_scope = crate::skills::resolve_scope(&state.db, cwd, mode);
    let mut prepared_args: Vec<serde_json::Value> = Vec::with_capacity(calls.len());
    for call in calls {
        let args: serde_json::Value =
            serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::json!({}));
        if !sink.emit(&ChatEvent::ToolStart {
            call_id: call.id.clone(),
            tool: call.function.name.clone(),
            args: args.clone(),
        }) {
            return false; // DB 故障：以 error 收尾
        }
        if !sink.emit(&ChatEvent::BlockStart {
            block_id: format!("run:{}:tool:{}", sink.run_id(), call.id),
            block_type: "tool".into(),
            parent_id: None,
            status: "running".into(),
            // `run_id` 必须随块下发：工具块是**运行期唯一的渲染来源**（`App.jsx` 在
            // `busy && blocks.length > 0` 时只渲染 blocks），而交互式工具卡片要拿它
            // 去 `POST /api/runs/:id/answer`。缺了它，卡片就只能显示「无法提交」。
            data: serde_json::json!({
                "call_id": call.id,
                "run_id": sink.run_id(),
                "tool": call.function.name,
                "args": args,
                // 展示词汇（card 渲染意图）：卡片类型由工具语义决定，是宿主事实，
                // 收敛到后端才不会让每个客户端各写一遍。见 `tools::presentation`。
                "presentation": crate::tools::presentation::presentation_of(
                    &resolve_builtin_tool(&call.function.name)
                        .map(str::to_string)
                        .unwrap_or_else(|| normalize_fs_tool_name(&call.function.name)),
                    &args,
                    true,
                ),
            }),
        }) {
            return false; // DB 故障：以 error 收尾（非连接断开，任务不再被客户端影响）
        }
        prepared_args.push(args);
    }

    // 是否按子代理派发：仅主会话（allow_subagents）注册了该工具；
    // 子代理会话（allow=false）即便 LLM 幻觉调用也走普通工具路径报错，保证限深 1。
    let is_subagent = |name: &str| {
        allow_subagents && resolve_builtin_tool(name) == Some(crate::subagent::TOOL_NAME)
    };

    // 单条调用的门禁裁定（运行模式：roster + 只读）。
    //
    // 判据唯一实现在 [`crate::tools::pipeline::Pipeline`]：装配期 `apply_pipeline` 与这里
    // 共用同一份 mode 组合逻辑。旧版把两处各写一份（这里一个闭包、装配期两个函数），
    // 曾导致子代理分支漏掉白名单拦截——「关掉的工具依然能跑」。
    //
    // 两个名字都问一次：
    // - `canonical`（归一化后的规范名）：内置工具的变形名由它覆盖；
    // - 原始名：MCP 的分发按原始全名精确路由。
    let pipeline = crate::tools::pipeline::Pipeline::new(cwd, mode, tool_limit);
    let verdict = |tool_name: &str| -> Option<(String, String)> {
        let canonical = resolve_builtin_tool(tool_name)
            .map(str::to_string)
            .unwrap_or_else(|| normalize_fs_tool_name(tool_name));
        match pipeline.check(&canonical, tool_name) {
            crate::tools::pipeline::GateDecision {
                canonical,
                reason: Some(reason),
            } => Some((canonical, reason)),
            _ => None,
        }
    };

    // 阶段二：spawn_subagent 调用全部并发执行（JoinSet），普通工具保持顺序执行。
    // results/elapsed 按原始下标回填，最终按 calls 顺序统一入库，保证 DB 顺序确定。
    let mut results: Vec<Option<serde_json::Value>> = vec![None; calls.len()];
    let mut elapsed: Vec<u64> = vec![0; calls.len()];
    let mut join_set: tokio::task::JoinSet<(usize, serde_json::Value, u64)> =
        tokio::task::JoinSet::new();
    for (i, call) in calls.iter().enumerate() {
        if !is_subagent(&call.function.name) {
            continue;
        }
        // 子代理同样要过门禁（原先这里直接派发，是「关掉的工具依然能跑」的漏洞）。
        if let Some((canonical, reason)) = verdict(&call.function.name) {
            tracing::info!(
                run = %sink.run_id(),
                tool = %call.function.name,
                "子代理调用未通过门禁（运行模式 roster / 只读），拒绝派发"
            );
            results[i] = Some(serde_json::json!({"ok": false, "error": reason}));
            let _ = canonical;
            continue;
        }
        // 子代理执行失败兜底结果（JoinSet 任务 panic/取消时不会被覆盖）
        results[i] = Some(serde_json::json!(
            {"ok": false, "error": "子代理派发任务异常终止（panic/取消）"}
        ));
        let args = prepared_args[i].clone();
        let state2 = std::sync::Arc::clone(state);
        let session_id2 = session_id.to_string();
        let parent_run_id = sink.run_id().to_string();
        let parent_tool_call_id = call.id.clone();
        let cwd2 = cwd.to_string();
        let sink2 = sink.clone();
        join_set.spawn(async move {
            use futures_util::FutureExt as _;
            let started = std::time::Instant::now();
            // 派发逻辑整体兜 panic：裸 `join_next()` 只能观察到 `JoinError`，
            // 但 panic 掉的子代理任务**永远不会写自己的终态**——其子会话 run 会
            // 永久停在 running，并通过 `idx_runs_one_active` 锁死该子会话。
            // 这里捕获后补一次终态收尾（error + 释放活跃 entry），
            // 并把可读原因回填为父任务看到的 tool 结果。
            let body = async {
                match crate::subagent::parse_args(&args) {
                    // 参数校验失败：直接生成错误 tool result，不让主循环崩溃
                    Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
                    Ok(tasks) => {
                        // 事件转发：execute 产生的进度事件转成 SSE ChatEvent 推给前端
                        let (ev_tx, mut ev_rx) =
                            tokio::sync::mpsc::channel::<crate::subagent::SubagentEvent>(64);
                        let sink_for_forward = sink2.clone();
                        let fwd = tokio::spawn(async move {
                            let sink2 = sink_for_forward;
                            while let Some(ev) = ev_rx.recv().await {
                                let ce = match ev {
                                    crate::subagent::SubagentEvent::Start { run_id, task_index, name, description, agent, agent_explicit, warnings, task, session_id } => {
                                        let legacy = ChatEvent::SubagentStart {
                                            run_id: run_id.clone(),
                                            task_index,
                                            name: name.clone(),
                                            description: description.clone(),
                                            agent: agent.clone(),
                                            agent_explicit,
                                            warnings: warnings.clone(),
                                            task: task.clone(),
                                            session_id: session_id.clone(),
                                        };
                                        if !sink2.emit(&ChatEvent::BlockStart {
                                            block_id: format!("run:{}:subagent:{}", sink2.run_id(), run_id),
                                            block_type: "subagent".into(), parent_id: None, status: "running".into(),
                                            data: serde_json::json!({
                                                "run_id": run_id, "task_index": task_index, "name": name, "task": task,
                                                "description": description, "agent": agent,
                                                "agent_explicit": agent_explicit, "warnings": warnings,
                                                "session_id": session_id,
                                            }),
                                        }) { break; }
                                        legacy
                                    }
                                    crate::subagent::SubagentEvent::Done { run_id, task_index, name, status, summary, elapsed_ms } => {
                                        let legacy = ChatEvent::SubagentDone { run_id: run_id.clone(), task_index, name: name.clone(), status: status.clone(), summary: summary.clone(), elapsed_ms };
                                        // cancelled 不是 error：主任务停止时子代理随父取消，
                                        // 前端卡片应显示「已取消」而不是假失败。
                                        let block_status = match status.as_str() {
                                            "done" => "done",
                                            "cancelled" => "cancelled",
                                            _ => "error",
                                        };
                                        if !sink2.emit(&ChatEvent::BlockDone {
                                            block_id: format!("run:{}:subagent:{}", sink2.run_id(), run_id),
                                            block_type: "subagent".into(), status: block_status.into(),
                                            data: serde_json::json!({"run_id": run_id, "task_index": task_index, "name": name, "summary": summary, "elapsed_ms": elapsed_ms}), error: None,
                                        }) { break; }
                                        legacy
                                    },
                                };
                                // 子代理进度事件同样写日志 + 广播（任务与前端连接解耦）
                                if !sink2.emit(&ce) {
                                    break; // DB 故障：剩余进度事件丢弃
                                }
                            }
                        });
                        let v = crate::subagent::execute(
                            state2,
                            &session_id2,
                            &cwd2,
                            tasks,
                            Some(sink2.run_id().to_string()),
                            Some(parent_tool_call_id.clone()),
                            Some(ev_tx),
                            Some(sink2.clone()),
                        ).await;
                        // execute 返回时全部事件发送端已关闭，等转发任务排空收尾
                        let _ = fwd.await;
                        v
                    }
                }
            };
            let val = match std::panic::AssertUnwindSafe(body).catch_unwind().await {
                Ok(v) => v,
                Err(panic) => {
                    let reason = panic_message(&panic);
                    tracing::error!(
                        parent_run = %parent_run_id,
                        call_id = %parent_tool_call_id,
                        "子代理派发任务 panic，已回收: {reason}"
                    );
                    // 子代理的子会话 run 由 execute 内部创建；panic 时它可能
                    // 停在 running。这里无法枚举全部子 run id，故交由
                    // subagent::recover_stale（启动恢复）或下次派发时兜底；
                    // 至少要让父任务拿到明确失败原因而不是无限等待。
                    serde_json::json!({
                        "ok": false,
                        "error": format!("子代理派发任务内部错误（panic）: {reason}")
                    })
                }
            };
            (i, val, started.elapsed().as_millis() as u64)
        });
    }
    for (i, call) in calls.iter().enumerate() {
        if is_subagent(&call.function.name) {
            continue;
        }
        // 协作式取消：同一轮可能有多条工具调用，每执行前检查一次。
        // 否则模型一轮发 N 条长命令时，Stop 要等到全部跑完（可达数分钟）才生效。
        if sink.cancelled() {
            tracing::info!(run = %sink.run_id(), "任务被取消，跳过剩余工具调用（第 {i}/{} 条）", calls.len());
            // 剩余工具留空结果占位，保持 calls ↔ results 配对，由下方统一回填
            for slot in results.iter_mut().skip(i) {
                if slot.is_none() {
                    *slot = Some(serde_json::json!({
                        "ok": false,
                        "error": "任务已取消，该工具未执行",
                    }));
                }
            }
            break;
        }
        let tool_name = call.function.name.clone();
        let args = prepared_args[i].clone();
        // 模式的**第二道保险**（判据与下发侧同一函数）：只读模式剔除写类与执行类、白名单剔除名单外的一切。
        // 受限工具本就不在下发的 `tools` 数组里，但模型仍可能幻觉出同名调用（或它的变形名，
        // 如 `write-file`）。这里必须显式拒绝——否则会落到下面的正常分发路径去改本机文件 /
        // 执行命令 / 真派发子代理，那正是这两道门禁要挡掉的东西。
        if let Some((canonical, reason)) = verdict(&tool_name) {
            // `cwd` 必须传：工作区自定义模式的 roster 只能靠它解析。用无 cwd 的 `blocked()`
            // 会走「模式解析不到 → 全拒」那一支，于是**自定义模式拦下的调用被一律录成
            // 「只读模式拒绝」**——日志说了个不存在的成因，排查时被带偏。
            if mode.blocked_at(cwd, &canonical) {
                tracing::info!(
                    run = %sink.run_id(),
                    tool = %tool_name,
                    "只读模式拒绝执行写类工具"
                );
            } else {
                tracing::info!(
                    run = %sink.run_id(),
                    tool = %tool_name,
                    "该工具不在本次任务的运行模式允许范围内（模式白名单），拒绝执行"
                );
            }
            results[i] = Some(serde_json::json!({ "ok": false, "error": reason }));
            continue;
        }
        // 规范化名单独取一次：下面的快照登记与分发只关心内置工具名。
        let canonical = resolve_builtin_tool(&tool_name)
            .map(str::to_string)
            .unwrap_or_else(|| normalize_fs_tool_name(&tool_name));
        // 写类工具动手**之前**先镜像原文件——这是「撤销本次任务的改动」唯一的取证时机。
        // 为什么放在这一层而不是工具内部：① 只有这里同时拿得到 run_id / session_id
        // （工具签名里没有，也不该有——那是模型可注入的参数面）；② 「哪些工具会改文件」
        // 的清单必须与上面只读模式的门禁在同一处判定，否则以后新加一个写类工具会
        // 静默地既不受限、也不被镜像。
        if canonical == "write_file" || canonical == crate::tools::edit::TOOL_NAME {
            crate::snapshots::before_write(
                &state.db,
                &state.data_dir,
                sink.run_id(),
                session_id,
                std::path::Path::new(cwd),
                &canonical,
                &prepared_args[i],
            );
        }
        // 内置工具名容错匹配（模型常仿照命名幻觉出 use-skill 等），
        // use_skill 为内置工具（读取技能文档），其余走内置工具集分发
        let started = std::time::Instant::now();
        // 工具执行必须与取消信号竞速。**这是「停止按钮无效」的核心修复**：
        // 循环顶部（上面那条 `sink.cancelled()`）只在进入工具**之前**检查，
        // 一旦进入工具的 `.await` 就没有第二次机会——长时工具（wait_task 上限
        // 24 小时、run_command 上限 5 分钟）会让 run 一直卡在工具里，
        // 用户点停止后信号已发出却无人接收。
        //
        // 取消即 drop 工具 future：
        // - `run_command` 设了 `kill_on_drop(true)`，其子进程会随之被杀（无泄漏）；
        // - `wait_task` 自身已感知取消并返回说明，不会走到这里被 drop；
        // - 其余工具（读文件/编辑/MCP/插件）drop 只放弃等待，无副作用残留。
        // 本调用的执行上下文（在工具轮共享的 `tool_ctx` 基础上补一层「这是哪一次调用」）。
        //
        // 为什么必须逐调用构造：`ask_user_question` 要把用户的回答投给**正在等待的那一次
        // 工具调用**，而 `call_id` 是每次调用独有的（同一个 ctx 无法表达）。其余字段
        // 原样继承，工具看到的行为与之前完全一致。
        //
        // 只在主会话挂上通道（`allow_subagents`）：子代理 run 没有独立的交互界面
        // （前端只订阅主会话的事件流，见 `crate::ask` 的模块文档），给它通道只会白等到
        // 超时——不挂时工具会立刻如实拒绝并给出替代做法。
        let call_ctx = {
            let base = if allow_subagents {
                tool_ctx.clone().with_ask(crate::ask::AskHandle {
                    registry: std::sync::Arc::clone(state.tools.ask_registry()),
                    run_id: sink.run_id().to_string(),
                    call_id: call.id.clone(),
                })
            } else {
                tool_ctx.clone()
            };
            // 提问时限按当前上下文取（普通对话 / goal 轮的短时限），解析唯一实现在
            // `goal::ask_timeout_secs`。放在这里写一次，`ask::execute` 只读 `ctx` 里的值。
            base.with_ask_timeout(crate::goal::ask_timeout_secs(&state.db, session_id))
        };
        let result = tokio::select! {
            biased;
            _ = sink.cancelled_changed() => {
                tracing::info!(
                    run = %sink.run_id(),
                    tool = %tool_name,
                    "任务被取消，中断正在执行的工具调用（第 {i}/{} 条）",
                    calls.len()
                );
                Err("任务已取消，该工具执行被中断".to_string())
            }
            r = async {
                match resolve_builtin_tool(&tool_name) {
                    Some("use_skill") => Ok(serde_json::to_value(
                        crate::skills::execute_use_skill(&skill_scope, &args),
                    )
                    .unwrap_or_default()),
                    Some("mcp_reconnect") => Ok(run_mcp_reconnect(state, &args).await),
                    Some(name) if name == crate::plan::TOOL_NAME => Ok(crate::plan::execute(&args)),
                    Some(name) if name == crate::finish::TOOL_NAME => {
                        Ok(crate::finish::execute(&args))
                    }
                    Some(name) if name == crate::goal::TOOL_NAME => Ok(
                        crate::goal::execute_finish(&state.db, session_id, &args),
                    ),
                    Some(name) if name == crate::subagent::TOOL_NAME => {
                        // 由下方 JoinSet 并发执行，这里不会走到
                        Err(format!("内部错误：子代理工具应走并发路径: {name}"))
                    }
                    _ => {
                        // 外部工具按命名空间前缀归属：插件全名 `ex__<plugin>__<tool>`、
                        // MCP 全名 `mcp__<server>__<tool>`，二者互不重叠（否则同名插件与
                        // MCP server 会撞出重复工具名，上游以 400 拒收）。
                        // 先按插件已声明的完整名匹配（ex__），未命中再看 MCP（mcp__）；
                        // 都不匹配时归一化内置 fs/shell 工具名（模型常幻觉出 read-file /
                        // Read_File 等变体，直接透传会得到无信息的「未知工具」）。
                        if state.plugins.owns_tool(&tool_name).await {
                            match state
                                .plugins
                                .call_by_full_name(&tool_name, &args, session_id, cwd)
                                .await
                            {
                                Some(v) => Ok(v),
                                None => Ok(serde_json::json!({
                                    "ok": false,
                                    "error": "插件工具已声明但当前调用路由失败",
                                    "plugin_tool": tool_name,
                                })),
                            }
                        } else {
                            match state.mcp.call_by_full_name(&tool_name, &args).await {
                                Some(v) => Ok(v),
                                None => {
                                    let resolved = normalize_fs_tool_name(&tool_name);
                                    Ok(state.tools.execute(&resolved, args, &call_ctx).await)
                                }
                            }
                        }
                    }
                }
            } => r,
        };
        elapsed[i] = started.elapsed().as_millis() as u64;
        results[i] = Some(
            result.unwrap_or_else(|e| serde_json::json!({"ok": false, "error": e.to_string()})),
        );
    }
    // 回收并发子代理结果（Err = panic/取消，保留兜底错误结果）。
    // 与普通工具同理必须可被取消打断：`join_next()` 会一直等到**全部**子代理
    // 结束，否则用户点停止后父 run 仍被卡住。取消时丢弃 join 等待（子代理自身
    // 已通过 `parent_sink.cancelled()` 感知取消并收尾），剩余槽位用占位结果补齐。
    loop {
        let next = tokio::select! {
            biased;
            _ = sink.cancelled_changed() => {
                tracing::info!(
                    run = %sink.run_id(),
                    "任务被取消，中断等待子代理完成（剩余 {} 个）",
                    join_set.len()
                );
                break;
            }
            n = join_set.join_next() => n,
        };
        match next {
            Some(Ok((i, val, ms))) => {
                results[i] = Some(val);
                elapsed[i] = ms;
            }
            Some(Err(e)) => tracing::error!("子代理派发任务 panic 或被取消: {e}"),
            None => break,
        }
    }
    // 取消路径下 join_set 里可能仍有未回收的任务：abort 它们，避免后台空转
    // （子代理内部的子会话 run 由其自身的取消链路收尾）。
    join_set.shutdown().await;
    if !persist_tool_results(
        state, session_id, sink, calls, &results, &elapsed, messages, msg_ids,
    ) {
        return false; // DB 故障：以 error 收尾
    }
    true
}

// ---------------------------------------------------------------------------
// 流式 LLM 调用与溢出自恢复
// ---------------------------------------------------------------------------

/// 一轮流式 LLM 调用：Delta 实时转发前端，折叠出最终 (ChatMessage, finish_reason, usage)（含 usage 日志与 Usage 事件）。
/// 建立阶段错误（chat_stream_with_retry 的可重试退避已耗尽）与流中断错误
/// 均走一次「按错误分档的恢复」（配额见 [`compaction::RecoveryBudget`]，两档各自一次）。
/// 返回 `None` 表示客户端已断开或错误已上报（调用方应终止循环）。
/// 上游未返回 usage 时第三个元素为 None（前端顶栏跳过本轮，不误报 0）。
///
/// # 流中断（无 `finish_reason` / `[DONE]`）的处理
///
/// 这是用户报的「输出一半截断」与「只输出思考内容」两类故障的根因：旧实现把
/// 连接关闭一律当正常结束，于是半截正文（或只有思考块的空正文）被当成
/// 「模型说完了」写进历史。现在按**已经收到了多少内容**分两种情形：
///
/// - **什么都没收到**：重发本轮流，零代价（已转发给前端的事件为空，重发不会双写）。
/// - **已收到部分输出**：**不能重发**——前半段已经逐 token 转发给前端并落了事件，
///   重发会让同一段文字在界面上再出现一遍（`block_delta` 是追加语义）。
///   因此把已收到的部分当本轮结果返回（`finish_reason` 打 [`INCOMPLETE_REASON`] 哨兵），
///   由调用方走「留下半截内容 + 追问续写」的处置。
///
/// 两种情形共用 `budget.stream_continues` 计数与 `MAX_STREAM_CONTINUES` 上限：
/// 上游持续断流时必须有界（否则会在一轮里无声地打转）。
// 8 个参数是「一轮 LLM 调用所需的最小上下文」；抽成结构体只会把同一批借用
// （messages/msg_ids 需 &mut 共存）包一层，调用点反而更冗长，故保留扁平签名。
//
// `unused_assignments`：`close_reasoning!` 宏内的 `reasoning_open = false` 只在
// 宏最后一次展开后不再被读（宏展开内部的流程分析局限），该赋值是幂等所必需的。
#[allow(clippy::too_many_arguments, unused_assignments)]
async fn stream_round(
    state: &SharedState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    schemas: &[ToolSchema],
    sink: &RunSink,
    budget: &mut compaction::RecoveryBudget,
) -> Option<(ChatMessage, Option<String>, Option<TokenUsage>)> {
    loop {
        let stream_result = tokio::select! {
            result = crate::llm::chat_stream_with_retry(&state.http, cfg, messages, schemas) => result,
            _ = sink.cancelled_changed() => {
                tracing::info!(run = %sink.run_id(), "任务在建立 LLM 请求时被取消");
                return None;
            }
        };
        let mut rx = match stream_result {
            Ok(rx) => rx,
            Err(e) => {
                let recovered = tokio::select! {
                    result = try_recover(state, cfg, session_id, messages, msg_ids, schemas, sink, budget, &e) => result,
                    _ = sink.cancelled_changed() => {
                        tracing::info!(run = %sink.run_id(), "任务在 LLM 请求恢复期间被取消");
                        return None;
                    }
                };
                if !recovered {
                    return None;
                }
                continue;
            }
        };

        // 本轮两个 UI block：思考（reasoning，仅当模型返回 reasoning_content 时创建）
        // 与正文（text）。思考块懒创建——首个 Reasoning 事件才 BlockStart，
        // 遇到正文首字/流结束即 BlockDone；前端据此渲染「思考中 Ns」累积块（不逐字抖动）。
        let text_block_id = format!("run:{}:text:{}", sink.run_id(), messages.len());
        let reasoning_block_id = format!("run:{}:reasoning:{}", sink.run_id(), messages.len());
        let mut reasoning_open = false;
        let mut reasoning_text = String::new();
        let reasoning_started = std::time::Instant::now();
        // 思考块收尾：已开启则发 BlockDone（幂等：仅首次生效）。
        //
        // `reasoning_open = false` 是幂等的关键（正文开始处与流结束处各调一次，
        // 第二次必须变成 no-op）；最后一次赋值后不再有读操作。
        macro_rules! close_reasoning {
            () => {
                if reasoning_open {
                    reasoning_open = false;
                    if !sink.emit(&ChatEvent::BlockDone {
                        block_id: reasoning_block_id.clone(), block_type: "reasoning".into(),
                        status: "done".into(),
                        data: serde_json::json!({
                            "content": reasoning_text.clone(),
                            "elapsed_ms": reasoning_started.elapsed().as_millis() as u64,
                        }),
                        error: None,
                    }) { return None; }
                }
            };
        }
        // 正文块懒创建：模型可能只吐思考（无正文），或只吐正文（无思考），
        // 统一在首个对应事件时创建，避免产生空块。
        let mut text_open = false;
        let mut open_text_block = || {
            if !text_open
                && !sink.emit(&ChatEvent::BlockStart {
                    block_id: text_block_id.clone(),
                    block_type: "text".into(),
                    parent_id: None,
                    status: "streaming".into(),
                    data: serde_json::json!({"content": ""}),
                })
            {
                return false;
            }
            text_open = true;
            true
        };
        let mut message = ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        };
        let mut usage = None;
        let mut finish_reason = None;
        let mut stream_err: Option<LlmError> = None;
        // 本轮是否已从事件流里拿到过任何内容（正文 / 思考 / 工具调用分片）。
        // 断流时它决定「重发」还是「接着写」——见本函数文档。
        let mut saw_output = false;
        loop {
            let ev = tokio::select! {
                event = rx.recv() => event,
                _ = sink.cancelled_changed() => {
                    tracing::info!(run = %sink.run_id(), "任务在 LLM 流式响应期间被取消");
                    return None;
                }
            };
            let Some(ev) = ev else { break };
            match ev {
                // 思考增量：懒开思考块 → 累积 → 发 BlockDelta（不转发旧 delta 事件）
                Ok(StreamEvent::Reasoning { text }) => {
                    saw_output = true;
                    if !reasoning_open {
                        if !sink.emit(&ChatEvent::BlockStart {
                            block_id: reasoning_block_id.clone(),
                            block_type: "reasoning".into(),
                            parent_id: None,
                            status: "streaming".into(),
                            data: serde_json::json!({"content": ""}),
                        }) {
                            return None;
                        }
                        reasoning_open = true;
                    }
                    reasoning_text.push_str(&text);
                    if !sink.emit(&ChatEvent::BlockDelta {
                        block_id: reasoning_block_id.clone(),
                        data: serde_json::json!({"text": text}),
                    }) {
                        return None;
                    }
                }
                Ok(StreamEvent::Delta { text }) => {
                    saw_output = true;
                    close_reasoning!(); // 正文开始 → 思考块收尾
                    if !open_text_block() {
                        return None;
                    }
                    crate::llm::fold_stream_into(
                        &mut message,
                        &mut usage,
                        &mut finish_reason,
                        &StreamEvent::Delta { text: text.clone() },
                    );
                    if !sink.emit(&ChatEvent::delta(text.clone())) {
                        return None;
                    }
                    if !sink.emit(&ChatEvent::BlockDelta {
                        block_id: text_block_id.clone(),
                        data: serde_json::json!({"text": text}),
                    }) {
                        return None;
                    }
                }
                Ok(ev) => {
                    if matches!(ev, StreamEvent::ToolCallDelta { .. }) {
                        saw_output = true;
                    }
                    crate::llm::fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev)
                }
                Err(e) => {
                    stream_err = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = stream_err {
            // **断流但已有输出**：不能重发本轮（半截正文已转发给前端，重发会双写），
            // 改为把它当作本轮结果交回去，由调用方插续写提示让模型接着写。
            //
            // 为何放在 `try_recover` 之前：后者对可重试错误是「原样重试本轮流」，
            // 那正是双写的来源。两种情形的配额也分开计（`stream_continues` 与 `retry_used`）。
            if e.is_midstream_break() && saw_output {
                if budget.stream_continues >= MAX_STREAM_CONTINUES {
                    sink.emit(&ChatEvent::error(format!(
                        "上游反复在流式传输中途断开（已尝试续写 {MAX_STREAM_CONTINUES} 次仍未完成）: {e}"
                    )));
                    return None;
                }
                budget.stream_continues += 1;
                tracing::warn!(
                    run = %sink.run_id(),
                    used = budget.stream_continues,
                    max = MAX_STREAM_CONTINUES,
                    error = %e,
                    "流在中途断开但已收到部分输出：本轮按半截返回，由调用方提示模型接着写"
                );
                close_reasoning!();
                if text_open
                    && !sink.emit(&ChatEvent::BlockDone {
                        block_id: text_block_id,
                        block_type: "text".into(),
                        status: "done".into(),
                        data: serde_json::json!({"content": message.content.clone().unwrap_or_default()}),
                        error: None,
                    })
                {
                    return None;
                }
                return Some((message, Some(INCOMPLETE_REASON.to_string()), usage));
            }
            let recovered = tokio::select! {
                result = try_recover(state, cfg, session_id, messages, msg_ids, schemas, sink, budget, &e) => result,
                _ = sink.cancelled_changed() => {
                    tracing::info!(run = %sink.run_id(), "任务在流恢复期间被取消");
                    return None;
                }
            };
            if !recovered {
                return None;
            }
            continue;
        }
        close_reasoning!();
        if text_open
            && !sink.emit(&ChatEvent::BlockDone {
                block_id: text_block_id,
                block_type: "text".into(),
                status: "done".into(),
                data: serde_json::json!({"content": message.content.clone().unwrap_or_default()}),
                error: None,
            })
        {
            return None;
        }
        // 正常结束但只有思考、没有正文：不能当成「模型什么都没说」——
        // 它明明写了一整段思考，只是没来得及给正文。打上哨兵值交给调用方追问。
        let reason_for_caller = if reasoning_only_finish(
            finish_reason.as_deref(),
            !reasoning_text.is_empty(),
            message
                .content
                .as_deref()
                .map(|c| !c.trim().is_empty())
                .unwrap_or(false),
        ) {
            tracing::warn!(
                run = %sink.run_id(),
                reasoning_chars = reasoning_text.chars().count(),
                "本轮只输出了思考内容、没有正文：交给调用方追问正文"
            );
            Some(REASONING_ONLY_REASON.to_string())
        } else {
            finish_reason.clone()
        };
        if let Some(u) = usage {
            tracing::info!(
                prompt_tokens = u.prompt_tokens,
                completion_tokens = u.completion_tokens,
                total_tokens = u.total_tokens,
                reasoning_tokens = u.reasoning_tokens.unwrap_or(0),
                finish_reason = finish_reason.as_deref().unwrap_or("none"),
                "LLM 流式调用完成"
            );
            if finish_reason.as_deref() == Some("length") {
                tracing::warn!(
                    "模型输出达到 max_tokens 上限被截断（completion_tokens={})",
                    u.completion_tokens
                );
            }
            if !sink.emit(&ChatEvent::Usage {
                prompt_tokens: u.prompt_tokens,
                completion_tokens: u.completion_tokens,
                prompt_tokens_billed: u.prompt_tokens_billed(),
                cache_read_tokens: u.cache_read_tokens,
                cache_write_tokens: u.cache_write_tokens,
                current_prompt_tokens: u.prompt_tokens,
                reasoning_tokens: u.reasoning_tokens,
            }) {
                return None;
            }
        }
        return Some((message, reason_for_caller, usage));
    }
}
mod compaction;
/// 手动压缩上下文（`POST /api/sessions/:id/compact`）：与自动压缩共用摘要链路与落库入口。
mod manual_compaction;
#[cfg(test)]
pub(crate) use compaction::rebuild_ids_after_compaction;
use compaction::{apply_compaction, apply_hard_trim, compact_with_llm, degrade_trim, try_recover};
pub(crate) use manual_compaction::{
    compact_session as manual_compact, preview as manual_compact_preview,
};

/// 把运行中补入的用户消息落到当前上下文（轮边界调用）。
///
/// 行为与首轮 user 消息完全一致：`insert_message` 落库 + push 进 `messages`/`msg_ids`，
/// 因此重启后由 `load_history` 自然重建，不存在「内存有、库里没有」的分叉。
/// 内容同样过 `augment_user_content`（@文件 / /技能 增强），DB 仍存原文。
///
/// 返回 `false` 表示 DB 故障（已 emit error），调用方应终止任务——与其它入库失败路径一致。
///
/// 消息带 `kind='input'` 标记：前端据此区分「任务中途补入」的气泡，模型侧不受影响。
fn inject_pending_inputs(
    state: &AppState,
    session_id: &str,
    cwd: &str,
    mode: &crate::run_mode::RunMode,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    let pending = sink.take_inputs();
    for input in pending {
        // 落位（模拟用户输入）：插在用户当时提交的那条提问**之后**，落在本回合输出之前，
        // 而不是因 id 自增漂到回合末尾。锚点缺省时定位到本会话最后一条真实用户消息。
        let anchor = match input.anchor_message_id {
            Some(a) => Some(a),
            None => state.db.last_user_message_id(session_id).unwrap_or(None),
        };
        let msg = state.db.insert_message_after(
            session_id,
            anchor,
            NewMessage {
                kind: Some(INPUT_MESSAGE_KIND),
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
        // 发给模型的是增强版（@文件 / /技能），DB 存原文——与首轮 user 消息的处理一致。
        // `/技能名` 只能命中本轮作用域内的技能（判据与下发侧同源）。
        let scope = crate::skills::resolve_scope(&state.db, cwd, mode);
        let enhanced = augment_user_content(&scope, cwd, &input.content);
        messages.push(ChatMessage {
            role: "user".into(),
            content: Some(enhanced),
            tool_calls: None,
            tool_call_id: None,
            images: parse_message_images(input.images.as_deref()),
        });
        msg_ids.push(Some(msg_id));
        tracing::info!(run = %sink.run_id(), input_id = input.id, "已并入补入的用户消息");
        if !sink.emit(&ChatEvent::InputInserted {
            message_id: msg_id,
            input_id: input.id,
            content: input.content.clone(),
            images: input.images.clone(),
        }) {
            return false;
        }
        let _ = state.db.touch_session(session_id);
    }
    debug_assert_eq!(
        messages.len(),
        msg_ids.len(),
        "messages 与 msg_ids 必须等长"
    );
    true
}

/// 把本轮 LLM 返回的真实 usage 记到 assistant 消息上（会话累计 token 的历史来源）。
/// usage 缺失（上游未返回）或消息入库失败时静默跳过，不影响主流程。
fn persist_usage(state: &AppState, usage: Option<&TokenUsage>, msg: Option<&crate::db::Message>) {
    let Some(u) = usage else { return };
    let Some(m) = msg else { return };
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
fn parse_summary_message(m: &crate::db::Message) -> Option<ChatMessage> {
    let content = m.content.as_deref()?;
    let parsed = serde_json::from_str::<serde_json::Value>(content).ok();
    let text = parsed
        .as_ref()
        .and_then(|v| v.get("checkpoint").and_then(|s| s.as_str()))
        // 兼容：新版信封缺 checkpoint 字段、或旧版 {summary} 信封、或纯文本
        .map(str::to_string)
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|v| v.get("summary").and_then(|s| s.as_str()))
                .map(context::make_summary_message_text)
        })
        .unwrap_or_else(|| content.to_string());
    if text.trim().is_empty() {
        return None;
    }
    Some(ChatMessage {
        role: "user".into(),
        content: Some(text),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    })
}

// ---------------------------------------------------------------------------
// 事件与辅助
// ---------------------------------------------------------------------------

fn recover_subagent_results(
    state: &AppState,
    session_id: &str,
    parent_run_id: &str,
    messages: &mut Vec<ChatMessage>,
    ids: &mut Vec<Option<i64>>,
) {
    let mut i = 0usize;
    while i < messages.len() {
        if messages[i].role != "assistant" {
            i += 1;
            continue;
        }
        let Some(calls) = messages[i].tool_calls.clone() else {
            i += 1;
            continue;
        };
        let sub_calls: Vec<_> = calls
            .into_iter()
            .filter(|c| resolve_builtin_tool(&c.function.name) == Some(crate::subagent::TOOL_NAME))
            .collect();
        if sub_calls.is_empty() {
            i += 1;
            continue;
        }

        // 插入点：本条 assistant 之后、其连续 tool 结果之后。
        // 旧实现固定 `assistant + 1`：同一 assistant 多条子任务会倒序，
        // 且只处理历史里第一条 spawn_subagent，后续轮次全部漏恢复。
        let mut insert_at = i + 1;
        while insert_at < messages.len() && messages[insert_at].role == "tool" {
            insert_at += 1;
        }

        for call in sub_calls {
            let Ok(Some(result)) =
                crate::subagent::recover_tool_result(&state.db, parent_run_id, &call.id)
            else {
                continue;
            };
            let text = serde_json::to_string_pretty(&result).unwrap_or_default();

            if let Some(pos) = messages.iter().position(|m| {
                m.role == "tool" && m.tool_call_id.as_deref() == Some(call.id.as_str())
            }) {
                // 已有结果：若是误标的中断占位，换成恢复出的真实结果。
                // 否则跳过（真结果已在，不要覆盖）。
                let is_placeholder = messages[pos]
                    .content
                    .as_deref()
                    .is_some_and(|s| s.contains("工具结果缺失"));
                if is_placeholder {
                    messages[pos].content = Some(text.clone());
                    if let Err(e) = state
                        .db
                        .update_tool_result_text(session_id, &call.id, &text)
                    {
                        tracing::warn!(
                            call_id = %call.id,
                            "回写恢复的子代理结果失败: {e:#}"
                        );
                    }
                }
                continue;
            }

            messages.insert(
                insert_at,
                ChatMessage {
                    role: "tool".into(),
                    content: Some(text),
                    tool_calls: None,
                    tool_call_id: Some(call.id),
                    images: Vec::new(),
                },
            );
            ids.insert(insert_at, None);
            insert_at += 1;
        }
        i = insert_at;
    }
}

/// 空轮（无工具调用且无正文）时回填给模型的续写提示。
///
/// 不指责模型"出错"（多数情况是上游流异常收尾，模型自己也只看到断流），
/// 只明确要求它给出实质性动作：要么调用工具，要么写出正文结论。
const EMPTY_ROUND_HINT: &str = "（系统提示：你上一轮既没有调用任何工具，也没有输出任何正文内容，任务尚未完成。请继续：需要查证/执行就调用相应工具；若已完成，调用 finish_task 结束。）";

/// 模型只吐正文、未调用 finish_task 就停下来时的追问。
///
/// 旧行为把「无工具调用 + 有正文」当最终回答，模型常在开场白或中途总结处结束。
/// 现在追问一次把它拉回来继续干活；**整轮只追问一次**，第二次仍以正文收尾就按完成结束。
///
/// 文案不得写「只输出正文不会结束会话」——那已不成立（实测：模型会逐字复述同一段正文，
/// 于是任务被记成 error，而答案其实已经交付完）。按实际行为说：再做就调用工具，
/// 交付完了就 finish_task，否则这段正文就是最终结果。
const FINISH_NUDGE_HINT: &str = "（系统提示：你上一轮只输出了正文、没有调用任何工具。还有未完成的查证/编码/测试就继续调用相应工具；\
确实已经交付完整结果时，调用 finish_task 给出结论摘要。若下一轮仍然只输出正文，任务将以那段正文作为最终结果结束。）";

/// 输出截断（finish_reason=length）时回填给模型的续写提示。
const TRUNCATION_HINT: &str = "（系统提示：你上一条输出因达到 max_tokens 输出上限被截断，未能完成。请从截断处继续完成任务；如需调用工具请精简参数内容，避免再次截断。完成后调用 finish_task。）";

/// 输出未完成（截断 / 只有思考）时自动追问模型续写的次数上限。
///
/// 取 2：一次通常能拉回来；上游持续只给思考时追问也得停下（否则会在一轮里无声地
/// 反复打转，既烧 token 又让人看不见进度）。
const MAX_CONTINUES: u32 = 2;

/// 单轮**流中断后接着写**的次数上限。
///
/// 与 [`MAX_CONTINUES`] 分开：它管的是传输层断流（一个任务里可能被掐断多次），
/// 而上面那个管的是「模型自己没说完」。两者各自计数、互不占用，但都有界。
const MAX_STREAM_CONTINUES: u32 = 3;

/// 上游没给出结束信号就断流时回填给模型的续写提示。
///
/// 与 [`TRUNCATION_HINT`] 分开的理由是**原因不同、模型该做的事也不同**：截断是本地
/// `max_tokens` 设小了（精简参数或调大配置就行），断流是链路上被掐断（与模型自己的
/// 输出长度无关，重试同样长度的内容往往就过去了）。混成一句会让模型误以为是自己太长。
const STREAM_BREAK_HINT: &str = "（系统提示：上一条输出在传输中被中断（上游未给出结束信号），内容可能停在半句。请从断点处接着往下写，不要重复已经写过的部分；如需调用工具，请重新完整地发出调用。完成后调用 finish_task。）";

/// 模型只输了思考、没有正文时回填的追问。
///
/// 真实形态（用户报的「输出只有思考内容」）：推理模型把全部预算花在思考上、或上游在
/// 思考阶段就收尾，于是前端只看到一个思考块、正文一个字都没有。
/// 旧实现把它当「空轮」——追问的文案是「你没有输出任何内容」，与模型看到的事实不符
/// （它明明写了很长的思考），于是模型往往再想一遍还是不写正文。这里明确告诉它：
/// 思考已经收到了，现在要的是正文。
const REASONING_ONLY_HINT: &str = "（系统提示：你已经输出了思考内容，但没有任何正文。请**直接给出正文**：给出结论、或调用相应工具推进任务，不要再输出一次思考。确实已经交付完整结果时，调用 finish_task 给出结论摘要。）";

/// 「本轮只有思考、没有正文」在 `finish_reason` 里的哨兵值。
///
/// 由 `stream_round` 在流正常结束但正文为空、思考非空时写入：它**不是**上游的
/// finish_reason（SSE 里没有这个取值），而是本层与轮次循环之间的内部信号。
/// 借用同一个字段而不是新加一个返回位，是为了不改「谁负责收尾」的那条主线。
const REASONING_ONLY_REASON: &str = "reasoning_only";

/// 「上游没说完就断开，但已收到部分输出」在 `finish_reason` 里的哨兵值。
///
/// 同上，也不是上游取值：断流本身是个 `LlmError`，但**已收到内容**时不能走
/// 「重发本轮流」——那会让已转发给前端的半截正文再出现一遍。`stream_round`
/// 因此把「已收到的部分」当成本轮结果返回，用这个值告知调用方「这是半截，得续写」。
const INCOMPLETE_REASON: &str = "incomplete";

/// 从 `finish_reason` 推断「本轮只输了思考、没有正文」。
///
/// 判据只排除一个取值：**`length`**（那是「字数撞上限」，处置是提示模型精简重发，
/// 与「只想不写」不同）。`stop` / `tool_calls` / 空 / 缺失都是「模型自己决定停下、
/// 却没给正文」——这正是用户报的「输出只有思考内容」的形态，必须追问正文。
///
/// 调用点只在流**正常结束**的路径上（断流由 `Incomplete` 单独处理），因此不必再判一遍。
fn reasoning_only_finish(reason: Option<&str>, reasoning_seen: bool, has_content: bool) -> bool {
    reasoning_seen && !has_content && reason != Some("length")
}

/// 从本轮已回填的 tool 结果里抽出 finish_task 的 summary（可空）。
///
/// 调用点在 `execute_tool_round` 之后，messages 末尾已是本轮全部 tool 结果。
/// 同轮多个 finish_task（模型幻觉）取最后一个成功结果。
///
/// `goal: true` 的结果（finish_goal）在这里被**跳过**：它不是「本轮结束」而是
/// 「整个目标结束」，由 [`last_goal_report`] 单独识别——两套语义混在一份抽取里，
/// goal 轮的 finish_goal 会被误当成 finish_task 提前收掉本轮。
fn last_finish_summary(messages: &[ChatMessage]) -> Option<String> {
    for m in messages.iter().rev() {
        if m.role != "tool" {
            if m.role == "assistant" {
                break;
            }
            continue;
        }
        let Some(raw) = m.content.as_deref() else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        if v.get("goal").and_then(|x| x.as_bool()) == Some(true) {
            continue; // finish_goal 的结果，走 last_goal_report
        }
        if v.get("finished").and_then(|x| x.as_bool()) != Some(true) {
            continue;
        }
        if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
            continue;
        }
        return Some(
            v.get("summary")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string(),
        );
    }
    None
}

/// 从本轮 tool 结果里抽出 `finish_goal` 的 report（可空）。
///
/// 与 [`last_finish_summary`] 的分工：goal 结果带 `goal: true` 标记
/// （[`crate::goal::execute_finish`] 写入），本函数只认这个标记——
/// finish_task 与 finish_goal 的结果形状几乎相同（ok/finished），靠标记而不是
/// 字段组合区分，将来任一侧改字段都不会误判。
fn last_goal_report(messages: &[ChatMessage]) -> Option<String> {
    for m in messages.iter().rev() {
        if m.role != "tool" {
            if m.role == "assistant" {
                break;
            }
            continue;
        }
        let Some(raw) = m.content.as_deref() else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        if v.get("goal").and_then(|x| x.as_bool()) != Some(true) {
            continue;
        }
        if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
            continue;
        }
        return Some(
            v.get("report")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string(),
        );
    }
    None
}

/// 终态结论落库：模型只把结论写进 `finish_task.summary`、本轮没吐任何正文时补一条 assistant 消息。
///
/// 为什么必须补：`finish_run` 在终态时删掉该 run 的全部重型事件，只留一条 `outcome` 摘要
/// （见 `db::outcome_payload`），前端刷新/重放对终态 run 一律改从 `messages` 表加载。
/// 于是若结论只存在于 `Done` 事件与折叠的工具卡里，**F5 之后用户在对话流里看不到答案正文**。
///
/// 正文与 summary 相同（模型自己说过一遍）时不补，避免同一段话出现两条气泡。
fn persist_finish_summary(state: &SharedState, session_id: &str, text: &str, body: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == body.trim() {
        return;
    }
    if let Err(e) = state
        .db
        .insert_message(session_id, NewMessage::assistant(text))
    {
        // 不阻断收尾：Done 事件已带正文，本轮视图正常，只是刷新后这条结论只剩工具卡。
        tracing::warn!(session = %session_id, "终态结论落库失败（刷新后只剩工具卡）: {e:#}");
    }
}

mod tool_names;
use tool_names::{cap_tool_result_text, normalize_fs_tool_name, resolve_builtin_tool};
#[cfg(test)]
pub(crate) use tool_names::{MAX_TOOL_RESULT_BYTES, TOOL_RESULT_HEAD_KEEP};

/// 读取侧归位：把夹在工具块中间的非 tool 消息（历史遗留的「工具图片」user 消息）移到
/// 本块最后一条 tool 结果之后，恢复「assistant(tool_calls) → 连续 tool 结果」的配对。
///
/// 背景（2026-09-28 实测）：工具图片原先就地在产出它的 tool 结果后追加，并行批次里第 k 个
/// 调用返回图片时，发出的序列是 `assistant(3 调用) → tool → tool → user(图片) → tool`，
/// 上游按块校验即 400「tool calls and tool results do not match」。写入侧已改为整批 tool
/// 结果之后统一追加（见 [`persist_tool_results`]），这里修复**库里已经写坏**的历史：
/// 不先归位的话，[`heal_orphan_tool_calls`] 会把夹层当块边界——给尚未返回的调用补插
/// 「结果缺失」占位，并把其后**真实的** tool 结果当游离消息删掉，模型永久丢失该结果。
///
/// 只后移「其后还有本块 tool 结果」的夹层；块尾消息（调用已全部满足，或其后不再有 tool
/// 结果）原地不动，真正的孤儿仍交给 heal_orphan_tool_calls 处理。
fn hoist_tool_block_interlopers(messages: &mut Vec<ChatMessage>, ids: &mut Vec<Option<i64>>) {
    // 不变量：messages 与 ids 严格等长（ids[i] 为 messages[i] 的 DB 行 id，None = 临时/占位/system）
    debug_assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");
    let mut i = 0usize;
    while i < messages.len() {
        let mut pending: Vec<String> = match messages[i].tool_calls.as_ref() {
            Some(cs) if messages[i].role == "assistant" && !cs.is_empty() => {
                cs.iter().map(|c| c.id.clone()).collect()
            }
            _ => {
                i += 1;
                continue;
            }
        };
        let mut last_tool: Option<usize> = None;
        let mut interlopers: Vec<usize> = Vec::new();
        let mut j = i + 1;
        while j < messages.len() && !pending.is_empty() {
            match messages[j].role.as_str() {
                "assistant" | "system" => break,
                "tool" => {
                    if let Some(id) = messages[j].tool_call_id.as_deref() {
                        pending.retain(|x| x != id);
                    }
                    last_tool = Some(j);
                    j += 1;
                }
                _ => {
                    interlopers.push(j);
                    j += 1;
                }
            }
        }
        let to_move: Vec<usize> = match last_tool {
            Some(lt) => interlopers.into_iter().filter(|&k| k < lt).collect(),
            None => Vec::new(),
        };
        if to_move.is_empty() {
            // 无夹层：既有序列已经是连续块（或中断块，交给 heal 处理缺失结果）
            i += 1;
            continue;
        }
        // 从后往前摘出夹层（按住下标删除不会串位），再按原相对顺序插到本块最后一条 tool 结果之后。
        // 夹层均取自 last_tool 之前：删除后它前移 to_move.len() 位，插入点即其后一位。
        let mut moved: Vec<(ChatMessage, Option<i64>)> = Vec::with_capacity(to_move.len());
        for &k in to_move.iter().rev() {
            let m = messages.remove(k);
            let id = ids.remove(k);
            moved.push((m, id));
        }
        moved.reverse();
        let insert_at = last_tool.expect("to_move 非空必有 last_tool") - to_move.len() + 1;
        for (offset, (m, id)) in moved.into_iter().enumerate() {
            messages.insert(insert_at + offset, m);
            ids.insert(insert_at + offset, id);
        }
        tracing::warn!(
            moved = to_move.len(),
            "修复历史：夹在工具块中间的非 tool 消息已移到本块 tool 结果之后（配对被切断会被上游 400 拒收）"
        );
        i = insert_at + to_move.len();
    }
}

/// 读取侧自愈：修复历史中「有 tool_calls 无对应 tool 结果」的孤儿消息序列。
///
/// 背景：工具循环中 assistant 消息先入库、工具结果后入库（见 backfill_dangling_tool_results），
/// 若中途客户端断开 / 进程终止，tool 结果永不入库，DB 留下孤儿 assistant；
/// 下次重开会话把历史发给上游时，上游校验「每条 tool_calls 必有对应结果」→ 400
/// `tool calls and tool results do not match`。
///
/// 处理策略（原地修改，保持角色顺序）：
/// 1. 遍历 assistant 消息，收集其 tool_calls 中所有 call_id；
/// 2. 后续出现的 tool 消息若 call_id 已声明则正常保留；
/// 3. 直到下一条 user/assistant 边界，若有声明了调用却无结果的 call_id（历史中断），
///    在边界处补插占位 tool 消息——**保留 assistant.tool_calls 与已有结果**，只补缺失项，
///    保证配对完整（不剥离 tool_calls，否则已入库的正常结果会反过来变成游离消息）；
/// 4. 无前置声明的游离 tool 消息（call_id 为空或从未声明）→ 删除。
///
/// 仅修复内存中的消息序列，不写回 DB（DB 仍保留原始历史，每次重建都会重新自愈，幂等安全）；
/// 新产生的中断缺口由 backfill_dangling_tool_results 在写入侧兜底。
fn heal_orphan_tool_calls(messages: &mut Vec<ChatMessage>, ids: &mut Vec<Option<i64>>) {
    // 不变量：messages 与 ids 严格等长（ids[i] 为 messages[i] 的 DB 行 id，None = 临时/占位/system）
    debug_assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");
    // 当前 assistant 已声明但尚未收到结果的 call_id（按声明顺序）。
    let mut pending: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < messages.len() {
        match messages[i].role.as_str() {
            "tool" => {
                let id = messages[i].tool_call_id.clone();
                match id {
                    Some(id) if pending.contains(&id) => {
                        // 正常结果：消费声明，保留消息
                        pending.retain(|x| x != &id);
                        i += 1;
                    }
                    _ => {
                        // 游离 tool（无前置声明 / 重复结果）：删除，不推进 i
                        tracing::warn!(
                            call_id = %messages[i].tool_call_id.as_deref().unwrap_or("<none>"),
                            "修复孤儿序列：删除无前置声明的游离 tool 消息"
                        );
                        messages.remove(i);
                        ids.remove(i);
                    }
                }
            }
            "assistant" => {
                // 进入新组前：上一组声明过但结果缺失的调用，在边界处补插占位结果
                if !pending.is_empty() {
                    splice_placeholders(messages, ids, &mut i, &pending);
                }
                // 重建声明集：取本 assistant 的 tool_calls
                pending = messages[i]
                    .tool_calls
                    .as_ref()
                    .map(|cs| cs.iter().map(|c| c.id.clone()).collect())
                    .unwrap_or_default();
                i += 1;
            }
            _ => {
                // user / summary / 其他角色：消息边界，上一组的缺失结果在此补插占位
                if !pending.is_empty() {
                    splice_placeholders(messages, ids, &mut i, &pending);
                    pending.clear();
                }
                i += 1;
            }
        }
    }
    // 序列末尾：最后一个 assistant 的调用结果缺失（会话中断，如 wait_task 300s 后断开）
    if !pending.is_empty() {
        let placeholders = build_placeholders(&pending);
        tracing::warn!(
            missing = %pending.join(","),
            placeholder_count = placeholders.len(),
            "修复孤儿 assistant：末尾工具调用结果缺失，补插占位"
        );
        // 占位消息不入库 → id 全为 None
        ids.extend(std::iter::repeat_n(None, placeholders.len()));
        messages.extend(placeholders);
    }

    // 二次清理校验（debug 构建）：残留 tool 消息全部有 call_id 且在前文有对应声明。
    if cfg!(debug_assertions) {
        let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
        for m in messages.iter() {
            match m.role.as_str() {
                "assistant" => {
                    if let Some(cs) = &m.tool_calls {
                        for c in cs {
                            declared.insert(c.id.clone());
                        }
                    }
                }
                "tool" => {
                    let ok = m
                        .tool_call_id
                        .as_deref()
                        .is_some_and(|id| declared.contains(id));
                    assert!(ok, "自愈后仍有游离 tool 消息: {:?}", m.tool_call_id);
                }
                _ => {}
            }
        }
    }
}

/// 在 `index` 处（当前边界消息之前）补插缺失调用 id 的占位 tool 消息，
/// 并推进 `index` 越过插入内容。返回补插条数。
fn splice_placeholders(
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    index: &mut usize,
    ids: &[String],
) {
    if ids.is_empty() {
        return;
    }
    let placeholders = build_placeholders(ids);
    tracing::warn!(
        missing = %ids.join(","),
        placeholder_count = placeholders.len(),
        "修复孤儿 assistant：为缺失的工具调用在消息边界补插占位结果"
    );
    msg_ids.splice(
        *index..*index,
        std::iter::repeat_n(None, placeholders.len()),
    );
    messages.splice(*index..*index, placeholders);
    *index += ids.len();
}

/// 为缺失的 call_id 构造占位 tool 消息（带原 call_id，上游配对校验可通过）。
fn build_placeholders(ids: &[String]) -> Vec<ChatMessage> {
    ids.iter()
        .map(|id| ChatMessage {
            role: "tool".into(),
            content: Some(format!(
                "[工具结果缺失（历史中断，客户端曾断开或进程终止）：调用 {id} 无返回结果，由客户端自愈时补插占位]"
            )),
            tool_calls: None,
            tool_call_id: Some(id.clone()),
            images: Vec::new(),
        })
        .collect()
}

/// 上下文段（首轮注入的 user 消息：技能 / 项目规则 / 子代理协作）的展示标记前缀。
/// 仅用于界面/历史可读性；「是否已注入」的判据是 `messages.kind='context'`（见 [`CONTEXT_KIND`]），
/// 不做正文前缀嗅探。
const CONTEXT_MARK_PREFIX: &str = "⟦ctx⟧";

/// `messages.kind` 的上下文段取值：首轮注入的上下文段 user 消息。
const CONTEXT_KIND: &str = "context";

/// `messages.kind` 的工作区文件清单取值：首轮注入的 `list_dir` 工具调用 + 结果。
///
/// 与 [`CONTEXT_KIND`] 同为**结构化标记**：它让「这份清单是否已注入」可查库判定，
/// 而不是靠「历史里有没有一条 list_dir 调用」这种会被模型真实调用误伤的内容嗅探。
const WORKSPACE_FILES_KIND: &str = "workspace_files";

/// 注入工作区文件清单所用的工具名与调用 id。
///
/// 用一个**固定且不与模型生成 id 撞车**的 call_id：模型生成的 id 形如 `call_xxx`，
/// 这里加 `ws-` 前缀即可保证唯一；`recover_subagent_results` / `heal_orphan_tool_calls`
/// 都按 call_id 配对，固定的 id 让这一对在历史里天然是合法的「调用 + 结果」。
const WORKSPACE_FILES_TOOL: &str = "list_dir";
const WORKSPACE_FILES_CALL_ID: &str = "ws-files-list-dir";

/// MCP 连接状态段中单条 error 文本的字符上限（去换行后截断，防整段日志进上下文）。
const MAX_MCP_ERROR_CHARS: usize = 200;

/// MCP 连接状态段最多列出的 server 数（超出在段内声明省略数）。
const MAX_MCP_STATUS_ROWS: usize = 20;

/// 「工具插件」段中单个插件指令片段的字符上限（去换行后截断，防单插件撑爆该段）。
const MAX_PLUGIN_INSTRUCTION_CHARS: usize = 2000;

/// `mcp_reconnect` 工具的实现：重连指定（或全部）MCP server，返回结构化结果。
/// `server="*"` 时依次重连 `mcp.json` 中全部已配置 server。
async fn run_mcp_reconnect(state: &AppState, args: &serde_json::Value) -> serde_json::Value {
    let Some(server) = args.get("server").and_then(|v| v.as_str()).map(str::trim) else {
        return serde_json::json!({ "ok": false, "error": "缺少 server 参数（server 名称，或 \"*\" 表示全部）" });
    };
    if server.is_empty() {
        return serde_json::json!({ "ok": false, "error": "server 不能为空" });
    }
    if server == "*" {
        let names: Vec<String> = state
            .mcp
            .status()
            .await
            .iter()
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()).map(str::to_string))
            .collect();
        if names.is_empty() {
            return serde_json::json!({ "ok": false, "error": "未配置任何 MCP server" });
        }
        let mut results = Vec::new();
        for n in &names {
            results.push(state.mcp.reconnect_status(n).await);
        }
        let all_ok = results
            .iter()
            .all(|r| r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
        return serde_json::json!({ "ok": all_ok, "results": results });
    }
    state.mcp.reconnect_status(server).await
}
mod augment;
use augment::augment_user_content;
#[cfg(test)]
pub(crate) use augment::is_skill_token;

/// 读取某会话的 LLM 配置：**模型覆盖优先**（子代理执行期参数），否则会话级模型，否则默认模型。
///
/// 模型选择因此是会话级属性：两个会话可同时使用不同模型；会话未显式指定（或指定的模型已失效）
/// 时行为与旧版全局选择逐一一致。
///
/// `model_override` 只由子代理路径传入（`subagent::run_single` 按类型/子代理默认/父会话三层算出），
/// 名字不可用时**回落正常链条并告警**：一个失效绑定不该让子代理彻底没模型可用。
async fn load_llm_config(
    state: &AppState,
    session_id: &str,
    model_override: Option<&str>,
) -> Option<LlmConfig> {
    let picked = model_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(
            |name| match crate::settings::model_by_name(&state.db, name) {
                Some(m) if m.is_usable() => Some(m),
                other => {
                    tracing::warn!(
                        session = %session_id,
                        wanted = %name,
                        found = other.is_some(),
                        "子代理模型覆盖不可用（已删或已停用），已回落默认链条"
                    );
                    None
                }
            },
        );
    let cfg = picked
        .or_else(|| crate::settings::active_model_for_session(&state.db, Some(session_id)))?;
    // 思考计划要在把字段移进 `LlmConfig` **之前**算：`Plan::from_model` 借用整个 cfg，
    // 而下面的结构体字面量会逐个 move 这些 String 字段。
    //
    // 归一责任全在 `crate::thinking`（等级按模型能力收敛 + 格式探测 + 预算按答案空间收敛），
    // 调用点不需要知道任何映射规则。
    let thinking = crate::thinking::Plan::from_model(&cfg);
    Some(LlmConfig {
        base_url: cfg.base_url,
        api_key: cfg.api_key,
        model: cfg.model,
        context_window: cfg.context_window,
        max_tokens: cfg.max_tokens,
        vision: cfg.vision,
        thinking,
        // 会话 id 由调用方（run_exec）按当前会话填充；此处是「与具体请求无关」的模型配置。
        session_id: String::new(),
    })
}

/// 「子代理协作」上下文段正文（**L6 宿主与会话胶水**）。
///
/// 编写纪律（同 system 段）：一条一行为、可判定；不复述 `spawn_subagent` 的工具
/// `description` 里已有的派发判据与参数形态（那段才是工具专属规则的归属地），
/// 本段只讲「为什么要派、汇总时要守什么」。
/// 本段与 `spawn_subagent` 由同一判据决定是否下发与注入（`subagents_dispatchable`），
/// 因此正文可以直接引用那个工具说明，不会出现「指了一份看不到的文档」。
///
/// 基调：**鼓励积极派发**。主 agent 若把可并行的探索/调研全部串行自己做，会拖长主上下文、
/// 浪费可并行的算力。故正文以「默认优先考虑派发」开篇。
const SUBAGENT_PROMPT_SECTION: &str = r#"**默认优先考虑派发**：把可并行的独立子任务交给子代理去做，而不是自己在主会话里逐个串行完成——子代理各有独立会话与全部工具，其探索过程不占用主会话上下文。

派发判据与用法见 `spawn_subagent` 的工具说明；可用子代理类型见下方清单。

汇总纪律：先完成不依赖子代理结果的部分再汇总，不要空等或反复轮询；结果以 JSON 回填（`ok`、`results[{run_id, name, status, session_id, result|error}]`），失败项含 `error`，**不要假装子任务成功**，也不要重复子代理已做过的工作。"#;

/// `mcp_reconnect` 的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
///
/// 与 [`subagent::tool_def_def`] 同理：统一以 `ToolDef` 列表形态参与工具装配。
/// 同一份定义只写一次——委托 [`mcp_reconnect_tool_def`]，不复制 schema 字面量。
pub(crate) fn mcp_reconnect_tool_def_def() -> common::ToolDef {
    common::ToolDef::from_json(&mcp_reconnect_tool_def().function)
}

/// `mcp_reconnect` 工具定义：让 agent 主动重连某个外部 MCP server。
///
/// 用于开发/调试 MCP：改完 server 代码后无需人工干预，agent 可自行「重连 → 调工具 → 看结果」
/// 循环；也用于会话中途某 server 掉线时的自救。（任务开始时本就会 `ensure_all_connected`，
/// 本工具补齐的是「**任务执行中途按需主动重连**」这一环。）
pub(crate) fn mcp_reconnect_tool_def() -> ToolSchema {
    ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": "mcp_reconnect",
            "description": "重新连接指定的外部 MCP server（先断开再连接），返回连接结果与可用工具清单。\
                             用于开发/调试 MCP server（改完代码后重连以加载新工具），或会话中途某 server \
                             掉线、或工具调用报「未知工具」而怀疑该 server 未连接时主动重连。\
                             也可传 server=\"*\" 依次重连全部已配置的 server。",
            "parameters": {
                "type": "object",
                "properties": {
                    "server": {"type": "string", "description": "MCP server 名称（mcp.json 中的键）；传 \"*\" 重连全部"}
                },
                "required": ["server"]
            }
        }),
    }
}

/// 「子代理协作」上下文段是否注入的**唯一判据**。
///
/// 三个条件缺一不可，且各有各的失效方式：
/// - `allow_subagents`：主会话才允许派发（子代理限深 1）；
/// - `has_runner()`：runner 未注册时该工具即使下发也只会失败；
/// - `!mode.blocked_at(cwd, TOOL_NAME)`：模式 roster 也可能把它挡掉（极简就是如此）。
///
/// 只判前两条（历史实现）会让提示词与请求的 `tools` 清单**自相矛盾**：教模型用
/// `spawn_subagent`，而这次请求里根本没有它。
///
/// 历史：曾还有一条 `policy.is_allowed(TOOL_NAME)`（项目级工具开关）。该机制已整份删除，
/// 而模式 roster 的这条判据本来就已覆盖「该工具到底会不会下发」。
///
/// 下发侧（[`build_tool_defs`] → `append_conditional_defs` + `apply_pipeline`）走的是
/// 「先无条件追加、再按 roster 过滤」，与本判据同值——`子代理协作段仅在工具真的会下发时注入`
/// 用合成模式交叉断言这两条路径必须给出同一答案。
fn subagents_dispatchable(
    allow_subagents: bool,
    mode: &crate::run_mode::RunMode,
    cwd: &str,
) -> bool {
    allow_subagents
        && crate::subagent::has_runner()
        // 模式 roster：极简的名单里没有 `spawn_subagent`，该工具因此不会下发。
        // 提示词教模型派子代理、而请求的 tools 里没有它，是最难归因的一类不一致。
        && !mode.blocked_at(cwd, crate::subagent::TOOL_NAME)
}

/// 结构化提示词：SystemPromptBuilder 分两层组装。
///
/// 返回 `(system, context)`：
/// - `system`：system 消息（身份 / 环境 / 行为规范分段），逐字节稳定。
///   固定文案来自**内置 `system-instruction.md`**（唯一来源，见 `system_instruction`）。
///   身份段可被 `.coder/system.md`（优先）、`.pi/system.md`（pi 兼容兜底）或
///   `<数据目录>/system.md`（最后兜底）覆盖（见 `identity::load`）；
///   追加指令来自 `.coder/system_append.md` / `.pi/system_append.md`（兜底全局）。
/// - `context`：**首轮 user 消息**（可用技能 / 项目规则 / 子代理协作），
///   空串表示不发该消息。
///
/// 工具清单**不进**任何文字段：模型经请求的 tools 字段（function call schema）原生获知。
/// `allow_subagents` 为 true、子代理 runner 已注册、**且 `spawn_subagent` 真的会下发**
/// （本工作区白名单放行）时，才追加「子代理协作」段到**上下文**。
/// `mode` 为只读时追加「运行模式」段（判据与 `tool_catalog::apply_pipeline` 同源），
/// 否则**一个字都不加**：默认模式描述一个不存在的限制只会让模型分神。
pub async fn build_system_prompt(
    cwd: &str,
    state: &AppState,
    allow_subagents: bool,
    mode: &crate::run_mode::RunMode,
) -> (String, String) {
    // 外部扩展开关：与 `build_tool_defs` 同一判据（`RunMode::external_at`）。
    // 它同时决定三件事：技能清单段、MCP 连接状态段、插件指令段——三者都是「外部来源的
    // 能力说明」，while 本轮不下发那些工具时留在上下文里只会让模型去试不存在的工具。
    let external = external_enabled(cwd, mode);
    // 技能清单：**与工具装配同一个作用域**（`skills::resolve_scope`）。这里若另判一次
    // （例如只读全局目录），模式专属技能会被列出却不被 `use_skill` 放行——本节与
    // `assemble_tool_defs` 必须算同一个集合。
    let skills = crate::skills::list_in_dirs(&crate::skills::resolve_scope(&state.db, cwd, mode));
    let identity = crate::identity::load(cwd);
    // 追加指令：`.coder/system_append.md`（优先）→ `.pi/system_append.md`（pi 兼容）→ 全局
    // `<数据目录>/system_append.md`（最后兜底）；紧跟在「## 身份与目标」段**之后**注入（「## 自定义指令」段）。
    let append = crate::identity::load_append(cwd);
    let mut builder = crate::system_prompt::SystemPromptBuilder::new(cwd)
        .with_skills(
            skills
                .iter()
                .map(|s| (s.name.clone(), s.description.clone())),
        )
        .with_identity(identity.as_deref());
    if let Some(text) = &append {
        builder = builder.with_post_role_append("自定义指令", text);
    }

    // 「子代理协作」段只在**真的能派发**时才注入。
    //
    // 判据必须含模式的 roster（见 [`subagents_dispatchable`]）：`allow_subagents` 只说明
    // 「这是主会话」，`has_runner()` 只说明「runner 已注册」，都不代表该工具会出现在本次
    // 请求的 tools 里——运行模式（极简的 roster）同样能把它挡掉。
    // 少了这条判据的症状很隐蔽：提示词用一整段教模型「默认优先派发子代理」，
    // 而工具清单里根本没有 `spawn_subagent`，模型要么反复试一个不存在的工具、要么
    // 反过来怀疑自己读错了上下文。
    let builder = if subagents_dispatchable(allow_subagents, mode, cwd) {
        // 子代理协作准则 + 可用子代理类型清单（仅元数据）；核心协作机制 → High（不因预算丢弃）
        let catalog = crate::agents::render_catalog(&crate::agents::collect(cwd));
        let body = format!("{SUBAGENT_PROMPT_SECTION}\n\n{catalog}");
        let mut b = builder;
        b.push_context_section_priority("子代理协作", &body, Priority::High);
        b
    } else {
        builder
    };
    // 项目规则：AGENTS.md + .coder/rules/ 自动载入（→ 上下文段，随工作区变化，不进 system）。
    // 规则是工作区硬约束 → High（不因预算丢弃）。
    let rules = crate::rules::collect(cwd);
    let mut builder = builder;
    builder.push_context_section_priority(
        "项目规则",
        &crate::rules::render(&rules),
        Priority::High,
    );

    // 工作区记忆索引（L7）：`.coder/memory/*.md|*.txt` 文件名 + 最后修改时间。
    // 只列清单不注入正文——内容可能很大（facts.md 达 ~100KB），模型按需 read_file。
    // 目录不存在或为空 → 空串 → 自动跳过该段。
    //
    // 目录里还有非 md/txt 条目时，追加一行如实列出（记忆段 Low）：模型光看记忆清单
    // 会误判目录构成，为确认「某文件在不在」而多发一次 list_dir——不超预算时给它确定答案。
    // 整段带 `render_memory_other_files` 的**标题行**，故不超 [`CONTEXT_BUDGET_CHARS`] 时
    // 逐字节与旧版一致；超预算丢弃时也不会留下没有清单的孤儿补充行（前缀稳定性不变）。
    let memory_items = crate::rules::collect_memory_index(cwd);
    let memory_extra =
        crate::rules::render_memory_other_files(&crate::rules::collect_memory_files(cwd));
    let memory_body = match (memory_items.is_empty(), memory_extra.is_empty()) {
        (true, true) => String::new(),
        (false, true) => crate::rules::render_memory_index(&memory_items),
        (true, false) => {
            format!("（`.coder/memory/` 下没有 `*.md` / `*.txt` 记忆文件）\n{memory_extra}")
        }
        (false, false) => format!(
            "{}{memory_extra}",
            crate::rules::render_memory_index(&memory_items)
        ),
    };
    if !memory_body.is_empty() {
        builder.push_context_section_priority("工作区记忆", &memory_body, Priority::Low);
    }

    // 工作区根目录一层清单**不再进上下文文字段**：它现在以一次 `list_dir` 的
    // **工具调用 + 结果**注入（见 `inject_workspace_files`）。这样模型看到的是一份
    // 与它自己调 list_dir 得到的结果**同形同源**的目录清单，而不是一段需要另作理解的散文。

    // MCP 连接状态：**只在存在未连接 server 时注入**（全连接时省略，避免噪音与无谓的动态内容）。
    // 目的：工具清单已移出 system、仅靠请求的 tools 字段传递——若某 server 未连接，其工具在
    // tools 字段里就是「不存在」。此段如实告知「哪些 server 未连接及原因」，模型据此判断该工具
    // 是「没连上」而非「不存在」，可主动调用 mcp_reconnect 自救（开发/调试 MCP 时尤其有用）。
    //
    // 模式不加载外部扩展时**整段省略**（并用词避开 MCP 字样）：那种模式下没有 mcp_reconnect，
    // 也没有任何外部工具，一段「哪些 server 未连上」只会把注意力引向本轮不存在的东西。
    let mcp_status = if external {
        state.mcp.status().await
    } else {
        Vec::new()
    };
    if !mcp_status.is_empty() {
        let mut lines: Vec<String> = Vec::new();
        let shown = mcp_status.len().min(MAX_MCP_STATUS_ROWS);
        for s in mcp_status.iter().take(shown) {
            let name = s.get("name").and_then(|v| v.as_str()).unwrap_or("?");
            let status = s.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let lifecycle = s
                .get("lifecycle")
                .and_then(|v| v.as_str())
                .unwrap_or("eager");
            let tools_n = s
                .get("tools")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            match status {
                "connected" => {
                    lines.push(format!("- {name}（{lifecycle}）：已连接，{tools_n} 个工具"))
                }
                "failed" => {
                    let err = s.get("error").and_then(|v| v.as_str()).unwrap_or("");
                    // 错误串可能带换行/超长堆栈：压成一行并截断，避免污染上下文段
                    let err = truncate_chars(
                        &err.split_whitespace().collect::<Vec<_>>().join(" "),
                        MAX_MCP_ERROR_CHARS,
                    );
                    lines.push(format!("- {name}（{lifecycle}）：连接失败——{err}"));
                }
                other => lines.push(format!("- {name}（{lifecycle}）：{other}（未连接）")),
            }
        }
        if mcp_status.len() > shown {
            lines.push(format!(
                "- （共 {} 个 server，此处仅列前 {shown} 个）",
                mcp_status.len()
            ));
        }
        let any_down = mcp_status
            .iter()
            .any(|s| !matches!(s.get("status").and_then(|v| v.as_str()), Some("connected")));
        if any_down {
            let body = format!(
                "以下外部 MCP server 未连接（工具清单仅通过请求的 tools 字段传递）：\n{}\n\n\
                 若你需要某 server 的工具但它未出现在可用工具列表中，可用 `mcp_reconnect` 主动重连。\n\
                 配置文件（全局 `<数据目录>/mcp.json`、项目级 `<工作区>/.coder/mcp.json`）外部修改后\
                 会被自动监测并热重载，无需重启进程。",
                lines.join("\n")
            );
            builder.push_context_section_priority("MCP 连接状态", &body, Priority::Low);
        }
    }

    // 插件指令片段：**注入 system prompt 的「工具插件」段**（描述「该怎么做」）。
    // 与工具的 description（描述「做什么」，随 tools 字段下发）分开：
    // 插件级一份 instructions 是行为规范，工具级 description 是能力说明。
    // 与 MCP 连接状态同样按 Low 处理（超预算整段丢弃，不挤占其它段）。
    // 模式不加载外部扩展时连拉都不拉（那句「工具名前缀是 ex__…」会把模型引向不存在的工具）。
    let plugin_instructions = if external {
        state.plugins.instruction_snippets().await
    } else {
        Vec::new()
    };
    if !plugin_instructions.is_empty() {
        let mut lines: Vec<String> = Vec::new();
        for (name, text) in &plugin_instructions {
            let text = truncate_chars(
                &text.split_whitespace().collect::<Vec<_>>().join(" "),
                MAX_PLUGIN_INSTRUCTION_CHARS,
            );
            lines.push(format!("- {name}：{text}"));
        }
        lines.push(
            "上述指令来自工具插件（其工具名前缀为 `ex__<插件名>__<工具名>`），描述如何使用这些工具；\
             具体某个工具做什么见该工具的 description。"
                .to_string(),
        );
        builder.push_context_section_priority("工具插件", &lines.join("\n"), Priority::Low);
    }

    // 运行模式段（**仅非默认模式**）：与「工具是否下发」同一判据（`mode`）。
    // 默认模式整段缺席 → 绝大多数任务的 system/context 逐字节不变（不吃前缀缓存）。
    // 放在工具段之后：模型先看到自己有什么工具，再看到「本次任务不许用其中哪些」。
    //
    // `notice_at(cwd)` 会取该模式的**专属系统指令**（内置 `modes.rs` 的 prompt / 工作区
    // `.coder/modes/*.md` 的正文）——这是「模式 = 一种工作方式」的落地处。
    // 该段**只注入 context**，绝不碰身份段与「核心指令」/「工程事实」两段
    //（外部调研结论：模式 prompt 覆盖行为内核是已知反模式）。
    if let Some(notice) = mode.notice_at(cwd) {
        builder.push_context_section_priority("运行模式", &notice, Priority::High);
    }

    // 工作区目录不存在段（**仅目录确实不在时**）：只读模式的说明只讲「不许写」，
    // 不讲「为什么」——模型会把它当成用户设的偏好，于是换个工具继续试，或去猜
    // 「是不是权限不够」。这里必须把物理事实说清：相对路径的基准没了。
    if !crate::workspaces::dir_exists(cwd) {
        let shown = cwd.trim().replace('\\', "/");
        builder.push_context_section_priority(
            "工作区",
            &format!(
                "本会话的工作目录 `{shown}` **不存在**（被删除、改名，或所在盘未挂载）。\
                 它既是相对路径的基准，也是执行命令的起始目录，因此文件读写与命令执行都不会成功；\
                 本次任务已被强制为只读模式。\n\
                 不要试图创建这个目录、也不要改用其它绝对路径绕过——那样只是把内容写到无人预期的地方。\
                 请直接告诉用户「工作区目录已不存在」，并说明需要在电脑上重新指定工作区\
                 （新建任务时选择目录，或恢复该目录后重开会话）。"
            ),
            Priority::High,
        );
    }

    (builder.build_system(), builder.build_context())
}

mod chat_event;

pub use chat_event::ChatEvent;

/// 阶段三：按 `calls` 原始顺序统一广播 ToolResult + 落库 + 回填 `messages`/`msg_ids`。
///
/// 使 **DB 行顺序与 `calls` 顺序严格一致**——否则历史重建时 tool 结果的先后会漂移，
/// 与 assistant 声明的调用顺序对不上。
///
/// 返回 `false` 表示广播失败（DB 故障），调用方应以 error 收尾。
#[allow(clippy::too_many_arguments)]
fn persist_tool_results(
    state: &AppState,
    session_id: &str,
    sink: &RunSink,
    calls: &[crate::llm::ToolCall],
    results: &[Option<serde_json::Value>],
    elapsed: &[u64],
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    // 本批工具结果产出的图片（工具名 + 图片），**收集到整批 tool 结果之后统一追加**。
    //
    // 为什么不能在产出它的那条 tool 结果后就地追加：图片只能随 user 消息投喂，而
    // 「assistant(tool_calls) → 连续 tool 结果」必须配成连续块——并行批次里第 k 个调用
    // 返回图片时，就地追加会发出 `assistant(3 调用) → tool → tool → user(图片) → tool`，
    // 上游按块校验直接 400「tool calls and tool results do not match」（实测 2026-09-28：
    // 图片行落库 11ms 后的下一次请求即被拒，此后 12 次重试全败）。
    let mut pending_images: Vec<(String, Vec<ImagePart>)> = Vec::new();
    for (i, call) in calls.iter().enumerate() {
        let tool_name = call.function.name.clone();
        let mut result_val = results[i]
            .clone()
            .unwrap_or_else(|| serde_json::json!({"ok": false, "error": "工具执行结果缺失"}));
        // 耗时注入结果 JSON（入库持久化），事件另带 elapsed_ms（实时显示）
        if let Some(obj) = result_val.as_object_mut() {
            obj.insert("duration_ms".into(), serde_json::json!(elapsed[i]));
        }
        // read_file 读取图片（模型支持图片输入）时结果带 `images`：把图片从工具结果文本中
        // 摘出（避免 base64 灌进 tool 结果导致 DB/文本爆炸），改由整批之后的 user 消息作多模态输入投喂。
        let tool_images: Vec<ImagePart> = result_val
            .as_object_mut()
            .and_then(|obj| obj.remove("images"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let result_text = cap_tool_result_text(
            serde_json::to_string_pretty(&result_val).unwrap_or_default(),
            &tool_name,
        );
        // **先落库，后广播**（顺序不可颠倒）。
        //
        // 为什么：`emit` 在 DB 故障时返回 false，调用方随即 `return None` 终止任务。
        // 旧顺序（广播 → 入库）下，广播失败时该轮 tool 结果**永远不入库**，而 assistant
        // 的 tool_calls 已在 `run_exec` 里落库 → DB 留下永久「有调用无结果」缺口，
        // 前端表现为工具卡停在无结论状态、重开会话只剩助手一句空声明。
        // 反转为「先入库再广播」后：DB 配对完整，广播失败只损失一次 UI 通知
        // （SSE 订阅端可从 DB 重放补齐），不会破坏历史。
        //
        // 原始 args 入库（不含注入的 cwd），刷新/重开会话后前端仍能显示命令摘要。
        let tool_msg_id = match state.db.insert_message(
            session_id,
            NewMessage::tool_result(&call.id, &tool_name, &call.function.arguments, &result_text),
        ) {
            Ok(m) => Some(m.id),
            Err(e) => {
                // 入库失败：内存 messages 仍回填，但 DB 会缺这一行 tool 结果，
                // 下次会话由 `heal_orphan_tool_calls` / `backfill_dangling_tool_results` 自愈；
                // 此处告警便于排查 DB 故障。
                tracing::error!(
                    call_id = %call.id,
                    tool = %tool_name,
                    "tool 结果入库失败（DB 故障？），下次会话将自愈游离消息: {e}"
                );
                None
            }
        };
        if !sink.emit(&ChatEvent::ToolResult {
            call_id: call.id.clone(),
            tool: tool_name.clone(),
            result: result_text.clone(),
            elapsed_ms: elapsed[i],
        }) {
            return false; // DB 故障：以 error 收尾（结果已入库，配对完整）
        }
        if !sink.emit(&ChatEvent::BlockDone {
            block_id: format!("run:{}:tool:{}", sink.run_id(), call.id),
            block_type: "tool".into(),
            status: if result_val.get("ok").and_then(|v| v.as_bool()) == Some(false) { "error".into() } else { "done".into() },
            data: serde_json::json!({"call_id": call.id, "tool": tool_name, "result": result_text, "elapsed_ms": elapsed[i]}),
            error: None,
        }) {
            return false; // DB 故障：以 error 收尾（结果已入库，配对完整）
        }
        messages.push(ChatMessage {
            role: "tool".into(),
            content: Some(result_text),
            tool_calls: None,
            tool_call_id: Some(call.id.clone()),
            images: Vec::new(),
        });
        msg_ids.push(tool_msg_id);
        // 工具结果携带图片（read_file 读图 / 截图）：图片只能随 user 消息作多模态输入
        // 投喂（tool 角色消息不能带图），收集起来等整批 tool 结果入座后再追加。
        if !tool_images.is_empty() {
            pending_images.push((tool_name, tool_images));
        }
    }
    // 整批 tool 结果已入座，此时追加图片消息才不会切断「assistant(tool_calls) → 连续 tool
    // 结果」的配对。逐条落库并 push（与 tool 结果同序），保证 msg_ids 与 messages 仍严格等长。
    if !pending_images.is_empty() {
        for (tool_name, tool_images) in pending_images {
            let note = format!("[工具 {tool_name} 返回图片，以下为图片内容]",);
            let img_msg_id = state
                .db
                .insert_message(
                    session_id,
                    NewMessage {
                        role: "user",
                        content: Some(&note),
                        images: Some(&serde_json::to_string(&tool_images).unwrap_or_default()),
                        // 标成工具图片：这是它与用户上传的图**唯一**的结构化区别，
                        // 保留上限据此只回收前者（用户上传的图丢了回不来）。
                        kind: Some(crate::db::TOOL_IMAGE_MESSAGE_KIND),
                        ..NewMessage::default()
                    },
                )
                .ok()
                .map(|m| m.id);
            messages.push(ChatMessage {
                role: "user".into(),
                content: Some(note),
                tool_calls: None,
                tool_call_id: None,
                images: tool_images,
            });
            msg_ids.push(img_msg_id);
        }
        // 回收超出上限的工具图片（单张全屏截图 base64 实测约 4.98 MB）。
        // 当场做、不等小时级维护：一次连拍几十张的任务会先把库撑起来。
        if let Err(e) = state.db.prune_tool_images(session_id) {
            tracing::warn!(session = %session_id, "工具图片回收失败（下轮维护重试）: {e:#}");
        }
        // **内存历史也要跟上**：发给模型的是 `messages`，不是库。只回收库里而不清内存，
        // 本 run 剩下的每一轮仍然会带上全部历史截图（几十 MB 的请求体）。
        // 判据取自库里的 `kind`：`ChatMessage` 没有 kind，用正文前缀去认会在改文案时
        // 静默失效，还有把**用户上传**的图一起清掉的风险（那些不在这张表里，天然不会被波及）。
        match state.db.tool_image_states(session_id) {
            Ok(states) => {
                for (i, m) in messages.iter_mut().enumerate() {
                    if m.images.is_empty() {
                        continue;
                    }
                    let Some(id) = msg_ids.get(i).copied().flatten() else {
                        continue;
                    };
                    if states.iter().any(|(sid, kept)| *sid == id && !*kept) {
                        m.images.clear();
                    }
                }
            }
            Err(e) => {
                tracing::warn!(session = %session_id, "读取工具图片状态失败（本轮仍会带着已回收的旧图）: {e:#}")
            }
        }
    }
    true
}

#[cfg(test)]
mod tests;
