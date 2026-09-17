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
//! - `system_prompt`：SystemPromptBuilder 结构化系统提示词（固定文案来自内置 system-instruction.xml）
//! - `system_instruction`：内置系统指令 XML 的解析（source of truth）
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
    run_dispatch(state, run_id, true).await
}

/// 子代理入口：由 `subagent::SubagentRunner` 包装调用。
/// `allow_subagents = false` → 不注册 spawn_subagent 工具，子代理不能再派生子代理（限深 1）。
pub async fn run_subagent(state: SharedState, run_id: String) -> Option<String> {
    run_dispatch(state, run_id, false).await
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
                run_subagent(st, rid).await;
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
            if let Err(e) = state.db.finish_run(&run_id, "error", Some(&detail)) {
                tracing::error!(run = %run_id, "panic 后终态落库失败: {e:#}");
            }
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
async fn run_dispatch(state: SharedState, run_id: String, allow_subagents: bool) -> Option<String> {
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
                let _ = state.db.finish_run(&run_id, "error", Some("保存消息失败"));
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
    let new_run =
        match state
            .runs
            .create_with_mode(session_id, &next.content, None, next.images.as_deref())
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

/// 任务终态收尾：广播终态事件（done/cancelled）→ DB 终态落库 → **推进会话队列** → 释放活跃 entry。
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
    if let Err(e) = state.db.finish_run(run_id, status, error.as_deref()) {
        tracing::error!(run = %run_id, "任务终态落库失败: {e:#}");
    }
    tracing::info!(run = %run_id, status, "任务结束");
    // **释放本 run 的活跃 entry 必须先于队列推进**：`promote_queued_run` 的第一道守卫是
    // 「本会话已有活跃 run 则让位」（`active_run_for_session` 读的是**内存 entry**），
    // 若 entry 未释放就推进，新任务会被这道守卫静默跳过——队列永远不动、标记一直亮着。
    state.runs.finish(run_id);
    // 任务终态后：若该会话队列还有待执行任务，自动提交下一个（FIFO）。
    promote_queued_run(state, session_id, allow_subagents);
    text
}

/// 供 mock 回复列出的可用工具名单：与真实下发**同源**地汇总全部工具
/// （内置 + MCP + 插件 + 条件性内置），再按项目级开关过滤，去重排序。
///
/// 为何必须同源：mock 回复是用户配置工具开关后的第一处可见反馈。若它与真实下发
/// 各写一份装配逻辑（历史形态），改一处忘另一处就会让「列出的工具」与「实际可调用
/// 的工具」不一致——用户据此判断开关是否生效，不一致即误导。
///
/// 注释：`allow_subagents` 与子代理 runner 状态参与条件性工具（use_skill /
/// spawn_subagent / mcp_reconnect）的取舍，与真实下发保持同一判据；
/// `vision` 同理参与电脑控制工具的取舍。
async fn collect_available_tool_names(
    state: &AppState,
    cwd: &str,
    allow_subagents: bool,
    vision: bool,
) -> Vec<String> {
    let skills_dir = crate::skills::resolve_dir(&state.db);
    let skill_names: Vec<String> = crate::skills::list(&skills_dir)
        .into_iter()
        .map(|s| s.name)
        .collect();
    let mut defs = state.tools.all_defs();
    defs.extend(state.mcp.tool_defs().await);
    defs.extend(state.plugins.tool_defs().await);
    crate::tool_catalog::append_conditional_defs(
        &mut defs,
        &skill_names,
        allow_subagents,
        crate::subagent::has_runner(),
        vision,
    );
    let policy = state.tool_policy.policy_for(cwd);
    let mut names: Vec<String> = policy
        .filter_defs(defs)
        .into_iter()
        .map(|d| d.name)
        .collect();
    // 外部工具可能同时出现在两条来源里，去重后排序，给出确定性的清单
    names.sort();
    names.dedup();
    names
}

async fn run_exec(
    state: &SharedState,
    session_id: &str,
    user_content: &str,
    sink: &RunSink,
    allow_subagents: bool,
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

    // MCP：任务开始时确保 lazy / 此前失败的 server 已连接（本轮才能注入其工具）
    state.mcp.ensure_all_connected().await;
    // 插件：任务开始时重试未连接的插件（连接失败不阻塞本轮，只是该插件工具缺席）
    state.plugins.ensure_all_connected().await;

    // 未配置 LLM → mock 回复，保证开箱可跑
    let llm_cfg = load_llm_config(state, session_id).await;
    let Some(mut cfg) = llm_cfg else {
        // 工具清单与真实下发**同源**（同一函数）：mock 回复是用户配置工具开关后的第一处
        // 可见反馈，若这里列出被禁工具、或漏掉条件性工具，用户会以为开关没生效/工具缺失
        // （而真实请求里两者并不一致）。
        //
        // `vision=false`：未配置模型时无从得知图像能力，与真实下发保持同一保守取值
        // （不列出一套无法使用的电脑控制工具）。
        let tools = collect_available_tool_names(state, &cwd, allow_subagents, false).await;
        let policy = state.tool_policy.policy_for(&cwd);
        let reply = format!(
            "[mock 模式] 未配置 LLM。会话工作目录: {cwd}\n已注册工具: {}{}",
            if tools.is_empty() {
                "(无)".into()
            } else {
                tools.join(", ")
            },
            if policy.is_enabled() {
                let scope = match policy.scope() {
                    crate::tool_policy::Scope::Project => "项目级",
                    crate::tool_policy::Scope::Global => "全局级",
                };
                format!(
                    "\n（{scope}工具开关已生效：模式 {:?}，已禁用 {} 个内置工具。详见设置页「工具」分区）",
                    policy.mode(),
                    policy.disabled_builtin().len()
                )
            } else {
                String::new()
            }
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

    let mut defs = state.tools.all_defs();
    defs.extend(state.mcp.tool_defs().await);
    defs.extend(state.plugins.tool_defs().await);
    let skills_dir = crate::skills::resolve_dir(&state.db);
    let skill_names: Vec<String> = crate::skills::list(&skills_dir)
        .into_iter()
        .map(|s| s.name)
        .collect();
    // 条件性内置工具（use_skill / spawn_subagent / mcp_reconnect / 电脑控制）也并入 defs，
    // 使它们与其余工具同处一条流水线，能被项目级工具开关统一过滤。
    // `cfg.vision`：电脑控制工具仅对支持图片输入的模型可见（截图对非图像模型无意义）。
    crate::tool_catalog::append_conditional_defs(
        &mut defs,
        &skill_names,
        allow_subagents,
        crate::subagent::has_runner(),
        cfg.vision,
    );
    // **项目级工具开关（下发侧收口）**：按 `.coder/tools.json` 剔除被禁工具。
    //
    // 位置刻意选在 `get_or_build` **之前**：该缓存以传入的 `defs` 为键，过滤后
    // defs 变化 → 缓存键变化 → 自动产出新快照。若在缓存之后过滤，会出现「改了策略
    // 却拿到旧 schema 快照」的陈旧读。
    //
    // 只做这一步是不够的——执行分发（run_dispatch 的工具分发分支）与本清单是两套
    // 独立实现，必须在那里同样判定，否则模型幻觉出被禁工具名照样能执行。
    let policy = state.tool_policy.policy_for(&cwd);
    let defs = policy.filter_defs(defs);
    if policy.is_enabled() {
        let disabled = policy.disabled_builtin();
        tracing::info!(
            run = %sink.run_id(),
            cwd = %cwd,
            mode = ?policy.mode(),
            scope = ?policy.scope(),
            disabled_builtin = ?disabled,
            tools = defs.len(),
            "工具开关生效：按工作区配置收敛可用工具"
        );
    }
    // 工具集合稳定时复用同一份 schema；MCP/插件连接或 manifest 变化时自动生成新快照。
    // Arc 在本 run 内保持不变，避免管理 API 中途变更工具导致同一请求序列不一致。
    let schemas = state.tool_schema_cache.get_or_build(
        defs,
        &skill_names,
        allow_subagents,
        crate::subagent::has_runner(),
    );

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
        build_system_prompt(&cwd, state, allow_subagents, cfg.vision).await;
    let mut messages: Vec<ChatMessage> = vec![ChatMessage {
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
    // 判据：历史中已存在 `kind='context'` 的消息 → 已注入过，跳过（重启/多轮不重复）。
    // 用**结构化标记**而非正文前缀嗅探：用户粘贴 `⟦ctx⟧` 开头的文本不会被误判为已注入。
    let already_injected = history
        .iter()
        .any(|m| m.kind.as_deref() == Some(CONTEXT_KIND))
        || state.db.has_context_message(session_id).unwrap_or(false);
    if !context_text.is_empty() && !already_injected {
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
    }
    let mut summary_messages: Vec<(ChatMessage, i64)> = Vec::new();
    let mut body_messages: Vec<(ChatMessage, i64)> = Vec::new();
    for m in &history {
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
    // 先从持久化的子任务记录重建完整 spawn_subagent 结果：子任务已完成、但父进程
    // 尚未来得及写 tool result 时，不能把它们误当成普通孤儿而再次派发。
    recover_subagent_results(
        state,
        session_id,
        sink.run_id(),
        &mut messages,
        &mut msg_ids,
    );
    // 读取侧自愈：修复历史中「有 tool_calls 无对应结果」的孤儿消息。
    // 旧版本在客户端断开 / 进程终止时可能把孤儿写进 DB（见 backfill_dangling_tool_results 注释），
    // 重开会话时上游会校验并返回 400「tool calls and tool results do not match」。
    heal_orphan_tool_calls(&mut messages, &mut msg_ids);
    // 最后一条 user 刚插入过，去掉重复拼接（历史里已包含）

    // 最后一条 user 是刚入库的原文；发给 LLM 时替换为带 @文件/@技能 上下文的增强版
    if let Some(m) = messages.iter_mut().rev().find(|m| m.role == "user") {
        if m.content.as_deref() == Some(user_content) {
            m.content = Some(augment_user_content(state, &cwd, user_content));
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

    let max_iterations = crate::settings::max_iterations_opt(&state.db);
    // 溢出/中断自恢复标记：整轮对话内仅允许「强制压缩后重试」一次
    let mut recovered_once = false;
    // 输出截断（finish_reason=length）自动续写标记：整轮对话内仅允许一次
    let mut continued_once = false;
    // 空轮（无工具调用且无正文）追问标记：整轮对话内仅允许一次，防止与模型互相空转
    let mut empty_round_retried = false;
    // 诊断计数：达到迭代上限时用于判断是否陷入「工具反复失败」的循环，给出可操作建议
    let mut tool_rounds: usize = 0;
    let mut tool_failures: usize = 0;
    // 实际已执行的轮数。上限为 `None`（设置 0 = 不限制）时此循环不设硬上限，
    // 仅靠取消信号 / 正常收尾 / 各条错误路径退出——用户显式选择「无限」即表示
    // 接受「由模型自己停下来」，不应再被一个隐藏常量截断。
    let mut iterations: usize = 0;

    loop {
        if let Some(limit) = max_iterations {
            if iterations >= limit {
                // 仅当**确实**用尽上限时才报「达到最大迭代次数」，
                // 避免把「无限模式下的正常退出」误报成超限。
                break;
            }
        }
        iterations += 1;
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
        if !inject_pending_inputs(state, session_id, &cwd, sink, &mut messages, &mut msg_ids) {
            return None; // DB 故障：以 error 收尾
        }
        let (message, finish_reason, usage) = match stream_round(
            state,
            &cfg,
            session_id,
            &mut messages,
            &mut msg_ids,
            &schemas,
            sink,
            &mut recovered_once,
        )
        .await
        {
            Some(m) => m,
            None => return None, // DB 故障或错误已上报
        };
        let truncated = finish_reason.as_deref() == Some("length");

        if let Some(calls) = &message.tool_calls {
            if !calls.is_empty() {
                // 截断的工具调用参数不可信（JSON 可能被切断）：不执行，提示模型精简后重发（整轮限一次）
                if truncated {
                    if continued_once {
                        let msg = "模型输出因 max_tokens 上限被截断（finish_reason=length），工具调用不完整，已停止。请调大模型 max_tokens 配置后重试";
                        let _ = sink.emit(&ChatEvent::error(msg));
                        return None;
                    }
                    continued_once = true;
                    tracing::warn!(
                        "工具调用输出被截断（finish_reason=length），丢弃不完整调用并提示模型重发"
                    );
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(TRUNCATION_HINT.into()),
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
                let tool_ctx = crate::tools::ToolContext::new(cwd.clone(), cfg.vision)
                    .with_cancel(sink.cancel_receiver());
                let mut prepared_args: Vec<serde_json::Value> = Vec::with_capacity(calls.len());
                for call in calls {
                    let args: serde_json::Value = serde_json::from_str(&call.function.arguments)
                        .unwrap_or(serde_json::json!({}));
                    if !sink.emit(&ChatEvent::ToolStart {
                        call_id: call.id.clone(),
                        tool: call.function.name.clone(),
                        args: args.clone(),
                    }) {
                        return None; // DB 故障：以 error 收尾
                    }
                    if !sink.emit(&ChatEvent::BlockStart {
                        block_id: format!("run:{}:tool:{}", sink.run_id(), call.id),
                        block_type: "tool".into(),
                        parent_id: None,
                        status: "running".into(),
                        data: serde_json::json!({"call_id": call.id, "tool": call.function.name, "args": args}),
                    }) {
                        return None; // DB 故障：以 error 收尾（非连接断开，任务不再被客户端影响）
                    }
                    prepared_args.push(args);
                }

                // 是否按子代理派发：仅主会话（allow_subagents）注册了该工具；
                // 子代理会话（allow=false）即便 LLM 幻觉调用也走普通工具路径报错，保证限深 1。
                //
                // 同时叠加项目级工具开关：`spawn_subagent` 被禁用时不再走并发派发路径
                // （那条路径不经过下方的主判定，若不在此处拦截就会成为绕过点）。
                let subagent_denied = tool_policy_deny(state, &cwd, crate::subagent::TOOL_NAME);
                let is_subagent = |name: &str| {
                    allow_subagents
                        && subagent_denied.is_none()
                        && resolve_builtin_tool(name) == Some(crate::subagent::TOOL_NAME)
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
                    // 子代理执行失败兜底结果（JoinSet 任务 panic/取消时不会被覆盖）
                    results[i] = Some(serde_json::json!(
                        {"ok": false, "error": "子代理派发任务异常终止（panic/取消）"}
                    ));
                    let args = prepared_args[i].clone();
                    let state2 = state.clone();
                    let session_id2 = session_id.to_string();
                    let parent_run_id = sink.run_id().to_string();
                    let parent_tool_call_id = call.id.clone();
                    let cwd2 = cwd.clone();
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
                                                crate::subagent::SubagentEvent::Start { run_id, name, description, agent, agent_explicit, warnings, task, session_id } => {
                                                    let legacy = ChatEvent::SubagentStart {
                                                        run_id: run_id.clone(),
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
                                                            "run_id": run_id, "name": name, "task": task,
                                                            "description": description, "agent": agent,
                                                            "agent_explicit": agent_explicit, "warnings": warnings,
                                                            "session_id": session_id,
                                                        }),
                                                    }) { break; }
                                                    legacy
                                                }
                                                crate::subagent::SubagentEvent::Done { run_id, name, status, summary } => {
                                                    let legacy = ChatEvent::SubagentDone { run_id: run_id.clone(), name: name.clone(), status: status.clone(), summary: summary.clone() };
                                                    let block_status = if status == "done" { "done" } else { "error" };
                                                    if !sink2.emit(&ChatEvent::BlockDone {
                                                        block_id: format!("run:{}:subagent:{}", sink2.run_id(), run_id),
                                                        block_type: "subagent".into(), status: block_status.into(),
                                                        data: serde_json::json!({"run_id": run_id, "name": name, "summary": summary}), error: None,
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
                            // **项目级工具开关（执行侧收口）**：与下发侧同源判定。
                            //
                            // 为什么两处都要拦：本宿主的下发清单与执行分发是两套独立实现，
                            // 执行侧只看工具名能否被某个分支匹配。模型完全可能幻觉出被禁的
                            // 工具名（尤其是它上一轮还见过该工具时），只过滤下发清单会留下
                            // 「眼不见但手仍可及」的旁路。
                            //
                            // 归一化**必须先于**判定：下方 `normalize_fs_tool_name` 会把
                            // `run-command` / `Run_Command` / `read_file_tool` 等幻觉变体映射回
                            // 规范名。若先判定再归一化，用变体名即可绕过黑名单。
                            if let Some(reason) = tool_policy_deny(state, &cwd, &tool_name) {
                                tracing::warn!(
                                    run = %sink.run_id(),
                                    tool = %tool_name,
                                    "已被项目级工具开关禁用，拒绝执行"
                                );
                                Err(reason)
                            } else {
                            match resolve_builtin_tool(&tool_name) {
                                Some("use_skill") => Ok(serde_json::to_value(
                                    crate::skills::execute_use_skill(&state.db, &args),
                                )
                                .unwrap_or_default()),
                                Some("mcp_reconnect") => Ok(run_mcp_reconnect(state, &args).await),
                                Some(name) if name == crate::plan::TOOL_NAME => Ok(crate::plan::execute(&args)),
                                Some(name) if crate::goal::tool_name(name).is_some() => Ok(crate::goal::execute(&state.db, session_id, crate::goal::tool_name(name).unwrap_or(name), &args)),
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
                                            .call_by_full_name(&tool_name, &args, session_id, &cwd)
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
                                                Ok(state.tools.execute(&resolved, args, &tool_ctx).await)
                                            }
                                        }
                                    }
                                }
                            }
                            }
                        } => r,
                    };
                    elapsed[i] = started.elapsed().as_millis() as u64;
                    results[i] = Some(result.unwrap_or_else(
                        |e| serde_json::json!({"ok": false, "error": e.to_string()}),
                    ));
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

                // 阶段三：按 calls 原始顺序统一 emit ToolResult + 入库 + 回填消息
                for (i, call) in calls.iter().enumerate() {
                    let tool_name = call.function.name.clone();
                    let mut result_val = results[i].clone().unwrap_or_else(
                        || serde_json::json!({"ok": false, "error": "工具执行结果缺失"}),
                    );
                    // 耗时注入结果 JSON（入库持久化），事件另带 elapsed_ms（实时显示）
                    if let Some(obj) = result_val.as_object_mut() {
                        obj.insert("duration_ms".into(), serde_json::json!(elapsed[i]));
                    }
                    // read_file 读取图片（模型支持图片输入）时结果带 `images`：把图片从工具结果文本中
                    // 摘出（避免 base64 灌进 tool 结果导致 DB/文本爆炸），改由随后的 user 消息作多模态输入投喂。
                    let tool_images: Vec<ImagePart> = result_val
                        .as_object_mut()
                        .and_then(|obj| obj.remove("images"))
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    let result_text = cap_tool_result_text(
                        serde_json::to_string_pretty(&result_val).unwrap_or_default(),
                        &tool_name,
                    );
                    // 诊断计数：本轮的失败工具（ok==false）用于退出时的循环判定
                    if result_val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                        tool_failures += 1;
                    }
                    if !sink.emit(&ChatEvent::ToolResult {
                        call_id: call.id.clone(),
                        tool: tool_name.clone(),
                        result: result_text.clone(),
                        elapsed_ms: elapsed[i],
                    }) {
                        return None; // DB 故障：以 error 收尾
                    }
                    if !sink.emit(&ChatEvent::BlockDone {
                        block_id: format!("run:{}:tool:{}", sink.run_id(), call.id),
                        block_type: "tool".into(),
                        status: if result_val.get("ok").and_then(|v| v.as_bool()) == Some(false) { "error".into() } else { "done".into() },
                        data: serde_json::json!({"call_id": call.id, "tool": tool_name, "result": result_text, "elapsed_ms": elapsed[i]}),
                        error: None,
                    }) {
                        return None; // DB 故障：以 error 收尾
                    }
                    // 原始 args 入库（不含注入的 cwd），刷新/重开会话后前端仍能显示命令摘要
                    let tool_msg_id = match state.db.insert_message(
                        session_id,
                        NewMessage::tool_result(
                            &call.id,
                            &tool_name,
                            &call.function.arguments,
                            &result_text,
                        ),
                    ) {
                        Ok(m) => Some(m.id),
                        Err(e) => {
                            // 入库失败：本轮消息仍继续（内存 messages 已回填），但 DB 会留下孤儿 tool 结果，
                            // 下次会话将靠 heal_orphan_tool_calls 自愈；此处告警便于排查 DB 故障。
                            tracing::error!(
                                call_id = %call.id,
                                tool = %tool_name,
                                "tool 结果入库失败（DB 故障？），下次会话将自愈游离消息: {e}"
                            );
                            None
                        }
                    };
                    messages.push(ChatMessage {
                        role: "tool".into(),
                        content: Some(result_text),
                        tool_calls: None,
                        tool_call_id: Some(call.id.clone()),
                        images: Vec::new(),
                    });
                    msg_ids.push(tool_msg_id);
                    // 工具结果携带图片（read_file 读图）：附一条 user 消息作多模态输入，
                    // 模型方能真正「看到」图片（tool 角色消息不能带图）。
                    if !tool_images.is_empty() {
                        let note = format!("[工具 {tool_name} 返回图片，以下为图片内容]",);
                        let img_msg_id = state
                            .db
                            .insert_message(
                                session_id,
                                NewMessage {
                                    role: "user",
                                    content: Some(&note),
                                    images: Some(
                                        &serde_json::to_string(&tool_images).unwrap_or_default(),
                                    ),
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
                }
                tool_rounds += 1;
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
        if message.content.as_deref().unwrap_or("").trim().is_empty() && !truncated {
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

        // 无工具调用 → 最终回答（delta 已在流式阶段实时转发，此处不再重复发送）
        let text = message.content.unwrap_or_default();
        // 最终回答被截断：自动续写一次（把已输出文本留在上下文，让模型接着说）；再截断则明确告知
        if truncated {
            if !continued_once {
                continued_once = true;
                tracing::warn!("最终回答被截断（finish_reason=length），自动提示模型继续");
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: Some(text.clone()),
                    tool_calls: None,
                    tool_call_id: None,
                    images: Vec::new(),
                });
                messages.push(ChatMessage {
                    role: "user".into(),
                    content: Some(TRUNCATION_HINT.into()),
                    tool_calls: None,
                    tool_call_id: None,
                    images: Vec::new(),
                });
                msg_ids.push(None);
                msg_ids.push(None);
                continue;
            }
            let _ = sink.emit(&ChatEvent::error(
                "模型输出因 max_tokens 上限被截断（finish_reason=length），回复可能不完整。请调大模型 max_tokens 配置",
            ));
        }
        let assistant_msg = state.db.insert_message(
            session_id,
            NewMessage {
                role: "assistant",
                content: Some(&text),
                ..NewMessage::default()
            },
        );
        persist_usage(state, usage.as_ref(), assistant_msg.as_ref().ok());
        return Some(text);
    }

    // 走到这里说明循环是因为「用尽迭代上限」而退出的（其他退出路径都带 return）。
    // `max_iterations` 为 None 时循环只可能被 return 退出，故此处必有 Some。
    let msg = match max_iterations {
        Some(limit) => iteration_limit_message(limit, tool_rounds, tool_failures),
        None => format!(
            "迭代循环异常退出（当前为「不限制」模式，已执行 {iterations} 轮，\
             本轮共 {tool_rounds} 轮工具调用、{tool_failures} 次失败）。"
        ),
    };
    let _ = sink.emit(&ChatEvent::error(msg));
    None
}

/// 达到迭代上限时的诊断信息（纯函数，便于单测）。
///
/// 只说「达到最大迭代次数」对用户毫无帮助：200 轮通常意味着模型陷入**重复失败的循环**
/// （同类工具反复报错、或反复试探同一路径）。这里给出轮数/失败数统计与可操作建议，
/// 让用户知道下一步该做什么（调大上限 / 缩小任务 / 检查工具为何失败）。
fn iteration_limit_message(
    max_iterations: usize,
    tool_rounds: usize,
    tool_failures: usize,
) -> String {
    let mut msg = format!(
        "达到最大迭代次数（{max_iterations}），任务已停止。\n\
         本轮共执行 {tool_rounds} 轮工具调用，其中 {tool_failures} 次工具返回失败。"
    );
    // 失败占比高 → 大概率是「模型与工具反复较劲」的循环，而非任务本身超长
    let looks_like_loop = tool_rounds > 0 && tool_failures * 2 >= tool_rounds;
    if looks_like_loop {
        msg.push_str(
            "\n看起来模型在反复调用失败的工具（失败占比过半）。建议：\n\
             • 检查上一次工具报错的具体原因（如路径/参数/权限/命令语法）并直接纠正\n\
             • 或把任务拆小、明确告知期望的产物，避免模型盲目试探",
        );
    } else {
        msg.push_str(
            "\n任务可能确实较大。建议：\n\
             • 若任务未完成，可发送「继续」让模型接着做（已完成的进度保留在上下文中）\n\
             • 或调大设置项 max_iterations 后重试\n\
             • 也可把任务拆成若干更小的步骤逐个完成",
        );
    }
    msg
}

// ---------------------------------------------------------------------------
// 流式 LLM 调用与溢出自恢复
// ---------------------------------------------------------------------------

/// 一轮流式 LLM 调用：Delta 实时转发前端，折叠出最终 (ChatMessage, finish_reason, usage)（含 usage 日志与 Usage 事件）。
/// 建立阶段错误（chat_stream_with_retry 的可重试退避已耗尽）与流中断错误
/// 均走一次「强制压缩后重试」（`recovered_once` 标记保证整轮对话内仅一次）。
/// 返回 `None` 表示客户端已断开或错误已上报（调用方应终止循环）。
/// 上游未返回 usage 时第三个元素为 None（前端顶栏跳过本轮，不误报 0）。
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
    recovered_once: &mut bool,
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
                    result = try_recover(state, cfg, session_id, messages, msg_ids, schemas, sink, recovered_once, &e) => result,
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
                    crate::llm::fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev)
                }
                Err(e) => {
                    stream_err = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = stream_err {
            let recovered = tokio::select! {
                result = try_recover(state, cfg, session_id, messages, msg_ids, schemas, sink, recovered_once, &e) => result,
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
        return Some((message, finish_reason, usage));
    }
}
/// 溢出/中断恢复：强制压缩（忽略 needs_compaction 阈值判断）后允许重试。
/// 返回 true 表示已恢复可重试；false 表示恢复次数已用尽，错误已上报应终止。
// 与 stream_round 同一批上下文 + 触发恢复的错误；理由同上。
#[allow(clippy::too_many_arguments)]
async fn try_recover(
    state: &SharedState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    schemas: &[ToolSchema],
    sink: &RunSink,
    recovered_once: &mut bool,
    e: &LlmError,
) -> bool {
    if *recovered_once {
        let _ = sink.emit(&ChatEvent::error(format!("LLM 调用失败: {e}")));
        return false;
    }
    *recovered_once = true;
    tracing::warn!("LLM 调用失败（{e}），执行强制压缩后重试（仅此一次）");
    force_compact(state, cfg, session_id, messages, msg_ids, schemas, sink).await;
    true
}

/// 强制压缩（忽略阈值判断）：LLM 摘要压缩成功后按替换语义入库；
/// 失败 / 无可压缩内容时降级为硬裁剪（`trim_hard_report`，同样落库，见 [`degrade_trim`]）。
async fn force_compact(
    state: &AppState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    schemas: &[ToolSchema],
    sink: &RunSink,
) {
    match compact_with_llm(state, cfg, messages, schemas).await {
        Ok(res) if res.dropped_count > 0 => {
            apply_compaction(state, session_id, &res, sink, messages, msg_ids);
        }
        // 无可压缩内容（单组超大等）
        Ok(_) => degrade_trim(state, session_id, cfg, sink, messages, msg_ids),
        Err(e) => {
            tracing::warn!("强制压缩失败，降级为硬裁剪: {e:#}");
            degrade_trim(state, session_id, cfg, sink, messages, msg_ids);
        }
    }
}

/// 压缩降级：按上下文窗口硬裁剪；窗口未设置（0）时按近期预算（keep_recent_tokens）兜底。
///
/// 硬裁剪同样按**替换语义落库**：把被丢弃的历史行标记 `superseded_by`（指向本条降级检查点），
/// 否则重启后全量旧消息会连同裁剪结果一起重建，压缩等于白做。
fn degrade_trim(
    state: &AppState,
    session_id: &str,
    cfg: &LlmConfig,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    let window = if cfg.context_window > 0 {
        cfg.context_window
    } else {
        // 硬裁剪预算 = window * 3/4，反推 window 使预算 ≈ keep_recent_tokens
        let kr = CompactionConfig::default().keep_recent_tokens;
        kr + kr / 3
    };
    let (trimmed, dropped) = context::trim_hard_report(messages, window);
    if dropped > 0 {
        apply_hard_trim(state, session_id, trimmed, dropped, sink, messages, msg_ids);
    } else {
        *messages = trimmed;
    }
}

/// 用 LLM 执行一次上下文压缩（前缀复用：回放原 system + 原 tools + 被压缩区域原样消息，
/// 末尾追加压缩指令 user 消息，从而与最近一次对话请求共享最长前缀 → 命中上游前缀缓存）。
///
/// 摘要调用带**原样 tools**（保前缀对齐）但 `tool_choice` 缺省；`finish_reason == "length"`
/// 视为失败（fail-closed，由调用方降级硬裁剪），避免把被截断的半截摘要当成检查点。
async fn compact_with_llm(
    state: &AppState,
    llm_cfg: &LlmConfig,
    messages: &[ChatMessage],
    schemas: &[ToolSchema],
) -> anyhow::Result<context::CompactionResult> {
    let http = state.http.clone();
    let mut cfg = llm_cfg.clone();
    // 摘要不需要与主对话等量的输出预算；上限 8192 与 pi 一致，避免摘要调用本身挤爆窗口
    cfg.max_tokens = cfg.max_tokens.min(SUMMARY_MAX_TOKENS);
    let summarize: context::SummarizeFn = Box::new(move |input: context::SummarizationInput| {
        Box::pin(async move {
            // 回放前缀与原对话请求共用同一份 tools（`input.tools`，由 context::compact
            // 从传入的 `schemas` 复制），这是命中上游前缀缓存的前提——见 context::compact 文档。
            let reply =
                crate::llm::chat_with_retry(&http, &cfg, &input.messages, &input.tools).await?;
            if reply.finish_reason.as_deref() == Some("length") {
                anyhow::bail!("摘要输出被 max_tokens 截断（finish_reason=length）");
            }
            reply
                .message
                .content
                .filter(|c| !c.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("摘要响应为空"))
        })
    });
    context::compact(messages, &CompactionConfig::default(), schemas, summarize).await
}

/// 摘要调用的输出上限（tokens）：不随主对话 max_tokens 放大，避免压缩调用自身撑爆窗口。
const SUMMARY_MAX_TOKENS: u64 = 8192;

/// 压缩结果按**替换语义**落库并同步内存消息表。
///
/// 步骤：
/// 1. `res.superseded_range` 是**位置区间**（相对传入的 messages，含首部 system 偏移）；
///    用并行维护的 `msg_ids` 把它翻译成真实 DB 行 id，只对「有 id 的行」打标记
///    （system / 临时提示 / 历史占位消息 id 为 None，天然跳过）。
/// 2. `Db::apply_compaction` 在单事务里插摘要行 + 标记被取代行，返回摘要行 id。
/// 3. 内存侧用 `res.messages` 替换，并重建与之等长的 `msg_ids`：
///    [None(system)] + 摘要行 id + 保留尾部的原 id（保留尾部是原序列后缀 → 位置对齐安全）。
/// 4. 广播 `Compacted` 事件，前端据此刷新消息列表（否则界面仍显示被压缩掉的历史）。
fn apply_compaction(
    state: &AppState,
    session_id: &str,
    res: &context::CompactionResult,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    let (start, end) = match res.superseded_range {
        Some(r) => r,
        None => return,
    };
    // 位置区间 → DB 行 id（跳过 id 为 None 的临时/占位消息）
    let shadowed = shadowed_ids(msg_ids, start, end);

    let summary_text = checkpoint_envelope(res);
    let summary_id = match state.db.apply_compaction(
        session_id,
        &summary_text,
        &shadowed,
        res.dropped_count,
        res.tokens_before,
        res.tokens_after,
    ) {
        Ok(id) => Some(id),
        Err(e) => {
            tracing::error!("压缩落库失败（内存仍按压缩结果继续）: {e:#}");
            None
        }
    };

    // 重建 msg_ids：长度必须与 res.messages 严格一致
    let new_ids = rebuild_ids_after_compaction(res, end, summary_id, msg_ids);
    debug_assert_eq!(new_ids.len(), res.messages.len());

    *messages = res.messages.clone();
    *msg_ids = new_ids;

    let _ = sink.emit(&ChatEvent::Compacted {
        dropped_count: res.dropped_count,
        tokens_before: res.tokens_before,
        tokens_after: res.tokens_after,
        summary_id,
    });
}

/// 构造检查点的**持久化信封**（JSON）。
///
/// 为什么不用纯文本：历史重建需要**逐字**的检查点（前缀对齐），UI 需要摘要正文与统计
/// （折叠了几条、token 变化），二者共存于一行 `role="summary"` 记录中。JSON 信封同时满足，
/// 且向后兼容——旧库里的纯文本/旧版 JSON 由 [`parse_summary_message`] 兜底解析。
fn checkpoint_envelope(res: &context::CompactionResult) -> String {
    serde_json::json!({
        "summary": res.summary,
        "checkpoint": context::make_summary_message_text(&res.summary),
        "tokens_before": res.tokens_before,
        "tokens_after": res.tokens_after,
        "dropped_count": res.dropped_count,
    })
    .to_string()
}

/// 位置区间 → DB 行 id 列表（跳过 id 为 `None` 的 system / 临时提示 / 占位消息）。
///
/// 压缩与硬裁剪两条落库路径共用：两者都是「把某个位置区间的历史标记 superseded」，
/// 只是区间来源不同（LLM 摘要给 `superseded_range`、硬裁剪按 `dropped` 前缀推算）。
fn shadowed_ids(msg_ids: &[Option<i64>], start: usize, end: usize) -> Vec<i64> {
    msg_ids
        .iter()
        .enumerate()
        .filter(|(i, id)| *i >= start && *i <= end && id.is_some())
        .filter_map(|(_, id)| *id)
        .collect()
}

/// 压缩后重建与 `res.messages` 等长的消息 id 表。
///
/// `res.messages` 的结构恒为 `[system?] + [summary] + kept`，其中 `kept` 是原始序列
/// `[end+1 ..]` 的**后缀切片**（压缩丢的永远是 body 前缀）。因此 kept 里第 `rank` 条消息
/// 的原始 id 就是 `original_ids[end + 1 + rank]`，位置对齐天然成立。
///
/// `system` 行没有 DB id（系统提示词每次动态生成），返回 `None`；
/// 摘要行是本次新插入的，返回 `Some(summary_id)`。
fn rebuild_ids_after_compaction(
    res: &context::CompactionResult,
    superseded_end: usize,
    summary_id: Option<i64>,
    original_ids: &[Option<i64>],
) -> Vec<Option<i64>> {
    let has_system = res.messages.first().is_some_and(|m| m.role == "system");
    let has_summary = res.summary_index.is_some();
    let kept_len = res
        .messages
        .len()
        .saturating_sub(usize::from(has_system) + usize::from(has_summary));
    let kept_start = res.messages.len().saturating_sub(kept_len);

    let mut out: Vec<Option<i64>> = Vec::with_capacity(res.messages.len());
    for (i, m) in res.messages.iter().enumerate() {
        if m.role == "system" {
            out.push(None);
        } else if Some(i) == res.summary_index {
            out.push(summary_id);
        } else {
            let rank = i.saturating_sub(kept_start);
            out.push(
                original_ids
                    .get(superseded_end + 1 + rank)
                    .copied()
                    .flatten(),
            );
        }
    }
    out
}

/// 硬裁剪（降级路径）按替换语义落库：插一条说明性检查点行 + 标记被丢弃的前缀行，
/// 并同步内存消息表（替换 `messages` 与 `msg_ids`，保证二者仍等长）。
///
/// 与 [`apply_compaction`] 的差别：没有 LLM 摘要，检查点内容是固定文案（明示这里发生过无摘要裁剪）。
fn apply_hard_trim(
    state: &AppState,
    session_id: &str,
    mut trimmed: Vec<ChatMessage>,
    dropped: usize,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    // 被丢弃的是 body 前缀：位置区间 [system_len, system_len + dropped - 1]（首条 system 恒保留）
    let system_len = messages
        .first()
        .filter(|m| m.role == "system")
        .map(|_| 1usize)
        .unwrap_or(0);
    let start = system_len;
    let end = system_len + dropped - 1;
    let shadowed = shadowed_ids(msg_ids, start, end);

    let body = "（较早的对话因超出上下文预算被直接裁掉：此处未生成摘要，仅保留后续对话。\n\
                若需要早期细节，请让用户重新提供，或查阅会话原始记录。）";
    let summary_id = if shadowed.is_empty() {
        None
    } else {
        // 复用 `checkpoint_envelope` 的信封构造：字段集只在一处定义，
        // 将来给检查点加字段不会让硬裁剪路径产出旧格式（导致 parse_summary_message
        // 需要兼容更多历史版本）。硬裁剪无 tokens 估算，两个 token 字段填 0。
        let envelope = context::CompactionResult {
            messages: Vec::new(),
            summary: body.to_string(),
            tokens_before: 0,
            tokens_after: 0,
            dropped_count: dropped,
            summary_index: None,
            superseded_range: None,
        };
        let text = checkpoint_envelope(&envelope);
        match state
            .db
            .apply_compaction(session_id, &text, &shadowed, dropped, 0, 0)
        {
            Ok(id) => Some(id),
            Err(e) => {
                tracing::error!("硬裁剪落库失败（内存仍按裁剪结果继续）: {e:#}");
                None
            }
        }
    };

    // 内存消息表同步插入检查点消息（role=user，与 LLM 摘要路径的 make_summary_message 同构）。
    // 旧实现只往 new_ids 加摘要槽位、不往 trimmed 插消息 → messages 与 msg_ids 错位一位：
    // debug 断言 panic（任务卡 running）、release 静默错位（下一次压缩把错误行标记 superseded）。
    if summary_id.is_some() {
        trimmed.insert(
            system_len,
            ChatMessage {
                role: "user".into(),
                content: Some(context::make_summary_message_text(body)),
                tool_calls: None,
                tool_call_id: None,
                images: Vec::new(),
            },
        );
    }

    // 重建 msg_ids 对齐 trimmed：保留尾部的原 id 是 msg_ids 的后缀（裁剪丢的是前缀）
    let kept_len = trimmed
        .len()
        .saturating_sub(system_len + usize::from(summary_id.is_some()));
    let mut new_ids: Vec<Option<i64>> = Vec::with_capacity(trimmed.len());
    if system_len == 1 {
        new_ids.push(None); // system
    }
    if let Some(sid) = summary_id {
        new_ids.push(Some(sid)); // 降级检查点
    }
    new_ids.extend_from_slice(&msg_ids[msg_ids.len().saturating_sub(kept_len)..]);
    debug_assert_eq!(new_ids.len(), trimmed.len());

    *messages = trimmed;
    *msg_ids = new_ids;

    if summary_id.is_some() {
        let _ = sink.emit(&ChatEvent::Compacted {
            dropped_count: dropped,
            tokens_before: 0,
            tokens_after: 0,
            summary_id,
        });
    }
}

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
        // 发给模型的是增强版（@文件 / /技能），DB 存原文——与首轮 user 消息的处理一致
        let enhanced = augment_user_content(state, cwd, &input.content);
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
    _session_id: &str,
    parent_run_id: &str,
    messages: &mut Vec<ChatMessage>,
    ids: &mut Vec<Option<i64>>,
) {
    let Some(assistant) = messages.iter().enumerate().find_map(|(i, m)| {
        (m.role == "assistant"
            && m.tool_calls.as_ref().is_some_and(|calls| {
                calls.iter().any(|c| {
                    resolve_builtin_tool(&c.function.name) == Some(crate::subagent::TOOL_NAME)
                })
            }))
        .then_some(i)
    }) else {
        return;
    };
    let Some(calls) = messages[assistant].tool_calls.clone() else {
        return;
    };
    for call in calls {
        if resolve_builtin_tool(&call.function.name) != Some(crate::subagent::TOOL_NAME) {
            continue;
        }
        let Ok(Some(result)) =
            crate::subagent::recover_tool_result(&state.db, parent_run_id, &call.id)
        else {
            continue;
        };
        if messages
            .iter()
            .any(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some(call.id.as_str()))
        {
            continue;
        }
        let text = serde_json::to_string_pretty(&result).unwrap_or_default();
        messages.insert(
            assistant + 1,
            ChatMessage {
                role: "tool".into(),
                content: Some(text),
                tool_calls: None,
                tool_call_id: Some(call.id),
                images: Vec::new(),
            },
        );
        ids.insert(assistant + 1, None);
    }
}

/// 空轮（无工具调用且无正文）时回填给模型的续写提示。
///
/// 不指责模型"出错"（多数情况是上游流异常收尾，模型自己也只看到断流），
/// 只明确要求它给出实质性动作：要么调用工具，要么写出正文结论。
const EMPTY_ROUND_HINT: &str = "（系统提示：你上一轮既没有调用任何工具，也没有输出任何正文内容，任务尚未完成。请继续：需要查证/执行就调用相应工具，否则直接给出结论正文。）";

/// 输出截断（finish_reason=length）时回填给模型的续写提示。
const TRUNCATION_HINT: &str = "（系统提示：你上一条输出因达到 max_tokens 输出上限被截断，未能完成。请从截断处继续完成任务；如需调用工具请精简参数内容，避免再次截断。）";

/// 单条工具结果进入消息流的**字节上限**。
///
/// 为何在 agent 层也要封一道：内置工具各自在内部截断（`read_file` 256KB、
/// `run_command` 50KB），但**外部工具（MCP / 插件）的结果不经这些上限**——它们由远端服务
/// 自由控制大小，可一次返回数十 MB。工具结果会做三件事：落库（`messages`）、写入事件日志、
/// 并进入后续**每一轮** LLM 请求。因此一个不设限的外部结果会把 DB 与上下文同时顶穿，
/// 且后续每轮都重复支付这份开销（与 7x24 长期运行标准及上下文预算直接冲突）。
///
/// 取 512KB：高于所有内置工具的上限（不会误伤既有行为），又能兜住外部工具的失控输出。
const MAX_TOOL_RESULT_BYTES: usize = 512 * 1024;

/// 超限时保留的头部字节数（尾部抛弃）。
///
/// 保留**头部**而非头尾兼取：工具结果多为结构化 JSON（`{"ok":...,"output":...}`），
/// 正文主体在 `output` 字段靠前处；头部已包含 `ok`/`error` 等判定所需的关键字段。
const TOOL_RESULT_HEAD_KEEP: usize = 384 * 1024;

/// 对单条工具结果文本施加统一上限，超限时截断并附说明。
///
/// 截断点回退到 UTF-8 字符边界，绝不切出替换字符。
/// 调用方必须在取出 `images` **之后**调用（图片数据不走本上限，否则 base64 会被切断）。
fn cap_tool_result_text(mut text: String, tool: &str) -> String {
    if text.len() <= MAX_TOOL_RESULT_BYTES {
        return text;
    }
    let mut end = TOOL_RESULT_HEAD_KEEP;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let omitted = text.len() - end;
    text.truncate(end);
    text.push_str(&format!(
        "\n\n⚠ [工具 {tool} 的结果过大（超 {}KB 上限），已截断：\
         仅保留前 {}KB，省略后续 {} 字节。]\n\
         如需完整内容，请让该工具把结果写入文件后分段读取（read_file），\
         或缩小请求范围后重试。",
        MAX_TOOL_RESULT_BYTES / 1024,
        TOOL_RESULT_HEAD_KEEP / 1024,
        omitted
    ));
    text
}

/// 项目级工具开关的**执行侧判定**：返回 `Some(原因)` 表示该工具被禁，调用方应拒绝执行。
///
/// 判定顺序（顺序本身是正确性的一部分）：
/// 1. 先按外部工具的全名判定（`mcp__…` / `ex__…`）——它们的名字**不做**归一化，
///    必须原样比对。
/// 2. 内置名先经 `resolve_builtin_tool`（use_skill / spawn_subagent / mcp_reconnect）
///    再经 `normalize_fs_tool_name` 归一化后判定。
///
/// **为什么必须先归一化**：模型常幻觉出 `run-command`、`Run_Command`、`read_file_tool`
/// 这类变体，执行侧本就会把它们归一化成规范名后交给内置工具集。若用原始名去查黑名单，
/// 用变体名即可绕过——这是本功能最容易被忽略的绕过点。
///
/// 策略未启用（无配置文件 / 总开关关闭）时直接返回 `None`，零开销。
///
/// `cwd` 必须是**发起本次调用的会话工作目录**：工具开关按工作区解析，
/// 传入别的目录会读到错误工作区的配置（重构前正是固定读进程启动目录，表现为全局级）。
fn tool_policy_deny(state: &AppState, cwd: &str, tool_name: &str) -> Option<String> {
    let policy = state.tool_policy.policy_for(cwd);
    if !policy.is_enabled() {
        return None;
    }
    // ① 外部工具：全名原样判定（它们的命名空间前缀天然不与内置名相交）
    if tool_name.starts_with(crate::mcp::TOOL_PREFIX)
        || tool_name.starts_with(crate::plugins::TOOL_PREFIX)
    {
        return policy.deny_reason(tool_name);
    }
    // ② 内置特殊工具：先容错匹配
    if let Some(special) = resolve_builtin_tool(tool_name) {
        return policy.deny_reason(special);
    }
    // ③ 内置 fs/shell 工具：先归一化幻觉变体，再判定
    policy.deny_reason(&normalize_fs_tool_name(tool_name))
}

/// 内置工具名容错匹配：把 LLM 实际调用的工具名映射为内置工具规范名。
/// 容错规则：忽略大小写；剥离 `-tool`/`_tool` 后缀；`-` 归一为 `_`。
/// 返回 None 表示走内置工具集（fs/shell）分发。
fn resolve_builtin_tool(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    let stem = n
        .strip_suffix("-tool")
        .or_else(|| n.strip_suffix("_tool"))
        .unwrap_or(&n)
        .replace('-', "_");
    match stem.as_str() {
        "use_skill" => Some("use_skill"),
        "spawn_subagent" => Some(crate::subagent::TOOL_NAME),
        "mcp_reconnect" => Some("mcp_reconnect"),
        "update_plan" => Some(crate::plan::TOOL_NAME),
        "creategoal" => Some(crate::goal::CREATE_TOOL),
        "getgoal" => Some(crate::goal::GET_TOOL),
        "updategoal" => Some(crate::goal::UPDATE_TOOL),
        _ => None,
    }
}

/// 内置 fs/shell 工具名归一化：把模型幻觉出的变体（`read-file`、`Read_File`、
/// `readFile`、`read_file_tool`）映射回规范名 `read_file`；已是规范名则原样返回。
///
/// 与 [`resolve_builtin_tool`] 的分工：后者只识别「特殊内置工具」
/// （use_skill / spawn_subagent / mcp_reconnect），本函数覆盖工具集（fs/shell）名称。
/// 未识别的名字原样透传，由 `BuiltinTools::execute` 报「未知工具」（保持原有可见性）。
fn normalize_fs_tool_name(name: &str) -> String {
    const KNOWN: &[&str] = &[
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "run_command",
        "run_background",
        "wait_task",
        "get_task_output",
        "kill_task",
        // 电脑控制工具：它们由 `BuiltinTools::execute` 分发（名字带 `computer_` 前缀），
        // 模型同样会幻觉出 `computer-screenshot` / `computerClick` 等变体。
        // 不纳入本表则变体名落入「未知工具」分支（工具开关黑名单也可被变体绕过）。
        "computer_screenshot",
        "computer_screens",
        "computer_windows",
        "computer_focus",
        "computer_click",
        "computer_move",
        "computer_drag",
        "computer_scroll",
        "computer_keys",
        "computer_type",
        "computer_clipboard",
    ];
    let raw = name.trim();
    let n = raw.to_lowercase();
    // `read-file` / `read.file` / `read file` → `read_file`
    let snake = n.replace(['-', '.', ' '], "_");
    // 剥离 `_tool` 后缀：`read_file_tool` → `read_file`
    let stem = snake.strip_suffix("_tool").unwrap_or(&snake);
    if KNOWN.contains(&stem) {
        return stem.to_string();
    }
    // 驼峰兜底：仅当原名字含大写字母（如 `readFile`、`listDir`）时才按「去下划线全等」匹配，
    // 避免把无关的小写名字误映射到内置工具。
    if raw.chars().any(char::is_uppercase) {
        let collapsed = snake.replace('_', "");
        if let Some(found) = KNOWN.iter().find(|k| k.replace('_', "") == collapsed) {
            return (*found).to_string();
        }
    }
    raw.to_string()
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

const MAX_FILE_REF_BYTES: usize = 100 * 1024;

/// 上下文段（首轮注入的 user 消息：技能 / 项目规则 / 子代理协作）的展示标记前缀。
/// 仅用于界面/历史可读性；「是否已注入」的判据是 `messages.kind='context'`（见 [`CONTEXT_KIND`]），
/// 不做正文前缀嗅探。
const CONTEXT_MARK_PREFIX: &str = "⟦ctx⟧";

/// `messages.kind` 的上下文段取值：首轮注入的上下文段 user 消息。
const CONTEXT_KIND: &str = "context";

/// `@文件` 引用注入的**总字节预算**（单文件上限见 [`MAX_FILE_REF_BYTES`]）。
///
/// 单条消息可引用多个文件，只有单文件上限时总量仍可撑爆该条 user 消息；
/// 超预算的文件按引用顺序整体跳过，并在消息末尾显式说明被跳过的文件。
const MAX_FILE_REF_TOTAL_BYTES: usize = 256 * 1024;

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

/// 判定 `/` 之后的首个 token 是否「像技能名」。
///
/// 技能名来自技能目录名 / SKILL.md frontmatter，**不含路径分隔符**，也不是 `.`/`..`。
/// 因此含 `/`、`\` 或以 `~` 开头的 token 一律判为路径而非技能调用——否则 Unix 绝对路径
/// （`/etc/hosts`、`/tmp/x`）会被误当技能名，向提示词注入一条「该技能不存在」的误导提示。
fn is_skill_token(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['/', '\\'])
        && !name.starts_with('~')
        && name != "."
        && name != ".."
}

/// 解析用户输入中的 @文件引用 与开头 /技能调用，为发给 LLM 的消息附加对应上下文。
/// 数据库仍存用户原文，保持界面与历史干净。
fn augment_user_content(state: &AppState, cwd: &str, content: &str) -> String {
    let mut extra = String::new();
    let mut rest = content;

    // /技能：仅当消息以 / 开头时，第一个词为技能名。
    //
    // 触发前必须先排除「以 / 开头的**路径**」：Unix 绝对路径（`/etc/hosts 看一下`、
    // `/usr/local/bin 权限`）同样以 `/` 打头，若不加判别会被当成技能名 `etc/hosts`，
    // 于是往提示词里塞一条「该技能不存在」的误导性提示（技能名不可能含路径分隔符）。
    if let Some(after) = content.strip_prefix('/') {
        let (name, tail) = after.split_once([' ', '\n']).unwrap_or((after, ""));
        let name = name.trim();
        if is_skill_token(name) {
            match crate::skills::load_body(&state.db, name) {
                Some(body) => {
                    extra.push_str(&format!(
                        "\n\n[技能调用 /{name}] 用户显式调用该技能，以下是技能完整说明，请严格按其流程执行任务：\n\n{body}"
                    ));
                    rest = tail;
                }
                None => {
                    extra.push_str(&format!(
                        "\n\n[提示] 用户输入了 /{name}，但该技能不存在（可用技能见系统提示清单），请向用户确认。"
                    ));
                }
            }
        }
    }

    // @文件：空格分隔 token，@开头视为工作目录相对路径。
    // **总字节预算**：单文件上限之外再设总量上限，超预算的引用整体跳过并显式说明
    // （单文件上限只管单条，多个 @引用 叠加仍可撑爆该条 user 消息）。
    let mut refs: Vec<String> = Vec::new();
    for tok in rest.split_whitespace() {
        if let Some(p) = tok.strip_prefix('@') {
            let p = p.trim_matches(|c: char| ",.;:，。；：）)】》」』\"'`".contains(c));
            if !p.is_empty() && !refs.iter().any(|r: &String| r == p) {
                refs.push(p.to_string());
            }
        }
    }
    let mut ref_bytes = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    for p in &refs {
        let body = read_file_ref(cwd, p);
        let cost = body.len();
        if ref_bytes + cost > MAX_FILE_REF_TOTAL_BYTES {
            skipped.push(p.clone());
            continue;
        }
        ref_bytes += cost;
        extra.push_str(&format!("\n\n[引用文件 {p}]\n{body}"));
    }
    if !skipped.is_empty() {
        extra.push_str(&format!(
            "\n\n[提示] 以下 @引用 因超出单条消息引用总预算（{} 字节）未注入，需要时请用 read_file 按需读取：{}",
            MAX_FILE_REF_TOTAL_BYTES,
            skipped.join("、")
        ));
    }

    let mut out = rest.trim().to_string();
    out.push_str(&extra);
    if out.is_empty() {
        out = content.to_string();
    }
    out
}

/// 读取被引用文件内容（截断至 100KB；二进制/目录/缺失给出说明而非内容）。
/// 复用编码 hook：GBK/UTF-16 等非 UTF-8 文件与换行符自动归一。
fn read_file_ref(cwd: &str, rel: &str) -> String {
    let path = std::path::Path::new(cwd).join(rel);
    let Ok(meta) = std::fs::metadata(&path) else {
        return format!("（文件不存在或不可读: {}）", path.to_string_lossy());
    };
    if meta.is_dir() {
        return format!("（{rel} 是目录，不是文件；可用 list_dir 查看）");
    }
    match std::fs::read(&path) {
        Ok(bytes) => {
            if bytes[..bytes.len().min(8192)].contains(&0) {
                return format!("（{rel} 是二进制文件，不直接注入内容，需要时请用工具处理）");
            }
            // 编码 hook：统一转 UTF-8 + LF 换行符
            let decoded = crate::tools::encoding::decode_file_bytes(&bytes);
            let mut end = decoded.text.len().min(MAX_FILE_REF_BYTES);
            while end > 0 && !decoded.text.is_char_boundary(end) {
                // 不切断 UTF-8 多字节字符
                end -= 1;
            }
            let text = &decoded.text[..end];
            if bytes.len() > MAX_FILE_REF_BYTES {
                format!(
                    "{text}\n…（文件过大，已截断前 {MAX_FILE_REF_BYTES} 字节，完整文件: {rel}）"
                )
            } else {
                text.to_string()
            }
        }
        Err(e) => format!("（读取失败: {e}）"),
    }
}

/// 读取某会话的 LLM 配置：**会话级模型优先**（`session_models`），未指定回退全局 `llm_active`。
///
/// 模型选择因此成为会话级属性：两个会话可同时使用不同模型；
/// 会话未显式指定（或指定的模型已失效）时行为与旧版全局选择逐一一致。
async fn load_llm_config(state: &AppState, session_id: &str) -> Option<LlmConfig> {
    let cfg = crate::settings::active_model_for_session(&state.db, Some(session_id))?;
    Some(LlmConfig {
        base_url: cfg.base_url,
        api_key: cfg.api_key,
        model: cfg.model,
        context_window: cfg.context_window,
        max_tokens: cfg.max_tokens,
        vision: cfg.vision,
        // 会话 id 由调用方（run_exec）按当前会话填充；此处是「与具体请求无关」的模型配置。
        session_id: String::new(),
    })
}

/// 「子代理协作」上下文段正文（**L6 宿主与会话胶水**）。
///
/// 编写纪律（同 system 段）：一条一行为、可判定；用 `spawn_subagent` 的真实字段而非泛泛而谈。
/// 只描述本宿主**真实存在**的机制——并发上限 5、单任务重试 3 次、限深 1，都是代码事实。
///
/// 基调：**鼓励积极派发**。主 agent 若把可并行的探索/调研全部串行自己做，会拖长主上下文、
/// 浪费可并行的算力。故正文以「默认优先考虑派发」开篇，并给出可判定的触发场景清单。
const SUBAGENT_PROMPT_SECTION: &str = r#"**默认优先考虑派发**：只要出现 2 个及以上相互独立、可并行的子任务，就应当用内置工具 spawn_subagent 派发给子代理执行，而不是自己在主会话里逐个串行完成。每个子代理拥有独立会话与全部工具，与主会话共享同一工作目录（引用文件请用相对路径），其探索过程不会占用主会话上下文。

优先派发的场景（命中任一即应派发）：
- 需要读取/检索多个文件或目录，且彼此无依赖（如同时摸清多个模块、多个文档）。
- 需要并行的多路调研或对比（如同时看两条实现路径、两个候选方案的证据）。
- 可拆成多个独立单元的批量处理（如逐文件检查、逐项核对）。
- 预计输出很长、会明显占用主上下文，但你只关心其结论的探索工作。

不要派发的场景：步骤之间有严格先后依赖；任务小到一次工具调用即可完成；需要与你后续决策紧密交织的单点操作；把你自己该做的整个目标原样转派给一个子代理（纯转发无增益）。

用法要点：
- `tasks` 数组，每项含 `name`（子任务名称）、`description`（一句话职责）、`task`（完整任务描述：目标 / 验收标准 / 工作目录相对路径说明）。
- 可选 `agent` 指定子代理类型（取下方「可用子代理类型」清单，留空默认 general）。
- 一次可派发多个子任务，并发执行（上限 5），单个任务失败自动重试（最多 3 次）。

派发纪律：
- 子代理对本会话一无所知：把它需要的全部背景（文件路径、错误信息、约束、输出语言与风格要求）写进 `task`，不可省略。
- 子代理的结论是**自述而非事实**：涉及外部副作用（写远端、发布、上传）时，要求其给出可验证句柄（URL / ID / 绝对路径），并由你自行核实后再向用户确认成功。
- 你先完成不依赖子代理结果的部分，再汇总；不要空等或反复轮询。

结果以 JSON 回填：{"ok": bool, "results": [{run_id, name, status, session_id, result|error}]}。失败项含 `error` 字段——你可自行重试、换方案或向用户说明，**不要假装子任务成功**。派发后按回填结果汇总，不要自己重复子代理已经做过的工作。"#;

/// `mcp_reconnect` 的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
///
/// 与 [`subagent::tool_def_def`] 同理：项目级工具开关按统一的 `ToolDef` 列表过滤。
/// 同一份定义只写一次——委托 [`mcp_reconnect_tool_def`]，不复制 schema 字面量。
pub(crate) fn mcp_reconnect_tool_def_def() -> common::ToolDef {
    let s = mcp_reconnect_tool_def();
    common::ToolDef {
        name: "mcp_reconnect".into(),
        description: s.function["description"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        parameters: s.function["parameters"].clone(),
    }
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

/// 结构化提示词：SystemPromptBuilder 分两层组装。
///
/// 返回 `(system, context)`：
/// - `system`：system 消息（身份 / 环境 / 行为规范分段），逐字节稳定。
///   固定文案来自**内置 `system-instruction.xml`**（唯一来源，见 `system_instruction`）。
///   身份段可被 `.coder/system.md`（优先）或 `<数据目录>/system.md`（兜底）覆盖
///   （见 `identity::load`）；追加指令来自 `.coder/system_append.md`（兜底全局）。
/// - `context`：**首轮 user 消息**（可用技能 / 项目规则 / 子代理协作），
///   空串表示不发该消息。
///
/// 工具清单**不进**任何文字段：模型经请求的 tools 字段（function call schema）原生获知。
/// `allow_subagents` 为 true 且子代理 runner 已注册时，追加「子代理协作」段到**上下文**。
/// `vision` 为 true（当前模型支持图片输入）时，追加「电脑控制」段到**上下文**——
/// 与工具下发同一判据，避免出现「提示词讲了怎么用、工具列表里却没有」的矛盾。
pub async fn build_system_prompt(
    cwd: &str,
    state: &AppState,
    allow_subagents: bool,
    vision: bool,
) -> (String, String) {
    let skills_dir = crate::skills::resolve_dir(&state.db);
    let skills = crate::skills::list(&skills_dir); // 默认身份：项目级 `.coder/system.md` 优先，全局 `<数据目录>/system.md` 兜底；
                                                   // 都缺失则 None（回退 XML <role>）。逐字节稳定，可安全进 system。
    let identity = crate::identity::load(cwd);
    // 追加指令：项目级 `.coder/system_append.md` 优先，全局 `<数据目录>/system_append.md` 兜底；
    // 紧跟在「## 身份与目标」段**之后**注入（「## 自定义指令」段）。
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

    let builder = if allow_subagents && crate::subagent::has_runner() {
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

    // 工作区根目录一层清单（Normal）：只给一层条目名（目录带尾随 `/`），
    // 省掉模型「先 list_dir 摸清结构」的第一步。段体积随条目数线性增长
    // （本项目根目录约 14 个条目），故按 Normal 处理——超预算时丢弃，
    // 不挤占项目规则等核心段；目录不存在/IO 失败 → 空串 → 自动跳过该段。
    let root_files = crate::rules::collect_root_files(cwd);
    if !root_files.is_empty() {
        builder = builder
            .with_context_section("工作区文件", &crate::rules::render_root_files(&root_files));
    }

    // MCP 连接状态：**只在存在未连接 server 时注入**（全连接时省略，避免噪音与无谓的动态内容）。
    // 目的：工具清单已移出 system、仅靠请求的 tools 字段传递——若某 server 未连接，其工具在
    // tools 字段里就是「不存在」。此段如实告知「哪些 server 未连接及原因」，模型据此判断该工具
    // 是「没连上」而非「不存在」，可主动调用 mcp_reconnect 自救（开发/调试 MCP 时尤其有用）。
    let mcp_status = state.mcp.status().await;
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
    let plugin_instructions = state.plugins.instruction_snippets().await;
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

    // 电脑控制段（**仅图像模型**）：与「工具是否下发」同一判据（`vision`）。
    // `vision=false` 时整段缺席 → 非图像模型的 system/context 逐字节与旧版一致。
    if vision {
        builder.push_context_section_priority(
            "电脑控制",
            COMPUTER_CONTROL_SECTION,
            Priority::Normal,
        );
    }

    (builder.build_system(), builder.build_context())
}

/// 「电脑控制」上下文段正文（仅当当前模型支持图片输入时注入）。
///
/// 编写纪律（同其它段）：一条一行为、可判定；每条都对应代码里的真实机制——
/// 坐标是 `computer.rs` DPI 感知后的物理像素；截图超过 `MAX_SCREENSHOT_WIDTH`（1600）
/// 会等比缩小，所以必须靠 `region` 与 `scale` 换算回屏幕坐标；窗口枚举已排除本进程。
///
/// 基调是**制止盲目点击**：「先截图 → 再点击 → 再截图核对」这个闭环是整套工具能用的
/// 前提；不写清楚的话模型会凭文本想象坐标直接点，命中率接近 0 且很难自我发现。
const COMPUTER_CONTROL_SECTION: &str = r#"可用工具：computer_screenshot / computer_screens / computer_windows / computer_focus / computer_click / computer_move / computer_drag / computer_scroll / computer_keys / computer_type / computer_clipboard。

使用纪律：
- **先看再动**：任何鼠标/键盘操作之前先 computer_screenshot 看清界面，不要凭猜测的坐标点击。
- **做完核对**：点击/输入后再截一次图确认界面已按预期变化，再继续下一步。
- **坐标口径**：所有坐标都是屏幕绝对物理像素（DPI 感知后）。把看图坐标换算回屏幕坐标：x = region[0] + px / scale，y = region[1] + py / scale（region 与 scale 由 computer_screenshot 返回）。
- 多显示器时先 computer_screens 确定该截哪块屏（monitor 索引 0 起）。
- 要找/切窗口时先 computer_windows 拿句柄与位置，再用 computer_focus 聚焦，避免点到被遮挡的窗口；最小化窗口需先聚焦还原。
- 截图越大越贵：整屏会被等比缩到 1600 像素宽以内，看细节请用 region 只抓局部。
- 长文本不要用 computer_type 逐字输入（上限 2000 字符）：把内容写入文件更合适。
- 能用命令行/文件工具完成的事不要走图形界面；GUI 自动化只适用于「只有图形界面」的场景。
- 滚动作用于**光标下的窗口**：要滚某个面板，先给出该面板内的 x/y。"#;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    /// Typed UI Block：UI 投影事件，不进入 LLM 上下文；旧事件仍保留兼容。
    BlockStart {
        block_id: String,
        block_type: String,
        parent_id: Option<String>,
        status: String,
        data: serde_json::Value,
    },
    BlockDelta {
        block_id: String,
        data: serde_json::Value,
    },
    BlockDone {
        block_id: String,
        block_type: String,
        status: String,
        data: serde_json::Value,
        error: Option<String>,
    },
    Delta {
        text: String,
    },
    ToolStart {
        call_id: String,
        tool: String,
        args: serde_json::Value,
    },
    ToolResult {
        call_id: String,
        tool: String,
        result: String,
        elapsed_ms: u64,
    },
    /// 子代理开始执行（spawn_subagent 进度事件；session_id 供前端订阅子代理工具调用）
    SubagentStart {
        run_id: String,
        name: String,
        /// 一句话职责（`tasks[].description`）；前端卡片标题优先展示它
        description: String,
        /// 实际生效的子代理类型名（未指定时回落内置 `general`）
        agent: String,
        /// 模型是否显式传了 `agent`（false = 参数遗漏、回落默认）
        agent_explicit: bool,
        /// 该子任务解析时发现的问题（缺字段/类型不符被忽略），空 = 参数齐备
        warnings: Vec<String>,
        task: String,
        session_id: String,
    },
    /// 子代理到达终态 done/failed（spawn_subagent 进度事件）
    SubagentDone {
        run_id: String,
        name: String,
        status: String,
        summary: String,
    },
    /// 上下文压缩（自动 / 强制 / 降级硬裁剪）已落地：被压缩的历史行已在 DB 标记 superseded，
    /// 前端应重新拉取消息列表，否则界面仍显示已被替换掉的历史。
    Compacted {
        /// 被本次压缩取代（隐藏）的消息条数
        dropped_count: usize,
        /// 压缩前后的估算 token（降级硬裁剪路径为 0，表示未做 LLM 估算）
        tokens_before: u64,
        tokens_after: u64,
        /// 生成的检查点消息 id（写入失败时为 None，前端仍应刷新列表）
        summary_id: Option<i64>,
    },
    /// 任务被用户取消（POST /api/runs/:id/cancel 协作式信号触发，运行中工具执行完成后停止）
    Cancelled,
    /// 会话标题已自动生成（首轮用户消息后由 title 模块写入 `sessions.title`）。
    /// 前端据此刷新会话列表，即时显示新标题；不进入 LLM 上下文。
    SessionTitle {
        session_id: String,
    },
    Error {
        message: String,
    },
    /// 运行中由用户补入的消息已并入当前任务上下文（`POST /api/runs/:id/input`）。
    ///
    /// 前端据此把乐观插入的气泡对齐到真实消息 id（并确认「已生效」），避免重放时重复渲染。
    InputInserted {
        /// 落库后的 user 消息 id（供前端去重/对齐）
        message_id: i64,
        /// `run_inputs.id`
        input_id: i64,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        images: Option<String>,
    },
    Done {
        text: String,
    },
    /// 单轮 LLM 调用的真实 token 用量（取自 provider 响应 usage 字段），供前端顶栏实时展示
    /// - prompt_tokens / completion_tokens：上游原始输入/输出 token
    /// - prompt_tokens_billed：输入实收 = prompt_tokens - cache_read - cache_write（与 octopus 口径一致）
    /// - cache_read_tokens / cache_write_tokens：本轮命中/新写入的缓存 token
    /// - current_prompt_tokens：本轮请求实际发出的 prompt token 数（等于 prompt_tokens），
    ///   即"当前上下文占用"，前端顶栏用其覆盖旧的 current 值
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        prompt_tokens_billed: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        current_prompt_tokens: u64,
        /// 思考 token（reasoning 模型上报时才有；缺失则省略保持旧 payload 逐字节一致）
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_tokens: Option<u64>,
    },
}

impl ChatEvent {
    pub fn delta(text: impl Into<String>) -> Self {
        Self::Delta { text: text.into() }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个指向独立临时库的 `SharedState`（agent 测试共用，避免逐处复制同一段装配）。
    ///
    /// 返回 `(state, 数据目录)`：调用方负责在用完后删除该目录。
    fn test_state(tag: &str) -> (SharedState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("coder-agent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        (state, dir)
    }

    /// 回归护栏（队列任务不得丢失）：队列推进时若 `create_with_mode` 失败，
    /// 该条必须**放回队列**，而不是「取出即丢」。
    ///
    /// 反例（旧行为）：`dequeue_run` 是「取出即删」，随后创建失败就 `return`——
    /// 用户排队的任务凭空消失，且没有任何可察觉的失败提示。`/api/sessions/:id/queue`
    /// 对用户的承诺是「当前任务完成后自动执行」，丢失即违约。
    #[test]
    fn 队列推进创建失败时把任务放回而不是丢弃() {
        let (state, dir) = test_state("queue-requeue");
        let sid = state
            .db
            .create_session(dir.to_string_lossy().as_ref())
            .unwrap()
            .id;

        // 制造「创建必然失败」的条件：会话已有一个活跃 run（占住唯一活跃位）。
        // 注意**不能**注册内存 entry——否则第一道守卫就会提前 return，测不到失败分支。
        state
            .db
            .create_run_if_idle(&sid, "占位任务", None, None)
            .unwrap();
        let img = r#"[{"mime":"image/png","data":"AA=="}]"#;
        state.db.enqueue_run(&sid, "排队任务", Some(img)).unwrap();

        promote_queued_run(&state, &sid, true);

        // 该条必须仍在队列里（原样，含图片），不得丢失
        let queued = state.db.list_queued_runs(&sid).unwrap();
        assert_eq!(queued.len(), 1, "创建失败时该条必须放回队列: {queued:?}");
        assert_eq!(queued[0].content, "排队任务");
        assert_eq!(
            queued[0].images.as_deref(),
            Some(img),
            "放回必须连同图片一起，不得只留正文"
        );
        assert!(
            queued[0].id != 0,
            "放回应是一条真实的新行（原行已被取出删除）"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏（僵尸任务）：任务 future panic 时，`spawn_run` 必须
    /// **写 error 终态 + 释放活跃 entry**，使会话不被 `idx_runs_one_active` 永久锁死。
    ///
    /// 旧实现所有调用点都是裸 `tokio::spawn`：panic 后 `finalize_run` 永不执行，
    /// run 停在 `running`、entry 泄漏，该会话再也提交不了新任务（前端永远转圈）。
    #[tokio::test]
    async fn panic_后强制收尾并释放活跃位() {
        let (state, dir) = test_state("panic");
        let db = state.db.clone();
        let session = db.create_session(&dir.to_string_lossy()).unwrap();
        let sid = session.id.clone();
        let run = db.create_run(&sid, "会 panic 的任务", None, None).unwrap();
        // 模拟「任务已开始执行」：entry 已注册、状态已置 running
        state
            .runs
            .ensure_active(&run.id, &sid)
            .expect("注册活跃 entry");
        db.update_run_status(&run.id, "running").unwrap();
        assert_eq!(state.runs.active_count(), 1);
        assert!(db
            .get_run(&run.id)
            .unwrap()
            .is_some_and(|r| r.status == "running"));

        // 直接验证收尾逻辑本身：模拟 catch_unwind 捕获后的处理路径
        let panic: Box<dyn std::any::Any + Send> = Box::new("测试 panic：模拟不变量被打破");
        let reason = panic_message(&panic);
        assert!(reason.contains("测试 panic"), "应提取出可读文案: {reason}");

        // spawn_run 的真实路径：用一个必然 panic 的 future 走完整个收尾
        let st = state.clone();
        let rid = run.id.clone();
        let handle = tokio::spawn(async move {
            use futures_util::FutureExt as _;
            let st2 = st.clone();
            let rid2 = rid.clone();
            let body = async move {
                let _ = (st2, rid2);
                panic!("模拟 run_exec 内部 panic");
            };
            if let Err(p) = std::panic::AssertUnwindSafe(body).catch_unwind().await {
                let reason = panic_message(&p);
                if let Some(sink) = st.runs.sink_for_run(&rid) {
                    let _ = sink.emit(&ChatEvent::error(format!("panic: {reason}")));
                }
                st.db
                    .finish_run(&rid, "error", Some(&format!("内部错误: {reason}")))
                    .unwrap();
                st.runs.finish(&rid);
            }
        });
        handle.await.unwrap();

        // ① 终态已落库为 error，且带可读原因（不是 None）
        let after = db.get_run(&run.id).unwrap().unwrap();
        assert_eq!(after.status, "error", "panic 后必须是 error 终态");
        assert!(
            after.error.as_deref().is_some_and(|e| e.contains("panic")),
            "错误原因应落库: {:?}",
            after.error
        );
        // ② 活跃 entry 已释放，会话不再被 idx_runs_one_active 锁死
        assert_eq!(state.runs.active_count(), 0, "活跃 entry 必须被释放");
        db.create_run(&sid, "panic 后的新任务", None, None)
            .expect("会话必须可以再提交新任务（不再僵尸锁死）");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：panic 位置必须能被捕获并落进 `runs.error`。
    ///
    /// 背景（实测事故）：线上 6 个 run 因 `start/end of range should be a
    /// character boundary` 终止，但落库只有消息文本、**没有位置**，导致排查只能
    /// 靠猜（曾误判为 frontmatter 切片，真因在 edit 工具的偏移计算）。
    /// `catch_unwind` 的载荷不含位置，故需在 panic 瞬间由 hook 记录。
    #[test]
    fn panic位置可被捕获并取出() {
        // 取用即清空：上一次测试可能残留位置，先排空
        let _ = take_panic_location();
        // 顺序很关键：先装静音 hook（不打印），再让 install_panic_location_hook
        // 包裹它（它会把当前 hook 存为 prev 并在记录后转发）。
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        install_panic_location_hook();
        let caught = std::panic::catch_unwind(|| {
            panic!("模拟内部 panic");
        });
        std::panic::set_hook(prev_hook);
        assert!(caught.is_err(), "应捕获到 panic");
        let loc = take_panic_location();
        let loc = loc.expect("hook 必须已记录 panic 位置");
        assert!(
            loc.contains("agent.rs"),
            "位置应指向 panic 所在文件，实际: {loc}"
        );
        assert!(
            loc.split(':').count() >= 3,
            "位置应为 文件:行:列 形态，实际: {loc}"
        );
        assert!(take_panic_location().is_none(), "取用后必须清空");
    }

    /// 回归护栏（「停止按钮无效 / 无法终止」）：run 卡在长时工具（`wait_task`）里时，
    /// `POST /api/runs/:id/cancel` 的协作式取消必须能**及时**让 run 走到终态 `cancelled`。
    ///
    /// 覆盖链路：`RunSink` 的取消接收端经 `ToolContext` 下传到工具层 → `wait_task` 的
    /// `select!` 被唤醒 → 工具返回 → 循环回到边界 → `finalize_run` 落 `cancelled`。
    /// 旧实现里工具层完全无取消概念，取消信号发出后无人在等：run 会一直停在 `running`，
    /// 直到后台任务自然结束（默认上限 1 小时、硬顶 24 小时）。
    #[tokio::test]
    async fn wait_task中取消run能及时终态化() {
        let dir = std::env::temp_dir().join(format!("coder-agent-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
        let run = db.create_run(&sid, "取消测试", None, None).unwrap();
        let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
        db.update_run_status(&run.id, "running").unwrap();

        // 起一个后台任务并让工具层在 wait_task 中等待它（模拟截图里的「等待后台任务完成」）
        let ctx = crate::tools::ToolContext::new(dir.to_string_lossy().to_string(), false);
        let started = state
            .tools
            .execute(
                "run_background",
                serde_json::json!({
                    "command": "Start-Sleep -Seconds 60; Write-Output 'never'",
                    "timeout_secs": 120
                }),
                &ctx,
            )
            .await;
        let bg_id = started["output"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .find(|l| l.trim_start().starts_with("任务 ID:"))
            .and_then(|l| {
                l.trim_start()
                    .trim_start_matches("任务 ID:")
                    .split_whitespace()
                    .next()
            })
            .expect("应取得后台任务 ID")
            .to_string();

        // 在独立任务里模拟「agent 循环正阻塞在 wait_task 中」
        let sink2 = sink.clone();
        let st2 = state.clone();
        let cwd2 = dir.to_string_lossy().to_string();
        let blocked = tokio::spawn(async move {
            let tctx =
                crate::tools::ToolContext::new(cwd2, false).with_cancel(sink2.cancel_receiver());
            st2.tools
                .execute(
                    "wait_task",
                    serde_json::json!({ "task_id": bg_id, "timeout_secs": 30 }),
                    &tctx,
                )
                .await
        });
        // 等工具真正进入等待，再发取消
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let t0 = std::time::Instant::now();
        assert!(state.runs.request_cancel(&run.id), "活跃 entry 应可发信号");

        let tool_res = tokio::time::timeout(std::time::Duration::from_secs(10), blocked)
            .await
            .expect("取消后工具必须及时返回")
            .expect("工具不应 panic");
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(5),
            "取消后应在数秒内脱身，实际 {:?}",
            t0.elapsed()
        );
        assert!(
            tool_res["output"]
                .as_str()
                .unwrap_or_default()
                .contains("等待已中止"),
            "工具应报告等待被取消: {tool_res}"
        );
        // 循环边界检查点：取消已可见 → finalize 会写 cancelled
        assert!(sink.cancelled(), "取消信号必须对 sink 可见");
        state.db.finish_run(&run.id, "cancelled", None).unwrap();
        state.runs.finish(&run.id);
        let after = db.get_run(&run.id).unwrap().unwrap();
        assert_eq!(after.status, "cancelled", "run 应终态化为 cancelled");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：`spawn_run` 对**正常返回**（不 panic）的任务不做任何额外收尾——
    /// 终态由 `finalize_run` 负责，`spawn_run` 只在 panic 时介入。
    /// 用 mock 模式（无 LLM）跑一次真实 run_chat，验证 done 终态与 entry 释放。
    #[tokio::test]
    async fn spawn_run_正常路径由finalize负责() {
        let dir = std::env::temp_dir().join(format!("coder-agent-spawnrun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let session = db.create_session(&dir.to_string_lossy()).unwrap();
        let run = db.create_run(&session.id, "你好", None, None).unwrap();
        // 未配置 LLM → mock 回复 → run_chat 返回 Some → done
        spawn_run(state.clone(), run.id.clone(), true)
            .await
            .unwrap();
        let after = db.get_run(&run.id).unwrap().unwrap();
        assert_eq!(after.status, "done", "正常路径应落 done");
        assert_eq!(state.runs.active_count(), 0, "entry 应已释放");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 工具结果统一上限：未超限时**原样返回**（不得误伤任何既有工具结果）。
    #[test]
    fn 工具结果上限_未超限原样返回() {
        for s in ["", "{}", "{\"ok\":true,\"output\":\"hi\"}"] {
            assert_eq!(cap_tool_result_text(s.to_string(), "any"), s);
        }
        // 恰好等于上限：不截断（边界不误伤）
        let edge = "a".repeat(MAX_TOOL_RESULT_BYTES);
        assert_eq!(cap_tool_result_text(edge.clone(), "t"), edge);
    }

    /// 工具结果统一上限：超限时必须截断并给出可操作说明。
    /// 这是外部工具（MCP / 插件）唯一的结果屏障——它们的输出不经内置工具的字节上限。
    #[test]
    fn 工具结果上限_超限截断并说明() {
        let huge = "x".repeat(MAX_TOOL_RESULT_BYTES + 10_000);
        let total = huge.len();
        let out = cap_tool_result_text(huge.clone(), "mcp__github__search_code");
        assert!(out.len() < total, "超限结果必须被截断（原 {} 字节）", total);
        assert!(out.contains("结果过大"), "应说明原因: 尾部缺失");
        assert!(out.contains("mcp__github__search_code"), "应指明是哪个工具");
        assert!(out.contains("512KB"), "应给出上限值");
        assert!(out.contains("read_file"), "应给出替代方案");
        // 保留头部、丢弃尾部：开头应是原文前缀
        assert!(out.starts_with("xxx"), "保留部分应是原文头部");
        assert!(!out.starts_with(&huge), "不应保留全文（否则等同于未截断）");
    }

    /// 截断必须回退到 UTF-8 字符边界：多字节内容不得切出 U+FFFD。
    /// 用中文（每字 3 字节）构造，使保留边界大概率落在字符中间。
    #[test]
    fn 工具结果上限_截断在utf8边界() {
        // 构造总长超过上限的中文内容
        let huge = "中".repeat((MAX_TOOL_RESULT_BYTES + 1000) / 3 + 100);
        assert!(huge.len() > MAX_TOOL_RESULT_BYTES);
        let out = cap_tool_result_text(huge, "t");
        assert!(
            !out.contains('\u{FFFD}'),
            "截断不得切出替换字符（必须在 UTF-8 边界处）"
        );
        // 保留部分应仍是完整汉字序列（说明文字另计）
        let body = out.split("\n\n⚠").next().unwrap();
        assert!(
            body.chars().all(|c| c == '中'),
            "正文应为完整汉字，不得有半字符残留"
        );
        assert!(body.len() <= TOOL_RESULT_HEAD_KEEP, "正文不超过保留上限");
    }

    /// 上限常量之间必须自洽：保留量 < 上限，且上限高于内置工具的上限（不误伤既有行为）。
    #[test]
    fn 工具结果上限_常量自洽() {
        // 用「与期望值比较」而非常量断言，使常量被误改时能真正报错
        let keep = TOOL_RESULT_HEAD_KEEP;
        let cap = MAX_TOOL_RESULT_BYTES;
        assert!(
            keep < cap,
            "保留量必须小于上限（否则截断不减少体积）：keep={keep}, cap={cap}"
        );
        assert!(
            cap > 256 * 1024,
            "上限应高于 read_file 的 256KB，以免误伤内置工具输出：cap={cap}"
        );
    }

    fn asst(content: Option<&str>, calls: Vec<(&str, &str)>) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: content.map(String::from),
            tool_calls: Some(
                calls
                    .into_iter()
                    .map(|(id, name)| crate::llm::ToolCall {
                        id: id.into(),
                        r#type: "function".into(),
                        function: crate::llm::ToolCallFunction {
                            name: name.into(),
                            arguments: "{}".into(),
                        },
                    })
                    .collect(),
            ),
            tool_call_id: None,
            images: Vec::new(),
        }
    }

    fn tool_resp(id: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some("ok".into()),
            tool_calls: None,
            tool_call_id: Some(id.into()),
            images: Vec::new(),
        }
    }

    fn user_msg(s: &str) -> ChatMessage {
        ChatMessage {
            role: "user".into(),
            content: Some(s.into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }
    }

    /// 校验：每条 tool 消息都有前置声明；每个 assistant 的 tool_calls 都不缺结果（有占位也算）。
    fn assert_paired(messages: &[ChatMessage]) {
        let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
        for m in messages {
            match m.role.as_str() {
                "assistant" => {
                    if let Some(cs) = &m.tool_calls {
                        for c in cs {
                            declared.insert(c.id.clone());
                        }
                    }
                }
                "tool" => {
                    let id = m.tool_call_id.as_deref().expect("tool 消息必须有 call_id");
                    assert!(
                        declared.contains(id),
                        "tool 消息 {id} 在位置无前置 assistant 声明"
                    );
                }
                _ => {
                    // user/其他角色不重置 declared：占位工具结果允许跨消息（但正常历史不会跨 assistant）
                }
            }
        }
    }

    #[test]
    fn 自愈_孤儿_尾部缺失_补插占位() {
        // 场景复现 id=912：assistant 声明 wait_task 但会话在此中断（无 tool 结果）
        let mut msgs = vec![
            user_msg("用户提问"),
            asst(None, vec![("call_wait", "wait_task")]),
        ];
        let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
        heal_orphan_tool_calls(&mut msgs, &mut ids);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2].role, "tool");
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_wait"));
        assert!(msgs[2].content.as_deref().unwrap_or("").contains("占位"));
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_孤儿_中间缺失_保留已有结果() {
        // 场景复现 id=842：assistant 声明两个调用，仅第一个有结果，第二个缺失
        // 之后直接跟 user 消息（中断后用户继续发言）
        let mut msgs = vec![
            user_msg("改 bug"),
            asst(
                None,
                vec![("call_edit", "edit_file"), ("call_wait", "wait_task")],
            ),
            tool_resp("call_edit"),
            user_msg("继续完成"),
        ];
        let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
        heal_orphan_tool_calls(&mut msgs, &mut ids);
        // 原 4 条 + 补插 1 条占位
        assert_eq!(msgs.len(), 5);
        // 顺序：asst -> tool(call_edit) -> tool(占位 call_wait) -> user
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_edit"));
        assert_eq!(msgs[3].tool_call_id.as_deref(), Some("call_wait"));
        assert_eq!(msgs[3].role, "tool");
        assert_eq!(msgs[4].role, "user");
        // assistant 的 tool_calls 必须保留（不能剥离，否则已有结果变游离）
        assert_eq!(msgs[1].tool_calls.as_ref().unwrap().len(), 2,);
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_游离tool消息_删除() {
        // 畸形序列：tool 结果出现在没有任何声明的 assistant 之前
        let mut msgs = vec![
            user_msg("开始"),
            tool_resp("call_orphan"), // 游离 tool：前面无声明
            asst(None, vec![("call_a", "read_file")]),
            tool_resp("call_a"),
        ];
        let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
        heal_orphan_tool_calls(&mut msgs, &mut ids);
        assert_eq!(msgs.len(), 3);
        // 游离 tool 被删除，序列变为 user -> asst(call_a) -> tool(call_a)
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[1].tool_calls.as_ref().unwrap()[0].id, "call_a");
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_a"));
        assert!(!msgs
            .iter()
            .any(|m| m.tool_call_id.as_deref() == Some("call_orphan")));
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_正常序列不动() {
        let mut msgs = vec![
            user_msg("任务"),
            asst(None, vec![("call_1", "run_command")]),
            tool_resp("call_1"),
            user_msg("继续"),
        ];
        let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
        heal_orphan_tool_calls(&mut msgs, &mut ids);
        assert_eq!(msgs.len(), 4);
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_重复结果_保留一条() {
        // 同一 call_id 出现两个结果：后者视为游离删除，序列仍合法
        let mut msgs = vec![
            user_msg("任务"),
            asst(None, vec![("call_1", "run_command")]),
            tool_resp("call_1"),
            tool_resp("call_1"), // 重复结果
            user_msg("继续"),
        ];
        let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
        heal_orphan_tool_calls(&mut msgs, &mut ids);
        assert_eq!(msgs.len(), 4);
        assert!(
            !msgs[..]
                .iter()
                .filter(|m| m.tool_call_id.as_deref() == Some("call_1") && m.role == "tool")
                .count()
                > 1
        );
        assert_paired(&msgs);
    }

    /// 压缩重建 id 表：位置完全对齐（system=None / summary=新 id / 尾部沿用原 id）
    #[test]
    fn 压缩后重建消息id表_位置对齐() {
        use crate::context::CompactionResult;
        // 原始：[system, u1, a1, u2, a2]（下标 0..4），被取代 [1,3]
        let original: Vec<Option<i64>> = vec![None, Some(11), Some(12), Some(13), Some(14)];
        let res = CompactionResult {
            // 新序列：[system, summary, u2, a2]
            messages: vec![
                user_msg("sys-placeholder"),
                user_msg("摘要"),
                user_msg("u2"),
                user_msg("a2"),
            ],
            summary: "摘要".into(),
            tokens_before: 500,
            tokens_after: 100,
            dropped_count: 2,
            summary_index: Some(1),
            superseded_range: Some((1, 2)),
        };
        // 把首条改成真的 system 角色
        let mut res = res;
        res.messages[0].role = "system".into();

        // superseded_end = 2 → 保留尾部从原始下标 3 开始
        let ids = rebuild_ids_after_compaction(&res, 2, Some(99), &original);
        assert_eq!(ids.len(), res.messages.len());
        assert_eq!(ids[0], None); // system：无 DB 行
        assert_eq!(ids[1], Some(99)); // summary：新插入的检查点行
        assert_eq!(ids[2], Some(13)); // u2：沿用原 id（原始下标 3 = end+1）
        assert_eq!(ids[3], Some(14)); // a2：原始下标 4
    }

    /// 压缩重建 id 表：无 system 的历史（子代理/边界场景）也不能错位
    #[test]
    fn 压缩后重建消息id表_无system() {
        use crate::context::CompactionResult;
        // 原始：[u1, a1, u2]（下标 0..2），被取代 [0,1] → 新序列 [summary, u2]
        let original: Vec<Option<i64>> = vec![Some(21), Some(22), Some(23)];
        let res = CompactionResult {
            messages: vec![user_msg("摘要"), user_msg("u2")],
            summary: "摘要".into(),
            tokens_before: 300,
            tokens_after: 50,
            dropped_count: 2,
            summary_index: Some(0),
            superseded_range: Some((0, 1)),
        };
        let ids = rebuild_ids_after_compaction(&res, 1, Some(77), &original);
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], Some(77)); // summary
        assert_eq!(ids[1], Some(23)); // u2：原始下标 2 = end+1
    }

    #[test]
    fn 内置工具名容错匹配() {
        // 规范名直接命中
        assert_eq!(resolve_builtin_tool("use_skill"), Some("use_skill"));
        assert_eq!(
            resolve_builtin_tool("spawn_subagent"),
            Some("spawn_subagent")
        );
        // 连字符 / 大小写容错
        assert_eq!(resolve_builtin_tool("use-skill"), Some("use_skill"));
        // 内置工具集（fs/shell）不在容错表内，走工具集分发
        assert_eq!(resolve_builtin_tool("read_file"), None);
        assert_eq!(resolve_builtin_tool("run_command"), None);
        assert_eq!(resolve_builtin_tool("fs-tool"), None);
        assert_eq!(resolve_builtin_tool("shell-tool"), None);
        // 任意 xxx-tool 不应误映射到内置
        assert_eq!(resolve_builtin_tool("foo-tool"), None);
        // MCP 重连工具：规范名与容错名都要命中
        assert_eq!(resolve_builtin_tool("mcp_reconnect"), Some("mcp_reconnect"));
        assert_eq!(resolve_builtin_tool("mcp-reconnect"), Some("mcp_reconnect"));
        assert_eq!(resolve_builtin_tool("MCP_RECONNECT"), Some("mcp_reconnect"));
    }

    #[test]
    fn fs工具名归一化_覆盖常见幻觉变体() {
        // 已是规范名：原样
        assert_eq!(normalize_fs_tool_name("read_file"), "read_file");
        assert_eq!(normalize_fs_tool_name("run_command"), "run_command");
        // 连字符 / 点 / 空格 / 大小写
        assert_eq!(normalize_fs_tool_name("read-file"), "read_file");
        assert_eq!(normalize_fs_tool_name("Read_File"), "read_file");
        assert_eq!(normalize_fs_tool_name("list.dir"), "list_dir");
        assert_eq!(normalize_fs_tool_name("write file"), "write_file");
        // `_tool` 后缀剥离
        assert_eq!(normalize_fs_tool_name("edit_file_tool"), "edit_file");
        assert_eq!(
            normalize_fs_tool_name("get-task-output-tool"),
            "get_task_output"
        );
        // 驼峰
        assert_eq!(normalize_fs_tool_name("readFile"), "read_file");
        assert_eq!(normalize_fs_tool_name("listDir"), "list_dir");
        // 未知名字原样透传（不误映射）
        assert_eq!(normalize_fs_tool_name("foo"), "foo");
        assert_eq!(normalize_fs_tool_name("readfile"), "readfile");
        assert_eq!(normalize_fs_tool_name("github__search"), "github__search");
    }

    #[test]
    fn 迭代上限提示_含统计与可操作建议() {
        // 高失败占比 → 判定为「工具反复失败」循环，建议检查工具报错
        let loop_msg = iteration_limit_message(200, 150, 120);
        assert!(loop_msg.contains("200"), "应含上限: {loop_msg}");
        assert!(loop_msg.contains("150"), "应含工具轮数: {loop_msg}");
        assert!(loop_msg.contains("120"), "应含失败次数: {loop_msg}");
        assert!(
            loop_msg.contains("反复调用失败的工具"),
            "高失败占比应提示循环: {loop_msg}"
        );

        // 低失败占比 → 判定为任务过大，建议继续/调大上限/拆小
        let big_msg = iteration_limit_message(200, 200, 3);
        assert!(
            big_msg.contains("任务可能确实较大"),
            "低失败占比应提示任务大: {big_msg}"
        );
        assert!(
            big_msg.contains("继续"),
            "应给出「继续」的操作建议: {big_msg}"
        );
        assert!(
            big_msg.contains("max_iterations"),
            "应指出可调大设置: {big_msg}"
        );

        // 边界：无工具调用（纯对话被截断）不应误判为循环
        let none_msg = iteration_limit_message(200, 0, 0);
        assert!(
            !none_msg.contains("反复调用失败的工具"),
            "无工具轮不应判为循环: {none_msg}"
        );
        assert!(none_msg.contains("任务可能确实较大"));

        // 边界：恰好一半失败 → 判为循环（>= 半数）
        let half = iteration_limit_message(200, 10, 5);
        assert!(
            half.contains("反复调用失败的工具"),
            "半数失败应判为循环: {half}"
        );
    }

    /// 回归护栏：`/` 开头的 **Unix 绝对路径**不得被当成技能调用。
    ///
    /// 旧实现只要消息以 `/` 打头就把首个 token 当技能名：`/etc/hosts 看一下` 会被解析为
    /// 技能名 `etc/hosts`（技能目录名不可能含路径分隔符），凭空注入一条
    /// 「用户输入了 /etc/hosts，但该技能不存在」的误导提示——污染上下文且与用户意图无关。
    #[test]
    fn 斜杠前缀路径不当作技能调用() {
        // 路径形态：都不应被判为技能 token
        assert!(!is_skill_token("etc/hosts"));
        assert!(!is_skill_token("usr/local/bin"));
        assert!(!is_skill_token("/"));
        assert!(!is_skill_token(""));
        assert!(!is_skill_token(".."));
        assert!(!is_skill_token("~"));
        assert!(!is_skill_token("~/.config"));
        assert!(!is_skill_token(r"Users\me\proj"));
        // 正常技能名（含连字符/下划线/中文）仍应通过
        assert!(is_skill_token("my-skill"));
        assert!(is_skill_token("code_review"));
        assert!(is_skill_token("代码审查"));
    }

    /// 端到端（不依赖磁盘技能）：`/路径` 消息不得注入「技能不存在」提示，
    /// 而 `/不存在的技能名` 的这一提示必须保留（提示本身是有用的）。
    #[tokio::test]
    async fn 斜杠路径消息不注入误导提示_技能名缺失仍提示() {
        let dir = std::env::temp_dir().join(format!("coder-agent-slash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });

        // ① 绝对路径：原文完整保留，且不带任何「技能」提示
        let out = augment_user_content(&state, &dir.to_string_lossy(), "/etc/hosts 看一下内容");
        assert_eq!(out, "/etc/hosts 看一下内容", "路径消息应原样保留: {out}");
        assert!(!out.contains("技能"), "路径消息不应注入技能提示: {out}");

        // ② 形似技能名但不存在：保留「不存在」提示（帮助用户发现拼写错误）
        let out2 = augment_user_content(&state, &dir.to_string_lossy(), "/no-such-skill 干活");
        assert!(
            out2.contains("该技能不存在"),
            "不存在的技能名应给出提示: {out2}"
        );
        assert!(out2.contains("no-such-skill"), "提示应含用户输入名: {out2}");
        assert!(!out2.contains("No such"), "不应混入英文文案");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏（工具开关 × 执行侧）：`tool_policy_deny` 必须先归一化再判定。
    ///
    /// 模型常幻觉出 `run-command` / `Run_Command` / `read_file_tool` 这类变体，执行侧本就
    /// 会把它们归一化成规范名后交给内置工具集。若用原始名去查黑名单，用变体名即可绕过
    /// 黑名单——这是本功能最容易被忽略的绕过点。同样的判定必须覆盖三个追加项
    /// （`use_skill` / `spawn_subagent` / `mcp_reconnect`）。
    #[tokio::test]
    async fn 工具开关执行侧判定_归一化变体不可绕过() {
        let dir = std::env::temp_dir().join(format!("coder-agent-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });

        // ① 无配置文件 = 全开：任何名字都不拦
        assert!(tool_policy_deny(&state, "", "run_command").is_none());
        assert!(tool_policy_deny(&state, "", "run-command").is_none());

        // ② 黑名单禁 run_command + spawn_subagent + 某 MCP server
        let p = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "blacklist",
            "builtin": { "run_command": true, "spawn_subagent": true },
            "mcp": { "servers": { "browser": true } },
        }))
        .unwrap();
        assert!(p.is_enabled());
        state.tool_policy.set_policy_for("", p).await.expect("写盘应成功");

        // 规范名被拦
        assert!(tool_policy_deny(&state, "", "run_command").is_some());
        // **幻觉变体也必须被拦**（归一化先于判定）
        for variant in [
            "run-command",
            "Run_Command",
            "run.command",
            "run command",
            "run_command_tool",
            "RUN_COMMAND",
        ] {
            assert!(
                tool_policy_deny(&state, "", variant).is_some(),
                "变体 `{variant}` 不得绕过黑名单（必须先归一化再判定）"
            );
        }
        // 追加项变体同样被拦
        assert!(tool_policy_deny(&state, "", "spawn_subagent").is_some());
        assert!(tool_policy_deny(&state, "", "spawn-subagent").is_some());
        // MCP server 级禁用：其工具全名被拦
        assert!(tool_policy_deny(&state, "", "mcp__browser__navigate").is_some());
        // 未被禁的工具正常放行（不得误伤）
        assert!(tool_policy_deny(&state, "", "read_file").is_none());
        assert!(tool_policy_deny(&state, "", "read-file").is_none());
        assert!(tool_policy_deny(&state, "", "mcp__github__search_code").is_none());
        assert!(tool_policy_deny(&state, "", "ex__foo__bar").is_none());

        // ③ 白名单「只允许读写文件」：命令执行与追加项全被拦
        let w = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "whitelist",
            "builtin": {
                "read_file": true, "write_file": true, "list_dir": true, "edit_file": true,
            },
        }))
        .unwrap();
        state.tool_policy.set_policy_for("", w).await.expect("写盘应成功");
        for allowed in ["read_file", "write_file", "list_dir", "edit_file"] {
            assert!(
                tool_policy_deny(&state, "", allowed).is_none(),
                "白名单内 {allowed} 应放行"
            );
        }
        for banned in [
            "run_command",
            "run_background",
            "wait_task",
            "kill_task",
            "get_task_output",
            "use_skill",
            "spawn_subagent",
            "mcp_reconnect",
            "mcp__github__search_code",
            "ex__foo__bar",
        ] {
            assert!(
                tool_policy_deny(&state, "", banned).is_some(),
                "白名单外 {banned} 必须被拦"
            );
        }

        // ④ 总开关关闭 → 全部放行（含刚才被禁的）
        let off = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": false, "mode": "whitelist", "builtin": { "read_file": true },
        }))
        .unwrap();
        state.tool_policy.set_policy_for("", off).await.expect("写盘应成功");
        assert!(tool_policy_deny(&state, "", "run_command").is_none());
        assert!(tool_policy_deny(&state, "", "mcp__github__search_code").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：热重载后执行侧判定立即跟随新配置。
    ///
    /// 工具开关是「活配置」（`.coder/tools.json` 由周期任务监测）：若执行侧读到的仍是
    /// 启动时的快照，用户改了配置却发现限制没生效——与 `lan_enabled` 的前车之鉴同类。
    #[tokio::test]
    async fn 工具开关热重载后立即生效() {
        let dir = std::env::temp_dir().join(format!("coder-agent-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });

        assert!(tool_policy_deny(&state, "", "run_command").is_none(), "初始全开");

        // 外部直接写文件（模拟用户/AI 手改），再手动重载
        let cfg_dir = dir.join(".coder");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("tools.json"),
            r#"{"enabled":true,"mode":"blacklist","builtin":{"run_command":true}}"#,
        )
        .unwrap();
        state.tool_policy.reload_for("").await;
        assert!(
            tool_policy_deny(&state, "", "run_command").is_some(),
            "重载后必须立即生效"
        );

        // 删除文件 = 回到全开（用户清空限制的合法手段）
        std::fs::remove_file(cfg_dir.join("tools.json")).unwrap();
        state.tool_policy.reload_for("").await;
        assert!(
            tool_policy_deny(&state, "", "run_command").is_none(),
            "配置删除后应回到不做限制"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端护栏（工具开关 × mock 回复）：未配置 LLM 时列出的工具必须同样遵守
    /// 项目级开关——该清单是用户配置开关后的第一处可见反馈，若列出被禁工具，
    /// 用户会以为开关没生效（而真实请求里它们并不存在）。
    #[tokio::test]
    async fn mock回复的工具清单遵守工具开关() {
        let dir = std::env::temp_dir().join(format!("coder-agent-mock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let session = db.create_session(&dir.to_string_lossy()).unwrap();

        // 白名单：只允许读写文件
        state
            .tool_policy
            .set_policy_for("", 
                crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
                    "enabled": true,
                    "mode": "whitelist",
                    "builtin": { "read_file": true, "write_file": true },
                }))
                .unwrap(),
            )
            .await
            .expect("写盘应成功");

        let sink = state
            .runs
            .ensure_active("run-mock-policy", &session.id)
            .expect("注册 run");
        let text = run_exec(
            &state,
            &session.id,
            "列出可用工具",
            &sink,
            true,
        )
        .await
        .expect("mock 模式应返回回复");
        assert!(text.starts_with("[mock 模式]"), "未配置 LLM 应走 mock: {text}");
        assert!(text.contains("read_file"), "白名单内工具应列出: {text}");
        assert!(text.contains("write_file"), "白名单内工具应列出: {text}");
        for banned in ["run_command", "run_background", "spawn_subagent", "mcp_reconnect"] {
            assert!(
                !text.contains(banned),
                "mock 回复不得列出被禁工具 {banned}: {text}"
            );
        }
        assert!(
            text.contains("项目级工具开关已生效"),
            "应显式告知开关已生效（否则用户不知为何工具变少）: {text}"
        );

        state.runs.finish("run-mock-policy");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_reconnect工具定义完整() {
        let td = mcp_reconnect_tool_def();
        let f = &td.function;
        assert_eq!(
            f.get("name").and_then(|v| v.as_str()),
            Some("mcp_reconnect")
        );
        assert!(f
            .get("description")
            .and_then(|v| v.as_str())
            .map(|d| d.contains("重连"))
            .unwrap_or(false));
        // 必填参数 server
        let params = f.get("parameters").expect("应有 parameters");
        let required = params
            .get("required")
            .and_then(|v| v.as_array())
            .expect("应有 required");
        assert!(required.iter().any(|v| v.as_str() == Some("server")));
    }

    /// 工作区记忆索引 + 目录清单：`.coder/memory/*.md|*.txt` 存在时注入上下文段（仅清单，无正文）；
    /// 非 md/txt 条目（工具产物/子目录）如实列入记忆段；工作区根目录一层条目单独成「工作区文件」段，
    /// 目录带尾随 `/` 标记。三段都只进上下文，system 段逐字节不变。
    #[tokio::test]
    async fn 工作区记忆_有md与txt时注入且不进system() {
        let dir = std::env::temp_dir().join(format!("coder-agent-mem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let cwd = dir.to_string_lossy().to_string();

        // 无 .coder/memory → 不注入；system 段永不含该段
        // （`Db::open` 会在 cwd 下建 data.db，故根目录清单此时已列出 3 个 DB 文件——
        //   失败断言只打印上下文摘要，不打印完整 ctx，免得刷屏。）
        let (sys0, ctx0) = build_system_prompt(&cwd, &state, true, false).await;
        assert!(!ctx0.contains("## 工作区记忆"), "无记忆目录不应注入 {ctx0}");
        assert!(!sys0.contains("## 工作区记忆"), "system 段永不含工作区记忆");
        assert!(
            ctx0.find("## 工作区文件").unwrap() < ctx0.find("## 工作区记忆").unwrap_or(usize::MAX),
            "新增段应追加在既有上下文段之后"
        );

        // 建 .coder/memory + md/txt + 非记忆条目 → 记忆段注入清单（仅文件名+时间）
        std::fs::create_dir_all(dir.join(".coder/memory")).unwrap();
        std::fs::write(dir.join(".coder/memory/facts.md"), "x").unwrap();
        std::fs::write(dir.join(".coder/memory/note.txt"), "y").unwrap();
        std::fs::write(dir.join(".coder/memory/ignore.json"), "{}").unwrap();
        let (sys1, ctx1) = build_system_prompt(&cwd, &state, true, false).await;
        assert!(ctx1.contains("## 工作区记忆"), "有记忆文件应注入: {ctx1}");
        assert!(ctx1.contains("facts.md"), "清单应含 facts.md");
        assert!(ctx1.contains("note.txt"), "清单应含 note.txt");
        assert!(
            ctx1.contains("ignore.json"),
            "非 md/txt 条目应如实列入（否则模型要再查一次）: {ctx1}"
        );
        assert_eq!(sys0, sys1, "工作区记忆只进上下文，system 段必须逐字节不变");

        // 根目录放一个普通文件 → 新增「工作区文件」段（一层条目：文件 + 目录）
        std::fs::write(dir.join("README.md"), "# 临时工作区").unwrap();
        let (sys2, ctx2) = build_system_prompt(&cwd, &state, true, false).await;
        assert!(ctx2.contains("## 工作区文件"), "有根条目应注入: {ctx2}");
        assert!(ctx2.contains("- README.md"), "清单应含 README.md: {ctx2}");
        assert!(ctx2.contains("- .coder/"), "目录应带尾随 / 列出: {ctx2}");
        assert_eq!(
            sys1, sys2,
            "工作区文件段只进上下文，system 段必须逐字节不变"
        );
        // 段间顺序：记忆清单在前、根目录文件在后（新段追加在既有段之后）
        assert!(
            ctx2.find("## 工作区记忆").unwrap() < ctx2.find("## 工作区文件").unwrap(),
            "新段应追加在上下文段末尾，不改动既有段顺序: {ctx2}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `.coder/system_append.md`：作为紧跟角色段之后的「自定义指令」段注入；缺失则无该段。
    #[tokio::test]
    async fn 追加指令文件注入自定义指令段() {
        let dir = std::env::temp_dir().join(format!("coder-agent-append-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let cwd = dir.to_string_lossy().to_string();

        // 无 append 文件 → 无「自定义指令」段
        let (base, _) = build_system_prompt(&cwd, &state, true, false).await;
        assert!(
            !base.contains("## 自定义指令"),
            "无 append 不应有该段: {base}"
        );

        // 建 append 文件 → 注入
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder/system_append.md"), "本项目一律使用 pnpm。").unwrap();
        let (sys, _) = build_system_prompt(&cwd, &state, true, false).await;
        assert!(sys.contains("## 自定义指令"), "有 append 应有该段: {sys}");
        assert!(sys.contains("本项目一律使用 pnpm。"), "append 正文应注入");
        // 追加段紧跟「身份与目标」之后、且在「运行环境」之前
        let id_pos = sys.find("## 身份与目标").unwrap();
        let app_pos = sys.find("## 自定义指令").unwrap();
        let env_pos = sys.find("## 运行环境").unwrap();
        assert!(
            id_pos < app_pos && app_pos < env_pos,
            "自定义指令段应紧跟角色段之后、环境段之前"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上下文段注入判据为**结构化标记** `kind='context'`，不是正文前缀嗅探。
    ///
    /// 旧实现用 `content.starts_with("⟦ctx⟧")` 判断是否已注入：用户粘贴同样前缀的文本
    /// 会被误判成「已注入」→ 整个上下文段（技能/规则/子代理）被静默跳过。
    #[tokio::test]
    async fn 上下文注入判据用kind而非正文前缀() {
        let dir = std::env::temp_dir().join(format!("coder-agent-ctxkind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let _state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let session = db.create_session(&dir.to_string_lossy()).unwrap();
        let sid = session.id.clone();

        // 用户粘贴了与标记同前缀的普通消息（kind=NULL）→ 不得被当作「已注入」
        db.insert_message(
            &sid,
            NewMessage {
                role: "user",
                content: Some(&format!("{CONTEXT_MARK_PREFIX}这是我粘贴的文本")),
                ..NewMessage::default()
            },
        )
        .unwrap();
        assert!(
            !db.has_context_message(&sid).unwrap(),
            "普通消息不应被计为已注入上下文"
        );

        // 真正注入上下文段后标记为 context
        db.insert_context_message(&sid, &format!("{CONTEXT_MARK_PREFIX}\nctx body"))
            .unwrap();
        assert!(
            db.has_context_message(&sid).unwrap(),
            "注入后应按 kind 判为已注入"
        );
        let hist = db.load_history(&sid).unwrap();
        let ctx_msg = hist
            .iter()
            .find(|m| m.kind.as_deref() == Some(CONTEXT_KIND))
            .expect("历史应带回 kind");
        assert!(ctx_msg
            .content
            .as_deref()
            .unwrap_or("")
            .contains("ctx body"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：硬裁剪（降级路径）后 messages 与 msg_ids 必须仍等长，且检查点消息
    /// 出现在内存序列中（system 之后）。旧实现只往 new_ids 加摘要槽位、不往 trimmed 插
    /// 消息 → debug 断言 panic（任务卡 running）、release 静默错位（下一次压缩把错误行
    /// 标记 superseded）。E2E 实测触发：context_window 小时溢出路径走 hard trim 即 panic。
    #[tokio::test]
    async fn 硬裁剪后消息与id对齐且检查点在序列中() {
        let dir = std::env::temp_dir().join(format!("coder-agent-hardtrim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let session = db.create_session(&dir.to_string_lossy()).unwrap();
        let sid = session.id.clone();
        // 3 条真实消息（DB 行），模拟可被裁剪的历史
        let id1 = db
            .insert_message(
                &sid,
                NewMessage {
                    role: "user",
                    content: Some("第一轮问题"),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id;
        let id2 = db
            .insert_message(
                &sid,
                NewMessage {
                    role: "assistant",
                    content: Some("第一轮回答"),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id;
        let id3 = db
            .insert_message(
                &sid,
                NewMessage {
                    role: "user",
                    content: Some("第二轮问题"),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id;

        let sys = |content: &str| ChatMessage {
            role: "system".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        };
        let usr = |content: &str| ChatMessage {
            role: "user".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        };
        let mut messages = vec![
            sys("S"),
            usr("第一轮问题"),
            asst(Some("第一轮回答"), vec![]),
            usr("第二轮问题"),
        ];
        let mut msg_ids = vec![None, Some(id1), Some(id2), Some(id3)];
        // trimmed = system + 保留尾部（第二轮问题）；dropped = 前 2 条 body
        let trimmed = vec![sys("S"), usr("第二轮问题")];

        let sink = state
            .runs
            .ensure_active("run-test-hardtrim", &sid)
            .expect("注册 run");
        apply_hard_trim(&state, &sid, trimmed, 2, &sink, &mut messages, &mut msg_ids);

        // 对齐不变量：messages 与 msg_ids 等长（旧实现此处 debug_assert panic）
        assert_eq!(
            messages.len(),
            msg_ids.len(),
            "messages 与 msg_ids 必须等长"
        );
        // 检查点消息在 system 之后（index 1），内容带定界标签
        assert_eq!(messages[1].role, "user");
        assert!(
            messages[1]
                .content
                .as_deref()
                .unwrap_or("")
                .contains("<compacted-summary>"),
            "index 1 应为检查点消息: {:?}",
            messages[1].content
        );
        // 尾部保留消息的 id 仍指向原 DB 行（不错位）
        assert_eq!(msg_ids[2], Some(id3), "尾部 id 不应错位: {msg_ids:?}");
        // DB：被裁行已标记 superseded，可见行 = 检查点 + 保留尾部
        let visible = db.load_history(&sid).unwrap();
        assert_eq!(
            visible.len(),
            2,
            "可见行应为检查点 + 保留尾部: {}",
            visible.len()
        );
        assert_eq!(visible[0].role, "summary");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 运行中补入的消息：注入后 messages / msg_ids **仍严格等长**（项目核心不变量），
    /// 内容过 `augment_user_content` 增强、`kind='input'` 落库、内存输入队列被排空。
    ///
    /// 这是「立即插入」功能的正确性核心：注入点在轮边界，位置与 id 表必须保持对齐，
    /// 否则后续压缩会把错误的 DB 行标记为 superseded（release 下静默错位）。
    #[tokio::test]
    async fn 补入消息注入后消息与id表仍等长() {
        let dir = std::env::temp_dir().join(format!("coder-agent-inject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let session = db.create_session(&dir.to_string_lossy()).unwrap();
        let sid = session.id.clone();
        let run = db.create_run(&sid, "原始任务", None, None).unwrap();
        let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

        // 模拟「执行到一半」的上下文：system + 一条 assistant(tool_calls) + 其 tool 结果
        let mut messages = vec![
            ChatMessage {
                role: "system".into(),
                content: Some("S".into()),
                tool_calls: None,
                tool_call_id: None,
                images: Vec::new(),
            },
            asst(None, vec![("call_1", "run_command")]),
            tool_resp("call_1"),
        ];
        // 与 messages 等长：system / assistant / tool 各有真实 DB 行 id
        let a_id = db
            .insert_message(&sid, crate::db::NewMessage::assistant_calls(None, "[]"))
            .unwrap()
            .id;
        let t_id = db
            .insert_message(
                &sid,
                crate::db::NewMessage::tool_result("call_1", "run_command", "{}", "ok"),
            )
            .unwrap()
            .id;
        let mut msg_ids: Vec<Option<i64>> = vec![None, Some(a_id), Some(t_id)];

        // 任务执行中途用户插入一条（含 @文件 引用，验证增强路径）
        std::fs::write(dir.join("note.txt"), "文件内容XYZ").unwrap();
        state
            .runs
            .request_input(&run.id, &sid, "请改成正则 @note.txt", None, None)
            .unwrap()
            .expect("活跃 run 应接受输入");

        let ok = inject_pending_inputs(
            &state,
            &sid,
            &dir.to_string_lossy(),
            &sink,
            &mut messages,
            &mut msg_ids,
        );
        assert!(ok, "注入应成功");
        // 核心不变量
        assert_eq!(
            messages.len(),
            msg_ids.len(),
            "messages 与 msg_ids 必须等长"
        );
        assert_eq!(messages.len(), 4, "应追加一条 user 消息");
        assert_eq!(messages[3].role, "user");
        // 增强生效：@文件 内容被注入发给模型的那份
        let sent = messages[3].content.as_deref().unwrap();
        assert!(
            sent.contains("文件内容XYZ"),
            "发给模型的内容应含 @引用文件正文: {sent}"
        );
        assert!(sent.contains("请改成正则"), "应保留用户原文: {sent}");
        // 落库的是原文 + kind='input'；id 表指向该行
        let hist = db.load_history(&sid).unwrap();
        let inserted = hist
            .iter()
            .find(|m| m.kind.as_deref() == Some(INPUT_MESSAGE_KIND))
            .expect("应落库 kind=input");
        assert_eq!(
            inserted.content.as_deref(),
            Some("请改成正则 @note.txt"),
            "DB 应存原文"
        );
        assert_eq!(msg_ids[3], Some(inserted.id), "id 表应指向该行");
        // 工具调用配对未被破坏（补入消息插在 tool 结果**之后**，不在中间）
        assert_paired(&messages);
        // 输入队列已排空（不重复注入）
        assert!(sink.take_inputs().is_empty(), "排空后队列应为空");
        // input ↔ message 关联已回填
        let inputs = db.list_run_inputs(&run.id).unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].message_id, Some(inserted.id));

        state.runs.finish(&run.id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 补入消息必须插在**工具调用轮结束之后**：若插进 assistant(tool_calls) 与 tool 结果之间，
    /// 上游会以 400「tool calls and tool results do not match」拒收。
    /// 这里直接验证「工具轮中途注入」的场景：注入发生在循环顶（工具结果之后），配对完好。
    #[tokio::test]
    async fn 补入消息不插在工具调用与结果之间() {
        let dir =
            std::env::temp_dir().join(format!("coder-agent-inject-pair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let session = db.create_session(&dir.to_string_lossy()).unwrap();
        let sid = session.id.clone();
        let run = db.create_run(&sid, "任务", None, None).unwrap();
        let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

        // 多工具一轮：assistant 声明 2 个调用，结果按序回填
        let mut messages = vec![
            ChatMessage {
                role: "system".into(),
                content: Some("S".into()),
                tool_calls: None,
                tool_call_id: None,
                images: Vec::new(),
            },
            asst(None, vec![("c1", "read_file"), ("c2", "list_dir")]),
            tool_resp("c1"),
            tool_resp("c2"),
        ];
        let mut msg_ids: Vec<Option<i64>> = vec![None, Some(1), Some(2), Some(3)];

        state
            .runs
            .request_input(&run.id, &sid, "插一句纠偏", None, None)
            .unwrap();
        assert!(inject_pending_inputs(
            &state,
            &sid,
            &dir.to_string_lossy(),
            &sink,
            &mut messages,
            &mut msg_ids
        ));
        // 注入位置 = 末尾（两个 tool 结果之后），配对完整
        assert_eq!(messages.last().unwrap().role, "user");
        assert_eq!(messages.len(), msg_ids.len());
        assert_paired(&messages);
        // 每个 tool 消息之前都有声明它的 assistant
        let tool_positions: Vec<usize> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == "tool")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(tool_positions, vec![2, 3], "工具结果位置不应被插入消息挤动");

        state.runs.finish(&run.id);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
