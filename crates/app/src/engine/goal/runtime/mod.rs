//! Goal 运行时：permit / 续跑队列 / turn 收尾 / 验证 / dispatch / 恢复 / 宿主回调
//! （逐条对应上游 `goal-runtime.ts`）。
//!
//! # 与上游的结构差异（语义一致）
//!
//! - 上游全程活在 JS 事件循环里，持久化与宿主调用返回 Promise；这里持久化是同步 SQLite
//!   写（`goal_state_records`），宿主接口 [`GoalTurnHost`] 按合约是同步的。
//! - 上游的 per-session 闭包状态收进 [`SessionRuntime`]，挂在 [`GoalService`] 的
//!   `HashMap<session_id, Arc<SessionEntry>>` 里；每个会话一把 `op` 锁（串行化「状态迁移 +
//!   监听广播 + 宿主回调 + 延迟操作」）与一把 `state` 锁（只保护数据，可重入读）。
//! - 上游 `enqueue` 串行链里「从操作内部再入队」的两个操作（`stopForSpentBudget`、
//!   `handleStartFailure`）在这里进 [`SessionRuntime::pending_ops`]，在当前操作的广播/宿主
//!   回调之后依次执行——保持与上游相同的可观察顺序（例如 `verifier_reject` 广播先于
//!   `usage_limited` 广播）。
//! - 上游 `AbortController` → [`VerificationAttempt::id`] 身份：`invalidateAttempts` 清掉
//!   `verification_attempt` 后，等待中的验证回来时 `is_current_verification_attempt` 判假即丢弃。
//! - 实时数据（announcedObjective / currentTurnDelivered / windDownTurnId / shellWait /
//!   blockedAudit / deferredCompletion / …）**只在内存**：重启后从 `goal_state_records`
//!   惰性恢复（[`GoalService::restore`] / `get_snapshot` / `dispatch`）。
//!
//! # 有界性
//!
//! `sessions` 表按 `session_id` 一会话一项，随会话数有界；会话删除或历史回退时调用
//! [`GoalService::forget_session`] 清掉该会话的整份内存态（permit、队列、提案、恢复错误…）。
//! 除此之外不持有跨会话的全局注册表：未触碰的会话惰性恢复，不预占内存。`pending_ops`
//! 在一次操作内即清空，只可能有 `StopForSpentBudget` / `StartFailure` 两种（各自至多触发
//! 一次自身，且 `StartFailure` 在宿主相同则解除绑定，不会循环）。
//!
//! # 写失败语义（照 qwen）
//!
//! - `dispatch` 的 journal 写失败 → 包装为 [`GoalRuntimeError::PersistenceUnavailable`]（不改变内存态）。
//! - `stopForSpentBudget` 的 settle 写失败 → 仍按已停止提交（并广播），不把 active Goal 留在无人续跑的悬空态。
//! - `finishTurn` 的 `turn_finished` 写失败 / `recordVerificationOutcome` 的写失败 → 记 error 并中止本步
//!   （上游是 Promise 拒绝）；`no-progress` 暂停的 settle 写失败 → 仍提交暂停（同 `stopForSpentBudget`）。
//! - `restore` 的 `Unsupported` → 粘性 [`GoalRuntimeError::PersistenceUnavailable`]。

#![allow(dead_code)]
#![allow(unused_imports)]

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

use crate::platform::db::{GoalStateRecordRow, Message};
use crate::platform::state::SharedState;

use super::continuation::{GoalContinuationTurn, GoalContinuationUsage};
use super::evidence::{
    self, EvidenceSourceUnavailableCode, GoalEvidenceRecord, GoalVerifierEvidenceWindow,
    VERIFIER_EVIDENCE_WINDOW_MIN_BYTES,
};
use super::persistence::{self, GoalRecovery, GoalRecoveryRecord};
use super::protocol::{
    goal_active_time_budget_reason, goal_pause_reason_for_verifier_failure,
    goal_token_budget_reason, goal_turn_budget_reason, is_goal_active_time_budget_spent,
    is_goal_token_budget_spent, is_goal_turn_budget_spent, is_repeated_blocker_proposal,
    validate_goal_proposal_reason, GoalActivity, GoalBlockedAudit, GoalControlRequest,
    GoalLimitKind, GoalOrder, GoalProposalStatus, GoalRecord, GoalSnapshotV2, GoalStateCause,
    GoalStateRecordPayloadV2, GoalStateResponse, GoalStatus, GoalTerminalProposal, GoalTurnPermit,
    TranscriptCursor, GOAL_NO_PROGRESS_TURN_LIMIT, GOAL_STATE_VERSION,
};
use super::reducer::{
    elapsed_active_time, reduce_goal_control, reduce_goal_spend, reduce_goal_turn_finished,
    GoalControlError, GoalControlTransition, GoalTurnFinishedTransition,
};
use super::settings;
use super::verifier::{
    self, GoalVerificationResult, GoalVerifierDecision, GoalVerifierInput,
    GOAL_VERIFIER_ENVELOPE_TOO_LARGE_REASON, GOAL_VERIFIER_REQUEST_BYTE_LIMIT,
    GOAL_VERIFIER_TIMEOUT_MS,
};

/// 上游 `STALE_GOAL_TURN_MESSAGE`：permit 已不是当前许可时的统一错误文案。
pub const STALE_GOAL_TURN_MESSAGE: &str = "Goal turn permit is no longer valid";

/// `get_goal` / `update_goal` / `propose_goal`：这三类工具的结果是目标协议操作，不算
/// 「证据型 tool result」（无进展计数排除它们；与 `tools.rs` 的工具名同值）。
const GOAL_TOOL_NAMES: [&str; 3] = ["get_goal", "update_goal", "propose_goal"];

/// `blocked` 提案的 verifier 判定策略（上游 `blockedPolicy` 原文，逐字一致）。
const BLOCKED_POLICY: &str = "A blocked Goal is resumable. It may be accepted immediately only when the evidence shows that new user authority or a material user choice is required, or that an external state change is required, and no meaningful in-scope work remains. An infeasible blocker may also be accepted immediately, only when external_fact evidence in the window shows the objective cannot be satisfied as written: it contradicts itself, it names a target that verifiably does not exist, or it requires an action outside what the tools can perform; reject it when the obstacle is difficulty, uncertainty, information the model could still obtain, or a preference to ask. An ordinary technical blocker requires evidence of the same cause from the current and two immediately preceding Goal turns. Difficulty, uncertainty, incomplete work, or a preference for clarification do not by themselves justify blocked.";

/// 上游 `Number.MAX_SAFE_INTEGER`：量请求信封时用来替真实 `omitted` 占位的最坏值。
const MAX_SAFE_INTEGER_AS_USIZE: usize = 9_007_199_254_740_991;

// ---------------------------------------------------------------------------
// 对外契约类型（§4.4）
// ---------------------------------------------------------------------------

/// 宿主回调（由 G3 / 测试实现）。同步方法**不得**在同一线程同步回调
/// [`GoalService`] 的写操作（`dispatch` / `finish_turn` / `begin_turn` …）——
/// 那会把同一会话的操作锁重入成死锁；读操作（`permit_for_turn` /
/// `get_verifier_feedback` / `get_goal_for_worker` / `permit_for_turn`）与
/// `mark_turn_delivered` 不取操作锁，可在回调里调用。
pub trait GoalTurnHost: Send + Sync {
    fn is_background_shell_running(&self, _task_id: &str) -> bool {
        false
    }
    fn has_pending_steer(&self) -> bool {
        false
    }
    /// 同步：入队 / spawn run（宿主自己异步）。返回即「已接收」，不等模型看到提示；
    /// 「模型真的看到提示」由宿主随后调 [`GoalService::mark_turn_delivered`] 确认。
    /// 若宿主抛 panic（相当于上游 `startGoalTurn` 同步抛出 / reject），运行时会回滚本次
    /// 许可并解除该宿主绑定（上游 `handleStartFailure`）。
    fn start_goal_turn(&self, turn: GoalContinuationTurn);
    fn preempt_goal_turn(&self, reason: &str);
}

/// 每次状态广播的监听器：接收 `(session_id, 快照, cause)`。`cause = None` 是
/// `beginTurn` / `releaseTurn` 这类不带迁移原因的状态变化；恢复重播带恢复记录的 cause。
pub type GoalStateListener =
    Arc<dyn Fn(&str, &GoalSnapshotV2, Option<GoalStateCause>) + Send + Sync>;

/// 可注入的 verifier（测试不拨网络；生产走 `verifier::run_goal_verifier`）。
pub type GoalVerifierFuture =
    Pin<Box<dyn Future<Output = Result<GoalVerificationResult, String>> + Send>>;
pub type GoalVerifierHook = Arc<dyn Fn(GoalVerifierInput) -> GoalVerifierFuture + Send + Sync>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnSettlement {
    pub interrupted_for_user_input: bool,
    /// 一个用户 turn 在采样之后正常结束（deferredCompletion 的 recheck 只在这种 turn 上发生）。
    pub completed_user_turn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalProposalReceipt {
    pub recorded: bool,
    pub ready_for_verification: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalWorkerView {
    pub goal_id: String,
    pub revision: i64,
    pub objective: String,
    pub evidence_cursor: TranscriptCursor,
    pub verifier_feedback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalPendingProposal {
    pub permit: GoalTurnPermit,
    pub proposal: GoalTerminalProposal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalRuntimeError {
    Conflict(GoalSnapshotV2),
    InvalidTransition(String, GoalSnapshotV2),
    PersistenceUnavailable(String),
    Internal(String),
}

impl GoalRuntimeError {
    pub fn message(&self) -> String {
        match self {
            Self::Conflict(_) => "Goal version does not match the current session Goal".to_string(),
            Self::InvalidTransition(message, _) => message.clone(),
            Self::PersistenceUnavailable(message) => message.clone(),
            Self::Internal(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for GoalRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for GoalRuntimeError {}

// ---------------------------------------------------------------------------
// 内部状态
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CurrentProposal {
    proposal: GoalTerminalProposal,
    ready_for_verification: bool,
    blocked_audit_candidate: Option<GoalBlockedAudit>,
}

#[derive(Debug, Clone)]
struct VerificationAttempt {
    id: u64,
    permit: GoalTurnPermit,
    proposal: GoalTerminalProposal,
    recheck_after_steer: bool,
    goal: GoalRecord,
}

#[derive(Debug, Clone)]
struct ShellWait {
    turn_id: String,
    task_id: String,
}

/// 从某个操作内部排进来的延迟操作（上游 `enqueue` 的 queued op）。
#[derive(Clone)]
enum DeferredOp {
    StopForSpentBudget,
    StartFailure {
        permit: GoalTurnPermit,
        scheduled_host: Arc<dyn GoalTurnHost>,
    },
}

/// 一次外部可见动作：在会话 `state` 锁释放后、`op` 锁内顺序执行。
enum Effect {
    Broadcast {
        snapshot: GoalSnapshotV2,
        cause: Option<GoalStateCause>,
    },
    StartGoalTurn {
        host: Arc<dyn GoalTurnHost>,
        turn: GoalContinuationTurn,
    },
    Preempt {
        host: Arc<dyn GoalTurnHost>,
        reason: String,
    },
}

enum VerificationOutcome {
    Decision(GoalVerificationResult),
    UsageLimited {
        reason: String,
        limit_kind: Option<GoalLimitKind>,
    },
    Paused {
        reason: String,
    },
}

/// 上游 `createGoalRuntime` 闭包里的全部可变变量（per-session）。
struct SessionRuntime {
    snapshot: GoalSnapshotV2,
    host: Option<Arc<dyn GoalTurnHost>>,
    current_permit: Option<GoalTurnPermit>,
    current_permit_host: Option<Arc<dyn GoalTurnHost>>,
    current_turn_key: Option<String>,
    queued_turn_key: Option<String>,
    continuation_queued: bool,
    /// 模型最后一次在续跑提示里收到的 objective 文本（内容比较，不是 revision）。
    announced_objective: Option<String>,
    /// 在飞续跑携带的公告：交付才提交，未交付释放/失效则丢弃，欠给下一个续跑。
    current_turn_announcement: Option<String>,
    current_turn_delivered: bool,
    current_proposal: Option<CurrentProposal>,
    deferred_completion: Option<GoalTerminalProposal>,
    pending_proposal: Option<GoalPendingProposal>,
    verification_attempt: Option<VerificationAttempt>,
    next_attempt_id: u64,
    blocked_audit: Option<GoalBlockedAudit>,
    next_verifier_feedback: Option<String>,
    current_turn_feedback: Option<String>,
    restored: bool,
    restore_activation_pending: bool,
    restore_activated: bool,
    /// 在飞 wind-down 续跑的 turnId（内存态：未交付就丢，不写记录）。
    wind_down_turn_id: Option<String>,
    shell_wait: Option<ShellWait>,
    prepared_restore_has_snapshot: bool,
    prepared_restore_cause: Option<GoalStateCause>,
    recovery_error: Option<GoalRuntimeError>,
    recovery_cause: Option<GoalStateCause>,
    pending_ops: VecDeque<DeferredOp>,
}

impl SessionRuntime {
    fn new() -> Self {
        Self {
            snapshot: GoalSnapshotV2 {
                v: GOAL_STATE_VERSION,
                goal: None,
                activity: GoalActivity::Idle,
                cleared_goal: None,
            },
            host: None,
            current_permit: None,
            current_permit_host: None,
            current_turn_key: None,
            queued_turn_key: None,
            continuation_queued: false,
            announced_objective: None,
            current_turn_announcement: None,
            current_turn_delivered: false,
            current_proposal: None,
            deferred_completion: None,
            pending_proposal: None,
            verification_attempt: None,
            next_attempt_id: 0,
            blocked_audit: None,
            next_verifier_feedback: None,
            current_turn_feedback: None,
            restored: false,
            restore_activation_pending: false,
            restore_activated: false,
            wind_down_turn_id: None,
            shell_wait: None,
            prepared_restore_has_snapshot: false,
            prepared_restore_cause: None,
            recovery_error: None,
            recovery_cause: None,
            pending_ops: VecDeque::new(),
        }
    }

    fn is_current_permit(&self, permit: &GoalTurnPermit) -> bool {
        let Some(goal) = self.snapshot.goal.as_ref() else {
            return false;
        };
        let Some(current) = self.current_permit.as_ref() else {
            return false;
        };
        goal.goal_id == permit.goal_id
            && goal.revision == permit.revision
            && current.goal_id == permit.goal_id
            && current.revision == permit.revision
            && current.turn_id == permit.turn_id
    }

    fn is_current_verification_attempt(&self, attempt: &VerificationAttempt) -> bool {
        let Some(current) = self.verification_attempt.as_ref() else {
            return false;
        };
        if current.id != attempt.id {
            return false;
        }
        let Some(goal) = self.snapshot.goal.as_ref() else {
            return false;
        };
        goal.goal_id == attempt.permit.goal_id
            && goal.revision == attempt.permit.revision
            && goal.status == GoalStatus::Active
            && self.snapshot.activity == GoalActivity::Verifying
    }

    fn settle_current_turn_announcement(&mut self, delivered: bool) {
        if delivered {
            if let Some(announcement) = self.current_turn_announcement.take() {
                self.announced_objective = Some(announcement);
            }
        }
        self.current_turn_announcement = None;
        self.current_turn_delivered = false;
    }

    fn push_broadcast(&self, cause: Option<GoalStateCause>, effects: &mut Vec<Effect>) {
        effects.push(Effect::Broadcast {
            snapshot: self.snapshot.clone(),
            cause,
        });
    }

    fn invalidate_attempts(&mut self, reason: &str) {
        self.deferred_completion = None;
        if self.verification_attempt.take().is_some() {
            tracing::debug!(reason, "goal verification attempt invalidated");
        }
        self.pending_proposal = None;
    }

    fn host_has_pending_steer(&self) -> bool {
        self.host
            .as_ref()
            .map(|host| host.has_pending_steer())
            .unwrap_or(false)
    }

    fn promote_queued_user_turn(&mut self) -> bool {
        let Some(next_turn_key) = self.queued_turn_key.clone() else {
            return false;
        };
        if self.current_permit.is_some() {
            return false;
        }
        let Some(goal) = self.snapshot.goal.as_ref() else {
            return false;
        };
        if goal.status != GoalStatus::Active {
            return false;
        }
        let permit = GoalTurnPermit {
            goal_id: goal.goal_id.clone(),
            revision: goal.revision,
            turn_id: new_uuid(),
        };
        self.queued_turn_key = None;
        self.continuation_queued = false;
        self.current_permit = Some(permit);
        self.current_permit_host = self.host.clone();
        self.current_turn_key = Some(next_turn_key);
        self.current_turn_feedback = self.next_verifier_feedback.take();
        self.snapshot.activity = GoalActivity::Running;
        true
    }

    fn commit_usage_limited_settle(&mut self, limited: GoalSnapshotV2, effects: &mut Vec<Effect>) {
        self.continuation_queued = false;
        self.current_turn_feedback = None;
        self.snapshot = limited;
        self.push_broadcast(Some(GoalStateCause::UsageLimited), effects);
    }
}

struct SessionEntry {
    /// 串行化「状态迁移 + 广播 + 宿主回调 + 延迟操作」（相当于上游 `enqueue` 链）。
    op: Mutex<()>,
    state: Mutex<SessionRuntime>,
}

impl SessionEntry {
    fn new() -> Self {
        Self {
            op: Mutex::new(()),
            state: Mutex::new(SessionRuntime::new()),
        }
    }
}

/// 进程内 Goal 运行时服务（按 `session_id` 分桶；惰性恢复 / 惰性创建）。
pub struct GoalService {
    sessions: Mutex<HashMap<String, Arc<SessionEntry>>>,
    listener: Mutex<Option<GoalStateListener>>,
    verifier_hook: Mutex<Option<GoalVerifierHook>>,
    verifier_enabled: AtomicBool,
}

impl Default for GoalService {
    fn default() -> Self {
        Self::new()
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_ms() -> i64 {
    crate::platform::clock::unix_millis() as i64
}

/// UUID v4 形状的 id（上游 `randomUUID()` 的等价物；与 `engine::todo::new_plan_id` 同口径）。
fn new_uuid() -> String {
    use std::sync::atomic::AtomicU64;
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let now = crate::platform::clock::unix_millis();
        bytes[..8].copy_from_slice(&now.to_be_bytes());
        bytes[8..].copy_from_slice(&seq.to_be_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8],
        bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn request_action_wire(request: &GoalControlRequest) -> &'static str {
    match request {
        GoalControlRequest::Create { .. } => "create",
        GoalControlRequest::Replace { .. } => "replace",
        GoalControlRequest::Edit { .. } => "edit",
        GoalControlRequest::Pause { .. } => "pause",
        GoalControlRequest::Resume { .. } => "resume",
        GoalControlRequest::Clear { .. } => "clear",
    }
}

fn request_cause(request: &GoalControlRequest) -> GoalStateCause {
    match request {
        GoalControlRequest::Create { .. } => GoalStateCause::Create,
        GoalControlRequest::Replace { .. } => GoalStateCause::Replace,
        GoalControlRequest::Edit { .. } => GoalStateCause::Edit,
        GoalControlRequest::Pause { .. } => GoalStateCause::Pause,
        GoalControlRequest::Resume { .. } => GoalStateCause::Resume,
        GoalControlRequest::Clear { .. } => GoalStateCause::Clear,
    }
}

fn payload_of(
    cause: GoalStateCause,
    snapshot: GoalSnapshotV2,
    blocked_audit: Option<GoalBlockedAudit>,
) -> GoalStateRecordPayloadV2 {
    GoalStateRecordPayloadV2 {
        v: GOAL_STATE_VERSION,
        cause,
        snapshot,
        blocked_audit,
    }
}

/// 落库一条 goal_state 记录：`after_message_id = db.max_message_id(session)`；
/// `snapshot.activity` 恒写 `idle`（进程内瞬时态不进 journal）。
fn journal_goal_state(
    state: &SharedState,
    session_id: &str,
    run_id: Option<&str>,
    uuid: &str,
    mut payload: GoalStateRecordPayloadV2,
) -> Result<(), String> {
    payload.v = GOAL_STATE_VERSION;
    payload.snapshot.activity = GoalActivity::Idle;
    let json =
        serde_json::to_string(&payload).map_err(|e| format!("编码 goal_state 记录失败: {e}"))?;
    let after_message_id = state
        .db
        .max_message_id(session_id)
        .map_err(|e| format!("{e:#}"))?;
    state
        .db
        .append_goal_state_record(session_id, uuid, run_id, &json, after_message_id)
        .map_err(|e| format!("{e:#}"))
}

/// 上游 `spentBudget`：token → turn → active-time，命中第一个即停。
fn spent_budget(goal: &GoalRecord, now: i64) -> Option<(GoalLimitKind, String)> {
    if is_goal_token_budget_spent(goal.tokens_used, goal.token_budget) {
        let reason = goal_token_budget_reason(goal.token_budget.unwrap_or(goal.tokens_used));
        return Some((GoalLimitKind::TokenBudget, reason));
    }
    if is_goal_turn_budget_spent(goal.turn_count, goal.turn_budget) {
        let reason = goal_turn_budget_reason(goal.turn_budget.unwrap_or(goal.turn_count));
        return Some((GoalLimitKind::TurnBudget, reason));
    }
    let elapsed = elapsed_active_time(goal, now);
    if is_goal_active_time_budget_spent(goal.active_time_budget_ms, elapsed) {
        let reason = goal_active_time_budget_reason(goal.active_time_budget_ms.unwrap_or(elapsed));
        return Some((GoalLimitKind::TimeBudget, reason));
    }
    None
}

/// 上游 `settledSnapshot`：运行时驱动的停止统一用这一处构造快照。
fn settled_snapshot(
    goal: &GoalRecord,
    status: GoalStatus,
    reason: String,
    limit_kind: Option<GoalLimitKind>,
) -> GoalSnapshotV2 {
    let now = now_ms();
    let mut next = goal.clone();
    next.status = status;
    next.active_time_ms = elapsed_active_time(goal, now);
    next.updated_at = now;
    next.last_reason = Some(reason);
    if let Some(limit_kind) = limit_kind {
        next.limit_kind = Some(limit_kind);
    }
    GoalSnapshotV2::idle(Some(next))
}

fn usage_limited_snapshot(
    goal: &GoalRecord,
    reason: String,
    limit_kind: Option<GoalLimitKind>,
) -> GoalSnapshotV2 {
    settled_snapshot(goal, GoalStatus::UsageLimited, reason, limit_kind)
}

fn no_progress_paused_snapshot(goal: &GoalRecord) -> GoalSnapshotV2 {
    settled_snapshot(
        goal,
        GoalStatus::Paused,
        super::protocol::GOAL_PAUSE_REASON_NO_PROGRESS.to_string(),
        None,
    )
}

/// 上游 `journalUsageLimitedSettle`：先写记录，再返回待提交的快照。
fn journal_usage_limited_settle(
    state: &SharedState,
    session_id: &str,
    run_id: Option<&str>,
    goal: &GoalRecord,
    reason: &str,
    limit_kind: Option<GoalLimitKind>,
) -> Result<GoalSnapshotV2, String> {
    let limited = usage_limited_snapshot(goal, reason.to_string(), limit_kind);
    let uuid = new_uuid();
    journal_goal_state(
        state,
        session_id,
        run_id,
        &uuid,
        payload_of(GoalStateCause::UsageLimited, limited.clone(), None),
    )?;
    Ok(limited)
}

/// 本轮记在账上的 token：该 turn 所有 assistant 行的 `SUM(total_tokens)`。
/// 读库失败按 0 处理（上游 ledger 抛错 → 0：只是少计，不打断收尾）。
fn turn_tokens(state: &SharedState, session_id: &str, turn_id: &str) -> i64 {
    let Ok(conn) = state.db.lock() else {
        return 0;
    };
    conn.query_row(
        "SELECT COALESCE(SUM(total_tokens), 0) FROM messages \
         WHERE session_id=?1 AND goal_turn_id=?2 AND role='assistant'",
        rusqlite::params![session_id, turn_id],
        |row| row.get::<_, i64>(0),
    )
    .map(|value| value.max(0))
    .unwrap_or(0)
}

/// 本轮证据型 tool result 计数：`goal_turn_id=turnId` 的 `role='tool'` 行，
/// 排除目标三工具（`get_goal` / `update_goal` / `propose_goal`）。
/// 读库失败返回 `None` —— 关闭无进展上限（「没测到」不等于「什么都没发生」）。
fn turn_tool_results(state: &SharedState, session_id: &str, turn_id: &str) -> Option<i64> {
    let conn = state.db.lock().ok()?;
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages \
             WHERE session_id=?1 AND goal_turn_id=?2 AND role='tool' \
               AND COALESCE(tool_name, '') NOT IN (?3, ?4, ?5)",
            rusqlite::params![
                session_id,
                turn_id,
                GOAL_TOOL_NAMES[0],
                GOAL_TOOL_NAMES[1],
                GOAL_TOOL_NAMES[2]
            ],
            |row| row.get(0),
        )
        .ok()?;
    Some(count.max(0))
}

fn normalize_recovered_blocked_audit(audit: &GoalBlockedAudit) -> GoalBlockedAudit {
    let mut normalized = audit.clone();
    if audit.fingerprint.starts_with('\n') {
        normalized.fingerprint = format!("repeated{}", audit.fingerprint);
    }
    normalized
}

fn recovery_records_from_rows(rows: Vec<GoalStateRecordRow>) -> Vec<GoalRecoveryRecord> {
    rows.into_iter()
        .map(|row| {
            let payload = serde_json::from_str::<Value>(&row.payload).unwrap_or(Value::Null);
            GoalRecoveryRecord::new(row.uuid, "system", Some("goal_state"), payload)
        })
        .collect()
}

impl GoalService {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            listener: Mutex::new(None),
            verifier_hook: Mutex::new(None),
            verifier_enabled: AtomicBool::new(true),
        }
    }

    /// G3 启动时设置：把状态广播成 `ChatEvent::GoalState`。
    pub fn set_listener(&self, listener: GoalStateListener) {
        *lock_mutex(&self.listener) = Some(listener);
    }

    /// 测试用：注入 verifier（不拨网络）。
    pub fn set_verifier_hook(&self, hook: GoalVerifierHook) {
        *lock_mutex(&self.verifier_hook) = Some(hook);
    }

    pub fn clear_verifier_hook(&self) {
        *lock_mutex(&self.verifier_hook) = None;
    }

    /// 测试用 / 宿主无 evidence source 时关闭验证（提案落入 `pending_proposal` 由宿主手取）。
    pub fn set_verifier_enabled(&self, enabled: bool) {
        self.verifier_enabled.store(enabled, Ordering::Relaxed);
    }

    fn verifier_configured(&self) -> bool {
        self.verifier_enabled.load(Ordering::Relaxed)
    }

    fn session_entry(&self, session_id: &str) -> Arc<SessionEntry> {
        let mut sessions = lock_mutex(&self.sessions);
        sessions
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(SessionEntry::new()))
            .clone()
    }
}

/// 读 `id > after_message_id` 的消息（id 升序）——证据窗的候选链（D2/D5）。
fn read_messages_after(
    state: &SharedState,
    session_id: &str,
    after_message_id: i64,
) -> Result<Vec<Message>, String> {
    let mut messages = state
        .db
        .list_messages(session_id)
        .map_err(|error| format!("{error:#}"))?;
    messages.retain(|message| message.id > after_message_id);
    messages.sort_by_key(|message| message.id);
    Ok(messages)
}

/// `dispatch` 的 pause/resume/clear 用 `journal.getTranscriptCursor()` 的 coder 对应物：
/// 该会话最新一条 `goal_state` 记录的 uuid（保留证据窗锚点语义）；无记录 / 读库失败 → null。
fn current_transcript_cursor(state: &SharedState, session_id: &str) -> TranscriptCursor {
    match state.db.latest_goal_state_record(session_id) {
        Ok(Some(row)) => TranscriptCursor {
            record_id: Some(row.uuid),
        },
        Ok(None) => TranscriptCursor { record_id: None },
        Err(error) => {
            tracing::warn!(
                session_id,
                "读取 transcript cursor 失败，按 null 处理: {error:#}"
            );
            TranscriptCursor { record_id: None }
        }
    }
}

mod continuation;
mod dispatch;
mod permits;
mod turn;
mod verify;

#[cfg(test)]
mod tests;
