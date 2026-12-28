//! Goal 状态机的线协议与纯类型（逐条对应上游 `goal-protocol.ts`）。
//!
//! 这里只有常量、数据类型与纯函数：不碰 DB、事件、网络或运行时状态。
//! 所有 JSON 键名与上游 payload 逐字一致（serde `rename_all = "camelCase"`），
//! 时间统一用 `i64` 毫秒表示。
//!
//! 本单元是后续单元（runtime / tools / command / DB 接线）才引用的纯协议层，接线前暂未在
//! 运行期引用，因此整体 `allow(dead_code)`；接上线后删掉这一行。

#![allow(dead_code)]

use serde::Serialize;

pub const GOAL_STATE_VERSION: u32 = 2;
pub const GOAL_PROPOSAL_REASON_MAX_CHARACTERS: usize = 8_000;
pub const GOAL_PROPOSAL_REASON_MAX_BYTES: usize = 16_000;

/// 遗留的 evidence 限额文案：当前实现不再写入，但旧记录仍按文案识别并可从新证据窗恢复。
pub const GOAL_EVIDENCE_CATALOG_EXHAUSTED_REASON: &str =
    "The current Goal revision exceeded the bounded evidence catalog. Automatic retries cannot recover. Edit or replace the Goal before resuming it.";
pub const GOAL_CHECKPOINT_REQUEST_TOO_LARGE_REASON: &str =
    "The current Goal revision exceeded the checkpoint verifier request limit. Automatic retries cannot recover. Edit or replace the Goal before resuming it.";

/// 连续多少个自主轮次没有进展就停下：一静是思考，二静是苗头，三静就是空转。
pub const GOAL_NO_PROGRESS_TURN_LIMIT: i64 = 3;

/// 新建 Goal 时默认武装的自主 token 预算（`tokensUsed` 口径）。
pub const GOAL_DEFAULT_TOKEN_BUDGET: i64 = 30_000_000;

/// `infeasible` 阻断被接受后的下一步指引。
pub const GOAL_INFEASIBLE_NEXT_STEP: &str =
    "The objective cannot be satisfied as written; edit or replace the Goal with an objective the evidence allows before resuming it.";

pub const PAUSED_GOAL_SYSTEM_REMINDER: &str = "<system-reminder>\nThe Goal is paused. Do not continue its objective unless the user resumes it. Treat this message as ordinary conversation.\n</system-reminder>";

/// 暂停原因上限（码点）：用户在卡片里读它，过长会撑坏展示且可由网络触发。
pub const GOAL_PAUSE_REASON_MAX_CHARACTERS: usize = 500;

/// 各宿主共享的暂停原因常量：同一事件在卡片、`/goal` 与事件流里必须读起来一样。
pub const GOAL_PAUSE_REASON_USER_INTERRUPT: &str =
    "Interrupted by the user. Run /goal resume to continue.";
pub const GOAL_PAUSE_REASON_COMMAND: &str = "Paused with /goal pause.";
pub const GOAL_PAUSE_REASON_SESSION_TOKEN_LIMIT: &str =
    "The session token limit was exceeded before the model request. Start a new session or increase sessionTokenLimit in settings.json before resuming the Goal.";
pub const GOAL_PAUSE_REASON_STOP_HOOK_CAP: &str =
    "A Stop hook blocked this session too many times in a row. Run /goal resume to continue.";
pub const GOAL_PAUSE_REASON_SESSION_DISPOSED: &str =
    "The session started closing before the turn finished. Run /goal resume to continue.";
pub const GOAL_PAUSE_REASON_MANAGED_SESSION_BLOCKED: &str =
    "The session is blocked because a Runtime tool call ended without a known outcome, so no Goal turn can run in it.";
pub const GOAL_PAUSE_REASON_HEADLESS_RUN_ENDED: &str =
    "The headless run finished before the Goal did. Resume the Goal in a later run.";
pub const GOAL_PAUSE_REASON_NO_PROGRESS: &str =
    "Three Goal turns in a row recorded nothing to judge and no proposal. Resume the Goal to try again, or edit its objective into one the model can act on and then resume it.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    UsageLimited,
    Complete,
}

impl GoalStatus {
    pub fn from_wire_str(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "blocked" => Some(Self::Blocked),
            "usage_limited" => Some(Self::UsageLimited),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::UsageLimited => "usage_limited",
            Self::Complete => "complete",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalActivity {
    Idle,
    Running,
    Verifying,
}

impl GoalActivity {
    pub fn from_wire_str(value: &str) -> Option<Self> {
        match value {
            "idle" => Some(Self::Idle),
            "running" => Some(Self::Running),
            "verifying" => Some(Self::Verifying),
            _ => None,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Verifying => "verifying",
        }
    }
}

/// `usage_limited` 撞到的枚举限额。前两项是遗留值（旧记录仍要能解析、能恢复）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalLimitKind {
    EvidenceCatalog,
    CheckpointRequest,
    TokenBudget,
    TurnBudget,
    TimeBudget,
}

impl GoalLimitKind {
    pub fn from_wire_str(value: &str) -> Option<Self> {
        match value {
            "evidence_catalog" => Some(Self::EvidenceCatalog),
            "checkpoint_request" => Some(Self::CheckpointRequest),
            "token_budget" => Some(Self::TokenBudget),
            "turn_budget" => Some(Self::TurnBudget),
            "time_budget" => Some(Self::TimeBudget),
            _ => None,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::EvidenceCatalog => "evidence_catalog",
            Self::CheckpointRequest => "checkpoint_request",
            Self::TokenBudget => "token_budget",
            Self::TurnBudget => "turn_budget",
            Self::TimeBudget => "time_budget",
        }
    }

    /// 是否为「已花光的授权额度」：resume 时续额而不是重置计量。
    pub fn is_budget(self) -> bool {
        matches!(
            self,
            Self::TokenBudget | Self::TurnBudget | Self::TimeBudget
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalBlockerKind {
    Authority,
    External,
    Repeated,
    Infeasible,
}

impl GoalBlockerKind {
    pub fn from_wire_str(value: &str) -> Option<Self> {
        match value {
            "authority" => Some(Self::Authority),
            "external" => Some(Self::External),
            "repeated" => Some(Self::Repeated),
            "infeasible" => Some(Self::Infeasible),
            _ => None,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Authority => "authority",
            Self::External => "external",
            Self::Repeated => "repeated",
            Self::Infeasible => "infeasible",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalEvidenceProofKind {
    UserInput,
    DeliveredOutput,
    ExecutionOutput,
    ExternalFact,
}

impl GoalEvidenceProofKind {
    pub fn from_wire_str(value: &str) -> Option<Self> {
        match value {
            "user_input" => Some(Self::UserInput),
            "delivered_output" => Some(Self::DeliveredOutput),
            "execution_output" => Some(Self::ExecutionOutput),
            "external_fact" => Some(Self::ExternalFact),
            _ => None,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::UserInput => "user_input",
            Self::DeliveredOutput => "delivered_output",
            Self::ExecutionOutput => "execution_output",
            Self::ExternalFact => "external_fact",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStateCause {
    Create,
    Replace,
    Edit,
    Pause,
    Resume,
    TurnFinished,
    /// 遗留值：旧构建压缩证据时写；仍要能解析与回放。
    Checkpoint,
    VerifierAccept,
    VerifierReject,
    Complete,
    Blocked,
    UsageLimited,
    Clear,
    Migrated,
}

impl GoalStateCause {
    pub fn from_wire_str(value: &str) -> Option<Self> {
        match value {
            "create" => Some(Self::Create),
            "replace" => Some(Self::Replace),
            "edit" => Some(Self::Edit),
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "turn_finished" => Some(Self::TurnFinished),
            "checkpoint" => Some(Self::Checkpoint),
            "verifier_accept" => Some(Self::VerifierAccept),
            "verifier_reject" => Some(Self::VerifierReject),
            "complete" => Some(Self::Complete),
            "blocked" => Some(Self::Blocked),
            "usage_limited" => Some(Self::UsageLimited),
            "clear" => Some(Self::Clear),
            "migrated" => Some(Self::Migrated),
            _ => None,
        }
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Replace => "replace",
            Self::Edit => "edit",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::TurnFinished => "turn_finished",
            Self::Checkpoint => "checkpoint",
            Self::VerifierAccept => "verifier_accept",
            Self::VerifierReject => "verifier_reject",
            Self::Complete => "complete",
            Self::Blocked => "blocked",
            Self::UsageLimited => "usage_limited",
            Self::Clear => "clear",
            Self::Migrated => "migrated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptCursor {
    /// 上游是 `string | null`；JSON 里这个键永远存在（`recordId: null` 表示无游标）。
    pub record_id: Option<String>,
}

impl TranscriptCursor {
    pub fn new(record_id: Option<impl Into<String>>) -> Self {
        Self {
            record_id: record_id.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalExpectedVersion {
    pub goal_id: String,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalTurnPermit {
    pub goal_id: String,
    pub revision: i64,
    pub turn_id: String,
}

/// 上游 `sameGoalPermit`：两侧都在且三字段逐项相等才算同一张许可。
pub fn same_goal_permit(left: Option<&GoalTurnPermit>, right: Option<&GoalTurnPermit>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            left.goal_id == right.goal_id
                && left.revision == right.revision
                && left.turn_id == right.turn_id
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRecord {
    pub goal_id: String,
    pub revision: i64,
    pub objective: String,
    pub status: GoalStatus,
    pub evidence_cursor: TranscriptCursor,
    pub turn_count: i64,
    pub active_time_ms: i64,
    /// 记在本 Goal 账上的模型 token（Goal 轮、直接前台子代理、verifier）。
    pub tokens_used: i64,
    /// `tokensUsed` 达到它就停；`None` = 无上限（旧记录没有预算字段时也走这里）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_budget: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_time_budget_ms: Option<i64>,
    /// 本轮 spend 窗口的 wind-down 交接已交付的轮次标记；预算续额时清掉。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind_down_turn_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// 连续无进展的自主轮数；缺省（`None`）= 0，落库时 0 也写成「无字段」。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_progress_turns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    /// 只在 `status == usage_limited` 时允许存在；状态迁移只读这一半。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_kind: Option<GoalLimitKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalOrder {
    pub goal_id: String,
    pub revision: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalSnapshotV2 {
    pub v: u32,
    /// 可为 `null`（清除后/从未设置）；序列化必须保留这个键。
    pub goal: Option<GoalRecord>,
    pub activity: GoalActivity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleared_goal: Option<GoalOrder>,
}

impl GoalSnapshotV2 {
    pub fn new(goal: Option<GoalRecord>, activity: GoalActivity) -> Self {
        Self {
            v: GOAL_STATE_VERSION,
            goal,
            activity,
            cleared_goal: None,
        }
    }

    pub fn idle(goal: Option<GoalRecord>) -> Self {
        Self::new(goal, GoalActivity::Idle)
    }
}

/// 没有可达运行时时的诚实读数：一个「没有目标」的空快照。
pub fn empty_goal_snapshot() -> GoalSnapshotV2 {
    GoalSnapshotV2::idle(None)
}

/// 任何新的模型发送是否必须携带精确的 turn permit。
pub fn goal_requires_exact_permit(snapshot: &GoalSnapshotV2) -> bool {
    match &snapshot.goal {
        Some(goal) => {
            goal.status == GoalStatus::Active || snapshot.activity == GoalActivity::Running
        }
        None => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum GoalControlRequest {
    Create {
        objective: String,
    },
    Replace {
        objective: String,
        expected_goal_id: String,
        expected_revision: i64,
    },
    Edit {
        objective: String,
        expected_goal_id: String,
        expected_revision: i64,
    },
    Pause {
        expected_goal_id: String,
        expected_revision: i64,
        /// 用户的暂停理由；缺省时清掉旧 `lastReason`（不沿用上一轮 verifier 拒绝文案）。
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Resume {
        expected_goal_id: String,
        expected_revision: i64,
    },
    Clear {
        expected_goal_id: String,
        expected_revision: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalStateResponse {
    pub snapshot: GoalSnapshotV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalProposalStatus {
    Complete,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalTerminalProposal {
    pub status: GoalProposalStatus,
    pub reason: String,
    /// 已废弃：接受即忽略（旧模型仍可能带这个字段）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_refs: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker_kind: Option<GoalBlockerKind>,
}

/// `blocked` 且不是 authority/external/infeasible（即省略或 `repeated`）需要连续三轮才成立。
pub fn is_repeated_blocker_proposal(proposal: &GoalTerminalProposal) -> bool {
    proposal.status == GoalProposalStatus::Blocked
        && !matches!(
            proposal.blocker_kind,
            Some(
                GoalBlockerKind::Authority
                    | GoalBlockerKind::External
                    | GoalBlockerKind::Infeasible
            )
        )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalBlockedAudit {
    pub fingerprint: String,
    pub count: i64,
    pub turn_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalStateRecordPayloadV2 {
    pub v: u32,
    pub cause: GoalStateCause,
    pub snapshot: GoalSnapshotV2,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_audit: Option<GoalBlockedAudit>,
}

impl GoalStateRecordPayloadV2 {
    pub fn new(cause: GoalStateCause, snapshot: GoalSnapshotV2) -> Self {
        Self {
            v: GOAL_STATE_VERSION,
            cause,
            snapshot,
            blocked_audit: None,
        }
    }
}

/// 恢复广播附带的信息：`replayed` 只在「重播恢复状态」那次广播为 true。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GoalBroadcastMeta {
    pub replayed: bool,
}

/// `toLocaleString('en-US')` 的千分位分组（仅整数）。
fn format_us_grouping(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        grouped.push('-');
    }
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    grouped
}

/// JS `Math.round` 语义（正数即四舍五入；负数进位到 +∞ 方向）。
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn format_goal_active_time_budget(active_time_budget_ms: i64) -> String {
    let minutes = active_time_budget_ms as f64 / 60_000.0;
    if minutes >= 1.0 {
        let rounded = js_round(minutes) as i64;
        let unit = if rounded == 1 { "minute" } else { "minutes" };
        format!("{} {unit}", format_us_grouping(rounded))
    } else {
        let seconds = (js_round(active_time_budget_ms as f64 / 1_000.0) as i64).max(1);
        let unit = if seconds == 1 { "second" } else { "seconds" };
        format!("{} {unit}", format_us_grouping(seconds))
    }
}

pub fn goal_token_budget_reason(token_budget: i64) -> String {
    let unit = if token_budget == 1 { "token" } else { "tokens" };
    format!(
        "The Goal spent its autonomous token budget ({} {unit}). Resume the Goal to authorize another budget window, or clear it.",
        format_us_grouping(token_budget)
    )
}

pub fn is_goal_token_budget_spent(tokens_used: i64, token_budget: Option<i64>) -> bool {
    match token_budget {
        Some(token_budget) => tokens_used >= token_budget,
        None => false,
    }
}

pub fn goal_turn_budget_reason(turn_budget: i64) -> String {
    let unit = if turn_budget == 1 { "turn" } else { "turns" };
    format!(
        "The Goal ran its Goal-turn budget ({} {unit}). Resume the Goal to authorize another window of turns, or clear it.",
        format_us_grouping(turn_budget)
    )
}

pub fn is_goal_turn_budget_spent(turn_count: i64, turn_budget: Option<i64>) -> bool {
    match turn_budget {
        Some(turn_budget) => turn_count >= turn_budget,
        None => false,
    }
}

pub fn goal_active_time_budget_reason(active_time_budget_ms: i64) -> String {
    format!(
        "The Goal ran its active-time budget ({}). Resume the Goal to authorize another window of time, or clear it.",
        format_goal_active_time_budget(active_time_budget_ms)
    )
}

pub fn is_goal_active_time_budget_spent(
    active_time_budget_ms: Option<i64>,
    elapsed_active_ms: i64,
) -> bool {
    match active_time_budget_ms {
        Some(active_time_budget_ms) => elapsed_active_ms >= active_time_budget_ms,
        None => false,
    }
}

pub fn is_goal_limit_kind(value: &str) -> bool {
    GoalLimitKind::from_wire_str(value).is_some()
}

pub fn is_goal_budget_limit_kind(value: &str) -> bool {
    GoalLimitKind::from_wire_str(value)
        .map(GoalLimitKind::is_budget)
        .unwrap_or(false)
}

/// 只有两个遗留哨兵文案能映射到限额类型（旧记录没有 `limitKind` 字段）。
pub fn goal_limit_kind_for_reason(reason: &str) -> Option<GoalLimitKind> {
    if reason == GOAL_EVIDENCE_CATALOG_EXHAUSTED_REASON {
        return Some(GoalLimitKind::EvidenceCatalog);
    }
    if reason == GOAL_CHECKPOINT_REQUEST_TOO_LARGE_REASON {
        return Some(GoalLimitKind::CheckpointRequest);
    }
    None
}

/// 提案理由校验：非空、码点 ≤ 8000、UTF-8 字节 ≤ 16000。
pub fn validate_goal_proposal_reason(reason: &str) -> Result<(), String> {
    if reason.trim().is_empty() {
        return Err("Goal proposal reason must not be empty".to_string());
    }
    if reason.chars().count() > GOAL_PROPOSAL_REASON_MAX_CHARACTERS {
        return Err(format!(
            "Goal proposal reason exceeds {GOAL_PROPOSAL_REASON_MAX_CHARACTERS} characters"
        ));
    }
    if reason.len() > GOAL_PROPOSAL_REASON_MAX_BYTES {
        return Err(format!(
            "Goal proposal reason exceeds {GOAL_PROPOSAL_REASON_MAX_BYTES} UTF-8 bytes"
        ));
    }
    Ok(())
}

/// 暂停理由校验：非空、码点 ≤ 500（按码点而非 UTF-16 单元计数）。
pub fn validate_goal_pause_reason(reason: &str) -> Result<(), String> {
    if reason.trim().is_empty() {
        return Err("Goal pause reason must not be empty".to_string());
    }
    // 找到第 501 个码点即失败：工作量随上限而不是输入长度增长。
    if reason
        .chars()
        .nth(GOAL_PAUSE_REASON_MAX_CHARACTERS)
        .is_some()
    {
        return Err(format!(
            "Goal pause reason exceeds {GOAL_PAUSE_REASON_MAX_CHARACTERS} characters"
        ));
    }
    Ok(())
}

fn truncate_goal_pause_reason(reason: &str) -> String {
    if reason.chars().count() <= GOAL_PAUSE_REASON_MAX_CHARACTERS {
        return reason.to_string();
    }
    let mut truncated: String = reason
        .chars()
        .take(GOAL_PAUSE_REASON_MAX_CHARACTERS.saturating_sub(1))
        .collect();
    truncated.push('\u{2026}');
    truncated
}

pub fn goal_pause_reason_for_failure(message: &str) -> String {
    let detail = message.trim();
    let reason = if detail.is_empty() {
        "The Goal turn could not finish. Run /goal resume to continue.".to_string()
    } else {
        format!("The Goal turn could not finish: {detail}. Run /goal resume to continue.")
    };
    truncate_goal_pause_reason(&reason)
}

pub fn goal_pause_reason_for_verifier_failure(message: &str) -> String {
    let detail = message.trim();
    let reason = if detail.is_empty() {
        "The Goal verifier could not judge the proposal. Run /goal resume to continue.".to_string()
    } else {
        format!("The Goal verifier could not judge the proposal: {detail}. Run /goal resume to continue.")
    };
    truncate_goal_pause_reason(&reason)
}

pub fn goal_pause_reason_for_headless_failure(message: &str) -> String {
    let detail = message.trim();
    let reason = if detail.is_empty() {
        "The headless run stopped before the Goal turn finished. Resume the Goal in a later run."
            .to_string()
    } else {
        format!("The headless run stopped: {detail}. Resume the Goal in a later run.")
    };
    truncate_goal_pause_reason(&reason)
}

pub fn goal_pause_reason_for_run_budget(budget: &str) -> String {
    let detail = budget.trim();
    let reason = if detail.is_empty() {
        "The headless run stopped at a budget. Resume the Goal in a later run.".to_string()
    } else {
        format!("The headless run stopped at its {detail} budget. Resume the Goal in a later run.")
    };
    truncate_goal_pause_reason(&reason)
}
