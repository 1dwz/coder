//! Agent 循环：LLM 决策 → 工具调用（内置工具集）→ 结果回填 → 继续对话。
//! 事件通过任务事件日志（run_events 表）持久化 + 内存广播投递：delta / tool_start / tool_result /
//! done / error / cancelled。
//! 前端经 /api/runs/:id/events 先重放 DB（since 断点）再实时订阅；**任务生命周期与 SSE 连接解耦**——
//! 事件先落库再广播，连接断开（刷新/切换会话/断网）不影响任务，进程重启后自动恢复执行。
//!
//! 集成的模块：
//! - `prompt_render`：system 装配（minijinja 模板 + 六个标签；内置正文见 `prompt_builtin`）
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
            //
            // sink **先取一次留住**：`finalize_panicked_run` 也需要它（目标结算要往本 run
            // 的事件流里写 `GoalUpdated`，且需要 `last_retry_kind` / `elapsed_secs`），
            // 而它自己会先 `runs.finish` 释放 entry——那时再取就是 None。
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

/// `spawn_run` 捕获到 panic 后的**收尾唯一入口**：落终态、结算目标、清理轮次计数、
/// 推进会话队列、释放活跃 entry。
///
/// 为什么不能只做「落终态 + 释放 entry」：`finalize_run` 还做另外三件事，而它们都不是
/// 可选的收尾装饰——
/// - `goal::engine::after_run`：目标记账与状态迁移（`error` → `usage_limited` / `blocked`）。
///   漏了它，目标会**永久停在 active 且轮次/耗时永不结算**。注意**没有任何自愈**：
///   `goal::stop::resume_active_goals` 是空实现（重启后不续跑，见它的注释），没人会把它
///   拉回来，只能由用户 `/goal resume`；
/// - `turn_budget::finish`：`AppState.turn_counts` 的键含 `run_id`（永不复用），
///   漏了就随 panic 次数**单调泄漏**，违反 7x24 的「长期存活的 HashMap 必须有清理」；
/// - `settle_after_run`：`promote_queued_run` 的调用点之一（其余是 `queue_run` 端点、
///   `finalize_run`、两条 `run_dispatch` 早退路径，以及维护轮的兜底扫描）。漏了它，
///   一次 panic 就让该会话的任务队列**永远不再推进**，用户看到的是「任务报错结束，
///   排队中的下一条永远排队中」。
///   **新增终态路径时也必须补一次**；就算漏了，维护轮也会把它捞回来（最多晚一分钟）。
///
/// 与 `finalize_run` 的两处刻意差异：
/// 1. **不发 `Done` / `Cancelled`**——错误已经由 `spawn_run` 发的 `Error` 事件说明，
///    多一条 `Done` 会让前端把一次失败的 run 渲染成正常收尾；
/// 2. `settle_after_run` 的第二参恒为 `false`：panic 不是目标的正常结束，不该据此
///    kickoff 下一轮（队列推进仍会发生，那是第一件优先事项）。
///
/// `sink` 为 `None` 表示 panic 发生在 `ensure_active` 之前（entry 未注册）：此时既没有
/// 事件流可写，也没有 `goal_at_start` 记账可结算，跳过目标结算并告警。
async fn finalize_panicked_run(
    state: &SharedState,
    run_id: &str,
    detail: &str,
    sink: Option<&RunSink>,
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
    // 目标记账与状态迁移要先于终态落库：它也往本 run 的事件流里写 `GoalUpdated`，
    // 而 `finish_run` 会把重型事件裁掉（与 `finalize_run` 的同名注释同一个理由）。
    if let (Some(session_id), Some(sink)) = (session_id.as_deref(), sink) {
        // **panic 路径要自己补记最后一段**：`run_exec` 的包装层把收尾记账放在
        // `run_exec_inner(...).await` 之后，而 panic 会把那一行整个跳掉。
        // 判据仍是记账点而不是 `sink.elapsed_secs()`（后者是整段 run，会把已逐轮
        // 累加过的部分再算一遍——见 `run_exec` 的注释）。
        if let Err(e) =
            crate::goal::manager::account_wall_clock(&state.db, session_id, sink.wall_clock_mark())
        {
            tracing::warn!(session = %session_id, "panic 收尾：目标墙钟补记失败: {e:#}");
        }
        let error_kind = sink.last_retry_kind();
        let _ =
            crate::goal::engine::after_run(state, session_id, "error", error_kind.as_deref(), sink)
                .await;
    }
    state.db.finish_run_or_log(run_id, "error", Some(detail));
    tracing::info!(run = %run_id, status = "error", "任务结束（panic 兜底）");
    if let Some(session_id) = session_id.as_deref() {
        turn_budget::finish(state, session_id, run_id);
    }
    // 释放活跃 entry，保证 idx_runs_one_active 放行、active_count 回落；
    // 必须在 `settle_after_run` 之前——`promote_queued_run` 依赖本会话已无活跃任务。
    state.runs.finish(run_id);
    if let Some(session_id) = session_id.as_deref() {
        // **目标槽的 active_turn 必须在这里关掉**：`run_exec` 的包装层把
        // `goal.end_turn(session_id)` 放在 `run_exec_inner(...).await` **之后**，
        // 而 `run_exec_inner` 一 panic 控制流就直接展开到这里，那一行永远不会执行。
        // 后果是 `is_turn_running(session)` 恒真 —— `/goal resume` 在
        // `continue_if_idle_with` 的 `running == true` 处直接返回，既不建 run 也不登记
        // `pending_kickoff`：用户看到「Goal resumed」，随后一行都不跑，反复 resume 都
        // 一样，只能在该会话里手发一条消息才恢复（2026-12 审查 P2）。
        // `end_turn` 只是 `remove`，重入安全，与正常路径调两次也无害。
        state.goal.end_turn(session_id);
        let _ = settle_after_run(state, session_id, false);
    }
}

// panic 位置捕获已抽到 `crate::panic_guard`（进程级诊断基础设施，与 agent 循环无关）。
// 这里只转出，保证既有调用点（`agent::*`）与测试一字不改。
pub use crate::panic_guard::{install_panic_location_hook, panic_message, take_panic_location};

/// 统一执行入口：加载 run → 注册活跃 entry → 幂等插入 user 消息 → 执行 → 终态落库。
async fn run_dispatch(state: SharedState, run_id: String) -> Option<String> {
    // 「查不到」与「读不出来」必须分开报：两者都跳过本次执行，但排查方向完全相反——
    // 前者是任务真的不存在（调用方给错了 id / 已被删），后者是 DB 故障（任务仍停在
    // pending，下一次恢复调度会接上）。抹成同一条 warn 会把后者指向前者。
    let run = match state.db.get_run(&run_id) {
        Ok(Some(run)) => run,
        Ok(None) => {
            tracing::warn!(run = %run_id, "任务不存在，跳过执行");
            return None;
        }
        Err(e) => {
            tracing::error!(
                run = %run_id,
                "读取任务失败，本次跳过执行（任务仍停在 pending，恢复调度会接上）: {e:#}"
            );
            return None;
        }
    };
    // 停止按钮可能先于后台 spawn 生效；已取消的 pending run 不得再启动。
    if run.status == "cancelled" {
        tracing::info!(run = %run_id, "任务在启动前已被取消，跳过执行");
        // 取消也是**终态**：不在这里推一次队列，该会话排着的任务就永远不动（`recover_runs`
        // 不碰队列，而这一步没有活跃 entry 可释放，`finalize_run` 也不会跑）——界面照旧
        // 显示「排队中」，用户只能再排一条才会被动推一次（2026-12 审查 P1）。
        // 下一行是**幂等**的：无排队任务时它什么都不做。
        let _ = settle_after_run(&state, &run.session_id, false);
        return None;
    }
    // 防重复执行：另一执行者已注册（如双重恢复调度）→ 静默让位，不重复跑
    let Some(sink) = state.runs.ensure_active(&run_id, &run.session_id) else {
        tracing::warn!(run = %run_id, "任务已在执行中，跳过重复调度");
        return None;
    };
    // 请求开头是否在目标模式下（Qoder hook 上下文的 `goalActive` / `goalId`）：注册 entry 后立刻
    // 取一次。`run_exec` 进入后再取会漏掉「取消先于执行」的收尾，而那条路径同样要计入目标记账
    // 与 A6 的暂停（Qoder：中止 → `pauseForInterrupt`）。
    crate::goal::state::note_goal_at_start(
        &state.goal,
        &run.session_id,
        crate::goal::stop::goal_at_start(&state, &run.session_id),
    );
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
        let goal_continuation = crate::goal::is_goal_prompt(&run.user_content);
        let kind = if goal_continuation {
            // 按正文判哪一版宿主提示（Qoder 只打 `isMeta`，模型看到的就是这几段原文）：
            // `Goal resumed.` 是恢复提示，其余是设置 / 续跑提示。
            if run
                .user_content
                .starts_with(crate::goal::prompt::RESUMED_PREFIX.trim_end())
            {
                Some(crate::goal::RESUMED_KIND)
            } else {
                Some(crate::goal::CONTINUATION_KIND)
            }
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
                if let Err(e) = state.db.set_run_user_message(&run_id, m.id) {
                    tracing::warn!(run = %run_id, "回填 user 消息 id 失败: {e:#}");
                } else if let Err(e) = state.db.clear_run_images(&run_id) {
                    // 只在消息 id 已经钉住之后才清 `runs.images`：那一列同时是「首轮消息没落成
                    // 时重启恢复要用的源」，先清后失败就等于把图弄丢了。清不了只是多占
                    // 一份空间（同一张图的第二份 base64 副本），不影响正确性。
                    tracing::warn!(run = %run_id, "首轮消息已落库，但释放 runs.images 副本失败（多占一份空间）: {e:#}");
                }
            }
            Err(e) => {
                tracing::error!(run = %run_id, "插入 user 消息失败: {e:#}");
                sink.emit(&ChatEvent::error(format!("保存消息失败: {e}")));
                // **目标结算不能漏**（2026-12 对抗审查 P3）：这是终态路径之一，而 ①②④ 都做了、
                // ③ 一件没做——目标会停在 active、轮次与耗时永不结算，也没有任何日志说明原因。
                // 顺序同 `finalize_run`：目标记账必须先于终态落库（`finish_run` 会把重型事件裁掉）。
                // 本路径从未进入执行循环，所以记账点就是 `started_at`（整段）——那是正确的。
                if let Err(e2) = crate::goal::manager::account_wall_clock(
                    &state.db,
                    &run.session_id,
                    sink.wall_clock_mark(),
                ) {
                    tracing::warn!(session = %run.session_id, "目标墙钟补记失败: {e2:#}");
                }
                let _ =
                    crate::goal::engine::after_run(&state, &run.session_id, "error", None, &sink)
                        .await;
                state
                    .db
                    .finish_run_or_log(&run_id, "error", Some("保存消息失败"));
                turn_budget::finish(&state, &run.session_id, &run_id);
                state.goal.end_turn(&run.session_id);
                state.runs.finish(&run_id);
                // 同上一条：这是终态路径之一，队列必须在这里推一次（维护轮另有兜底，
                // 但那样会白白多等一分钟；用户此刻看到的就是「排队中」卡住）。
                let _ = settle_after_run(&state, &run.session_id, false);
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
    // 内存队列丢失，但库里 `run_inputs` 仍在。取出「尚未落成消息」的条目
    // （`consumed=0` 或 `message_id IS NULL`）放回内存队列，让它们在本轮执行中被正常注入。
    //
    // **这里只取不删**（2026-12 修掉的一条数据丢失路径）：旧实现在重放前先执行了一条
    // 按 `message_id IS NULL` 删行的语句，它同时命中「还没有任何代码取过」的行，于是用户
    // 在任务中途敲进去的纠偏被整行删掉——不在 `messages`、不在 `run_inputs`、没有日志，
    // 重启之后模型与用户都再也看不到它。
    // 现在 `insert_message_confirming_input` 把「落消息」与「回填关联」放进同一事务，
    // `message_id IS NULL` 只剩一个含义（这条输入还没落成消息），重放因此不重也不漏。
    // 护栏：`恢复路径不得删除尚未落成消息的补入输入`。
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
                    Err(e2) if e2.is::<crate::db::SessionGone>() => tracing::warn!(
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
    // 取消状态**只读一次并冻结**：`after_run` 是 await 点，期间用户仍可能点停止。
    // 旧实现在算 status 时读一次、发终态事件时再读一次，于是「after_run 期间取消」
    // 会出现事件是 Cancelled、库里却写 error（或反过来）的分叉。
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
    // **目标记账与状态迁移要先于终态事件**：它们也往本 run 的事件流里写 `GoalUpdated`，
    // 而 `finish_run` 会把重型事件裁掉、只留 outcome 摘要——终态之后写的目标事件会落在
    // 「终态已宣告、事件还在继续」的非法时序上（重放时终态之后的帧会被前端忽略）。
    //
    // 返回值只回答「目标还 active 吗」；真正续跑必须等活跃 entry 释放之后。
    let error_kind = sink.last_retry_kind();
    let goal_may_continue =
        crate::goal::engine::after_run(state, session_id, status, error_kind.as_deref(), sink)
            .await;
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
    // 本 run 的 turn-budget 计数到此为止（Qoder `turnCount` 随 run 结束消亡，不跨请求）。
    turn_budget::finish(state, session_id, run_id);
    // 先释放本 run 的活跃 entry，才能让会话队列的 `promote_queued_run` 放行。
    state.runs.finish(run_id);
    let _ = settle_after_run(state, session_id, goal_may_continue);
    // 子代理终态回注：本 run 若属于**子代理会话**，结论要送回它的派发者。
    // 位置要求：终态已落库（`finish_run_or_log` 之后）、本会话的队列已推进（上面一行之后）——
    // 回注是另一条独立投递，不该抢在子会话自己的排队任务之前。
    // exactly-once 由库里的认领裁定（`Db::claim_subagent_delivery`），`wait_subagent`
    // 已经交付过的那一份不会再出现在历史里。
    //
    // **这一行不是唯一的回注入口**：本仓写终态的路径另有五条（panic 兜底 / 首轮消息落库
    // 失败 / 重启恢复的 cancelled 与 interrupted / 无活跃 entry 的取消），它们都绕开这里。
    // 那些路径由维护轮按“终态 + 无认领”从库里补齐（`subagent::heal_undelivered`）——
    // 所以新增终态路径时**不必**在这里之外再接一次，也不得删掉那个自愈环节。
    crate::subagent::on_child_finished(state, session_id, run_id, status, error.as_deref());
    text
}

/// run 终态收尾段（`onTurnSettled`；活跃 entry 已释放之后）：先推进会话队列，
/// 队列没动且收尾时目标仍 active 才放行**已挂起**的续跑。
///
/// 两个硬条件缺一不可：
/// - `goal_may_continue` 只回答「目标还 active」。据此无条件 kickoff，每个正常结束都会
///   凭空开一轮——未配置 LLM 的 mock 会话实测 350+ 轮自激、`turns_used` 一直不动（mock
///   分支不走 Stop 判定，永远没人计轮）。
/// - 「确实挂起过」才是 Qoder `flushPendingGoalKickoff` 的触发条件；挂起由
///   `goal::stop::continue_if_idle_with` 在收尾窗口里登记，本函数只放行、不登记。
pub(crate) fn settle_after_run(
    state: &SharedState,
    session_id: &str,
    goal_may_continue: bool,
) -> Settled {
    if promote_queued_run(state, session_id) {
        return Settled::Queued;
    }
    if !goal_may_continue {
        return Settled::Idle;
    }
    // 挂起位只记「要续跑」这件事：没有挂起就没有续跑。本 run 在目标之前就开跑
    // （`goalAtStart` 为空）时正是这种情形——目标仍 active，但不能据此再开一轮。
    let Some(kickoff) = crate::goal::stop::take_pending_kickoff(state, session_id) else {
        return Settled::Idle;
    };
    // Qoder `queueMicrotask(() => continueGoalIfIdle())`：此刻已空闲（活跃 entry 刚释放、
    // 本轮已结束），直接按 `startGoalKickoff` 的 `vwt` 版本建 run。
    if crate::goal::stop::start_pending_kickoff(state, session_id, kickoff) {
        Settled::KickedOff
    } else {
        Settled::Idle
    }
}

/// 收尾段做了什么（测试据此断言**走了哪条分支**；只断言「没有新副作用」对错误的实现同样
/// 成立——实测过：无条件 kickoff 的旧实现让那样的断言保持绿色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    /// 队列里还有用户任务，已推进下一个（目标的续跑让位）。
    Queued,
    /// 什么都没开：目标不再 active、或没有挂起过续跑。
    Idle,
    /// 放行了挂起的续跑，已建出新 run。
    KickedOff,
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
    /// 插件工具集合代次（`PluginManager::revision`）。
    ///
    /// 与 `mcp_revision` 同因同法：插件热重载 / 设置页启用 / 连接完成，都会改变下发的
    /// 工具清单。此前这一项**缺失**，于是那些动作要等到下一个 run 才生效——模型刚启用
    /// 插件却说「没有那个工具」。补上后与 MCP 维度对齐。
    pub(super) plugins_revision: u64,
}

impl CapabilitySnapshot {
    pub(super) fn of(cwd: &str, mcp_revision: u64, plugins_revision: u64) -> Self {
        Self {
            workspace_exists: crate::workspaces::dir_exists(cwd),
            mcp_revision,
            plugins_revision,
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
) -> (Vec<crate::contracts::ToolDef>, Vec<String>, Vec<String>) {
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
) -> (Vec<crate::contracts::ToolDef>, Vec<String>, Vec<String>) {
    // 技能作用域：工作区 `.coder/skills` + 全局（`skills_dir` 可覆盖全局那一层）。
    // 会话只作为解析入参透传（同名优先级不变）。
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
    // 子代理工具：判据「本会话不是子代理会话」（子代理不得再派，深度上限 `MAX_DEPTH`）。
    // `session` 为 `None`（无会话上下文：工具清单 / 预览）时按「允许」处理——那份清单回答
    // 「有哪些能力」，与「本轮给不给它」是两件事（与目标工具同一取向）。
    crate::tool_assembly::append_subagent_defs(
        &mut defs,
        session.is_none_or(|s| crate::subagent::can_dispatch(&state.db, s)),
    );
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
/// 任务里积了 16 张永远「进行中」的卡（`wait_task` 12 / `run_command` 2 / `wait_subagent` 2），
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

/// 补齐事件流里「有 `block_start` 却没有 `block_done`」的工具块。
///
/// 这是 [`backfill_interrupt_gaps`] 的存量那一半：历史版本在补占位行时没发事件，
/// 前端从事件流重建的 live 块就永远停在 `running`，而库里那些调用早已有结果。
///
/// 只补**库里真有结果行**的那些：没有结果行的块是真的还在跑（或真的没落盘），
/// 给它补一个「已中断」会把一次真实进行中的调用写成失败。
fn heal_missing_block_done(state: &SharedState, session_id: &str, sink: &RunSink) {
    use std::collections::HashSet;

    let run_id = sink.run_id();
    let events = match state.db.list_run_events(run_id, 0) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(run = %run_id, "读取事件流失败，存量 live 块状态未自愈: {e:#}");
            return;
        }
    };
    let mut open: Vec<(String, String)> = Vec::new(); // (block_id, call_id)
    let mut done: HashSet<String> = HashSet::new();
    for ev in &events {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&ev.payload) else {
            continue;
        };
        match v["type"].as_str() {
            Some("block_start") => {
                if v["block_type"] != "tool" {
                    continue;
                }
                let Some(bid) = v["block_id"].as_str() else {
                    continue;
                };
                // `run:<run>:tool:<call_id>`（`tool_block_id` 的唯一形态）
                let Some(call_id) = bid.rsplit(":tool:").next() else {
                    continue;
                };
                open.push((bid.to_string(), call_id.to_string()));
            }
            Some("block_done") => {
                if let Some(bid) = v["block_id"].as_str() {
                    done.insert(bid.to_string());
                }
            }
            _ => {}
        }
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
pub(crate) fn replay_message_of(m: &crate::db::Message) -> Option<ChatMessage> {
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

/// 历史重建：把 role=="summary" 的消息解析回摘要 user 消息（前缀与 compact 生成时一致）。
/// 兼容纯文本摘要（JSON 解析失败时把 content 原样当摘要）。
/// 解析一条 `role="summary"` 的消息为检查点。
///
/// **只认当前信封形状**（2026-11-17 收紧）：`{ "checkpoint": "<全文>" }`。
/// 旧实现还有两级兜底（缺 `checkpoint` 时取 `summary` 重新拼、再不行把整段当纯文本），
/// 那是为「同一实例里更早写下的检查点」服务的——而现在版本不符的库会在启动时
/// 归档重建（见 `Db::open`），库里的数据只可能由当前代码写出，这两级再也走不到。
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
/// 模块名带 `_assembly` 后缀：`context` 已被 `crate::context`（压缩/预算模块）占用。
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

/// 重启恢复：停在「等用户作答」上的任务继续等（见模块文档）。
mod ask_resume;
/// 轮次循环的配套判据（续写提示 / carry 落库 / 注入标记），见模块文档。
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
/// 轮次预算提醒的注入点（Qoder `Yfo` 的调用侧；判据在 `goal::prompt`）。
mod turn_budget;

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
