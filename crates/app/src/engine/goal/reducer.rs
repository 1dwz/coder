//! Goal 状态机的纯归约与严格解析（逐条对应上游 `goal-reducer.ts`）。
//!
//! 三个入口（`reduce_goal_control` / `reduce_goal_turn_finished` / `reduce_goal_spend`）只做
//! 纯数据变换：不写库、不发事件、不读时钟（`now` 由调用方给）。所有解析函数都是
//! **闭键白名单**：未知键整条拒绝，遗留键接受后丢弃（把旧记录带进新版本而不丢 Goal）。
//!
//! 与 protocol 同属待接线的纯单元，接线前整体 `allow(dead_code)`。

#![allow(dead_code)]
// 错误自带当前快照（qwen `GoalConflictError` / `GoalInvalidTransitionError` 的语义）：
// 调用方据此把「当前状态」回给用户、并做乐观锁重试。快照 ~300 字节远超 clippy 阈值，
// 但装箱会改变公开 API 形状（`current()` 的借用、构造点）而换不来实际收益——显式豁免。
#![allow(clippy::result_large_err)]

use std::fmt;

use serde_json::{Map, Value};

use super::protocol::{
    goal_limit_kind_for_reason, is_goal_active_time_budget_spent, is_goal_token_budget_spent,
    is_goal_turn_budget_spent, validate_goal_pause_reason, GoalActivity, GoalBlockedAudit,
    GoalControlRequest, GoalLimitKind, GoalOrder, GoalRecord, GoalSnapshotV2, GoalStateCause,
    GoalStateRecordPayloadV2, GoalStatus, TranscriptCursor, GOAL_STATE_VERSION,
};

const MAX_BLOCKED_AUDIT_COUNT: i64 = 3;

/// 一次控制动作可武装的一档预算额度。
///
/// 上游用「缺省 / 有限数 / 非有限数（Infinity、NaN）」三态表达；Rust 没有非有限整数，
/// 因此用 `None`（未给，不触碰该预算）与 `Some(Unbounded)`（显式退出 = 上游非有限值）区分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalBudgetGrant {
    Finite(i64),
    Unbounded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalConflictError {
    pub current: GoalSnapshotV2,
}

impl fmt::Display for GoalConflictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Goal version does not match the current session Goal")
    }
}

impl std::error::Error for GoalConflictError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalInvalidTransitionError {
    pub message: String,
    pub current: GoalSnapshotV2,
}

impl fmt::Display for GoalInvalidTransitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GoalInvalidTransitionError {}

/// `reduce_goal_control` 的两类拒绝：版本冲突与非法迁移。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalControlError {
    Conflict(GoalConflictError),
    InvalidTransition(GoalInvalidTransitionError),
}

impl GoalControlError {
    /// 拒绝时随错误带出的当前快照（冲突方据此刷新界面）。
    pub fn current(&self) -> &GoalSnapshotV2 {
        match self {
            Self::Conflict(error) => &error.current,
            Self::InvalidTransition(error) => &error.current,
        }
    }
}

impl fmt::Display for GoalControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(error) => write!(f, "{error}"),
            Self::InvalidTransition(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for GoalControlError {}

impl From<GoalConflictError> for GoalControlError {
    fn from(error: GoalConflictError) -> Self {
        Self::Conflict(error)
    }
}

impl From<GoalInvalidTransitionError> for GoalControlError {
    fn from(error: GoalInvalidTransitionError) -> Self {
        Self::InvalidTransition(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalControlTransition {
    pub request: GoalControlRequest,
    pub now: i64,
    pub next_goal_id: String,
    pub cursor: TranscriptCursor,
    pub token_budget_grant: Option<GoalBudgetGrant>,
    pub turn_budget_grant: Option<GoalBudgetGrant>,
    pub active_time_budget_grant_ms: Option<GoalBudgetGrant>,
}

impl GoalControlTransition {
    pub fn new(
        request: GoalControlRequest,
        now: i64,
        next_goal_id: impl Into<String>,
        cursor: TranscriptCursor,
    ) -> Self {
        Self {
            request,
            now,
            next_goal_id: next_goal_id.into(),
            cursor,
            token_budget_grant: None,
            turn_budget_grant: None,
            active_time_budget_grant_ms: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoalTurnFinishedTransition {
    pub now: i64,
    pub last_reason: Option<String>,
    /// 刚结束这一轮记在账上的 token。
    pub tokens_used: Option<i64>,
    /// 本轮交付了 spend 窗口的 wind-down 交接时给。
    pub wind_down_turn_id: Option<String>,
    /// 0 = 清掉计数；缺省 = 不触碰（运行时无法区分安静轮与忙碌轮时的诚实答案）。
    pub no_progress_turns: Option<i64>,
}

pub fn elapsed_active_time(goal: &GoalRecord, now: i64) -> i64 {
    let active_delta = if goal.status == GoalStatus::Active {
        now.saturating_sub(goal.updated_at).max(0)
    } else {
        0
    };
    goal.active_time_ms.saturating_add(active_delta)
}

pub fn reduce_goal_spend(goal: &GoalRecord, tokens: i64, now: i64) -> GoalRecord {
    if tokens <= 0 {
        return goal.clone();
    }
    let mut next = goal.clone();
    next.tokens_used = goal.tokens_used.saturating_add(tokens);
    next.active_time_ms = elapsed_active_time(goal, now);
    next.updated_at = now;
    next
}

pub fn reduce_goal_control(
    current: Option<&GoalRecord>,
    transition: &GoalControlTransition,
) -> Result<Option<GoalRecord>, GoalControlError> {
    let request = &transition.request;

    if let GoalControlRequest::Create { objective } = request {
        if let Some(current) = current {
            return Err(GoalConflictError {
                current: snapshot_of(Some(current)),
            }
            .into());
        }
        let objective = normalize_objective(objective, &snapshot_of(None))?;
        return Ok(Some(create_goal(
            &transition.next_goal_id,
            objective,
            transition.now,
            &transition.cursor,
            transition,
        )));
    }

    let current = assert_expected_version(current, request)?;

    if let GoalControlRequest::Clear { .. } = request {
        return Ok(None);
    }

    if let GoalControlRequest::Replace { objective, .. } = request {
        let objective = normalize_objective(objective, &snapshot_of(Some(current)))?;
        return Ok(Some(create_goal(
            &transition.next_goal_id,
            objective,
            transition.now,
            &transition.cursor,
            transition,
        )));
    }

    if let GoalControlRequest::Edit { objective, .. } = request {
        if current.status == GoalStatus::Complete {
            return Err(GoalInvalidTransitionError {
                message: "A completed Goal cannot be edited".to_string(),
                current: snapshot_of(Some(current)),
            }
            .into());
        }
        let objective = normalize_objective(objective, &snapshot_of(Some(current)))?;
        return Ok(Some(transition_with_rearmed_budgets(
            current,
            transition,
            |next| {
                next.revision = current.revision.saturating_add(1);
                next.objective = objective;
                next.evidence_cursor = copy_cursor(&transition.cursor);
                next.no_progress_turns = None;
                next.last_reason = None;
                next.limit_kind = None;
            },
        )));
    }

    if let GoalControlRequest::Pause { reason, .. } = request {
        if current.status != GoalStatus::Active {
            return Err(GoalInvalidTransitionError {
                message: "Only an active Goal can be paused".to_string(),
                current: snapshot_of(Some(current)),
            }
            .into());
        }
        // 不带理由的 pause 必须清掉 lastReason：它原本是上一轮 verifier 的拒绝文案，
        // 说明的是「目标为什么还在跑」，不是「目标为什么停下」。
        return Ok(Some(transition_goal(current, transition.now, |next| {
            next.status = GoalStatus::Paused;
            next.last_reason = reason.clone();
        })));
    }

    resume_goal(current, request, transition).map(Some)
}

fn resume_goal(
    current: &GoalRecord,
    request: &GoalControlRequest,
    transition: &GoalControlTransition,
) -> Result<GoalRecord, GoalControlError> {
    if current.status == GoalStatus::Complete {
        return Err(GoalInvalidTransitionError {
            message: "A completed Goal cannot be resumed".to_string(),
            current: snapshot_of(Some(current)),
        }
        .into());
    }
    if current.status == GoalStatus::Active {
        return Err(GoalInvalidTransitionError {
            message: "An active Goal cannot be resumed".to_string(),
            current: snapshot_of(Some(current)),
        }
        .into());
    }
    let is_resume = matches!(request, GoalControlRequest::Resume { .. });
    if is_resume
        && current.status == GoalStatus::UsageLimited
        && current
            .limit_kind
            .map(GoalLimitKind::is_budget)
            .unwrap_or(false)
    {
        // 预算耗尽是一次「花光的授权」而不是故障：resume 就是用户再买一个窗口，
        // 所以把上限抬到计量之前，而不是重置计量（tokensUsed / turnCount / activeTimeMs 保持真账）。
        return Ok(transition_with_rearmed_budgets(
            current,
            transition,
            |next| {
                next.status = GoalStatus::Active;
                next.no_progress_turns = None;
                next.last_reason = None;
                next.limit_kind = None;
            },
        ));
    }
    if !is_resume {
        return Err(GoalInvalidTransitionError {
            message: "Unsupported Goal control action".to_string(),
            current: snapshot_of(Some(current)),
        }
        .into());
    }
    // 旧构建留下的 evidence 限额：换一个新证据窗，不丢目标、不涨 revision。
    if current.status == GoalStatus::UsageLimited && is_evidence_limited(current) {
        return Ok(transition_with_rearmed_budgets(
            current,
            transition,
            |next| {
                next.status = GoalStatus::Active;
                next.evidence_cursor = copy_cursor(&transition.cursor);
                next.no_progress_turns = None;
                next.last_reason = None;
                next.limit_kind = None;
            },
        ));
    }
    // 只有 paused 才清 lastReason：blocked 的已接受阻断文案、usage_limited 的限额文案
    // 仍说明它当初为什么需要 resume；已花光预算的续额在 rearmedBudgets 里处理。
    let paused = current.status == GoalStatus::Paused;
    Ok(transition_with_rearmed_budgets(
        current,
        transition,
        |next| {
            next.status = GoalStatus::Active;
            next.no_progress_turns = None;
            if paused {
                next.last_reason = None;
            }
        },
    ))
}

pub fn reduce_goal_turn_finished(
    current: &GoalRecord,
    transition: &GoalTurnFinishedTransition,
) -> Result<GoalRecord, GoalInvalidTransitionError> {
    if current.status != GoalStatus::Active && current.status != GoalStatus::Paused {
        return Err(GoalInvalidTransitionError {
            message: "Only an active or paused Goal can finish a turn".to_string(),
            current: snapshot_of(Some(current)),
        });
    }
    let tokens = transition.tokens_used.unwrap_or(0).max(0);
    Ok(transition_goal(current, transition.now, |next| {
        next.turn_count = current.turn_count.saturating_add(1);
        next.tokens_used = current.tokens_used.saturating_add(tokens);
        if let Some(last_reason) = &transition.last_reason {
            next.last_reason = Some(last_reason.clone());
        }
        if let Some(wind_down_turn_id) = &transition.wind_down_turn_id {
            next.wind_down_turn_id = Some(wind_down_turn_id.clone());
        }
        if let Some(no_progress_turns) = transition.no_progress_turns {
            // 0 写成「没有字段」，与持久化形态一致。
            next.no_progress_turns = if no_progress_turns > 0 {
                Some(no_progress_turns)
            } else {
                None
            };
        }
    }))
}

fn assert_expected_version<'a>(
    current: Option<&'a GoalRecord>,
    request: &GoalControlRequest,
) -> Result<&'a GoalRecord, GoalControlError> {
    let expected = match request {
        GoalControlRequest::Create { .. } => None,
        GoalControlRequest::Replace {
            expected_goal_id,
            expected_revision,
            ..
        }
        | GoalControlRequest::Edit {
            expected_goal_id,
            expected_revision,
            ..
        }
        | GoalControlRequest::Pause {
            expected_goal_id,
            expected_revision,
            ..
        }
        | GoalControlRequest::Resume {
            expected_goal_id,
            expected_revision,
        }
        | GoalControlRequest::Clear {
            expected_goal_id,
            expected_revision,
        } => Some((expected_goal_id.as_str(), *expected_revision)),
    };
    let (expected_goal_id, expected_revision) = match expected {
        Some(expected) => expected,
        None => {
            return Err(GoalConflictError {
                current: snapshot_of(current),
            }
            .into())
        }
    };
    match current {
        Some(goal) if goal.goal_id == expected_goal_id && goal.revision == expected_revision => {
            Ok(goal)
        }
        other => Err(GoalConflictError {
            current: snapshot_of(other),
        }
        .into()),
    }
}

fn normalize_objective(
    objective: &str,
    current: &GoalSnapshotV2,
) -> Result<String, GoalInvalidTransitionError> {
    let normalized = objective.trim();
    if normalized.is_empty() {
        return Err(GoalInvalidTransitionError {
            message: "Goal objective must not be empty".to_string(),
            current: current.clone(),
        });
    }
    Ok(normalized.to_string())
}

fn is_evidence_limited(goal: &GoalRecord) -> bool {
    matches!(
        goal.limit_kind,
        Some(GoalLimitKind::EvidenceCatalog | GoalLimitKind::CheckpointRequest)
    ) || goal
        .last_reason
        .as_deref()
        .is_some_and(|reason| goal_limit_kind_for_reason(reason).is_some())
}

fn create_goal(
    goal_id: &str,
    objective: String,
    now: i64,
    cursor: &TranscriptCursor,
    transition: &GoalControlTransition,
) -> GoalRecord {
    GoalRecord {
        goal_id: goal_id.to_string(),
        revision: 1,
        objective,
        status: GoalStatus::Active,
        evidence_cursor: copy_cursor(cursor),
        turn_count: 0,
        active_time_ms: 0,
        tokens_used: 0,
        token_budget: armed_budget(transition.token_budget_grant),
        turn_budget: armed_budget(transition.turn_budget_grant),
        active_time_budget_ms: armed_budget(transition.active_time_budget_grant_ms),
        wind_down_turn_id: None,
        created_at: now,
        updated_at: now,
        no_progress_turns: None,
        last_reason: None,
        limit_kind: None,
    }
}

/// 新建/替换时只武装有限额度；`Unbounded`（上游非有限 grant）不写字段 = 无上限。
/// `Infinity` 过不了 JSON journal，所以「无上限」必须拼成「没有字段」。
fn armed_budget(grant: Option<GoalBudgetGrant>) -> Option<i64> {
    match grant {
        Some(GoalBudgetGrant::Finite(value)) => Some(value),
        _ => None,
    }
}

fn transition_goal(goal: &GoalRecord, now: i64, apply: impl FnOnce(&mut GoalRecord)) -> GoalRecord {
    let mut next = goal.clone();
    apply(&mut next);
    next.active_time_ms = elapsed_active_time(goal, now);
    next.updated_at = now;
    next
}

fn transition_with_rearmed_budgets(
    current: &GoalRecord,
    transition: &GoalControlTransition,
    apply: impl FnOnce(&mut GoalRecord),
) -> GoalRecord {
    let mut next = transition_goal(current, transition.now, apply);
    apply_rearmed_budgets(&mut next, current, transition.now, transition);
    next
}

/// 逐项独立续额：已花光的那一项按 grant 前移（或退出成无上限），没花光的原样保留，
/// 原本没有上限的永远不追加（budgets 只在创建时武装）。任一项被续额都清掉 wind-down 标记
/// ——那个标记属于旧窗口。
fn apply_rearmed_budgets(
    next: &mut GoalRecord,
    current: &GoalRecord,
    now: i64,
    transition: &GoalControlTransition,
) {
    let mut rearmed = false;
    if let Some(grant) = transition.token_budget_grant {
        if is_goal_token_budget_spent(current.tokens_used, current.token_budget) {
            next.token_budget = match grant {
                GoalBudgetGrant::Finite(value) => Some(current.tokens_used.saturating_add(value)),
                GoalBudgetGrant::Unbounded => None,
            };
            rearmed = true;
        }
    }
    if let Some(grant) = transition.turn_budget_grant {
        if is_goal_turn_budget_spent(current.turn_count, current.turn_budget) {
            next.turn_budget = match grant {
                GoalBudgetGrant::Finite(value) => Some(current.turn_count.saturating_add(value)),
                GoalBudgetGrant::Unbounded => None,
            };
            rearmed = true;
        }
    }
    if let Some(grant) = transition.active_time_budget_grant_ms {
        let elapsed = elapsed_active_time(current, now);
        if is_goal_active_time_budget_spent(current.active_time_budget_ms, elapsed) {
            next.active_time_budget_ms = match grant {
                GoalBudgetGrant::Finite(value) => Some(elapsed.saturating_add(value)),
                GoalBudgetGrant::Unbounded => None,
            };
            rearmed = true;
        }
    }
    if rearmed {
        next.wind_down_turn_id = None;
    }
}

fn snapshot_of(goal: Option<&GoalRecord>) -> GoalSnapshotV2 {
    GoalSnapshotV2::idle(goal.cloned())
}

fn copy_cursor(cursor: &TranscriptCursor) -> TranscriptCursor {
    TranscriptCursor {
        record_id: cursor.record_id.clone(),
    }
}

// ---------------------------------------------------------------------------
// 严格解析（闭键白名单）
// ---------------------------------------------------------------------------

pub fn parse_goal_control_request(value: &Value) -> Option<GoalControlRequest> {
    let obj = value.as_object()?;
    let action = obj.get("action")?.as_str()?;
    match action {
        "create" => {
            if !has_only_keys(obj, &["action", "objective"]) {
                return None;
            }
            let objective = obj.get("objective")?.as_str()?;
            let normalized = objective.trim();
            if normalized.is_empty() {
                return None;
            }
            Some(GoalControlRequest::Create {
                objective: normalized.to_string(),
            })
        }
        "replace" | "edit" => {
            if !has_only_keys(
                obj,
                &["action", "objective", "expectedGoalId", "expectedRevision"],
            ) {
                return None;
            }
            let objective = obj.get("objective")?.as_str()?;
            let (expected_goal_id, expected_revision) = expected_version(obj)?;
            let normalized = objective.trim();
            if normalized.is_empty() {
                return None;
            }
            if action == "replace" {
                Some(GoalControlRequest::Replace {
                    objective: normalized.to_string(),
                    expected_goal_id,
                    expected_revision,
                })
            } else {
                Some(GoalControlRequest::Edit {
                    objective: normalized.to_string(),
                    expected_goal_id,
                    expected_revision,
                })
            }
        }
        "pause" => {
            if !has_only_keys(
                obj,
                &["action", "expectedGoalId", "expectedRevision", "reason"],
            ) {
                return None;
            }
            let (expected_goal_id, expected_revision) = expected_version(obj)?;
            let reason = match obj.get("reason") {
                None => None,
                Some(value) => {
                    let reason = value.as_str()?;
                    if validate_goal_pause_reason(reason).is_err() {
                        return None;
                    }
                    Some(reason.to_string())
                }
            };
            Some(GoalControlRequest::Pause {
                expected_goal_id,
                expected_revision,
                reason,
            })
        }
        "resume" | "clear" => {
            if !has_only_keys(obj, &["action", "expectedGoalId", "expectedRevision"]) {
                return None;
            }
            let (expected_goal_id, expected_revision) = expected_version(obj)?;
            if action == "resume" {
                Some(GoalControlRequest::Resume {
                    expected_goal_id,
                    expected_revision,
                })
            } else {
                Some(GoalControlRequest::Clear {
                    expected_goal_id,
                    expected_revision,
                })
            }
        }
        _ => None,
    }
}

pub fn parse_goal_state_record_payload_v2(value: &Value) -> Option<GoalStateRecordPayloadV2> {
    let obj = value.as_object()?;
    if !has_only_keys(
        obj,
        &[
            "v",
            "cause",
            "snapshot",
            "blockedAudit",
            "checkpointPending",
        ],
    ) {
        return None;
    }
    if json_integer(obj.get("v")?)? != i64::from(GOAL_STATE_VERSION) {
        return None;
    }
    let cause = parse_goal_state_cause(obj.get("cause")?)?;
    let blocked_audit = match obj.get("blockedAudit") {
        None => None,
        Some(value) => Some(parse_blocked_audit(value)?),
    };
    let snapshot = parse_goal_snapshot_v2(obj.get("snapshot")?)?;
    // 落库的 goal_state 记录里 activity 必须是 idle：running/verifying 是进程内瞬时态，
    // 写进 journal 的只能是稳定读数。
    if snapshot.activity != GoalActivity::Idle {
        return None;
    }
    Some(GoalStateRecordPayloadV2 {
        v: GOAL_STATE_VERSION,
        cause,
        snapshot,
        blocked_audit,
    })
}

pub fn parse_goal_snapshot_v2(value: &Value) -> Option<GoalSnapshotV2> {
    let obj = value.as_object()?;
    if !has_only_keys(obj, &["v", "goal", "activity", "clearedGoal"]) {
        return None;
    }
    if json_integer(obj.get("v")?)? != i64::from(GOAL_STATE_VERSION) {
        return None;
    }
    let activity = GoalActivity::from_wire_str(obj.get("activity")?.as_str()?)?;
    let goal_value = obj.get("goal")?;
    if goal_value.is_null() {
        let cleared_goal = match obj.get("clearedGoal") {
            None => None,
            Some(value) => Some(parse_goal_order(value)?),
        };
        return Some(GoalSnapshotV2 {
            v: GOAL_STATE_VERSION,
            goal: None,
            activity,
            cleared_goal,
        });
    }
    if obj.contains_key("clearedGoal") {
        return None;
    }
    let goal = parse_goal_record(goal_value)?;
    Some(GoalSnapshotV2 {
        v: GOAL_STATE_VERSION,
        goal: Some(goal),
        activity,
        cleared_goal: None,
    })
}

pub fn parse_goal_state_cause(value: &Value) -> Option<GoalStateCause> {
    value.as_str().and_then(GoalStateCause::from_wire_str)
}

fn parse_goal_order(value: &Value) -> Option<GoalOrder> {
    let obj = value.as_object()?;
    if !has_only_keys(obj, &["goalId", "revision", "updatedAt"]) {
        return None;
    }
    let goal_id = obj.get("goalId")?.as_str()?;
    if goal_id.is_empty() {
        return None;
    }
    let revision = non_negative_integer(obj.get("revision")?)?;
    if revision == 0 {
        return None;
    }
    let updated_at = json_integer(obj.get("updatedAt")?)?;
    Some(GoalOrder {
        goal_id: goal_id.to_string(),
        revision,
        updated_at,
    })
}

fn parse_goal_record(value: &Value) -> Option<GoalRecord> {
    let obj = value.as_object()?;
    if !has_only_keys(
        obj,
        &[
            "goalId",
            "revision",
            "objective",
            "status",
            "evidenceCursor",
            "turnCount",
            "activeTimeMs",
            "tokensUsed",
            "tokenBudget",
            "turnBudget",
            "activeTimeBudgetMs",
            "windDownTurnId",
            "createdAt",
            "updatedAt",
            // 旧构建把证据压进 checkpoint 时写的键：整条规定收下表后丢弃（不是带着走）。
            "evidenceCheckpoint",
            "checkpointStalls",
            "lastCheckpointFailure",
            "noProgressTurns",
            "lastReason",
            "limitKind",
        ],
    ) {
        return None;
    }
    let goal_id = obj.get("goalId")?.as_str()?;
    if goal_id.is_empty() {
        return None;
    }
    let revision = non_negative_integer(obj.get("revision")?)?;
    if revision == 0 {
        return None;
    }
    let objective = obj.get("objective")?.as_str()?;
    if objective.trim().is_empty() {
        return None;
    }
    let status = GoalStatus::from_wire_str(obj.get("status")?.as_str()?)?;
    let evidence_cursor = parse_transcript_cursor(obj.get("evidenceCursor")?)?;
    let turn_count = non_negative_integer(obj.get("turnCount")?)?;
    let active_time_ms = non_negative_integer(obj.get("activeTimeMs")?)?;
    // 旧记录没有 tokensUsed：按 0 恢复；没有预算字段：保持无上限（不做任何默认武装）。
    let tokens_used = match obj.get("tokensUsed") {
        None => 0,
        Some(value) => non_negative_integer(value)?,
    };
    let token_budget = match obj.get("tokenBudget") {
        None => None,
        Some(value) => Some(non_negative_integer(value)?),
    };
    let turn_budget = match obj.get("turnBudget") {
        None => None,
        Some(value) => Some(non_negative_integer(value)?),
    };
    let active_time_budget_ms = match obj.get("activeTimeBudgetMs") {
        None => None,
        Some(value) => Some(non_negative_integer(value)?),
    };
    let wind_down_turn_id = match obj.get("windDownTurnId") {
        None => None,
        Some(value) => {
            let turn_id = value.as_str()?;
            if turn_id.is_empty() {
                return None;
            }
            Some(turn_id.to_string())
        }
    };
    let created_at = json_integer(obj.get("createdAt")?)?;
    let updated_at = json_integer(obj.get("updatedAt")?)?;
    let no_progress_turns = match obj.get("noProgressTurns") {
        None => None,
        Some(value) => {
            let count = non_negative_integer(value)?;
            // 0 在落盘形态里等价于「没有字段」，解析出来也不留 Some(0)。
            if count == 0 {
                None
            } else {
                Some(count)
            }
        }
    };
    let last_reason = match obj.get("lastReason") {
        None => None,
        Some(value) => Some(value.as_str()?.to_string()),
    };
    let limit_kind = match obj.get("limitKind") {
        None => None,
        Some(value) => {
            let kind = GoalLimitKind::from_wire_str(value.as_str()?)?;
            if status != GoalStatus::UsageLimited {
                return None;
            }
            Some(kind)
        }
    };
    Some(GoalRecord {
        goal_id: goal_id.to_string(),
        revision,
        objective: objective.to_string(),
        status,
        evidence_cursor,
        turn_count,
        active_time_ms,
        tokens_used,
        token_budget,
        turn_budget,
        active_time_budget_ms,
        wind_down_turn_id,
        created_at,
        updated_at,
        no_progress_turns,
        last_reason,
        limit_kind,
    })
}

fn parse_transcript_cursor(value: &Value) -> Option<TranscriptCursor> {
    let obj = value.as_object()?;
    if !has_only_keys(obj, &["recordId"]) {
        return None;
    }
    match obj.get("recordId")? {
        Value::Null => Some(TranscriptCursor { record_id: None }),
        Value::String(record_id) => Some(TranscriptCursor {
            record_id: Some(record_id.clone()),
        }),
        _ => None,
    }
}

fn parse_blocked_audit(value: &Value) -> Option<GoalBlockedAudit> {
    let obj = value.as_object()?;
    if !has_only_keys(obj, &["fingerprint", "count", "turnIds"]) {
        return None;
    }
    let fingerprint = obj.get("fingerprint")?.as_str()?;
    if fingerprint.is_empty() {
        return None;
    }
    let count = non_negative_integer(obj.get("count")?)?;
    if count <= 0 || count > MAX_BLOCKED_AUDIT_COUNT {
        return None;
    }
    let turn_ids_value = obj.get("turnIds")?;
    let turn_ids_array = turn_ids_value.as_array()?;
    if turn_ids_array.len() as i64 != count {
        return None;
    }
    let mut turn_ids = Vec::with_capacity(turn_ids_array.len());
    for turn_id in turn_ids_array {
        let turn_id = turn_id.as_str()?;
        if turn_id.is_empty() {
            return None;
        }
        turn_ids.push(turn_id.to_string());
    }
    Some(GoalBlockedAudit {
        fingerprint: fingerprint.to_string(),
        count,
        turn_ids,
    })
}

fn expected_version(obj: &Map<String, Value>) -> Option<(String, i64)> {
    let expected_goal_id = obj.get("expectedGoalId")?.as_str()?;
    if expected_goal_id.is_empty() {
        return None;
    }
    let expected_revision = json_integer(obj.get("expectedRevision")?)?;
    if expected_revision <= 0 {
        return None;
    }
    Some((expected_goal_id.to_string(), expected_revision))
}

fn has_only_keys(obj: &Map<String, Value>, allowed: &[&str]) -> bool {
    obj.keys().all(|key| allowed.contains(&key.as_str()))
}

/// JSON 数值里取整数：JavaScript 的 `Number.isInteger` 对 `1.0` 也为真，
/// serde_json 却把 `1.0` 解成 f64——这里统一按「数学上无小数」判定。
fn json_integer(value: &Value) -> Option<i64> {
    let number = value.as_number()?;
    if let Some(int) = number.as_i64() {
        return Some(int);
    }
    if let Some(uint) = number.as_u64() {
        return i64::try_from(uint).ok();
    }
    let float = number.as_f64()?;
    const MIN_I64_F64: f64 = -9_223_372_036_854_775_808.0;
    const MAX_I64_EXCLUSIVE_F64: f64 = 9_223_372_036_854_775_808.0;
    if float.is_finite()
        && float.fract() == 0.0
        && (MIN_I64_F64..MAX_I64_EXCLUSIVE_F64).contains(&float)
    {
        Some(float as i64)
    } else {
        None
    }
}

fn non_negative_integer(value: &Value) -> Option<i64> {
    let value = json_integer(value)?;
    (value >= 0).then_some(value)
}
