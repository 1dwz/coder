//! Goal 历史卡片的投影（逐条对应上游 `goal-card.ts`）。
//!
//! 卡片是历史展示视图，不是状态来源（客户端读 `_meta.goalState` 才是实时目标）。
//! 纯函数：只根据一条 `goal_state` 记录投影出卡片，不读时钟、不碰 DB。
//!
//! 与 protocol 同属待接线的纯单元，接线前整体 `allow(dead_code)`。

#![allow(dead_code)]

use serde::Serialize;

use super::protocol::{GoalRecord, GoalSnapshotV2, GoalStateCause, GoalStateRecordPayloadV2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalCardKind {
    Set,
    Achieved,
    Cleared,
    /// 保留的线值：当前投影不会产出它，但旧卡片/客户端协议里仍有这个种类。
    Failed,
    Aborted,
    Paused,
    Checking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalCard {
    pub kind: GoalCardKind,
    pub condition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iterations: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
}

/// 一条 `goal_state` 迁移对应的卡片。
///
/// `previous_goal` 用于 `clear` 迁移（它的快照里没有 Goal）：回放时传上一条记录的 Goal，
/// 实时会话传上一次发布过的 Goal。
pub fn project_goal_card(
    payload: &GoalStateRecordPayloadV2,
    previous_goal: Option<&GoalRecord>,
) -> GoalCard {
    let display_goal = payload.snapshot.goal.as_ref().or(previous_goal);
    let kind = card_kind(payload);
    match display_goal {
        Some(goal) => GoalCard {
            kind,
            condition: goal.objective.clone(),
            iterations: Some(goal.turn_count),
            set_at: Some(goal.created_at),
            duration_ms: Some(goal.active_time_ms),
            last_reason: goal.last_reason.clone(),
        },
        None => GoalCard {
            kind,
            condition: String::new(),
            iterations: None,
            set_at: None,
            duration_ms: None,
            last_reason: None,
        },
    }
}

fn card_kind(payload: &GoalStateRecordPayloadV2) -> GoalCardKind {
    match payload.cause {
        GoalStateCause::Create
        | GoalStateCause::Replace
        | GoalStateCause::Edit
        | GoalStateCause::Resume => GoalCardKind::Set,
        GoalStateCause::Complete => GoalCardKind::Achieved,
        GoalStateCause::Clear => GoalCardKind::Cleared,
        // migrated 是 #7895 到 #12155 之间的构建把旧卡片抬进状态时写的：永远是暂停的 Goal。
        GoalStateCause::Migrated | GoalStateCause::Pause => GoalCardKind::Paused,
        GoalStateCause::Blocked | GoalStateCause::UsageLimited => GoalCardKind::Aborted,
        GoalStateCause::TurnFinished
        | GoalStateCause::Checkpoint
        | GoalStateCause::VerifierAccept
        | GoalStateCause::VerifierReject => {
            match payload.snapshot.goal.as_ref().map(|g| g.status) {
                Some(super::protocol::GoalStatus::Complete) => GoalCardKind::Achieved,
                Some(super::protocol::GoalStatus::Blocked)
                | Some(super::protocol::GoalStatus::UsageLimited) => GoalCardKind::Aborted,
                _ => GoalCardKind::Checking,
            }
        }
    }
}

fn is_goal_checkpoint_bookkeeping_transition(
    previous: Option<&GoalSnapshotV2>,
    next: &GoalSnapshotV2,
) -> bool {
    let previous_goal = match previous.and_then(|snapshot| snapshot.goal.as_ref()) {
        Some(goal) => goal,
        None => return false,
    };
    let next_goal = match next.goal.as_ref() {
        Some(goal) => goal,
        None => return false,
    };
    previous_goal.goal_id == next_goal.goal_id
        && previous_goal.revision == next_goal.revision
        && previous_goal.objective == next_goal.objective
        && previous_goal.status == next_goal.status
        && previous_goal.turn_count == next_goal.turn_count
        && previous_goal.created_at == next_goal.created_at
        && previous_goal.last_reason == next_goal.last_reason
}

fn is_goal_checkpoint_bookkeeping_cause(
    cause: GoalStateCause,
    previous_cause: Option<GoalStateCause>,
) -> bool {
    if cause == GoalStateCause::Checkpoint {
        return true;
    }
    cause == GoalStateCause::VerifierReject
        && matches!(
            previous_cause,
            Some(GoalStateCause::VerifierReject | GoalStateCause::Checkpoint)
        )
}

/// 回放与 resume 展示路径共用的唯一抑制判据：这条记录是上一条 `goal_state` 快照的
/// 检查点记账重写（形状完全相等 + cause 属于记账型），展示时应按重复项压下。
///
/// 形状相等的 `verifier_reject` 是真实的再次拒绝（不是记账），只有紧接在
/// `verifier_reject` / `checkpoint` 之后才抑制。
pub fn is_goal_checkpoint_bookkeeping_record(
    cause: GoalStateCause,
    previous_cause: Option<GoalStateCause>,
    previous: Option<&GoalSnapshotV2>,
    next: &GoalSnapshotV2,
) -> bool {
    is_goal_checkpoint_bookkeeping_transition(previous, next)
        && is_goal_checkpoint_bookkeeping_cause(cause, previous_cause)
}
