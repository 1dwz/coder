//! Goal 系统与 agent 执行器之间的宿主桥（G3a）：`GoalTurnHost` 的 coder 实现、
//! run 收尾结算与「run 结束后重排续跑」。
//!
//! # 为什么住 agent 而不是 goal
//!
//! `EngineHost` 要用 `spawn_run` / `RunManager` / `BuiltinTools`（都在 `engine::agent` 与
//! `tools` 这一侧），而 `engine::goal::runtime` 只认识 [`GoalTurnHost`] 这个 trait。
//! 把实现放这里，依赖方向保持 `agent → goal`（与 `tool_round` / `dispatch` 同一方向），
//! 不在 `goal` 里反向引用 agent。
//!
//! # 一次 Goal 轮的生命周期（与上游 ACP 宿主的对应）
//!
//! | 阶段 | coder | qwen ACP |
//! |---|---|---|
//! | 起轮 | `dispatch`：`begin_turn(run_id)` + `bind_host` | `claimGoalTurn` + `goalQueue` drain |
//! | 续跑通知 | 运行时 `StartGoalTurn` → [`EngineHost::start_goal_turn`] 建新 run | `startGoalTurn` 入 `goalQueue` |
//! | 消息归属 | permit 写进本轮消息 `goal_id/goal_revision/goal_turn_id` 三列 | `goalContext` 写记录 |
//! | 收尾 | [`settle_goal_turn`]（done → `finish_turn`；cancelled/error → 暂停） | `finishGoalTurn` / `failClosedActiveGoalTurn` |
//! | 继续 | run 释放后 `resume_after_run` → `resume_continuation` | 队列自然 drain |
//!
//! # 「会话正忙」不是启动失败
//!
//! 运行时在 `finish_turn` 的 `await` 里就可能排定下一轮续跑（验证被拒 / 正常收尾），
//! 那一刻本 run 还占着会话活跃位（DB 里仍是 running，`idx_runs_one_active` 不许第二个
//! 活跃 run）。上游 ACP 宿主把续跑推进 `goalQueue` 等这一轮结束；coder 对应地把
//! `create_with_images` 的 `SessionBusy` 当成「延后」：[`crate::engine::goal::runtime::GoalService::defer_continuation_start`]
//! 回滚在飞许可并保持宿主绑定，等 `finalize_run` 释放活跃位后再 `resume_continuation`
//! 重排。排队用户 run 若已被 `promote_queued_run` 建出（pending），同样会让续跑延后，
//! 用户 run 起跑时用 `begin_turn(run_id)` 认领自己的许可 —— 用户 turn 天然优先于自动续跑。

use std::sync::{Arc, Weak};

use crate::engine::goal::continuation::{render_goal_continuation_turn, GoalContinuationTurn};
use crate::engine::goal::protocol::{
    goal_pause_reason_for_failure, GoalControlRequest, GoalStatus, GoalTurnPermit,
    GOAL_PAUSE_REASON_USER_INTERRUPT,
};
use crate::engine::goal::runtime::{GoalRuntimeError, GoalTurnHost, TurnSettlement};
use crate::platform::state::{AppState, SharedState};

/// coder 的 `GoalTurnHost` 实现：持 `SharedState` 的弱引用与会话 id。
///
/// 用 `Weak` 而不是 `SharedState`：宿主被 `GoalService` 持有、`GoalService` 又被
/// `AppState.goal` 持有，强引用会形成 `AppState → GoalService → host → AppState` 的引用环，
/// 状态销毁后永不释放（测试里每个用例各装配一个 `AppState`，泄漏会累积）。
pub(crate) struct EngineHost {
    state: Weak<AppState>,
    session_id: String,
}

impl EngineHost {
    fn new(state: &SharedState, session_id: &str) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::downgrade(state),
            session_id: session_id.to_string(),
        })
    }
}

impl GoalTurnHost for EngineHost {
    /// 后台任务判据查 coder 真实的任务表：任务存在、属于本会话、状态 running。
    fn is_background_shell_running(&self, task_id: &str) -> bool {
        let Some(state) = self.state.upgrade() else {
            return false;
        };
        state
            .tools
            .is_background_task_running(task_id, &self.session_id)
    }

    /// 该会话活跃 run 有未消费补入输入 → 视为「用户正在转向」（完成提案延后重检）。
    fn has_pending_steer(&self) -> bool {
        let Some(state) = self.state.upgrade() else {
            return false;
        };
        state
            .runs
            .sink_for_session(&self.session_id)
            .is_some_and(|sink| sink.has_pending_inputs())
    }

    /// 起一轮自动续跑：渲染续跑提示词作为 synthetic user 消息建 run，`user_message_id`
    /// 留空由 `dispatch` 落库时写 `kind = goal_continuation` 与 goal 三列。
    fn start_goal_turn(&self, turn: GoalContinuationTurn) {
        let Some(state) = self.state.upgrade() else {
            return; // 状态已销毁（进程退出 / 测试夹具 drop）：不再起轮
        };
        let text = render_goal_continuation_turn(&turn);
        match state.runs.create_with_images(&self.session_id, &text, None) {
            Ok(run) => {
                // 续跑许可在 runtime 铸造时占用的 turn_key 是 `goal-runtime:<turnId>`；
                // coder 的轮次键是 run_id —— 建出 run 后立刻改挂，dispatch 的
                // `begin_turn(run_id)` 才能认领同一张许可。
                let service = crate::engine::goal::service(&state);
                let old_key = format!("goal-runtime:{}", turn.permit.turn_id);
                if !service.rebind_turn_key(&state, &self.session_id, &old_key, &run.id) {
                    tracing::warn!(
                        session = %self.session_id,
                        run = %run.id,
                        "续跑许可改挂 run_id 失败（许可已过期或被并发改动）"
                    );
                }
                super::spawn_run(state, run.id);
            }
            Err(error) if error.is::<crate::platform::db::SessionBusy>() => {
                // 会话正忙（本 run 还在收尾 / 刚 promoted 的排队用户 run 是 pending）：
                // 回滚许可、保持宿主绑定，等 run 收尾后的 resume_after_run 重新排定。
                crate::engine::goal::service(&state).defer_continuation_start(
                    &state,
                    &self.session_id,
                    &turn.permit,
                );
            }
            Err(error) => {
                tracing::warn!(
                    session = %self.session_id,
                    "目标续跑建出 run 失败: {error:#}"
                );
                report_start_failure_async(state, self.session_id.clone(), turn.permit);
            }
        }
    }

    /// 抢占：只取消**自动续跑轮**（`start_goal_turn` 建出的 run——用户内容就是续跑提示）。
    ///
    /// qwen 的 ACP 宿主里 `preemptGoalTurn` 只 abort `goalQueue` 与 `activeGoalTurn`（运行时自己
    /// 开的目标轮），**不打断用户正在跑的普通回合**。早先这里不看种类地取消「该会话活跃 run」：
    /// 用户正在干活时 `/goal set` 会把那一轮直接掐掉（日志 `取消活跃 run … Goal create`），
    /// 既不是上游语义，也让「设个目标」看起来像把当前任务弄没了。
    fn preempt_goal_turn(&self, reason: &str) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let Some(run_id) = state.runs.active_run_for_session(&self.session_id) else {
            return;
        };
        // 用户回合（含排队后被 promote 的 run）不是 activeGoalTurn：不取消，等它自然收尾后
        // `resume_after_run` 再把续跑排上。
        let is_goal_turn = state
            .db
            .get_run(&run_id)
            .ok()
            .flatten()
            .is_some_and(|run| crate::engine::goal::is_continuation_prompt(&run.user_content));
        if !is_goal_turn {
            tracing::info!(
                session = %self.session_id,
                run = %run_id,
                reason,
                "目标状态迁移要求抢占：活跃 run 不是自动续跑轮（用户回合），不取消"
            );
            return;
        }
        tracing::info!(
            session = %self.session_id,
            run = %run_id,
            reason,
            "目标状态迁移要求抢占：取消活跃的自动续跑轮"
        );
        state.runs.request_cancel(&run_id);
    }
}

/// 给会话绑定一个 `EngineHost`。
///
/// `GoalService::bind_host` 会顺带触发惰性恢复与 `queueContinuation`：目标 active 且空闲时
/// **立刻**排一轮续跑（`/goal set` 命令、重启恢复与 run 开跑都靠它把目标从「active 但没人跑」
/// 拉起来）。重复绑定是安全的：已有一张在飞许可时 `queueContinuation` 在入口就返回。
pub(crate) fn bind_host(state: &SharedState, session_id: &str) {
    let host = EngineHost::new(state, session_id);
    crate::engine::goal::service(state).bind_host(state, session_id, host);
}

/// run 收尾时的目标结算（`finalize_run` 与 `finalize_panicked_run` 共用）。
///
/// 调用时机：终态事件与 `finish_run` **之前**（`finish_turn` 会写 goal_state 记录并广播
/// `ChatEvent::GoalState`，那条事件要落进本 run 的事件流，而 `finish_run` 会把重型事件裁掉）。
///
/// 四档处置（qwen `Session.ts` 的 finish / fail-closed 两条路径的合并）：
/// - `done` → `finish_turn`（含验证；`completed_user_turn` 只对用户发起的 run 为真——
///   自动续跑正文以续跑提示首行判定）；
/// - `cancelled` 且目标 active → `Pause`（`GOAL_PAUSE_REASON_USER_INTERRUPT`），不 `finish_turn`；
/// - `error` 且目标 active → `Pause`（`goal_pause_reason_for_failure(错误消息)`），不 `finish_turn`；
/// - 未持 permit（普通会话 / 非目标轮）：只摘掉可能残留的排队键（`begin_turn` 在会话忙时
///   会把 turn_key 记进 `queued_turn_key`，不摘会挡住后续续跑）。
pub(crate) async fn settle_goal_turn(
    state: &SharedState,
    session_id: &str,
    run_id: &str,
    status: &str,
    error: Option<&str>,
) {
    // 「提出提案的那一轮」结束时应用已批准的 `propose_goal` 提案（qwen `applyPendingGoalProposal`）。
    // 放在最前：批准提案的前提是**没有 active Goal**，因此这一轮通常不持 permit（下面的
    // `permit None` 分支会提前 return）。只应用 `turn_key == run_id` 的那一条；取消/出错
    // 的轮让提案作废，不留给后来的轮次。
    settle_pending_goal_proposal(state, session_id, run_id, status);
    let service = crate::engine::goal::service(state);
    let Some(permit) = crate::engine::goal::turn_permit(state, session_id, run_id) else {
        service.release_turn(state, session_id, run_id, false);
        return;
    };
    match status {
        "done" => {
            let settlement = TurnSettlement {
                completed_user_turn: run_is_user_turn(state, run_id),
                interrupted_for_user_input: false,
            };
            service
                .finish_turn(state, session_id, &permit, settlement)
                .await;
        }
        "cancelled" => {
            pause_active_goal(state, session_id, GOAL_PAUSE_REASON_USER_INTERRUPT);
        }
        other => {
            let message = error.unwrap_or(match other {
                "error" => "任务执行失败",
                _ => other,
            });
            let reason = goal_pause_reason_for_failure(message);
            pause_active_goal(state, session_id, &reason);
        }
    }
}

/// 「提出提案的那一轮」结束时应用已批准的 `propose_goal` 提案。
///
/// - `status == "done"` 且 `pending.turn_key == run_id` → `apply_pending_goal_proposal`：
///   成功时 `dispatch(Create/Replace)` 已把续跑排上（本 run 还占着活跃位 → 运行时
///   `defer_continuation_start`，`resume_after_run` 再放行）；失败只 warn（提案已作废）。
/// - 其它终态 / 别的 turn：不动别人的提案；若是本轮的 pending 就清掉——轮没有正常结束，
///   批准随轮作废（qwen 的 approval 绑定 turn 生命周期）。
fn settle_pending_goal_proposal(state: &SharedState, session_id: &str, run_id: &str, status: &str) {
    use crate::engine::goal::tools::ApplyOutcome;
    let Some(pending) = crate::engine::goal::tools::pending_goal_proposal(session_id) else {
        return;
    };
    if pending.turn_key != run_id {
        return;
    }
    if status != "done" {
        let _ = crate::engine::goal::tools::clear_pending_goal_proposal(session_id);
        tracing::info!(
            session = session_id,
            run = run_id,
            status,
            "已批准的 Goal 提案随本轮终态作废"
        );
        return;
    }
    let service = crate::engine::goal::service(state);
    match crate::engine::goal::tools::apply_pending_goal_proposal(&service, state, session_id) {
        ApplyOutcome::None => {}
        ApplyOutcome::Applied(goal) => tracing::info!(
            session = session_id,
            goal_id = %goal.goal_id,
            "已批准的 Goal 提案生效"
        ),
        ApplyOutcome::Changed(reason) | ApplyOutcome::Unavailable(reason) => {
            tracing::warn!(session = session_id, "已批准的 Goal 提案未能生效: {reason}");
        }
    }
}

/// 这一轮是不是用户发起的 run（不是运行时渲染的自动续跑）。
///
/// 自动续跑正文以续跑提示首行开头（[`crate::engine::goal::is_continuation_prompt`]）：
/// 该判据与 `dispatch` 写 `messages.kind = goal_continuation` 用的是同一个函数。
/// 读不到 run 行时保守当作用户回合（deferred recheck 只在用户回合发生，宁可不丢）。
fn run_is_user_turn(state: &SharedState, run_id: &str) -> bool {
    match state.db.get_run(run_id) {
        Ok(Some(run)) => !crate::engine::goal::is_continuation_prompt(&run.user_content),
        Ok(None) => true,
        Err(error) => {
            tracing::warn!(
                run = %run_id,
                "读取任务失败，completed_user_turn 按用户回合处理: {error:#}"
            );
            true
        }
    }
}

/// 目标仍 active 就 `dispatch(Pause)`（带当前 goal 的乐观锁版本；`pause_active_goal_for` 的别名）。
pub(crate) fn pause_active_goal_for(state: &SharedState, session_id: &str, reason: &str) {
    pause_active_goal(state, session_id, reason);
}

/// 目标仍 active 就 `dispatch(Pause)`（带当前 goal 的乐观锁版本）。
///
/// 读快照失败 / 版本已被并发改动（`Conflict`）只 warn：这是 best-effort 兜底，
/// 不能因为目标侧的一次竞争把 run 的终态落库也带垮。
fn pause_active_goal(state: &SharedState, session_id: &str, reason: &str) {
    let service = crate::engine::goal::service(state);
    let snapshot = match service.get_snapshot(state, session_id) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::warn!(
                session = session_id,
                "目标暂停前读取快照失败: {}",
                error.message()
            );
            return;
        }
    };
    let Some(goal) = snapshot.goal.as_ref() else {
        return;
    };
    if goal.status != GoalStatus::Active {
        return;
    }
    let request = GoalControlRequest::Pause {
        expected_goal_id: goal.goal_id.clone(),
        expected_revision: goal.revision,
        reason: Some(reason.to_string()),
    };
    match service.dispatch(state, session_id, request, false) {
        Ok(_) => {}
        Err(GoalRuntimeError::Conflict(_)) => tracing::warn!(
            session = session_id,
            "目标在暂停前已被并发改动，本次暂停未生效"
        ),
        Err(error) => tracing::warn!(session = session_id, "暂停目标失败: {}", error.message()),
    }
}

/// run 收尾（活跃 entry 已释放、会话队列已推进）后重排目标续跑。
///
/// `finalize_run` 里 `finish_turn` 的 `await` 期间排定的续跑会被延后（会话还忙），
/// 这里在释放活跃位之后让它再试一次；没有挂起的续跑时它什么都不做。
pub(crate) fn resume_after_run(state: &SharedState, session_id: &str) {
    crate::engine::goal::service(state).resume_continuation(state, session_id);
}

/// 硬失败（DB 故障 / 会话已删 / 并发上限）→ 异步回报 `report_start_failure`。
///
/// 为什么不能同步调：`start_goal_turn` 跑在运行时的操作锁里（`run_effects`），
/// `report_start_failure` 要取同一把锁 —— 同一线程重入 = 死锁。
fn report_start_failure_async(state: SharedState, session_id: String, permit: GoalTurnPermit) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(async move {
                crate::engine::goal::service(&state).report_start_failure(
                    &state,
                    &session_id,
                    &permit,
                );
            });
        }
        Err(_) => {
            // 没有 tokio 运行时（同步测试 / 同步启动路径）：另起线程等操作锁释放后回报。
            std::thread::spawn(move || {
                crate::engine::goal::service(&state).report_start_failure(
                    &state,
                    &session_id,
                    &permit,
                );
            });
        }
    }
}
