//! Goal 系统（`QwenLM/qwen-code` 主实现 `packages/core/src/goals/*` 的移植）。
//!
//! # 它是什么
//!
//! 一个会话可以有一个**持久 Goal**：目标正文 + 状态机（`active` / `paused` / `blocked` /
//! `usage_limited` / `complete`）+ 三档预算（token / 轮次 / 活跃时间）。每轮是一个普通 run
//! （`permit` 三件套 `goal_id / revision / turn_id` 写进该轮消息的 `goal_id` / `goal_revision` /
//! `goal_turn_id` 三列）；run 结束由运行时结算（`finish_turn`）：预算耗尽先买一次交接轮
//! （wind-down）、达上限转 `usage_limited`；模型调用 `update_goal` 只是**提案**，由独立 verifier
//! 根据证据窗裁决 `complete` / `blocked`；仍 `active` 就由宿主自动再开一轮续跑。
//!
//! # 事实来源与落点
//!
//! - 状态迁移是纯函数（[`reducer`]），所有转换追加写进 `goal_state_records` journal（[`runtime`]）；
//!   恢复 = 从最新可解析记录重建（[`persistence`]），内存态惰性重建。
//! - 进程内运行时是 [`runtime::GoalService`]，按 `session_id` 分桶，挂在 `AppState.goal`
//!   的不透明槽里（[`service`] 惰性创建，全状态共享一个实例）。
//! - 文件职责：`protocol`（类型/常量）、`reducer`（状态机）、`persistence`（恢复投影）、
//!   `card`（历史卡片投影）、`evidence`（证据窗）、`verifier`（独立裁决）、`continuation`
//!   （续跑提示词）、`runtime`（permit / 续跑 / 验证 / 恢复）、`tools`（三个模型工具）、
//!   `command`（`/goal` 命令解析与回执）、`settings`（设置键归一化）。
//! - 本文件只做**宿主接线**：服务句柄、状态广播监听器、历史卡片、续跑正文判据与
//!   本轮 goal 上下文投影。
//!
//! # 有界性
//!
//! `GoalService` 的会话表按会话数有界；会话删除 / 回退时调用 `forget_session` 清掉该会话
//! 内存态，持久层 `goal_state_records` 随会话删除 / 回退一起回收。监听器只持 `Weak<AppState>`
//! （避免 `AppState → GoalService → 监听器 → AppState` 的引用环）。

pub mod card;
pub mod command;
pub mod continuation;
pub mod evidence;
pub mod persistence;
pub mod protocol;
pub mod reducer;
pub mod runtime;
pub mod settings;
pub mod tools;
pub mod verifier;

pub use card::*;
pub use protocol::*;
pub use reducer::*;

use std::sync::Arc;

use crate::contracts::event::ChatEvent;
use crate::platform::db::GoalContext;
use crate::platform::state::SharedState;

/// `messages.kind`：宿主生成的自动续跑提示（合成 user 消息，不是用户说的话）。
pub const CONTINUATION_KIND: &str = "goal_continuation";

/// 续跑提示的首行（`continuation.rs` SHARED_LINES[0]）。宿主据此认出「这一轮是自动续跑」：
/// 落库那一刻要据此写 `messages.kind` 与决定要不要 `mark_turn_delivered`，而续跑正文的
/// 权威渲染只在 `continuation.rs` 一处——首行是它与宿主的契约，写死在这里并加测试钉住。
const CONTINUATION_FIRST_LINE: &str = "Continue working on the active Goal.";

/// 一段 user 正文是不是宿主渲染的 Goal 续跑提示。
///
/// 用正文首行判据而不是「会话是否开了目标」：那会把真实用户输入一起标成宿主提示
/// （症状相反：用户自己的话从气泡里消失）。前缀前允许前导空白（与 `trim_start` 同口径）。
pub fn is_continuation_prompt(content: &str) -> bool {
    content.trim_start().starts_with(CONTINUATION_FIRST_LINE)
}

/// 取本状态的目标运行时服务：经 `AppState.goal` 的不透明槽惰性创建，全状态共享一个实例。
///
/// 槽的真实类型只由本函数写入；downcast 失败是不可达的装配缺陷，这里记 error 并退回临时
/// 实例而不是 panic（7x24：一个会话的编排缺陷不该让整个进程倒下）。
pub fn service(state: &SharedState) -> Arc<runtime::GoalService> {
    let slot = state.goal.service_slot();
    let payload = slot
        .get_or_init(|| Arc::new(runtime::GoalService::new()))
        .clone();
    match payload.downcast::<runtime::GoalService>() {
        Ok(service) => service,
        Err(_) => {
            tracing::error!("GoalSlot 中的载荷不是 GoalService，本次使用临时服务实例");
            Arc::new(runtime::GoalService::new())
        }
    }
}

/// 安装 Goal 状态广播监听器：把每次状态广播写成 `ChatEvent::GoalState`，经该会话当前
/// 活跃 run 的事件流发出去（没有活跃事件流就跳过——状态已落库，下一次读取能拿到）。
///
/// 何时调用：`boot::bootstrap` 装配完成后调一次（每个 `AppState` 一份 service，测试里
/// 需要广播的用例自己调）。
///
/// 监听器持 `Weak<AppState>`：`GoalService` 住在 `AppState.goal` 里，强引用会形成
/// `AppState → GoalService → 监听器 → AppState` 的引用环，状态销毁后永不释放。
pub fn install_listener(state: &SharedState) {
    let weak = Arc::downgrade(state);
    service(state).set_listener(Arc::new(move |session_id, snapshot, cause| {
        let Some(state) = weak.upgrade() else {
            return;
        };
        let Some(sink) = state.runs.sink_for_session(session_id) else {
            return;
        };
        let snapshot = match serde_json::to_value(snapshot) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(
                    session = session_id,
                    "Goal 状态序列化失败，事件未发送: {error}"
                );
                return;
            }
        };
        // `cause = None`（beginTurn / releaseTurn 这类不带迁移原因的姿态变化）写成空串：
        // 事件形状固定为 `{snapshot, cause}`，缺省语义由订阅方按空串判断。
        let cause = cause
            .map(|cause| cause.as_wire_str().to_string())
            .unwrap_or_default();
        let _ = sink.emit(&ChatEvent::GoalState { snapshot, cause });
    }));
}

/// 会话的 Goal 历史卡片：按 `goal_state_records` 升序逐条投影（[`card::project_goal_card`]）。
///
/// 规则：
/// - 解析失败的记录跳过并 warn（历史展示不因一条坏记录整份失败）；
/// - 检查点记账记录（`checkpoint` / 紧随其后的同形 `verifier_reject`）按重复项压下
///   （[`card::is_goal_checkpoint_bookkeeping_record`]）；
/// - `previous_goal` 是「上一条记录的 goal」：`clear` 记录的快照里没有 Goal，卡片正文要靠它
///   还原被删掉的目标；检查点记录被压下但**仍推进**上一条快照（下一条比较的基准是它）。
pub fn goal_cards(state: &SharedState, session_id: &str) -> Vec<GoalCard> {
    let rows = match state.db.goal_state_records(session_id) {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                session = session_id,
                "读取 goal_state_records 失败，Goal 卡片按空返回: {error:#}"
            );
            return Vec::new();
        }
    };
    let mut cards = Vec::new();
    let mut previous_goal: Option<GoalRecord> = None;
    let mut previous_cause: Option<GoalStateCause> = None;
    let mut previous_snapshot: Option<GoalSnapshotV2> = None;
    let mut skipped_malformed = 0usize;
    for row in rows {
        let value = match serde_json::from_str::<serde_json::Value>(&row.payload) {
            Ok(value) => value,
            Err(_) => {
                skipped_malformed += 1;
                continue;
            }
        };
        let Some(payload) = parse_goal_state_record_payload_v2(&value) else {
            skipped_malformed += 1;
            continue;
        };
        let bookkeeping = is_goal_checkpoint_bookkeeping_record(
            payload.cause,
            previous_cause,
            previous_snapshot.as_ref(),
            &payload.snapshot,
        );
        if !bookkeeping {
            cards.push(project_goal_card(&payload, previous_goal.as_ref()));
        }
        previous_goal = payload.snapshot.goal.clone();
        previous_cause = Some(payload.cause);
        previous_snapshot = Some(payload.snapshot);
    }
    if skipped_malformed > 0 {
        tracing::warn!(
            session = session_id,
            skipped_malformed,
            "goal_state_records 中有无法解析的记录，已跳过（卡片不完整）"
        );
    }
    cards
}

/// 某个 run 当前持有的 Goal 轮次许可（`permit_for_turn` 的薄封装；`turn_key` 就是 `run_id`）。
pub fn turn_permit(state: &SharedState, session_id: &str, run_id: &str) -> Option<GoalTurnPermit> {
    service(state).permit_for_turn(state, session_id, run_id)
}

/// 一个 run 本轮要写进 `messages` 三列的 Goal 上下文（拥有字符串，便于跨落库调用持有）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunGoalContext {
    pub goal_id: String,
    pub revision: i64,
    pub turn_id: String,
}

impl RunGoalContext {
    /// 借用成 `NewMessage.goal` 要的 [`GoalContext`]（三列同生同灭）。
    pub fn as_goal_context(&self) -> GoalContext<'_> {
        GoalContext {
            goal_id: &self.goal_id,
            revision: self.revision,
            turn_id: &self.turn_id,
        }
    }
}

/// 取某 run 当前的 Goal 上下文：该 run 持 permit 时返回三件套，否则 `None`（非目标轮）。
///
/// 所有落库点（user / assistant / tool / 补入输入 …）都从这里取，口径只有一处。
pub fn run_goal_context(
    state: &SharedState,
    session_id: &str,
    run_id: &str,
) -> Option<RunGoalContext> {
    let permit = turn_permit(state, session_id, run_id)?;
    Some(RunGoalContext {
        goal_id: permit.goal_id,
        revision: permit.revision,
        turn_id: permit.turn_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 续跑正文判据钉住 `continuation.rs` 的首行：渲染改了首行而这里没跟上，
    /// 自动续跑轮会被当成用户消息（kind 不写、delivered 不标）。
    #[test]
    fn 续跑正文判据与渲染首行同源() {
        let turn = continuation::GoalContinuationTurn {
            permit: GoalTurnPermit {
                goal_id: "goal-1".into(),
                revision: 1,
                turn_id: "turn-1".into(),
            },
            wait_for_shell_id: None,
            continuation_context: "把测试修绿".into(),
            objective_updated: false,
            wind_down: false,
            usage: None,
            verifier_feedback: None,
        };
        let rendered = continuation::render_goal_continuation_turn(&turn);
        assert!(
            is_continuation_prompt(&rendered),
            "渲染出来的续跑正文必须命中续跑判据: {rendered}"
        );
        assert!(
            is_continuation_prompt(&format!("  \n{rendered}")),
            "前导空白不影响判据"
        );
        assert!(!is_continuation_prompt("继续吧"), "普通用户正文不得命中");
        assert!(
            !is_continuation_prompt("请解释 Continue working on the active Goal. 这句是什么意思"),
            "只有开头命中才算（引用这句的行文是用户输入）"
        );
    }
}

#[cfg(test)]
mod core_tests;
