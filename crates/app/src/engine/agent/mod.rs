//! Agent 循环：LLM 决策 → 工具调用（内置工具集）→ 结果回填 → 继续对话。
//! 事件通过任务事件日志（run_events 表）持久化 + 内存广播投递：delta / tool_start / tool_result /
//! done / error / cancelled。
//! 前端经 /api/runs/:id/events 先重放 DB（since 断点）再实时订阅；**任务生命周期与 SSE 连接解耦**——
//! 事件先落库再广播，连接断开（刷新/切换会话/断网）不影响任务，进程重启后自动恢复执行。
//!
//! 集成的模块：
//! - `prompt::render`：system 装配（minijinja 模板 + 六个标签；内置正文见 `prompt::builtin`）
//! - `system_prompt`：上下文段构造（技能清单 / lazy MCP 清单 / 工作区不存在提示；
//!   每轮进 `<capabilities>`，不在此组装 system）
//! - `llm`：chat_stream_with_retry 流式调用（mpsc 事件流）+ chat_with_retry 摘要调用
//! - `context`：上下文压缩（needs_compaction / compact / trim_hard_report / SUMMARY_PROMPT）
//! - 溢出自恢复：LLM 返回 Overflow 或流中断错误时，强制压缩后重试（仅一次）

use crate::engine::context;
use crate::engine::runs::RunSink;
use crate::model::llm::{ChatMessage, ImagePart, LlmConfig, TokenUsage};
use crate::platform::db::NewMessage;
use crate::platform::state::{AppState, SharedState};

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
            //
            // sink **先取一次留住**：`finalize_panicked_run` 也需要它（`finalize_panicked_run` 的
            // 文档说明它何时用得上），而它自己会先 `runs.finish` 释放 entry——那时再取就是 None。
            let sink = state.runs.sink_for_run(&run_id);
            if let Some(sink) = &sink {
                let _ = sink.emit(&ChatEvent::error(format!(
                    "任务执行时发生内部错误（panic），已中止：{reason}。这是宿主缺陷，请附上该任务 id 反馈"
                )));
            }
            finalize_panicked_run(&state, &run_id, &detail, sink.as_ref()).await;
        }
    })
}

/// `spawn_run` 捕获到 panic 后的**收尾唯一入口**：落终态、结算目标、推进会话队列、释放活跃 entry。
///
/// 为什么不能只做「落终态 + 释放 entry」：`finalize_run` 还做另外两件事，而它们都不是
/// 可选的收尾装饰——
/// - 目标结算（[`goal_host::settle_goal_turn`]）：`error` 且目标 active → 暂停目标。
///   漏了它，目标会**停在 active 却无人续跑**（运行时还挂着一张 permit，续跑闸门被它挡住）；
/// - `settle_after_run`：`promote_queued_run` 的调用点之一（其余是 `queue_run` 端点、
///   `finalize_run`、两条 `run_dispatch` 早退路径，以及维护轮的兜底扫描）。漏了它，
///   一次 panic 就让该会话的任务队列**永远不再推进**，用户看到的是「任务报错结束，
///   排队中的下一条永远排队中」。
///   **新增终态路径时也必须补一次**；就算漏了，维护轮也会把它捞回来（最多晚一分钟）。
///
/// 与 `finalize_run` 的刻意差异：**不发 `Done` / `Cancelled`**——错误已经由 `spawn_run`
/// 发的 `Error` 事件说明，多一条 `Done` 会让前端把一次失败的 run 渲染成正常收尾。
///
/// `sink` 为 `None` 表示 panic 发生在 `ensure_active` 之前（entry 未注册）：此时既没有
/// 事件流可写，也没有 permit 可结算，跳过目标结算并告警。
async fn finalize_panicked_run(
    state: &SharedState,
    run_id: &str,
    detail: &str,
    _sink: Option<&RunSink>,
) {
    let session_id = match state.db.get_run(run_id) {
        Ok(Some(run)) => Some(run.session_id),
        Ok(None) => {
            tracing::warn!(run = %run_id, "panic 收尾：任务行不存在，跳过目标结算与队列推进");
            None
        }
        // 读库失败也要把终态与 entry 释放做掉：那两件事是「僵尸任务」的唯一出路，
        // 不能因为一次读库失败退回去。只是本轮的目标结算与队列推进跳过。
        Err(e) => {
            tracing::error!(run = %run_id, "panic 收尾：读取任务失败，本轮跳过目标结算与队列推进: {e:#}");
            None
        }
    };
    // 目标结算要先于终态落库：它往本 run 的事件流里写 `ChatEvent::GoalState`，而
    // `finish_run` 会把重型事件裁掉（与 `finalize_run` 同一个理由）。panic 兜底同样
    // 尽力结算（`error` → 目标暂停），不能让目标停在 active 却没人续跑。
    if let Some(session_id) = session_id.as_deref() {
        goal_host::settle_goal_turn(state, session_id, run_id, "error", Some(detail)).await;
    }
    state.db.finish_run_or_log(run_id, "error", Some(detail));
    tracing::info!(run = %run_id, status = "error", "任务结束（panic 兜底）");
    // 释放活跃 entry，保证 idx_runs_one_active 放行、active_count 回落；
    // 必须在 `settle_after_run` 之前——`promote_queued_run` 依赖本会话已无活跃任务。
    state.runs.finish(run_id);
    if let Some(session_id) = session_id.as_deref() {
        // 留痕而不是丢弃：`settle_after_run` 是「这一轮结束后推队列」的唯一入口，
        // 它内部与失败不返回 `Err`（`promote_queued_run` 自己吞掉并把错误变成「没推到」），
        // 所以这里的 `let _` 实际上**不会丢弃任何错误**。
        let _ = settle_after_run(state, session_id);
        // panic 后目标若仍 active（暂停失败 / 已被改走）→ 重排续跑；已暂停时它什么都不做。
        goal_host::resume_after_run(state, session_id);
    }
}

// panic 位置捕获已抽到 `crate::platform::panic_guard`（进程级诊断基础设施，与 agent 循环无关）。
// 这里只转出，保证既有调用点（`agent::*`）与测试一字不改。
pub use crate::platform::panic_guard::{
    install_panic_location_hook, panic_message, take_panic_location,
};

/// 完成当前任务后自动开始会话队列中的下一个任务（FIFO）；无排队任务则什么都不做。
///
/// **同步函数**：内部只做 DB 读写与 `tokio::spawn`，无 await 点。
/// 保持同步是刻意的——`run_dispatch` 与队列推进互相调用，任何一方是 async 都会让编译器
/// 在计算 future 的 auto trait 边界时陷入类型循环（E0391），或推断不出 Send。
///
/// 「取出即出队」（[`crate::platform::db::Db::dequeue_run`] 单事务删除）保证并发/重启下同一条不会被提交两次。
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
    // 会话正在（手动）压缩上下文 → **不在这时出队**：压缩落库前的活跃复检要求
    // 「会话里没有别的任务」，此刻建出 run 等于把压缩打断。压缩结束时
    // `manual_compaction::compact_session_within` 会补一次 `settle_after_run` 把它放出来
    // （就算那次推进也漏了，周期维护的兜底推进仍会把它领回）。
    if state.compacting.is_compacting(session_id) {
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
                // 放回队列，避免「用户提交的任务凭空消失」（见函数文档）。
                //
                // **不在这一层判「会话是否还在」**：那样就有了两个作者——`enqueue_run`
                // 自己的 `WHERE EXISTS(sessions)` 才是唯一判据（2026-12 审查 P2）。这里只按
                // 放回的结果分档日志：会话已删时放回必然被拒（`SessionGone`），那不是
                // 「任务丢了」而是「会话没了」，报 error 会误导排障（实测：早退删掉后
                // 每轮一条假「该条已丢失」，而用例照样绿——因为判据在 db 侧）。
                match state
                    .db
                    .enqueue_run(session_id, &next.content, next.images.as_deref())
                {
                    Ok(_) => tracing::warn!(
                        session = %session_id,
                        "队列任务提交失败，已放回队列待重试: {e}"
                    ),
                    Err(e2) if e2.is::<crate::platform::db::SessionGone>() => tracing::warn!(
                        session = %session_id,
                        "队列任务所属会话已删除，丢弃该条: {e}"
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
    // 取消状态**只读一次并冻结**：`finish_turn` 是 await 点（验证最长等 120s），期间
    // 用户仍可能点停止。旧实现在算 status 时读一次、发终态事件时再读一次，于是
    // 「结算期间取消」会出现事件是 Cancelled、库里却写 error（或反过来）的分叉。
    let cancelled = sink.cancelled();
    let (status, error): (&str, Option<String>) = match &text {
        Some(_) => ("done", None),
        None if cancelled => ("cancelled", None),
        None => {
            // 落库失败原因：事件流里有 Error，但 run 记录此前只写 status=error、
            // error=NULL，重启/会话列表都看不出「为何失败」。取最近一条 Error 事件文案落库。
            ("error", sink.last_error())
        }
    };
    // **目标结算要先于终态事件**：`finish_turn` 会写 goal_state 记录并广播
    // `ChatEvent::GoalState`（落进本 run 的事件流），而 `finish_run` 会把重型事件裁掉、
    // 只留 outcome 摘要——终态之后写的事件会落在「终态已宣告、事件还在继续」的非法时序上。
    // 取消 / 出错且目标 active → 暂停目标；完成 → `finish_turn`（可能排下一轮续跑，那时本
    // run 还占着活跃位，续跑会走延后路径，等 `resume_after_run` 重排）。
    goal_host::settle_goal_turn(state, session_id, run_id, status, error.as_deref()).await;
    // 结算期间（`finish_turn` 的验证最长 120s）用户点了停止：冻结的 `cancelled` 是结算前的
    // 读数，看不到这次取消。取消即暂停——若目标刚被续跑排成 active，立刻按用户打断暂停
    // （否则验证一通过 / 续跑一放行，用户点过的停止就被吞掉了；评审 P2）。
    if !cancelled && sink.cancelled() {
        goal_host::pause_active_goal_for(
            state,
            session_id,
            crate::engine::goal::protocol::GOAL_PAUSE_REASON_USER_INTERRUPT,
        );
    }
    match &text {
        Some(t) => {
            sink.emit(&ChatEvent::Done { text: t.clone() });
        }
        None if cancelled => {
            sink.emit(&ChatEvent::Cancelled);
        }
        None => {}
    }
    state.db.finish_run_or_log(run_id, status, error.as_deref());
    tracing::info!(run = %run_id, status, "任务结束");
    // 先释放本 run 的活跃 entry，才能让会话队列的 `promote_queued_run` 放行。
    state.runs.finish(run_id);
    // 同上：`settle_after_run` 不返回 `Err`，失败点在它内部的库读写上（各自有 warn）。
    let _ = settle_after_run(state, session_id);
    // 目标续跑重排：此刻活跃位已释放、队列已推进（若刚 promoted 了一个排队用户 run，
    // 它的 pending 行会让续跑再延后一次，用户 run 起跑时用 begin_turn 认领许可 → 用户优先）。
    goal_host::resume_after_run(state, session_id);
    // 子代理终态回注：本 run 若属于**子代理会话**，结论要送回它的派发者。
    // 位置要求：终态已落库（`finish_run_or_log` 之后）、本会话的队列已推进（上面一行之后）——
    // 回注是另一条独立投递，不该抢在子会话自己的排队任务之前。
    // exactly-once 由库里的认领裁定（`Db::claim_subagent_delivery`），`wait_teammate`
    // 已经交付过的那一份不会再出现在历史里。
    //
    // **这一行不是唯一的回注入口**：本仓写终态的路径另有五条（panic 兜底 / 首轮消息落库
    // 失败 / 重启恢复的 cancelled 与 interrupted / 无活跃 entry 的取消），它们都绕开这里。
    // 那些路径由维护轮按“终态 + 无认领”从库里补齐（`subagent::heal_undelivered`）——
    // 所以新增终态路径时**不必**在这里之外再接一次，也不得删掉那个自愈环节。
    crate::engine::subagent::on_child_finished(state, session_id, run_id, status, error.as_deref());
    text
}

/// run 终态收尾段（活跃 entry 已释放之后）：推进会话队列（FIFO），无排队任务则返回 `Idle`。
///
/// 目标续跑不在这里决定：续跑由 `GoalService` 的运行时决定（`finish_turn` / `verifier`），
/// 它会在收尾时就把下一轮排上；本 run 占着活跃位期间那次排定会被延后，
/// 由 `goal_host::resume_after_run` 在释放活跃位后再试。这里只负责**用户排队任务优先**：
/// 队列真的动了（promoted 的 run 还占着 pending 位）时续跑自然让位，用户 run 起跑后
/// `begin_turn(run_id)` 认领它自己的许可。
pub(crate) fn settle_after_run(state: &SharedState, session_id: &str) -> Settled {
    if promote_queued_run(state, session_id) {
        return Settled::Queued;
    }
    Settled::Idle
}

/// 收尾段做了什么（测试据此断言**走了哪条分支**；只断言「没有新副作用」对错误的实现同样
/// 成立）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    /// 队列里还有用户任务，已推进下一个。
    Queued,
    /// 什么都没开：队列为空（目标续跑另走 `goal_host::resume_after_run`）。
    Idle,
}

/// 本轮下发的工具集合：装配 / 过滤 / 缓存键（见 `tool_assembly` 的模块文档）。
mod tool_assembly;
/// 只给测试用（生产路径不经它）：`engine::locate` 的用例要断言「定位子会话的工具集最小化」。
#[cfg(test)]
pub(crate) use tool_assembly::build_tool_defs;
pub(crate) use tool_assembly::CapabilitySnapshot;
use tool_assembly::{build_round_tools, collect_available_tool_names};
mod compaction;
mod dispatch;
/// 手动压缩上下文（`POST /api/sessions/:id/compact`）：与自动压缩共用摘要链路与落库入口。
mod manual_compaction;
#[cfg(test)]
pub(crate) use compaction::rebuild_ids_after_compaction;
use compaction::{apply_compaction, compact_with_llm, degrade_trim, try_recover};
// 只有测试直接调用硬裁剪（生产路径经 `degrade_trim`）；不重导出会让测试改用私有路径。
#[cfg(test)]
use compaction::apply_hard_trim;
use dispatch::run_dispatch;
/// 带时限的手动压缩：**只给用例**（生产入口 [`manual_compact`] 用常量）。
#[cfg(test)]
pub(crate) use manual_compaction::compact_session_within as manual_compact_within;
pub(crate) use manual_compaction::{
    compact_session as manual_compact, preview as manual_compact_preview, wait_compaction_idle,
};

/// 「有调用无结果」缺口落盘时写进占位结果的中断原因。
///
/// `run_loop` 的通用补写（`backfill_dangling_tool_results`）与 `ask_resume` 的同轮补齐
/// （`settle_dangling_round`）共用一份文案：同一件事不该在历史里留下两种说法。
pub(super) const INTERRUPT_REASON: &str = "上次任务中断（进程重启/看门狗重启）";

/// 模型给的工具名 → **规范名**（下发、执行、展示三处共用的唯一判据）。
///
/// 顺序不可颠倒：先查特殊内置工具容错表（`use_skill` / `finish_task` / 目标工具 …），
/// 未命中再按 fs/shell 名单归一化（`read-file` / `Read_File` / `ask_user_question` …）。
///
/// 为什么必须抽成一处：判据在工具轮里出现过三份（块下发、执行期闸门、提问标记），
/// 任何一份漏掉 `ask_user_question` 这类「在 fs/shell 名单里而不在容错表里」的名字，
/// 症状都是静默的——要么卡片拿不到 `view`，要么提问标记永远不落、重启恢复认不出它。
pub(super) fn canonical_tool_name(name: &str) -> String {
    resolve_builtin_tool(name)
        .map(str::to_string)
        .unwrap_or_else(|| normalize_fs_tool_name(name))
}

/// 一次工具调用的 live 块 id（`block_start` 与 `block_done` 两处共用）。
///
/// 与 `stream_round::round_block_ids` 同一理由：id 在**下发**与**落库声明**两边都要用，
/// 各拼一次字符串必然有漂移的一天，而漂移不会报错——只会让「工具卡已落库」的声明指向
/// 一个不存在的块，于是前端既留着 live 卡、又渲染了历史行（同一调用两张卡）。
pub(super) fn tool_block_id(run_id: &str, call_id: &str) -> String {
    format!("run:{run_id}:tool:{call_id}")
}

/// 把进程被杀留下的「有调用无结果」缺口补成占位行，并**补发缺失的 live 事件**。
///
/// # 两件事必须一起做（2026-12 实测的真实缺口）
///
/// 工具结果落库时由 `tool_results.rs` 发 `block_done` + `block_persisted`。进程在
/// 「assistant 声明了调用、结果行还没落」之间被杀时（本项目的看门狗重启正好是这种情形），
/// 那两条事件**一条都没有**；而本函数只把结果行补进库。
///
/// 不补事件时前端会怎样：live 块从事件流重建后永远停在 `running`。实测一条 8 小时的
/// 任务里积了 16 张永远「进行中」的卡（`background_wait` 12 / `run_command` 2 / `wait_teammate` 2），
/// 而那些调用在库里早已有结果；若历史行又被上下文压缩取代，那片「进行中」就成了
/// 那段历史在界面上**唯一**的存在。
///
/// # 为什么 `block_id` 用本 run 的前缀
///
/// 缺口就发生在同一 run 的续跑之间（重启不换 run id）。若该 call 属于更早的 run，
/// 前端找不到那个块会直接忽略（`live/reduce.ts` 的 `block_done` 分支 `idx < 0` 即返回），
/// 无副作用。
///
/// # 为什么状态取 `error`
///
/// 占位结果是失败语义（`{"ok":false,"error":"工具结果缺失…"}`）。说「成功」比说
/// 「中断」更坏：用户会以为那次工具真的返回了。
///
/// 补写失败不阻断本轮：内存自愈（`heal_orphan_tool_calls`）仍能修复本次序列，
/// 只是缺口不会落盘成持久事实。
///
/// 护栏：`agent::tests::block_id::中断缺口补写后必须补发live事件`（反向对照：把下面
/// 两行 emit 删掉即红）。
pub(super) fn backfill_interrupt_gaps(state: &SharedState, session_id: &str, sink: &RunSink) {
    let rows = match state
        .db
        .backfill_dangling_tool_results(session_id, INTERRUPT_REASON)
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(session = %session_id, "中断缺口落盘失败（本轮仍由内存自愈兜底）: {e:#}");
            return;
        }
    };
    for (call_id, message_id) in rows {
        let block_id = tool_block_id(sink.run_id(), &call_id);
        // 顺序与 `tool_results.rs` 一致：先说「内容已说完」，再说「已成历史行」。
        let _ = sink.emit(&ChatEvent::BlockDone {
            block_id: block_id.clone(),
            block_type: "tool".into(),
            status: "error".into(),
            data: serde_json::json!({
                "call_id": call_id,
                "result": INTERRUPT_REASON,
            }),
            error: None,
        });
        emit_block_persisted(sink, message_id, &[block_id]);
    }
    // ② **存量自愈**：旧版本补行时不发事件，那些 run 里已经积了一批永远停在 `running`
    // 的 live 块（实测 16 张）。只补「新补的行」永远修不到它们——占位行早就在库里了，
    // 再跑一次 `backfill` 返回空。所以另扫一遍事件流，把「有 `block_start` 却没有
    // `block_done`」的块也补齐。幂等：已补过的不会重复（判据就是「没有 done」）。
    heal_missing_block_done(state, session_id, sink);
}

/// 补齐事件流里「有 `block_start` 却没有 `block_done`」的块。
///
/// 这是 [`backfill_interrupt_gaps`] 的存量那一半：上一进程被杀时正在流的块不会再有人给它
/// 发 `block_done`，而前端从事件流重建的 live 块**只认 `block_done`** 才离开「进行中」——
/// - 工具块：永远停在 `running`（库里那些调用早已有结果——实测一条 8 小时任务积了 16 张）；
/// - 思考块：永远 `done=false`，渲染成计时永不停止的「思考中」卡片（2026-12-31 实测：
///   进程重启续跑后 15m24s 还在跳，因为重启前开着的 reasoning 块 `block_start` 后就没有
///   下文了）。
///
/// 工具块只补**库里真有结果行**的那些：没有结果行的块是真的还在跑（或真的没落盘），
/// 给它补一个「已中断」会把一次真实进行中的调用写成失败。
///
/// 思考 / 正文块没有「结果行」可查，判据就是「有 `block_start` 无 `block_done`」：
/// 本函数只在 `run_exec` 入口调用（此刻上一进程的块不可能还在流）。补的 `block_done`
/// 带已落库 `block_delta` 拼回的全文（与 `stream_round` 正常收尾时的 `data.content` 同形）。
fn heal_missing_block_done(state: &SharedState, session_id: &str, sink: &RunSink) {
    use std::collections::{HashMap, HashSet};

    let run_id = sink.run_id();
    let events = match state.db.list_run_events(run_id, 0) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(run = %run_id, "读取事件流失败，存量 live 块状态未自愈: {e:#}");
            return;
        }
    };
    let mut open: Vec<(String, String)> = Vec::new(); // (block_id, call_id)
    let mut open_plain: Vec<(String, String)> = Vec::new(); // (block_id, block_type)
    let mut plain_text: HashMap<String, String> = HashMap::new(); // block_id → 已流出全文
    let mut done: HashSet<String> = HashSet::new();
    // 非工具块（reasoning / text）没有结果行可声明，只补 block_done；已流出全文由增量拼回。
    for ev in &events {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&ev.payload) else {
            continue;
        };
        match v["type"].as_str() {
            Some("block_start") => {
                let Some(bid) = v["block_id"].as_str() else {
                    continue;
                };
                let btype = v["block_type"].as_str().unwrap_or("");
                if btype == "tool" {
                    // `run:<run>:tool:<call_id>`（`tool_block_id` 的唯一形态）
                    let Some(call_id) = bid.rsplit(":tool:").next() else {
                        continue;
                    };
                    open.push((bid.to_string(), call_id.to_string()));
                } else if (btype == "reasoning" || btype == "text")
                    && !open_plain.iter().any(|(b, _)| b == bid)
                {
                    // 同一轮重试会重发同一个块 id 的 `block_start`：按 id 去重，补一次就够。
                    open_plain.push((bid.to_string(), btype.to_string()));
                }
            }
            Some("block_delta") => {
                if let (Some(bid), Some(text)) =
                    (v["block_id"].as_str(), v["data"]["text"].as_str())
                {
                    plain_text
                        .entry(bid.to_string())
                        .or_default()
                        .push_str(text);
                }
            }
            Some("block_done") => {
                if let Some(bid) = v["block_id"].as_str() {
                    done.insert(bid.to_string());
                }
            }
            _ => {}
        }
    }
    for (block_id, block_type) in open_plain {
        if done.contains(&block_id) {
            continue;
        }
        let content = plain_text.remove(&block_id).unwrap_or_default();
        let _ = sink.emit(&ChatEvent::BlockDone {
            block_id,
            block_type,
            // 中断不是成功（与工具块同一口径）。
            status: "error".into(),
            data: serde_json::json!({ "content": content }),
            error: None,
        });
    }
    for (block_id, call_id) in open {
        if done.contains(&block_id) {
            continue;
        }
        match state.db.find_tool_result_id(session_id, &call_id) {
            Ok(Some(message_id)) => {
                let _ = sink.emit(&ChatEvent::BlockDone {
                    block_id: block_id.clone(),
                    block_type: "tool".into(),
                    status: "error".into(),
                    data: serde_json::json!({
                        "call_id": call_id,
                        "result": INTERRUPT_REASON,
                    }),
                    error: None,
                });
                emit_block_persisted(sink, message_id, &[block_id]);
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(
                call = %call_id,
                "查工具结果行失败，该块状态未自愈: {e:#}"
            ),
        }
    }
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

/// 把本轮 LLM 返回的真实 usage 记到 assistant 消息上（会话累计 token 的历史来源）。
///
/// usage 缺失（上游未返回）时跳过，不影响主流程；消息入库失败只影响「会话累计 token」
/// 那一列（只 warn，不终止本轮）。
///
/// 目标侧的 token 记账不在这里：Goal 的 `tokensUsed` 由运行时在 `finish_turn` 里按
/// `goal_turn_id = permit.turn_id` 汇总本轮所有 assistant 行的 `total_tokens`
/// （`turn_tokens`），由运行时的账本统一记，避免「每轮实时累加」与「恢复后重算」两本账。
pub(super) fn persist_usage(
    state: &SharedState,
    usage: Option<&TokenUsage>,
    msg: Option<&crate::platform::db::Message>,
) {
    let Some(u) = usage else {
        return;
    };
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
}

/// 历史重建：把 messages.images 列的 JSON 数组解析为图片列表（解析失败或空 → 空列表）。
/// 用于多模态上下文重建：重开会话/重启后 user 消息的图片仍随之发给模型。
///
/// `pub(crate)`：`ChatMessage::from_stored_row`（历史回放的唯一实现）在 llm 层，
/// 它必须与这里同一份解析口径，否则「重放的图片」与「落库的图片」会分叉。
pub(crate) fn parse_message_images(raw: Option<&str>) -> Vec<ImagePart> {
    let Some(s) = raw.filter(|s| !s.trim().is_empty()) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<ImagePart>>(s).unwrap_or_default()
}

/// 从**持久化的历史行**重建一条回放消息（`replay_history` 与手动压缩共用，唯一实现）。
///
/// 两处回放口径必须逐字一致——否则「摘要请求看到的前缀」与「真实请求看到的前缀」不同，
/// 压缩结果就对不上实际上下文：
/// - `user`：带图片（多模态上下文重开/重启后仍可见，且上游按内容哈希缓存）；
/// - `assistant`：带 `tool_calls` 与**思考原文**（DeepSeek 思考模式要求此前每轮的思考
///   原样送回，带 `tool_calls` 却缺它的一轮会让整份请求 400）；不带图片；
/// - `tool`：带 `tool_call_id`（与 assistant 的 `tool_calls` 配对，缺了上游 400）。
///
/// `None` = 未知角色，由调用方跳过（`summary` 另走 [`parse_summary_message`]）。
pub(crate) fn replay_message_of(m: &crate::platform::db::Message) -> Option<ChatMessage> {
    match m.role.as_str() {
        "user" => Some(ChatMessage {
            role: "user".into(),
            content: m.content.clone(),
            tool_calls: None,
            tool_call_id: None,
            images: parse_message_images(m.images.as_deref()),
            reasoning: None,
        }),
        "assistant" => Some(ChatMessage {
            role: "assistant".into(),
            content: m.content.clone(),
            tool_calls: m
                .tool_calls
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok()),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: m.reasoning.clone(),
        }),
        "tool" => Some(ChatMessage {
            role: "tool".into(),
            content: m.tool_result.clone(),
            tool_calls: None,
            tool_call_id: m.tool_call_id.clone(),
            images: Vec::new(),
            reasoning: None,
        }),
        _ => None,
    }
}

/// 解析一条 `role="summary"` 的消息为检查点：**只认当前信封形状**
/// `{ "checkpoint": "<全文>" }`。
///
/// 解析失败返回 `None`（该行不进上下文）：宁可让一次检查点丢失，也不把一段
/// 形状不明的 JSON / 纯文本当检查点塞进请求——那会让模型「读到」一份它无法信任的摘要。
fn parse_summary_message(m: &crate::platform::db::Message) -> Option<ChatMessage> {
    let content = m.content.as_deref()?;
    let text = serde_json::from_str::<serde_json::Value>(content)
        .ok()?
        .get("checkpoint")?
        .as_str()?
        .to_string();
    if text.trim().is_empty() {
        return None;
    }
    Some(ChatMessage::text("user", text))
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
// `<capabilities>` 段的组装入口：子代理测试要直接验「它不列可派发的角色」——
// 不导出就只能对着实现猜，而那正是「提示词里有、工具里没有」这类缺陷的温床。
// 只给测试用：生产代码里它由 `build_system_prompt` 内部调用，不需要对外重导出。
#[cfg(test)]
pub(crate) use system_assembly::capabilities_text;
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

/// 历史重建与上下文注入（`rebuild_messages_from_history` / `inject_*`）——
/// 从本文件切出，见 `context_assembly` 的模块文档。
///
/// 模块名带 `_assembly` 后缀：`context` 已被 `crate::engine::context`（压缩/预算模块）占用。
mod context_assembly;
pub(crate) use context_assembly::{inject_pending_inputs, rebuild_messages_from_history};

pub(super) use tool_calls::{heal_orphan_tool_calls, hoist_tool_block_interlopers};
// 配套判据住在 `round_support`（见那里的模块文档）。子模块一律 `use super::*`，
// 所以这里重导出——否则 `run_loop` / `stream_round` 一行都编译不过。
pub(crate) use round_support::{
    last_finish_result, load_llm_config, persist_carry, reasoning_only_finish, run_mcp_reconnect,
};
// 常量只在本模块树内使用：普通 `use` 就够了——子模块的 `use super::*` 能拿到父模块的
// 私有绑定，不需要（也不应该）再放宽可见性。
use round_support::{
    EMPTY_ROUND_HINT, FINISH_NUDGE_HINT, INCOMPLETE_REASON, MAX_CONTINUES, MAX_REASONING_CONTINUES,
    REASONING_ONLY_HINT, REASONING_ONLY_REASON, STREAM_BREAK_HINT, TRUNCATION_HINT,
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

/// 重启恢复：停在「等用户作答」上的任务继续等（见模块文档）。
mod ask_resume;
/// Goal 系统与 agent 执行器的宿主桥（GoalTurnHost 实现、run 收尾结算、续跑重排）。
pub(crate) mod goal_host;
/// 模型热切换：每个工具轮把库里的配置同步进本轮（从 `run_loop` 的循环首段抽出）。
mod model_sync;
/// 轮次循环的配套判据（续写提示 / carry 落库 / 注入标记），见模块文档。
mod round_support;
mod run_loop;
/// 文件触发的技能注入（读到 `.ahk` 之类 → 补一条真实的 `use_skill` 调用对）。
mod skill_inject;
/// 重复工具调用守卫：同一调用 + 同一结果连续出现时先提醒、仍不回头则停止本轮。
mod stall_guard;
mod stream_round;
/// system 提示词与首轮上下文的装配入口（预览与真实运行共用）。
mod system_assembly;
/// 工具结果的收尾：广播 / 落库 / 回填 / 图片回收（从本文件抽出，见模块文档）。
mod tool_results;
mod tool_round;

/// 轮边界调用：命中 `SKILL.md` 的 `globs` 且会话里还没有完整的 `use_skill` 调用对时补一条。
pub(super) use skill_inject::inject_triggered_skills;

/// 事件契约住在 crate 根（见 `crate::contracts::event` 的模块文档）：agent 只是它的生产者之一，
/// 不是它的家。这里重导出只为让本模块内的既有点位少改一行；新代码请直接 `use crate::contracts::event::ChatEvent`。
pub use crate::contracts::event::ChatEvent;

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
pub(super) use tool_results::{flush_tool_images, persist_tool_results};

// 只在测试里被取用（`tests/unit.rs` 的 `use super::*` 链）：生产路径不读它们。
//
// 放文件末尾、与 `mod tests;` 并列：`leaf-scc.cjs` 按**第一个** `#[cfg(test)]` 截断后
// 再数依赖边，放在前面会让本模块的对外引用从环检测里静默消失（504 → 502 已发生过两次）。
#[cfg(test)]
use tool_assembly::assemble_tool_defs;

#[cfg(test)]
mod tests;
