//! Goal 状态机核心（protocol / reducer / persistence / card）的判据。
//!
//! 每条用例语义逐条对照上游 `goal-protocol.test.ts`、`goal-reducer.test.ts`、
//! `goal-persistence.test.ts`、`goal-card.test.ts`；注释里写明它守的失败模式与
//! 「改坏哪一处会红」的反向对照。

// 测试辅助函数沿用生产类型 `GoalControlError`（错误自带当前快照）的同一签名；显式豁免。
#![allow(clippy::result_large_err)]

use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::card::*;
use super::persistence::*;
use super::protocol::*;
use super::reducer::*;

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

fn base_goal() -> GoalRecord {
    GoalRecord {
        goal_id: "g-1".to_string(),
        revision: 1,
        objective: "ship".to_string(),
        status: GoalStatus::Active,
        evidence_cursor: TranscriptCursor {
            record_id: Some("r-100".to_string()),
        },
        turn_count: 0,
        active_time_ms: 0,
        tokens_used: 0,
        token_budget: None,
        turn_budget: None,
        active_time_budget_ms: None,
        wind_down_turn_id: None,
        created_at: 100,
        updated_at: 100,
        no_progress_turns: None,
        last_reason: None,
        limit_kind: None,
    }
}

fn snapshot(goal: Option<GoalRecord>) -> GoalSnapshotV2 {
    GoalSnapshotV2::idle(goal)
}

fn cursor_at(now: i64) -> TranscriptCursor {
    TranscriptCursor {
        record_id: Some(format!("r-{now}")),
    }
}

fn create(objective: &str) -> GoalControlRequest {
    GoalControlRequest::Create {
        objective: objective.to_string(),
    }
}

fn replace(objective: &str) -> GoalControlRequest {
    GoalControlRequest::Replace {
        objective: objective.to_string(),
        expected_goal_id: "g-1".to_string(),
        expected_revision: 1,
    }
}

fn edit(objective: &str, expected_revision: i64) -> GoalControlRequest {
    GoalControlRequest::Edit {
        objective: objective.to_string(),
        expected_goal_id: "g-1".to_string(),
        expected_revision,
    }
}

fn pause_at(
    expected_goal_id: &str,
    expected_revision: i64,
    reason: Option<&str>,
) -> GoalControlRequest {
    GoalControlRequest::Pause {
        expected_goal_id: expected_goal_id.to_string(),
        expected_revision,
        reason: reason.map(str::to_string),
    }
}

fn pause(reason: Option<&str>) -> GoalControlRequest {
    pause_at("g-1", 1, reason)
}

fn resume(expected_revision: i64) -> GoalControlRequest {
    GoalControlRequest::Resume {
        expected_goal_id: "g-1".to_string(),
        expected_revision,
    }
}

fn clear() -> GoalControlRequest {
    GoalControlRequest::Clear {
        expected_goal_id: "g-1".to_string(),
        expected_revision: 1,
    }
}

/// 默认 `now = 200`、`cursor = r-200`、`nextGoalId = g-next`；`grants` 为空 = 本次不武装。
#[derive(Default)]
struct Grants {
    token: Option<GoalBudgetGrant>,
    turn: Option<GoalBudgetGrant>,
    time: Option<GoalBudgetGrant>,
}

fn finite(value: i64) -> Option<GoalBudgetGrant> {
    Some(GoalBudgetGrant::Finite(value))
}

fn unbounded() -> Option<GoalBudgetGrant> {
    Some(GoalBudgetGrant::Unbounded)
}

fn control(
    current: Option<&GoalRecord>,
    request: GoalControlRequest,
    now: i64,
    next_goal_id: &str,
) -> Result<Option<GoalRecord>, GoalControlError> {
    reduce_goal_control(
        current,
        &GoalControlTransition::new(request, now, next_goal_id, cursor_at(now)),
    )
}

fn arm(
    current: Option<&GoalRecord>,
    request: GoalControlRequest,
    grants: Grants,
) -> Result<Option<GoalRecord>, GoalControlError> {
    let mut transition = GoalControlTransition::new(request, 200, "g-next", cursor_at(200));
    transition.token_budget_grant = grants.token;
    transition.turn_budget_grant = grants.turn;
    transition.active_time_budget_grant_ms = grants.time;
    reduce_goal_control(current, &transition)
}

fn goal_json() -> Value {
    json!({
        "goalId": "g-1",
        "revision": 1,
        "objective": "ship",
        "status": "active",
        "evidenceCursor": { "recordId": "r-100" },
        "turnCount": 0,
        "activeTimeMs": 0,
        "tokensUsed": 0,
        "createdAt": 100,
        "updatedAt": 100
    })
}

fn goal_json_with(overrides: &[(&str, Value)]) -> Value {
    let mut goal = goal_json();
    for (key, value) in overrides {
        goal.as_object_mut()
            .expect("goal 是对象")
            .insert((*key).to_string(), value.clone());
    }
    goal
}

fn snapshot_json(goal: Value) -> Value {
    json!({ "v": 2, "goal": goal, "activity": "idle" })
}

fn budget_stopped() -> GoalRecord {
    let mut goal = base_goal();
    goal.status = GoalStatus::UsageLimited;
    goal.tokens_used = 1_200;
    goal.token_budget = Some(1_000);
    goal.last_reason = Some(goal_token_budget_reason(1_000));
    goal.limit_kind = Some(GoalLimitKind::TokenBudget);
    goal
}

fn turn_stopped() -> GoalRecord {
    let mut goal = base_goal();
    goal.status = GoalStatus::UsageLimited;
    goal.turn_count = 20;
    goal.turn_budget = Some(20);
    goal.last_reason = Some(goal_turn_budget_reason(20));
    goal.limit_kind = Some(GoalLimitKind::TurnBudget);
    goal
}

fn time_stopped() -> GoalRecord {
    let mut goal = base_goal();
    goal.status = GoalStatus::UsageLimited;
    goal.active_time_ms = 1_800_000;
    goal.active_time_budget_ms = Some(1_800_000);
    goal.last_reason = Some(goal_active_time_budget_reason(1_800_000));
    goal.limit_kind = Some(GoalLimitKind::TimeBudget);
    goal
}

fn payload_for(cause: GoalStateCause, goal: Option<GoalRecord>) -> GoalStateRecordPayloadV2 {
    GoalStateRecordPayloadV2::new(cause, snapshot(goal))
}

// ---------------------------------------------------------------------------
// protocol.rs
// ---------------------------------------------------------------------------

/// 守：暂停原因校验按**码点**计 500 上限，且共享常量全部合法。
/// 反向对照：把 `validate_goal_pause_reason` 改成字节长度或把上限写错 1，emoji / 边界用例立刻红。
#[test]
fn 暂停原因_共享常量全部通过校验且按码点计量() {
    for reason in [
        GOAL_PAUSE_REASON_USER_INTERRUPT,
        GOAL_PAUSE_REASON_COMMAND,
        GOAL_PAUSE_REASON_HEADLESS_RUN_ENDED,
        GOAL_PAUSE_REASON_SESSION_TOKEN_LIMIT,
        GOAL_PAUSE_REASON_STOP_HOOK_CAP,
        GOAL_PAUSE_REASON_SESSION_DISPOSED,
        GOAL_PAUSE_REASON_MANAGED_SESSION_BLOCKED,
        GOAL_PAUSE_REASON_NO_PROGRESS,
    ] {
        assert_eq!(validate_goal_pause_reason(reason), Ok(()), "{reason}");
    }

    let exact = "x".repeat(GOAL_PAUSE_REASON_MAX_CHARACTERS);
    assert_eq!(validate_goal_pause_reason(&exact), Ok(()));
    let over = "x".repeat(GOAL_PAUSE_REASON_MAX_CHARACTERS + 1);
    assert_eq!(
        validate_goal_pause_reason(&over),
        Err(format!(
            "Goal pause reason exceeds {} characters",
            GOAL_PAUSE_REASON_MAX_CHARACTERS
        ))
    );

    // 500 个星平面码点是 1000 个 UTF-16 单元 / 2000 字节；按长度只检查字节或 UTF-16 会误拒。
    let emoji = "😀".repeat(GOAL_PAUSE_REASON_MAX_CHARACTERS);
    assert_eq!(emoji.chars().count(), GOAL_PAUSE_REASON_MAX_CHARACTERS);
    assert_eq!(validate_goal_pause_reason(&emoji), Ok(()));
    assert!(validate_goal_pause_reason(&"😀".repeat(501)).is_err());

    assert_eq!(
        validate_goal_pause_reason(""),
        Err("Goal pause reason must not be empty".to_string())
    );
    assert_eq!(
        validate_goal_pause_reason("   "),
        Err("Goal pause reason must not be empty".to_string())
    );
}

/// 守：暂停原因构建器截断到 500 码点且产物仍能通过校验；无细节时回退到固定句子。
/// 反向对照：截断改成取前 500 个再拼省略号（501 码点）或漏掉省略号分支，断言立刻红。
#[test]
fn 暂停原因_构建器产物可被校验且无细节时回退() {
    for built in [
        goal_pause_reason_for_failure(&"x".repeat(5_000)),
        goal_pause_reason_for_headless_failure(&"x".repeat(5_000)),
        goal_pause_reason_for_run_budget(&"x".repeat(5_000)),
        goal_pause_reason_for_verifier_failure(&"x".repeat(5_000)),
    ] {
        assert_eq!(built.chars().count(), GOAL_PAUSE_REASON_MAX_CHARACTERS);
        assert_eq!(validate_goal_pause_reason(&built), Ok(()));
    }

    assert_eq!(
        goal_pause_reason_for_failure("   "),
        "The Goal turn could not finish. Run /goal resume to continue."
    );
    assert_eq!(
        goal_pause_reason_for_run_budget("   "),
        "The headless run stopped at a budget. Resume the Goal in a later run."
    );
    assert_eq!(
        goal_pause_reason_for_headless_failure("   "),
        "The headless run stopped before the Goal turn finished. Resume the Goal in a later run."
    );
    assert_eq!(
        goal_pause_reason_for_verifier_failure("   "),
        "The Goal verifier could not judge the proposal. Run /goal resume to continue."
    );
}

/// 守：headless 文案不得指向斜杠命令（进程已经退出），且预算原因点出触发项。
/// 反向对照：把 headless 文案改成带 `/goal resume`，前两个断言立刻红。
#[test]
fn 暂停原因_headless文案不含斜杠命令且点出预算名() {
    let wall = goal_pause_reason_for_run_budget("wall-time");
    let headless = goal_pause_reason_for_headless_failure("the model stream broke");
    for reason in [
        GOAL_PAUSE_REASON_HEADLESS_RUN_ENDED,
        GOAL_PAUSE_REASON_NO_PROGRESS,
        wall.as_str(),
        headless.as_str(),
    ] {
        assert!(!reason.contains("/goal resume"), "{reason}");
        assert!(!reason.contains("/goal "), "{reason}");
    }
    assert!(headless.contains("the model stream broke"));
    assert!(wall.contains("wall-time"));
    assert!(goal_pause_reason_for_run_budget("tool-calls").contains("tool-calls"));
}

/// 守：遗留 evidence 限额只按哨兵文案识别；遗留限额枚举值仍可解析；预算类判定不认它们。
/// 反向对照：删掉哨兵映射或让 `is_budget` 包含 evidence，对应断言红。
#[test]
fn 遗留证据限额_按原因文本识别且类型仍合法() {
    assert_eq!(
        goal_limit_kind_for_reason(GOAL_EVIDENCE_CATALOG_EXHAUSTED_REASON),
        Some(GoalLimitKind::EvidenceCatalog)
    );
    assert_eq!(
        goal_limit_kind_for_reason(GOAL_CHECKPOINT_REQUEST_TOO_LARGE_REASON),
        Some(GoalLimitKind::CheckpointRequest)
    );
    assert_eq!(goal_limit_kind_for_reason("anything else"), None);

    assert!(is_goal_limit_kind("evidence_catalog"));
    assert!(is_goal_limit_kind("checkpoint_request"));
    assert!(is_goal_limit_kind("token_budget"));
    assert!(!is_goal_limit_kind("something_else"));
    assert!(is_goal_budget_limit_kind("token_budget"));
    assert!(is_goal_budget_limit_kind("turn_budget"));
    assert!(is_goal_budget_limit_kind("time_budget"));
    assert!(!is_goal_budget_limit_kind("evidence_catalog"));
    assert!(!is_goal_budget_limit_kind("nope"));
}

/// 守：预算原因的单复数、千分位与不足一分钟按秒的格式。
/// 反向对照：把秒分支删掉或复数固定成 "tokens"，对应断言红。
#[test]
fn 预算原因_单复数和时间单位格式() {
    assert!(goal_token_budget_reason(1).contains("(1 token)"));
    assert!(goal_token_budget_reason(2).contains("(2 tokens)"));
    assert!(goal_token_budget_reason(30_000_000).contains("(30,000,000 tokens)"));
    assert!(goal_turn_budget_reason(1).contains("(1 turn)"));
    assert!(goal_turn_budget_reason(2).contains("(2 turns)"));
    assert!(goal_active_time_budget_reason(500).contains("(1 second)"));
    assert!(goal_active_time_budget_reason(30_000).contains("(30 seconds)"));
    assert!(goal_active_time_budget_reason(60_000).contains("(1 minute)"));
    assert!(goal_active_time_budget_reason(120_000).contains("(2 minutes)"));
}

/// 守：三类预算判定都是「到达即花光」，没有预算（None）永远不花光。
/// 反向对照：把 `>=` 改成 `>`，恰好到达上限的三条断言红。
#[test]
fn 预算判定_到达上限即花光() {
    assert!(!is_goal_token_budget_spent(19, Some(20)));
    assert!(is_goal_token_budget_spent(20, Some(20)));
    assert!(!is_goal_token_budget_spent(99, None));

    assert!(!is_goal_turn_budget_spent(19, Some(20)));
    assert!(is_goal_turn_budget_spent(20, Some(20)));
    assert!(!is_goal_turn_budget_spent(99, None));

    assert!(!is_goal_active_time_budget_spent(Some(60_000), 59_999));
    assert!(is_goal_active_time_budget_spent(Some(60_000), 60_000));
    assert!(!is_goal_active_time_budget_spent(None, 1_000_000_000));
}

/// 守：提案理由同时受码点 8000 与 UTF-8 字节 16000 两条上限约束。
/// 反向对照：只留字符检查或把字节上限写成字符上限，多字节用例红。
#[test]
fn 提案原因校验_空串超字符超字节() {
    assert_eq!(
        validate_goal_proposal_reason("   "),
        Err("Goal proposal reason must not be empty".to_string())
    );
    assert_eq!(validate_goal_proposal_reason(&"x".repeat(8_000)), Ok(()));
    assert_eq!(
        validate_goal_proposal_reason(&"x".repeat(8_001)),
        Err("Goal proposal reason exceeds 8000 characters".to_string())
    );
    // 5334 个汉字：码点 5334 ≤ 8000，但 UTF-8 字节 16002 > 16000。
    assert_eq!(
        validate_goal_proposal_reason(&"界".repeat(5_334)),
        Err("Goal proposal reason exceeds 16000 UTF-8 bytes".to_string())
    );
    // 4000 个星平面 emoji：码点 4000 ≤ 8000，UTF-8 字节恰好 16000；再多一个就超字节上限。
    assert_eq!(validate_goal_proposal_reason(&"😀".repeat(4_000)), Ok(()));
    assert_eq!(
        validate_goal_proposal_reason(&"😀".repeat(4_001)),
        Err("Goal proposal reason exceeds 16000 UTF-8 bytes".to_string())
    );
}

/// 守：空快照、精确 permit 判定、许可相等判定与重复阻断提案的分类。
/// 反向对照：`goal_requires_exact_permit` 漏判 activity==running 或 `same_goal_permit`
/// 漏比 turn_id，对应用例红。
#[test]
fn 快照与许可判定_空快照_精确许可_重复阻断() {
    assert_eq!(
        empty_goal_snapshot(),
        GoalSnapshotV2 {
            v: GOAL_STATE_VERSION,
            goal: None,
            activity: GoalActivity::Idle,
            cleared_goal: None,
        }
    );

    let cases = [
        (None, GoalActivity::Idle, false),
        (Some(base_goal()), GoalActivity::Idle, true),
        (
            Some(GoalRecord {
                status: GoalStatus::Paused,
                ..base_goal()
            }),
            GoalActivity::Idle,
            false,
        ),
        (
            Some(GoalRecord {
                status: GoalStatus::Paused,
                ..base_goal()
            }),
            GoalActivity::Running,
            true,
        ),
    ];
    for (goal, activity, expected) in cases {
        assert_eq!(
            goal_requires_exact_permit(&GoalSnapshotV2::new(goal, activity)),
            expected
        );
    }

    let permit = GoalTurnPermit {
        goal_id: "g-1".to_string(),
        revision: 1,
        turn_id: "t-1".to_string(),
    };
    assert!(same_goal_permit(Some(&permit), Some(&permit.clone())));
    assert!(!same_goal_permit(None, Some(&permit)));
    assert!(!same_goal_permit(Some(&permit), None));
    let mut other_turn = permit.clone();
    other_turn.turn_id = "t-2".to_string();
    assert!(!same_goal_permit(Some(&permit), Some(&other_turn)));
    let mut other_revision = permit.clone();
    other_revision.revision = 2;
    assert!(!same_goal_permit(Some(&permit), Some(&other_revision)));

    let proposal = |status, blocker_kind| GoalTerminalProposal {
        status,
        reason: "r".to_string(),
        evidence_refs: None,
        blocker_kind,
    };
    assert!(is_repeated_blocker_proposal(&proposal(
        GoalProposalStatus::Blocked,
        None
    )));
    assert!(is_repeated_blocker_proposal(&proposal(
        GoalProposalStatus::Blocked,
        Some(GoalBlockerKind::Repeated)
    )));
    for kind in [
        GoalBlockerKind::Authority,
        GoalBlockerKind::External,
        GoalBlockerKind::Infeasible,
    ] {
        assert!(!is_repeated_blocker_proposal(&proposal(
            GoalProposalStatus::Blocked,
            Some(kind)
        )));
    }
    assert!(!is_repeated_blocker_proposal(&proposal(
        GoalProposalStatus::Complete,
        None
    )));
}

/// 守：线协议 JSON 键名与上游 payload 逐字一致（camelCase），可选字段缺省时不写键。
/// 反向对照：把某个 `rename_all` 去掉或让可选字段不 skip，键名/缺键断言红。
#[test]
fn 序列化字段名_与上游camelCase一致() {
    let mut goal = base_goal();
    goal.token_budget = Some(1_000);
    goal.turn_budget = Some(20);
    goal.active_time_budget_ms = Some(60_000);
    goal.wind_down_turn_id = Some("turn-9".to_string());
    goal.no_progress_turns = Some(2);
    goal.last_reason = Some("why".to_string());
    goal.limit_kind = Some(GoalLimitKind::TokenBudget);
    let value = serde_json::to_value(&goal).expect("goal 可序列化");
    for key in [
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
        "noProgressTurns",
        "lastReason",
        "limitKind",
    ] {
        assert!(value.get(key).is_some(), "缺键 {key}: {value}");
    }
    assert_eq!(value["goalId"], "g-1");
    assert_eq!(value["evidenceCursor"]["recordId"], "r-100");
    assert_eq!(value["limitKind"], "token_budget");

    let plain = serde_json::to_value(base_goal()).expect("goal 可序列化");
    for key in [
        "tokenBudget",
        "turnBudget",
        "activeTimeBudgetMs",
        "windDownTurnId",
        "noProgressTurns",
        "lastReason",
        "limitKind",
    ] {
        assert!(plain.get(key).is_none(), "缺省字段不该写键 {key}: {plain}");
    }

    let clear_snapshot = GoalSnapshotV2 {
        v: GOAL_STATE_VERSION,
        goal: None,
        activity: GoalActivity::Idle,
        cleared_goal: Some(GoalOrder {
            goal_id: "g-1".to_string(),
            revision: 3,
            updated_at: 42,
        }),
    };
    let value = serde_json::to_value(&clear_snapshot).expect("snapshot 可序列化");
    assert!(value["goal"].is_null());
    assert_eq!(value["clearedGoal"]["goalId"], "g-1");
    assert_eq!(value["clearedGoal"]["updatedAt"], 42);

    let payload = GoalStateRecordPayloadV2 {
        v: GOAL_STATE_VERSION,
        cause: GoalStateCause::TurnFinished,
        snapshot: snapshot(Some(base_goal())),
        blocked_audit: Some(GoalBlockedAudit {
            fingerprint: "same".to_string(),
            count: 2,
            turn_ids: vec!["turn-1".to_string(), "turn-2".to_string()],
        }),
    };
    let value = serde_json::to_value(&payload).expect("payload 可序列化");
    assert_eq!(value["cause"], "turn_finished");
    assert_eq!(value["blockedAudit"]["turnIds"][0], "turn-1");

    assert_eq!(
        serde_json::to_value(pause(Some("why"))).expect("pause 可序列化"),
        json!({
            "action": "pause",
            "expectedGoalId": "g-1",
            "expectedRevision": 1,
            "reason": "why"
        })
    );
    assert_eq!(
        serde_json::to_value(create("ship")).expect("create 可序列化"),
        json!({"action": "create", "objective": "ship"})
    );
    assert_eq!(
        serde_json::to_value(GoalTurnPermit {
            goal_id: "g-1".to_string(),
            revision: 1,
            turn_id: "t-1".to_string(),
        })
        .expect("permit 可序列化"),
        json!({"goalId": "g-1", "revision": 1, "turnId": "t-1"})
    );
}

// ---------------------------------------------------------------------------
// reducer.rs：控制迁移
// ---------------------------------------------------------------------------

/// 守：replace 是「新 Goal」——新身份、revision 归 1、计量清零、游标指向新记录。
/// 反向对照：让 replace 沿用旧 goalId 或不清 turnCount，断言红。
#[test]
fn 归约_替换同目标换新身份与新游标() {
    let previous = base_goal();
    let next = control(Some(&previous), replace("ship"), 200, "g-2")
        .expect("replace 合法")
        .expect("replace 产出新 goal");
    assert_eq!(next.goal_id, "g-2");
    assert_eq!(next.revision, 1);
    assert_eq!(next.objective, "ship");
    assert_eq!(next.status, GoalStatus::Active);
    assert_eq!(next.evidence_cursor.record_id.as_deref(), Some("r-200"));
    assert_eq!(next.turn_count, 0);
    assert_eq!(next.created_at, 200);
    assert_eq!(next.updated_at, 200);
}

/// 守：edit 原地涨 revision、重置游标、清 lastReason/limitKind、清无进展计数，且不改状态。
/// 反向对照：漏掉 `revision + 1` 或漏清 `limit_kind`，断言红。
#[test]
fn 归约_编辑原地改版并清旧理由与限制() {
    let mut previous = base_goal();
    previous.revision = 4;
    let next = control(Some(&previous), edit("new objective", 4), 300, "unused")
        .expect("edit 合法")
        .expect("goal 仍在");
    assert_eq!(next.goal_id, "g-1");
    assert_eq!(next.revision, 5);
    assert_eq!(next.objective, "new objective");
    assert_eq!(next.evidence_cursor.record_id.as_deref(), Some("r-300"));

    let mut stale = base_goal();
    stale.revision = 2;
    stale.last_reason = Some("stale verifier rejection".to_string());
    let next = control(Some(&stale), edit("updated objective", 2), 300, "unused")
        .expect("edit 合法")
        .expect("goal 仍在");
    assert_eq!(next.last_reason, None);
    assert_eq!(next.objective, "updated objective");

    for status in [
        GoalStatus::Paused,
        GoalStatus::Blocked,
        GoalStatus::UsageLimited,
    ] {
        let mut goal = base_goal();
        goal.status = status;
        goal.revision = 4;
        let next = control(Some(&goal), edit("new objective", 4), 300, "unused")
            .expect("edit 合法")
            .expect("goal 仍在");
        assert_eq!(next.status, status, "edit 不得改变状态");
        assert_eq!(next.revision, 5);
    }

    let mut limited = base_goal();
    limited.status = GoalStatus::UsageLimited;
    limited.revision = 4;
    limited.limit_kind = Some(GoalLimitKind::EvidenceCatalog);
    limited.last_reason = Some(GOAL_EVIDENCE_CATALOG_EXHAUSTED_REASON.to_string());
    let edited = control(
        Some(&limited),
        edit("ship something else", 4),
        200,
        "unused",
    )
    .expect("edit 合法")
    .expect("goal 仍在");
    assert_eq!(edited.limit_kind, None);
    assert_eq!(edited.last_reason, None);
}

/// 守：create 只在没有 Goal 时成立；目标被 trim；空白目标被拒。
/// 反向对照：去掉 trim 或允许覆盖已有 Goal，断言红。
#[test]
fn 归约_创建_裁剪目标_仅无目标时_空目标拒绝() {
    let next = control(None, create("  ship  "), 100, "g-1")
        .expect("create 合法")
        .expect("产出 goal");
    assert_eq!(next, base_goal());

    let err = control(Some(&next), create("another"), 200, "g-2").expect_err("已有 goal 冲突");
    assert!(matches!(err, GoalControlError::Conflict(_)));

    let err = control(None, create(" \n "), 100, "g-1").expect_err("空白目标非法");
    match err {
        GoalControlError::InvalidTransition(error) => {
            assert_eq!(error.message, "Goal objective must not be empty");
            assert_eq!(error.current, snapshot(None));
        }
        other => panic!("应是非法的状态迁移，实际 {other:?}"),
    }
}

/// 守：版本/身份不匹配一律返回当前快照的 conflict，而不是静默覆盖。
/// 反向对照：把 `assertExpectedVersion` 的 revision 比较删掉，两条都不再冲突。
#[test]
fn 归约_版本不匹配返回当前快照() {
    let mut previous = base_goal();
    previous.revision = 4;
    for request in [pause_at("g-other", 4, None), pause_at("g-1", 3, None)] {
        let err = control(Some(&previous), request, 200, "unused").expect_err("版本不匹配必须冲突");
        match err {
            GoalControlError::Conflict(error) => {
                assert_eq!(error.current, snapshot(Some(previous.clone())));
            }
            other => panic!("应是版本冲突，实际 {other:?}"),
        }
    }
}

/// 守：pause 记下用户理由；不传理由时清掉旧 lastReason；非 active 不能 pause。
/// 反向对照：把 `last_reason = reason.clone()` 改成「None 时保留旧值」，清旧理由用例红。
#[test]
fn 归约_暂停_记录理由_无理由清旧理由_只允许active() {
    let mut previous = base_goal();
    previous.last_reason = Some("the verifier wanted the test output pasted".to_string());
    let paused = control(
        Some(&previous),
        pause(Some(GOAL_PAUSE_REASON_USER_INTERRUPT)),
        150,
        "unused",
    )
    .expect("pause 合法")
    .expect("goal 仍在");
    assert_eq!(paused.status, GoalStatus::Paused);
    assert_eq!(
        paused.last_reason.as_deref(),
        Some(GOAL_PAUSE_REASON_USER_INTERRUPT)
    );

    let paused = control(Some(&previous), pause(None), 150, "unused")
        .expect("pause 合法")
        .expect("goal 仍在");
    assert_eq!(paused.status, GoalStatus::Paused);
    assert_eq!(paused.last_reason, None);

    let mut already_paused = base_goal();
    already_paused.status = GoalStatus::Paused;
    let err =
        control(Some(&already_paused), pause(None), 150, "unused").expect_err("暂停态不能暂停");
    match err {
        GoalControlError::InvalidTransition(error) => {
            assert_eq!(error.message, "Only an active Goal can be paused");
            assert_eq!(error.current, snapshot(Some(already_paused)));
        }
        other => panic!("应是非法迁移，实际 {other:?}"),
    }
}

/// 守：pause 请求的 reason 必须是非空且 ≤500 码点的字符串，且只允许 pause 携带。
/// 反向对照：放开 `resume` 的键白名单或跳过字符校验，对应 None 断言红。
#[test]
fn 归约_解析暂停请求_理由校验与键限制() {
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "pause",
            "expectedGoalId": "g-1",
            "expectedRevision": 1,
            "reason": GOAL_PAUSE_REASON_COMMAND
        })),
        Some(pause(Some(GOAL_PAUSE_REASON_COMMAND)))
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "pause",
            "expectedGoalId": "g-1",
            "expectedRevision": 1
        })),
        Some(pause(None))
    );

    for reason in [
        json!("   "),
        json!(""),
        json!("x".repeat(GOAL_PAUSE_REASON_MAX_CHARACTERS + 1)),
        json!(42),
        json!({ "text": "nope" }),
        Value::Null,
    ] {
        assert_eq!(
            parse_goal_control_request(&json!({
                "action": "pause",
                "expectedGoalId": "g-1",
                "expectedRevision": 1,
                "reason": reason
            })),
            None,
            "{reason}"
        );
    }

    for action in ["resume", "clear"] {
        assert_eq!(
            parse_goal_control_request(&json!({
                "action": action,
                "expectedGoalId": "g-1",
                "expectedRevision": 1,
                "reason": GOAL_PAUSE_REASON_COMMAND
            })),
            None,
            "只有 pause 携带 reason"
        );
    }
    // 缺 expectedRevision 或 revision 为 0 的 pause 请求都非法。
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "pause",
            "expectedGoalId": "g-1"
        })),
        None
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "pause",
            "expectedGoalId": "g-1",
            "expectedRevision": 0
        })),
        None
    );
}

/// 守：pause/resume 不改 revision 与证据游标；resume 清 paused 理由、保留 blocked 理由；
/// active/complete 不能 resume，complete 不能 edit。
/// 反向对照：泛化 resume 分支无条件清 lastReason，blocked 用例红。
#[test]
fn 归约_恢复_清暂停理由_保留blocked理由_拒绝active与complete() {
    let paused = control(Some(&base_goal()), pause(None), 150, "unused")
        .expect("pause 合法")
        .expect("goal 仍在");
    assert_eq!(paused.revision, 1);
    assert_eq!(paused.evidence_cursor.record_id.as_deref(), Some("r-100"));
    let resumed = control(Some(&paused), resume(1), 200, "unused")
        .expect("resume 合法")
        .expect("goal 仍在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.revision, 1);
    assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-100"));

    let paused = control(
        Some(&base_goal()),
        pause(Some(GOAL_PAUSE_REASON_USER_INTERRUPT)),
        150,
        "unused",
    )
    .expect("pause 合法")
    .expect("goal 仍在");
    assert_eq!(
        paused.last_reason.as_deref(),
        Some(GOAL_PAUSE_REASON_USER_INTERRUPT)
    );
    let resumed = control(Some(&paused), resume(1), 200, "unused")
        .expect("resume 合法")
        .expect("goal 仍在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.last_reason, None);

    let mut blocked = base_goal();
    blocked.status = GoalStatus::Blocked;
    blocked.last_reason = Some("Waiting on a credential.".to_string());
    let resumed = control(Some(&blocked), resume(1), 200, "unused")
        .expect("resume 合法")
        .expect("goal 仍在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(
        resumed.last_reason.as_deref(),
        Some("Waiting on a credential.")
    );

    let err =
        control(Some(&base_goal()), resume(1), 200, "unused").expect_err("active 不能 resume");
    match err {
        GoalControlError::InvalidTransition(error) => {
            assert_eq!(error.message, "An active Goal cannot be resumed");
        }
        other => panic!("应是非法迁移，实际 {other:?}"),
    }

    for status in [GoalStatus::Blocked, GoalStatus::UsageLimited] {
        let mut goal = base_goal();
        goal.status = status;
        goal.revision = 4;
        let resumed = control(Some(&goal), resume(4), 200, "unused")
            .expect("resume 合法")
            .expect("goal 仍在");
        assert_eq!(resumed.status, GoalStatus::Active);
        assert_eq!(resumed.revision, 4);
        assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-100"));
    }

    let mut limited = base_goal();
    limited.status = GoalStatus::UsageLimited;
    limited.revision = 4;
    limited.turn_count = 50;
    let resumed = control(Some(&limited), resume(4), 200, "unused")
        .expect("resume 合法")
        .expect("goal 仍在");
    assert_eq!(resumed.turn_count, 50);
    assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-100"));

    let complete = GoalRecord {
        status: GoalStatus::Complete,
        ..base_goal()
    };
    for (request, message) in [
        (
            edit("new objective", 1),
            "A completed Goal cannot be edited",
        ),
        (resume(1), "A completed Goal cannot be resumed"),
    ] {
        let err = control(Some(&complete), request, 200, "unused").expect_err("complete 不可迁移");
        match err {
            GoalControlError::InvalidTransition(error) => {
                assert_eq!(error.message, message);
                assert_eq!(error.current, snapshot(Some(complete.clone())));
            }
            other => panic!("应是非法迁移，实际 {other:?}"),
        }
    }
}

/// 守：遗留 evidence 限额恢复时重置证据窗并清 lastReason/limitKind；运营型 usage_limited
/// 保留原游标与理由。
/// 反向对照：把 `is_evidence_limited` 判断删掉，新游标断言红。
#[test]
fn 归约_恢复遗留证据限额_重置证据窗_运营限额保留窗口() {
    for limit_kind in [
        GoalLimitKind::EvidenceCatalog,
        GoalLimitKind::CheckpointRequest,
    ] {
        let mut goal = base_goal();
        goal.status = GoalStatus::UsageLimited;
        goal.revision = 4;
        goal.limit_kind = Some(limit_kind);
        goal.last_reason = Some("a reason the guard no longer has to recognise".to_string());
        let resumed = control(Some(&goal), resume(4), 200, "unused")
            .expect("resume 合法")
            .expect("goal 仍在");
        assert_eq!(resumed.status, GoalStatus::Active);
        assert_eq!(resumed.revision, 4);
        assert_eq!(resumed.objective, "ship");
        assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-200"));
        assert_eq!(resumed.limit_kind, None);
        assert_eq!(resumed.last_reason, None);
    }

    for last_reason in [
        GOAL_EVIDENCE_CATALOG_EXHAUSTED_REASON,
        GOAL_CHECKPOINT_REQUEST_TOO_LARGE_REASON,
    ] {
        let mut goal = base_goal();
        goal.status = GoalStatus::UsageLimited;
        goal.revision = 4;
        goal.last_reason = Some(last_reason.to_string());
        let resumed = control(Some(&goal), resume(4), 200, "unused")
            .expect("resume 合法")
            .expect("goal 仍在");
        assert_eq!(resumed.status, GoalStatus::Active);
        assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-200"));
        assert_eq!(resumed.last_reason, None);
    }

    let mut operational = base_goal();
    operational.status = GoalStatus::UsageLimited;
    operational.revision = 4;
    operational.last_reason =
        Some("Goal checkpoint recovery dependencies are unavailable".to_string());
    let resumed = control(Some(&operational), resume(4), 200, "unused")
        .expect("resume 合法")
        .expect("goal 仍在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-100"));
}

/// 守：不认识的 control action 在解析层就被拒绝，不会被当成 resume 执行。
/// 反向对照：解析层加 `_ => Some(...)` 兜底，断言红。
#[test]
fn 归约_不支持的请求动作被解析层拒绝() {
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "archive",
            "expectedGoalId": "g-1",
            "expectedRevision": 1
        })),
        None
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "create",
            "objective": "  ship  "
        })),
        Some(create("ship"))
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "create",
            "objective": "ship",
            "extra": true
        })),
        None
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "edit",
            "objective": "  x ",
            "expectedGoalId": "g-1",
            "expectedRevision": 1
        })),
        Some(edit("x", 1))
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "edit",
            "objective": "  ",
            "expectedGoalId": "g-1",
            "expectedRevision": 1
        })),
        None
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "edit",
            "objective": "x",
            "expectedGoalId": "",
            "expectedRevision": 1
        })),
        None
    );
    // JSON 的 1.0 与 1 在 JS 里同为整数；解析器按数学整数接受。
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "resume",
            "expectedGoalId": "g-1",
            "expectedRevision": 1.0
        })),
        Some(resume(1))
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "resume",
            "expectedGoalId": "g-1",
            "expectedRevision": 1.5
        })),
        None
    );
    assert_eq!(
        parse_goal_control_request(&json!({
            "action": "clear",
            "expectedGoalId": "g-1",
            "expectedRevision": 1,
            "reason": "x"
        })),
        None
    );
}

/// 守：clear 版本匹配时返回 None（快照由上层记录 clearedGoal）。
/// 反向对照：让 clear 走默认分支抛错或返回空 Goal，断言红。
#[test]
fn 归约_清除目标_版本匹配返回空() {
    let cleared = control(Some(&base_goal()), clear(), 200, "unused").expect("clear 合法");
    assert_eq!(cleared, None);
}

/// 守：每次写入迁移前把 active 态流逝的活跃时间折进 activeTimeMs，非 active 不累计。
/// 反向对照：`elapsed_active_time` 漏掉 active 判断，paused 段落断言红。
#[test]
fn 归约_流逝活跃时间_每次迁移前折算() {
    let paused = control(Some(&base_goal()), pause(None), 160, "unused")
        .expect("pause 合法")
        .expect("goal 仍在");
    let resumed = control(Some(&paused), resume(1), 250, "unused")
        .expect("resume 合法")
        .expect("goal 仍在");
    let paused_again = control(Some(&resumed), pause(None), 275, "unused")
        .expect("pause 合法")
        .expect("goal 仍在");

    assert_eq!(paused.active_time_ms, 60);
    assert_eq!(resumed.active_time_ms, 60);
    assert_eq!(paused_again.active_time_ms, 85);
    assert_eq!(elapsed_active_time(&resumed, 275), 85);
}

// ---------------------------------------------------------------------------
// reducer.rs：回合收尾与花销
// ---------------------------------------------------------------------------

/// 守：回合收尾只允许 active/paused；累计 turnCount 与 token；不按轮次/时间自行终态；
/// paused 态收尾不累计 activeTime；无/负 token 不加。
/// 反向对照：去掉状态守卫、去掉 `max(0, tokens)`，对应用例红。
#[test]
fn 归约_回合收尾_累计计量_拒绝非法状态() {
    let mut goal = base_goal();
    for turn in 1..=150 {
        let transition = GoalTurnFinishedTransition {
            now: 100 + turn,
            ..Default::default()
        };
        goal = reduce_goal_turn_finished(&goal, &transition).expect("收尾合法");
    }
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.revision, 1);
    assert_eq!(goal.turn_count, 150);
    assert_eq!(goal.active_time_ms, 150);
    assert_eq!(goal.tokens_used, 0);
    assert_eq!(goal.evidence_cursor.record_id.as_deref(), Some("r-100"));

    let mut paused = base_goal();
    paused.revision = 4;
    paused.status = GoalStatus::Paused;
    paused.turn_count = 2;
    paused.active_time_ms = 60;
    paused.updated_at = 160;
    let finished = reduce_goal_turn_finished(
        &paused,
        &GoalTurnFinishedTransition {
            now: 225,
            ..Default::default()
        },
    )
    .expect("收尾合法");
    assert_eq!(finished.status, GoalStatus::Paused);
    assert_eq!(finished.revision, 4);
    assert_eq!(finished.evidence_cursor.record_id.as_deref(), Some("r-100"));
    assert_eq!(finished.turn_count, 3);
    assert_eq!(finished.active_time_ms, 60);
    assert_eq!(finished.tokens_used, 0);
    assert_eq!(finished.updated_at, 225);

    let mut spend = base_goal();
    spend.tokens_used = 0;
    spend = reduce_goal_turn_finished(
        &spend,
        &GoalTurnFinishedTransition {
            now: 200,
            tokens_used: Some(1_200),
            ..Default::default()
        },
    )
    .expect("收尾合法");
    spend = reduce_goal_turn_finished(
        &spend,
        &GoalTurnFinishedTransition {
            now: 300,
            tokens_used: Some(800),
            ..Default::default()
        },
    )
    .expect("收尾合法");
    assert_eq!(spend.turn_count, 2);
    assert_eq!(spend.tokens_used, 2_000);

    for tokens_used in [None, Some(-50)] {
        let mut goal = base_goal();
        goal.tokens_used = 700;
        let finished = reduce_goal_turn_finished(
            &goal,
            &GoalTurnFinishedTransition {
                now: 200,
                tokens_used,
                ..Default::default()
            },
        )
        .expect("收尾合法");
        assert_eq!(finished.turn_count, 1);
        assert_eq!(finished.tokens_used, 700);
    }

    for status in [
        GoalStatus::Blocked,
        GoalStatus::UsageLimited,
        GoalStatus::Complete,
    ] {
        let goal = GoalRecord {
            status,
            ..base_goal()
        };
        let error = reduce_goal_turn_finished(
            &goal,
            &GoalTurnFinishedTransition {
                now: 200,
                ..Default::default()
            },
        )
        .expect_err("终态/阻断态不能收尾");
        assert_eq!(
            error.message,
            "Only an active or paused Goal can finish a turn"
        );
        assert_eq!(error.current, snapshot(Some(goal)));
    }
}

/// 守：wind-down 标记只由交付那一轮的收尾写入；预算续额时清掉；未续额时保留；
/// 空标记与非法类型在解析层被拒。
/// 反向对照：把 `wind_down_turn_id = None` 从续额分支删掉，续额清标记用例红。
#[test]
fn 归约_回合收尾_winddown标记与持久化() {
    let quiet = reduce_goal_turn_finished(
        &base_goal(),
        &GoalTurnFinishedTransition {
            now: 200,
            tokens_used: Some(10),
            ..Default::default()
        },
    )
    .expect("收尾合法");
    assert_eq!(quiet.wind_down_turn_id, None);

    let handed_off = reduce_goal_turn_finished(
        &base_goal(),
        &GoalTurnFinishedTransition {
            now: 200,
            tokens_used: Some(10),
            wind_down_turn_id: Some("turn-9".to_string()),
            ..Default::default()
        },
    )
    .expect("收尾合法");
    assert_eq!(handed_off.wind_down_turn_id.as_deref(), Some("turn-9"));
    assert_eq!(handed_off.turn_count, 1);

    for action in ["resume", "edit"] {
        let mut spent = base_goal();
        spent.status = GoalStatus::UsageLimited;
        spent.limit_kind = Some(GoalLimitKind::TokenBudget);
        spent.tokens_used = 1_200;
        spent.token_budget = Some(1_000);
        spent.wind_down_turn_id = Some("turn-9".to_string());
        let request = if action == "resume" {
            resume(1)
        } else {
            edit("ship the rest", 1)
        };
        let next = arm(
            Some(&spent),
            request,
            Grants {
                token: finite(1_000),
                ..Default::default()
            },
        )
        .expect("迁移合法")
        .expect("goal 仍在");
        assert_eq!(next.token_budget, Some(2_200));
        assert_eq!(next.wind_down_turn_id, None);
    }

    let mut paused = base_goal();
    paused.status = GoalStatus::Paused;
    paused.tokens_used = 300;
    paused.token_budget = Some(1_000);
    paused.wind_down_turn_id = Some("turn-9".to_string());
    let resumed = arm(
        Some(&paused),
        resume(1),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("迁移合法")
    .expect("goal 仍在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.wind_down_turn_id.as_deref(), Some("turn-9"));

    let mut stored = base_goal();
    stored.tokens_used = 1_500;
    stored.token_budget = Some(1_000);
    stored.wind_down_turn_id = Some("turn-9".to_string());
    let stored_snapshot = snapshot(Some(stored));
    assert_eq!(
        parse_goal_snapshot_v2(&serde_json::to_value(&stored_snapshot).expect("可序列化")),
        Some(stored_snapshot)
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "windDownTurnId",
            json!("")
        )]))),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "windDownTurnId",
            json!(7)
        )]))),
        None
    );
}

/// 守：无进展计数：报 2 记 2、报 0 写成无字段、没报不动；edit 与各类 resume 清空；
/// 持久化只恢复正值，0 不写字段，负数/小数拒收。
/// 反向对照：把 `noProgressTurns: 0` 写成 Some(0) 或让 resume 不清，断言红。
#[test]
fn 归约_无进展计数_记录_归零不写字段_未报告不动_编辑与恢复清空() {
    let counted = reduce_goal_turn_finished(
        &base_goal(),
        &GoalTurnFinishedTransition {
            now: 200,
            no_progress_turns: Some(2),
            ..Default::default()
        },
    )
    .expect("收尾合法");
    assert_eq!(counted.turn_count, 1);
    assert_eq!(counted.no_progress_turns, Some(2));

    let cleared = reduce_goal_turn_finished(
        &counted,
        &GoalTurnFinishedTransition {
            now: 300,
            no_progress_turns: Some(0),
            ..Default::default()
        },
    )
    .expect("收尾合法");
    assert_eq!(cleared.no_progress_turns, None);

    let mut no_report = base_goal();
    no_report.no_progress_turns = Some(2);
    let finished = reduce_goal_turn_finished(
        &no_report,
        &GoalTurnFinishedTransition {
            now: 200,
            ..Default::default()
        },
    )
    .expect("收尾合法");
    assert_eq!(finished.no_progress_turns, Some(2));

    let mut edited = base_goal();
    edited.no_progress_turns = Some(2);
    let next = arm(
        Some(&edited),
        edit("deliver the rest", 1),
        Grants::default(),
    )
    .expect("edit 合法")
    .expect("goal 仍在");
    assert_eq!(next.no_progress_turns, None);

    for (status, limit_kind) in [
        (GoalStatus::Paused, None),
        (GoalStatus::UsageLimited, Some(GoalLimitKind::TokenBudget)),
        (
            GoalStatus::UsageLimited,
            Some(GoalLimitKind::EvidenceCatalog),
        ),
    ] {
        let mut goal = base_goal();
        goal.status = status;
        goal.limit_kind = limit_kind;
        goal.no_progress_turns = Some(2);
        let resumed = arm(Some(&goal), resume(1), Grants::default())
            .expect("resume 合法")
            .expect("goal 仍在");
        assert_eq!(resumed.status, GoalStatus::Active);
        assert_eq!(resumed.no_progress_turns, None);
    }

    let mut idling = base_goal();
    idling.no_progress_turns = Some(2);
    let idling_snapshot = snapshot(Some(idling));
    assert_eq!(
        parse_goal_snapshot_v2(&serde_json::to_value(&idling_snapshot).expect("可序列化")),
        Some(idling_snapshot)
    );
    let parsed = parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
        "noProgressTurns",
        json!(0),
    )])))
    .expect("0 合法但落盘等效无字段")
    .goal
    .expect("goal 存在");
    assert_eq!(parsed.no_progress_turns, None);
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "noProgressTurns",
            json!(-1)
        )]))),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "noProgressTurns",
            json!(1.5)
        )]))),
        None
    );
    let restored = parse_goal_snapshot_v2(&snapshot_json(goal_json()))
        .expect("旧记录可恢复")
        .goal
        .expect("goal 存在");
    assert_eq!(restored.no_progress_turns, None);
}

/// 守：reduce_goal_spend 累计 token 与流逝 active 时间并刷新 updatedAt，不改原值；
/// 不可用花销（≤0）原样返回。
/// 反向对照：去掉 status 判断或漏掉 updatedAt，断言红。
#[test]
fn 花销归约_累计token与活跃时间_忽略不可用值() {
    for status in [GoalStatus::Active, GoalStatus::Paused] {
        let mut goal = base_goal();
        goal.status = status;
        goal.tokens_used = 10;
        goal.turn_count = 2;
        goal.active_time_ms = 500;
        let next = reduce_goal_spend(&goal, 30, 1_000);
        assert_eq!(next.tokens_used, 40);
        assert_eq!(
            next.active_time_ms,
            if status == GoalStatus::Active {
                1_400
            } else {
                500
            }
        );
        assert_eq!(next.updated_at, 1_000);
        assert_eq!(goal.tokens_used, 10);
        assert_eq!(goal.active_time_ms, 500);
        assert_eq!(goal.updated_at, 100);
    }

    for tokens in [0, -1] {
        let goal = base_goal();
        assert_eq!(reduce_goal_spend(&goal, tokens, 99), goal);
    }
}

// ---------------------------------------------------------------------------
// reducer.rs：预算（token / turn / active time）
// ---------------------------------------------------------------------------

/// 守：创建/替换只武装有限 grant（Unbounded 不写字段）；已花光预算 resume/edit 时按 grant
/// 前移（tokensUsed + grant），未花光不动，原无预算永不追加，退出时删除字段。
/// 反向对照：把「仅已花光才续额」判断删掉，未花光/无预算用例红。
#[test]
fn 预算_token_武装_续额边界_退出与不追加() {
    let created = arm(
        None,
        create("ship"),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("create 合法")
    .expect("goal 存在");
    assert_eq!(created.token_budget, Some(1_000));
    assert_eq!(created.tokens_used, 0);

    let replaced_goal = GoalRecord {
        tokens_used: 900,
        token_budget: Some(1_000),
        ..base_goal()
    };
    let replaced = arm(
        Some(&replaced_goal),
        replace("ship again"),
        Grants {
            token: finite(2_000),
            ..Default::default()
        },
    )
    .expect("replace 合法")
    .expect("goal 存在");
    assert_eq!(replaced.token_budget, Some(2_000));
    assert_eq!(replaced.tokens_used, 0);

    let created_unbounded = arm(None, create("ship"), Grants::default())
        .expect("create 合法")
        .expect("goal 存在");
    assert_eq!(created_unbounded.token_budget, None);

    let resumed = arm(
        Some(&budget_stopped()),
        resume(1),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.tokens_used, 1_200);
    assert_eq!(resumed.token_budget, Some(2_200));
    assert_eq!(resumed.revision, 1);
    assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-100"));
    assert_eq!(resumed.last_reason, None);
    assert_eq!(resumed.limit_kind, None);

    let mut unspent = base_goal();
    unspent.status = GoalStatus::Paused;
    unspent.tokens_used = 300;
    unspent.token_budget = Some(1_000);
    let resumed = arm(
        Some(&unspent),
        resume(1),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.token_budget, Some(1_000));

    let mut exact = budget_stopped();
    exact.tokens_used = 1_000;
    exact.token_budget = Some(1_000);
    let resumed = arm(
        Some(&exact),
        resume(1),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.tokens_used, 1_000);
    assert_eq!(resumed.token_budget, Some(2_000));

    for status in [GoalStatus::Paused, GoalStatus::Blocked] {
        let mut goal = base_goal();
        goal.status = status;
        goal.tokens_used = 1_200;
        goal.token_budget = Some(1_000);
        let resumed = arm(
            Some(&goal),
            resume(1),
            Grants {
                token: finite(1_000),
                ..Default::default()
            },
        )
        .expect("resume 合法")
        .expect("goal 存在");
        assert_eq!(resumed.status, GoalStatus::Active);
        assert_eq!(resumed.tokens_used, 1_200);
        assert_eq!(resumed.token_budget, Some(2_200));
    }

    let resumed = arm(
        Some(&budget_stopped()),
        resume(1),
        Grants {
            token: unbounded(),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.tokens_used, 1_200);
    assert_eq!(resumed.token_budget, None);

    let edited = arm(
        Some(&budget_stopped()),
        edit("ship without a budget", 1),
        Grants {
            token: unbounded(),
            ..Default::default()
        },
    )
    .expect("edit 合法")
    .expect("goal 存在");
    assert_eq!(edited.status, GoalStatus::UsageLimited);
    assert_eq!(edited.objective, "ship without a budget");
    assert_eq!(edited.tokens_used, 1_200);
    assert_eq!(edited.token_budget, None);

    let edited = arm(
        Some(&budget_stopped()),
        edit("ship the rest", 1),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("edit 合法")
    .expect("goal 存在");
    assert_eq!(edited.status, GoalStatus::UsageLimited);
    assert_eq!(edited.revision, 2);
    assert_eq!(edited.tokens_used, 1_200);
    assert_eq!(edited.token_budget, Some(2_200));

    let unbounded_goal = GoalRecord {
        tokens_used: 5_000_000,
        ..base_goal()
    };
    let edited = arm(
        Some(&unbounded_goal),
        edit("keep going", 1),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("edit 合法")
    .expect("goal 存在");
    assert_eq!(edited.token_budget, None);

    let mut evidence_limited = budget_stopped();
    evidence_limited.last_reason = Some(GOAL_EVIDENCE_CATALOG_EXHAUSTED_REASON.to_string());
    evidence_limited.limit_kind = Some(GoalLimitKind::EvidenceCatalog);
    let resumed = arm(
        Some(&evidence_limited),
        resume(1),
        Grants {
            token: finite(1_000),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.tokens_used, 1_200);
    assert_eq!(resumed.token_budget, Some(2_200));
    assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-200"));
    assert_eq!(resumed.last_reason, None);
    assert_eq!(resumed.limit_kind, None);
}

/// 守：回合/时间预算的阈值判定、create/replace 武装、resume/edit 只对已花光的那项续额、
/// 退出成无上限、不向无预算 Goal 追加、从 elapsed 折算时间上限。
/// 反向对照：把三项续额任一写成无条件续额，未花光保留断言红。
#[test]
fn 预算_回合与时间上限_武装_续额_退出与不追加() {
    assert!(!is_goal_turn_budget_spent(19, Some(20)));
    assert!(is_goal_turn_budget_spent(20, Some(20)));
    assert!(!is_goal_turn_budget_spent(99, None));
    assert!(!is_goal_active_time_budget_spent(Some(60_000), 59_999));
    assert!(is_goal_active_time_budget_spent(Some(60_000), 60_000));
    assert!(!is_goal_active_time_budget_spent(None, 1_000_000_000));

    let created = arm(
        None,
        create("ship"),
        Grants {
            turn: finite(20),
            time: finite(1_800_000),
            ..Default::default()
        },
    )
    .expect("create 合法")
    .expect("goal 存在");
    assert_eq!(created.turn_budget, Some(20));
    assert_eq!(created.active_time_budget_ms, Some(1_800_000));
    assert_eq!(created.turn_count, 0);
    assert_eq!(created.active_time_ms, 0);

    let mut turn_stopped_active = turn_stopped();
    turn_stopped_active.status = GoalStatus::Active;
    turn_stopped_active.last_reason = None;
    turn_stopped_active.limit_kind = None;
    let replaced = arm(
        Some(&turn_stopped_active),
        replace("ship again"),
        Grants {
            turn: finite(5),
            ..Default::default()
        },
    )
    .expect("replace 合法")
    .expect("goal 存在");
    assert_eq!(replaced.turn_budget, Some(5));
    assert_eq!(replaced.turn_count, 0);

    let created = arm(None, create("ship"), Grants::default())
        .expect("create 合法")
        .expect("goal 存在");
    assert_eq!(created.turn_budget, None);
    assert_eq!(created.active_time_budget_ms, None);

    let created = arm(
        None,
        create("ship"),
        Grants {
            turn: unbounded(),
            time: unbounded(),
            ..Default::default()
        },
    )
    .expect("create 合法")
    .expect("goal 存在");
    assert_eq!(created.turn_budget, None);
    assert_eq!(created.active_time_budget_ms, None);

    let resumed = arm(
        Some(&turn_stopped()),
        resume(1),
        Grants {
            turn: finite(20),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.turn_count, 20);
    assert_eq!(resumed.turn_budget, Some(40));
    assert_eq!(resumed.last_reason, None);
    assert_eq!(resumed.limit_kind, None);

    let resumed = arm(
        Some(&time_stopped()),
        resume(1),
        Grants {
            time: finite(600_000),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.active_time_ms, 1_800_000);
    assert_eq!(resumed.active_time_budget_ms, Some(2_400_000));
    assert_eq!(resumed.last_reason, None);
    assert_eq!(resumed.limit_kind, None);

    for stopped in [turn_stopped(), time_stopped()] {
        let resumed = arm(Some(&stopped), resume(1), Grants::default())
            .expect("resume 合法")
            .expect("goal 存在");
        assert_eq!(resumed.status, GoalStatus::Active);
        assert_eq!(resumed.last_reason, None);
        assert_eq!(resumed.limit_kind, None);
    }

    let edited = arm(
        Some(&turn_stopped()),
        edit("deliver the rest", 1),
        Grants {
            turn: finite(3),
            ..Default::default()
        },
    )
    .expect("edit 合法")
    .expect("goal 存在");
    assert_eq!(edited.status, GoalStatus::UsageLimited);
    assert_eq!(edited.turn_budget, Some(23));

    let mut unspent = base_goal();
    unspent.status = GoalStatus::Paused;
    unspent.turn_count = 4;
    unspent.turn_budget = Some(20);
    unspent.active_time_ms = 60_000;
    unspent.active_time_budget_ms = Some(1_800_000);
    let resumed = arm(
        Some(&unspent),
        resume(1),
        Grants {
            turn: finite(20),
            time: finite(600_000),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.turn_budget, Some(20));
    assert_eq!(resumed.active_time_budget_ms, Some(1_800_000));

    let mut no_budget = base_goal();
    no_budget.status = GoalStatus::Paused;
    no_budget.turn_count = 40;
    no_budget.active_time_ms = 10_000_000;
    let resumed = arm(
        Some(&no_budget),
        resume(1),
        Grants {
            turn: finite(5),
            time: finite(1_000),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.turn_budget, None);
    assert_eq!(resumed.active_time_budget_ms, None);

    let mut turn_stopped_with_token = turn_stopped();
    turn_stopped_with_token.tokens_used = 10;
    turn_stopped_with_token.token_budget = Some(1_000);
    let resumed = arm(
        Some(&turn_stopped_with_token),
        resume(1),
        Grants {
            token: finite(5_000),
            turn: finite(20),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.token_budget, Some(1_000));
    assert_eq!(resumed.turn_budget, Some(40));

    let mut turn_with_wind_down = turn_stopped();
    turn_with_wind_down.wind_down_turn_id = Some("turn-handoff".to_string());
    let resumed = arm(
        Some(&turn_with_wind_down),
        resume(1),
        Grants {
            turn: finite(20),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.wind_down_turn_id, None);

    let turn_resumed = arm(
        Some(&turn_stopped()),
        resume(1),
        Grants {
            turn: unbounded(),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(turn_resumed.status, GoalStatus::Active);
    assert_eq!(turn_resumed.turn_budget, None);
    let value = serde_json::to_value(&turn_resumed).expect("可序列化");
    assert!(value.as_object().expect("对象").get("turnBudget").is_none());

    let time_resumed = arm(
        Some(&time_stopped()),
        resume(1),
        Grants {
            time: unbounded(),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(time_resumed.status, GoalStatus::Active);
    assert_eq!(time_resumed.active_time_budget_ms, None);
    let value = serde_json::to_value(&time_resumed).expect("可序列化");
    assert!(value
        .as_object()
        .expect("对象")
        .get("activeTimeBudgetMs")
        .is_none());

    let mut turn_evidence = turn_stopped();
    turn_evidence.last_reason = Some(GOAL_EVIDENCE_CATALOG_EXHAUSTED_REASON.to_string());
    turn_evidence.limit_kind = Some(GoalLimitKind::EvidenceCatalog);
    let resumed = arm(
        Some(&turn_evidence),
        resume(1),
        Grants {
            turn: finite(20),
            ..Default::default()
        },
    )
    .expect("resume 合法")
    .expect("goal 存在");
    assert_eq!(resumed.status, GoalStatus::Active);
    assert_eq!(resumed.evidence_cursor.record_id.as_deref(), Some("r-200"));
    assert_eq!(resumed.turn_budget, Some(40));

    let mut turn_round_trip = turn_stopped();
    turn_round_trip.active_time_budget_ms = Some(1_800_000);
    for stopped in [turn_round_trip, time_stopped()] {
        let stored = snapshot(Some(stopped));
        assert_eq!(
            parse_goal_snapshot_v2(&serde_json::to_value(&stored).expect("可序列化")),
            Some(stored)
        );
    }

    for (key, value) in [
        ("turnBudget", json!(-1)),
        ("turnBudget", json!(1.5)),
        ("activeTimeBudgetMs", json!(-1)),
    ] {
        assert_eq!(
            parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(key, value)]))),
            None,
            "{key}"
        );
    }

    let restored = parse_goal_snapshot_v2(&snapshot_json(goal_json()))
        .expect("旧记录可恢复")
        .goal
        .expect("goal 存在");
    assert_eq!(restored.turn_budget, None);
    assert_eq!(restored.active_time_budget_ms, None);

    assert_eq!(
        elapsed_active_time(&time_stopped(), 1_000_000_000),
        1_800_000
    );

    let mut editing = base_goal();
    editing.active_time_ms = 1_799_900;
    editing.active_time_budget_ms = Some(1_800_000);
    editing.updated_at = 0;
    let edited = arm(
        Some(&editing),
        edit("deliver the rest", 1),
        Grants {
            time: finite(600_000),
            ..Default::default()
        },
    )
    .expect("edit 合法")
    .expect("goal 存在");
    assert_eq!(edited.status, GoalStatus::Active);
    assert_eq!(edited.active_time_ms, 1_800_100);
    assert_eq!(edited.active_time_budget_ms, Some(2_400_100));
}

/// 守：持久化预算恢复：旧记录（无 tokensUsed / 无预算）按 0 与无上限恢复；非法预算拒收。
/// 反向对照：给缺省 tokensUsed 填非 0 或默认武装预算，断言红。
#[test]
fn 解析_持久化预算_旧记录按无上限与零花销恢复() {
    let mut old = goal_json();
    old.as_object_mut().expect("对象").remove("tokensUsed");
    let restored = parse_goal_snapshot_v2(&snapshot_json(old))
        .expect("旧记录可恢复")
        .goal
        .expect("goal 存在");
    assert_eq!(restored.tokens_used, 0);
    assert_eq!(restored.token_budget, None);

    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[("tokensUsed", json!(-1))]))),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "tokenBudget",
            json!(-1)
        )]))),
        None
    );

    let stored = snapshot(Some(budget_stopped()));
    assert_eq!(
        parse_goal_snapshot_v2(&serde_json::to_value(&stored).expect("可序列化")),
        Some(stored)
    );
    let plain = snapshot(Some(base_goal()));
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json())),
        Some(plain)
    );
}

// ---------------------------------------------------------------------------
// reducer.rs：严格解析
// ---------------------------------------------------------------------------

/// 守：`parse_goal_snapshot_v2` 接受三种 activity、闭键白名单、清除快照、limitKind 约束、
/// 证据游标 recordId 可空、objective 原样保留（只校验非空白）。
/// 反向对照：去掉 hasOnlyKeys 或去掉 limitKind/状态联动校验，对应 None 断言红。
#[test]
fn 解析_快照_活动值_清除订单_字段边界与闭键() {
    for activity in ["idle", "running", "verifying"] {
        let value = json!({
            "v": 2,
            "goal": goal_json(),
            "activity": activity
        });
        let parsed = parse_goal_snapshot_v2(&value).expect("合法 activity");
        assert_eq!(
            parsed.activity,
            GoalActivity::from_wire_str(activity).expect("合法 activity")
        );
        assert_eq!(serde_json::to_value(&parsed).expect("可序列化"), value);
    }

    let clear_snapshot = json!({
        "v": 2,
        "goal": null,
        "activity": "idle",
        "clearedGoal": { "goalId": "g-1", "revision": 3, "updatedAt": 42 }
    });
    let parsed = parse_goal_snapshot_v2(&clear_snapshot).expect("清除快照合法");
    assert_eq!(parsed.goal, None);
    assert_eq!(
        parsed.cleared_goal,
        Some(GoalOrder {
            goal_id: "g-1".to_string(),
            revision: 3,
            updated_at: 42,
        })
    );
    assert_eq!(
        serde_json::to_value(&parsed).expect("可序列化"),
        clear_snapshot
    );
    let invalid_clear = json!({
        "v": 2,
        "goal": null,
        "activity": "idle",
        "clearedGoal": { "goalId": "g-1", "revision": 0, "updatedAt": 42 }
    });
    assert_eq!(parse_goal_snapshot_v2(&invalid_clear), None);

    for limit_kind in ["evidence_catalog", "checkpoint_request"] {
        let mut goal = goal_json();
        goal["status"] = json!("usage_limited");
        goal["limitKind"] = json!(limit_kind);
        let value = snapshot_json(goal);
        let parsed = parse_goal_snapshot_v2(&value).expect("已知 limitKind 可往返");
        assert_eq!(
            parsed.goal.as_ref().and_then(|g| g.limit_kind),
            GoalLimitKind::from_wire_str(limit_kind)
        );
    }

    let mut unknown_limit = goal_json();
    unknown_limit["status"] = json!("usage_limited");
    unknown_limit["limitKind"] = json!("something_else");
    assert_eq!(parse_goal_snapshot_v2(&snapshot_json(unknown_limit)), None);

    for status in ["active", "paused", "blocked", "complete"] {
        let mut goal = goal_json();
        goal["status"] = json!(status);
        goal["limitKind"] = json!("evidence_catalog");
        assert_eq!(
            parse_goal_snapshot_v2(&snapshot_json(goal)),
            None,
            "{status} 不允许携带 limitKind"
        );
    }

    let mut with_extra = snapshot_json(goal_json());
    with_extra
        .as_object_mut()
        .expect("对象")
        .insert("extra".to_string(), json!(true));
    assert_eq!(parse_goal_snapshot_v2(&with_extra), None);
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[("extra", json!(true))]))),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "objective",
            json!("  ship  ")
        )])))
        .expect("合法")
        .goal
        .expect("goal 存在")
        .objective,
        "  ship  "
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "evidenceCursor",
            json!({"recordId": null})
        )])))
        .expect("recordId 可为 null")
        .goal
        .expect("goal 存在")
        .evidence_cursor
        .record_id,
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "evidenceCursor",
            json!({})
        )]))),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[(
            "evidenceCursor",
            json!({"recordId": "r-1", "extra": true})
        )]))),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[("goalId", json!(""))]))),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&snapshot_json(goal_json_with(&[("revision", json!(0))]))),
        None
    );

    // 缺 goal 键、goal 非 null 却带 clearedGoal、clearedGoal 为 null 都拒收。
    assert_eq!(
        parse_goal_snapshot_v2(&json!({"v": 2, "activity": "idle"})),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&json!({
            "v": 2,
            "goal": goal_json(),
            "activity": "idle",
            "clearedGoal": { "goalId": "g-1", "revision": 1, "updatedAt": 1 }
        })),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&json!({
            "v": 2,
            "goal": null,
            "activity": "idle",
            "clearedGoal": null
        })),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&json!({"v": 3, "goal": null, "activity": "idle"})),
        None
    );
    assert_eq!(
        parse_goal_snapshot_v2(&json!({"v": 2, "goal": null, "activity": "paused"})),
        None
    );
    let null_goal = parse_goal_snapshot_v2(&json!({"v": 2, "goal": null, "activity": "idle"}))
        .expect("goal=null 合法");
    assert_eq!(null_goal.goal, None);
}

/// 守：状态记录载荷必须 activity=idle、闭键白名单；遗留 checkpoint 键接受后丢弃；
/// 遗留 cause/limitKind 仍可解析；未知键仍拒收；blockedAudit 校验边界。
/// 反向对照：从白名单删掉 checkpointPending，遗留记录解析立刻失败。
#[test]
fn 解析_状态记录载荷_活动必须idle_遗留键丢弃_阻断审计() {
    let plain = payload_for(GoalStateCause::Create, Some(base_goal()));
    assert_eq!(
        parse_goal_state_record_payload_v2(&serde_json::to_value(&plain).expect("可序列化")),
        Some(plain)
    );

    let mut running = serde_json::to_value(payload_for(GoalStateCause::Create, Some(base_goal())))
        .expect("可序列化");
    running["snapshot"]["activity"] = json!("running");
    assert_eq!(parse_goal_state_record_payload_v2(&running), None);

    let legacy = legacy_checkpoint_payload(json!("turn_finished"));
    let parsed = parse_goal_state_record_payload_v2(&legacy).expect("遗留记录可解析");
    assert_eq!(parsed.v, GOAL_STATE_VERSION);
    assert_eq!(parsed.cause, GoalStateCause::TurnFinished);
    let goal = parsed.snapshot.goal.as_ref().expect("goal 在");
    assert_eq!(goal.goal_id, "g-1");
    assert_eq!(
        goal.evidence_cursor.record_id.as_deref(),
        Some("checkpoint-1")
    );
    let re_serialized = serde_json::to_value(&parsed).expect("可序列化");
    assert!(re_serialized
        .as_object()
        .expect("对象")
        .get("checkpointPending")
        .is_none());
    let goal_value = &re_serialized["snapshot"]["goal"];
    for legacy_key in [
        "evidenceCheckpoint",
        "checkpointStalls",
        "lastCheckpointFailure",
    ] {
        assert!(
            goal_value
                .as_object()
                .expect("对象")
                .get(legacy_key)
                .is_none(),
            "遗留键 {legacy_key} 必须被丢弃"
        );
    }
    assert!(!parse_goal_state_record_payload_v2(&legacy)
        .expect("可解析")
        .snapshot
        .goal
        .as_ref()
        .expect("goal 在")
        .objective
        .is_empty());

    let legacy_checkpoint = legacy_checkpoint_payload(json!("checkpoint"));
    assert_eq!(
        parse_goal_state_record_payload_v2(&legacy_checkpoint)
            .expect("可解析")
            .cause,
        GoalStateCause::Checkpoint
    );
    for limit_kind in ["evidence_catalog", "checkpoint_request"] {
        let payload = legacy_checkpoint_payload(json!("usage_limited"));
        let mut payload = payload;
        {
            let goal = &mut payload["snapshot"]["goal"];
            goal["status"] = json!("usage_limited");
            goal["limitKind"] = json!(limit_kind);
        }
        let parsed = parse_goal_state_record_payload_v2(&payload).expect("可解析");
        assert_eq!(
            parsed
                .snapshot
                .goal
                .as_ref()
                .and_then(|g| g.limit_kind)
                .map(GoalLimitKind::as_wire_str),
            Some(limit_kind)
        );
    }

    let unknown_payload = legacy_checkpoint_payload(json!("turn_finished"));
    let mut unknown_payload = unknown_payload;
    unknown_payload["extra"] = json!(true);
    assert_eq!(parse_goal_state_record_payload_v2(&unknown_payload), None);
    let mut unknown_goal = legacy_checkpoint_payload(json!("checkpoint"));
    unknown_goal["snapshot"]["goal"]["extra"] = json!(true);
    assert_eq!(parse_goal_state_record_payload_v2(&unknown_goal), None);

    let audit_payload_json = |blocked_audit: Value| {
        let mut payload =
            serde_json::to_value(payload_for(GoalStateCause::TurnFinished, Some(base_goal())))
                .expect("可序列化");
        payload
            .as_object_mut()
            .expect("对象")
            .insert("blockedAudit".to_string(), blocked_audit);
        payload
    };
    for blocked_audit in [
        json!({"fingerprint": "same", "count": 0, "turnIds": []}),
        json!({"fingerprint": "same", "count": 4, "turnIds": ["turn-1", "turn-2", "turn-3", "turn-4"]}),
        json!({"fingerprint": "same", "count": 2, "turnIds": ["turn-1"]}),
        json!({"fingerprint": "", "count": 1, "turnIds": ["turn-1"]}),
        json!({"fingerprint": "same", "count": 1, "turnIds": [""]}),
        json!({"fingerprint": "same", "count": 1, "turnIds": ["turn-1"], "unexpected": true}),
        Value::Null,
    ] {
        assert_eq!(
            parse_goal_state_record_payload_v2(&audit_payload_json(blocked_audit.clone())),
            None,
            "{blocked_audit}"
        );
    }
    let valid_audit = json!({"fingerprint": "same", "count": 2, "turnIds": ["turn-1", "turn-2"]});
    let parsed = parse_goal_state_record_payload_v2(&audit_payload_json(valid_audit))
        .expect("合法审计可解析");
    assert_eq!(
        parsed.blocked_audit,
        Some(GoalBlockedAudit {
            fingerprint: "same".to_string(),
            count: 2,
            turn_ids: vec!["turn-1".to_string(), "turn-2".to_string()],
        })
    );

    for cause in [
        "create",
        "replace",
        "edit",
        "pause",
        "resume",
        "turn_finished",
        "checkpoint",
        "verifier_accept",
        "verifier_reject",
        "complete",
        "blocked",
        "usage_limited",
        "clear",
        "migrated",
    ] {
        assert_eq!(
            parse_goal_state_cause(&json!(cause)),
            GoalStateCause::from_wire_str(cause)
        );
    }
    assert_eq!(parse_goal_state_cause(&json!("nope")), None);
    assert_eq!(parse_goal_state_cause(&json!(2)), None);
    assert_eq!(parse_goal_state_cause(&Value::Null), None);
}

fn legacy_checkpoint_payload(cause: Value) -> Value {
    let mut goal = goal_json();
    goal["evidenceCursor"] = json!({"recordId": "checkpoint-1"});
    goal["evidenceCheckpoint"] = json!({
        "checkpointId": "checkpoint-1",
        "createdAt": 42,
        "claims": [{
            "id": "checkpoint-1:1",
            "proofKind": "external_fact",
            "claim": "The focused suite passed ✓ 18 tests",
            "sourceRefs": ["tool-1"]
        }]
    });
    goal["checkpointStalls"] = json!(2);
    goal["lastCheckpointFailure"] = json!("InvalidGoalCheckpointError: not JSON");
    json!({
        "v": 2,
        "cause": cause,
        "snapshot": { "v": 2, "activity": "idle", "goal": goal },
        "checkpointPending": {
            "permit": { "goalId": "g-1", "revision": 1, "turnId": "turn-7" },
            "recordUuid": "pending-1"
        }
    })
}

// ---------------------------------------------------------------------------
// persistence.rs
// ---------------------------------------------------------------------------

fn active_payload() -> GoalStateRecordPayloadV2 {
    let mut goal = base_goal();
    goal.goal_id = "goal-1".to_string();
    goal.objective = "ship it".to_string();
    goal.evidence_cursor = TranscriptCursor {
        record_id: Some("state-1".to_string()),
    };
    goal.turn_count = 3;
    goal.active_time_ms = 1_500;
    goal.updated_at = 200;
    payload_for(GoalStateCause::Create, Some(goal))
}

fn recovery_record(
    uuid: &str,
    record_type: &str,
    subtype: Option<&str>,
    payload: Value,
) -> GoalRecoveryRecord {
    GoalRecoveryRecord::new(uuid, record_type, subtype, payload)
}

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("锁未中毒").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 在独立的线程级订阅器下跑闭包并收回 WARN 文本（不装全局订阅器，避免测试相互干扰）。
fn capture_warnings<T>(run: impl FnOnce() -> T) -> (T, String) {
    let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let writer_buffer = Arc::clone(&buffer);
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || CaptureWriter(Arc::clone(&writer_buffer)))
        .finish();
    let output = tracing::subscriber::with_default(subscriber, run);
    let text = String::from_utf8_lossy(&buffer.lock().expect("锁未中毒")).into_owned();
    (output, text)
}

/// 守：恢复取最新可解析的 v2 记录；更新的坏记录（畸形版本或非 system）被跳过并告警；
/// 最新可解析时保持安静。
/// 反向对照：把反向遍历改成正向（取最旧）或删掉跳过告警，对应断言红。
#[test]
fn 恢复_最新有效记录与跳过告警() {
    let active = active_payload();
    let active_value = serde_json::to_value(&active).expect("可序列化");

    let mut paused_goal = active.snapshot.goal.clone().expect("goal 在");
    paused_goal.status = GoalStatus::Paused;
    let newer = payload_for(GoalStateCause::Pause, Some(paused_goal));
    let newer_value = serde_json::to_value(&newer).expect("可序列化");

    let recovery = recover_goal_from_records(&[
        recovery_record(
            "state-1",
            "system",
            Some("goal_state"),
            active_value.clone(),
        ),
        recovery_record("state-2", "system", Some("goal_state"), newer_value),
    ]);
    assert_eq!(recovery, GoalRecovery::V2 { payload: newer });

    let malformed = json!({"v": 3, "snapshot": active_value["snapshot"]});
    for (label, record_type, payload) in [
        ("malformed", "system", malformed.clone()),
        ("non-system", "user", active_value.clone()),
    ] {
        let recovery = recover_goal_from_records(&[
            recovery_record(
                "state-1",
                "system",
                Some("goal_state"),
                active_value.clone(),
            ),
            recovery_record("state-2", record_type, Some("goal_state"), payload),
        ]);
        assert_eq!(
            recovery,
            GoalRecovery::V2 {
                payload: active.clone()
            },
            "{label}"
        );
    }

    let selection = select_goal_recovery_from_records(&[
        recovery_record(
            "state-1",
            "system",
            Some("goal_state"),
            active_value.clone(),
        ),
        recovery_record("state-2", "system", Some("goal_state"), malformed.clone()),
        recovery_record("state-3", "system", Some("goal_state"), malformed.clone()),
    ]);
    assert_eq!(
        selection.recovery,
        GoalRecovery::V2 {
            payload: active.clone()
        }
    );
    assert_eq!(selection.source_uuid.as_deref(), Some("state-1"));

    let (selection, warnings) = capture_warnings(|| {
        select_goal_recovery_from_records(&[
            recovery_record(
                "state-1",
                "system",
                Some("goal_state"),
                active_value.clone(),
            ),
            recovery_record("state-2", "system", Some("goal_state"), malformed.clone()),
            recovery_record("state-3", "system", Some("goal_state"), malformed.clone()),
        ])
    });
    assert_eq!(selection.source_uuid.as_deref(), Some("state-1"));
    assert!(
        warnings.contains(
            "skipped 2 newer goal_state record(s) that did not parse (state-3, state-2) and restored from state-1"
        ),
        "告警文本不符: {warnings}"
    );

    let (_, quiet_warnings) = capture_warnings(|| {
        select_goal_recovery_from_records(&[recovery_record(
            "state-1",
            "system",
            Some("goal_state"),
            active_value.clone(),
        )])
    });
    assert!(
        quiet_warnings.trim().is_empty(),
        "最新记录可解析时保持安静: {quiet_warnings}"
    );
}

/// 守：全不可解析 → unsupported（source 指向最新那条，且不告警跳过）；仅旧 goal_status 卡片
/// → none；候选只认 goal_state；归一化切片保留可解析 payload、丢弃其它。
/// 反向对照：把 unsupportedSourceUuid 记成最旧那条或让 legacy 卡片成为候选，断言红。
#[test]
fn 恢复_不可解析与旧卡片_候选与归一化() {
    let active = active_payload();
    let active_value = serde_json::to_value(&active).expect("可序列化");
    let malformed = json!({"v": 3, "snapshot": active_value["snapshot"]});

    let (selection, warnings) = capture_warnings(|| {
        select_goal_recovery_from_records(&[
            recovery_record("state-1", "system", Some("goal_state"), malformed.clone()),
            recovery_record("state-2", "system", Some("goal_state"), malformed.clone()),
        ])
    });
    assert_eq!(selection.recovery.kind(), "unsupported");
    assert_eq!(selection.source_uuid.as_deref(), Some("state-2"));
    assert!(
        warnings.trim().is_empty(),
        "无可用记录时不告警跳过: {warnings}"
    );

    let recovery = recover_goal_from_records(&[recovery_record(
        "state-1",
        "user",
        Some("goal_state"),
        active_value.clone(),
    )]);
    match recovery {
        GoalRecovery::Unsupported { reason } => assert!(reason.contains("state-1"), "{reason}"),
        other => panic!("非 system 记录应 unsupported，实际 {other:?}"),
    }

    for kind in ["set", "checking", "achieved", "cleared", "paused"] {
        let legacy_card = recovery_record(
            "legacy",
            "system",
            Some("slash_command"),
            json!({
                "phase": "result",
                "rawCommand": "/goal ship it",
                "outputHistoryItems": [{
                    "type": "goal_status",
                    "kind": kind,
                    "condition": "ship it",
                    "iterations": 19,
                    "setAt": 42
                }]
            }),
        );
        assert_eq!(
            recover_goal_from_records(std::slice::from_ref(&legacy_card)),
            GoalRecovery::None
        );
        assert!(!is_goal_recovery_candidate(&legacy_card));
        assert_eq!(normalize_goal_recovery_record(&legacy_card), None);
    }

    let state_record = recovery_record("state", "system", Some("goal_state"), active_value.clone());
    assert!(is_goal_recovery_candidate(&state_record));
    assert_eq!(
        normalize_goal_recovery_record(&state_record),
        Some(state_record.clone())
    );
    let malformed_candidate = recovery_record("bad", "system", Some("goal_state"), malformed);
    assert_eq!(
        normalize_goal_recovery_record(&malformed_candidate),
        Some(recovery_record(
            "bad",
            "system",
            Some("goal_state"),
            Value::Null
        ))
    );
    let non_system_candidate = recovery_record(
        "state-user",
        "user",
        Some("goal_state"),
        active_value.clone(),
    );
    assert_eq!(
        normalize_goal_recovery_record(&non_system_candidate),
        Some(recovery_record(
            "state-user",
            "user",
            Some("goal_state"),
            Value::Null
        ))
    );
}

/// 守：paused/blocked/usage_limited/complete 都能按 idle 快照恢复用于展示（不激活 Goal）。
/// 反向对照：让解析拒绝非 active 状态，循环内断言红。
#[test]
fn 恢复_非活动状态仅展示且activity为idle() {
    for status in [
        GoalStatus::Paused,
        GoalStatus::Blocked,
        GoalStatus::UsageLimited,
        GoalStatus::Complete,
    ] {
        let mut goal = base_goal();
        goal.status = status;
        let payload = payload_for(GoalStateCause::TurnFinished, Some(goal));
        let value = serde_json::to_value(&payload).expect("可序列化");
        let recovery = recover_goal_from_records(&[recovery_record(
            "state-1",
            "system",
            Some("goal_state"),
            value,
        )]);
        assert_eq!(recovery, GoalRecovery::V2 { payload });
        match &recovery {
            GoalRecovery::V2 { payload } => {
                assert_eq!(payload.snapshot.activity, GoalActivity::Idle);
                assert_eq!(
                    payload.snapshot.goal.as_ref().map(|g| g.status),
                    Some(status)
                );
            }
            other => panic!("应为 v2，实际 {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------
// card.rs
// ---------------------------------------------------------------------------

fn card_goal(status: GoalStatus) -> GoalRecord {
    GoalRecord {
        goal_id: "goal-1".to_string(),
        revision: 2,
        objective: "ship it".to_string(),
        status,
        evidence_cursor: TranscriptCursor {
            record_id: Some("state-1".to_string()),
        },
        turn_count: 4,
        active_time_ms: 2_000,
        tokens_used: 0,
        token_budget: None,
        turn_budget: None,
        active_time_budget_ms: None,
        wind_down_turn_id: None,
        created_at: 100,
        updated_at: 200,
        no_progress_turns: None,
        last_reason: Some("continuing".to_string()),
        limit_kind: None,
    }
}

fn card_payload(cause: GoalStateCause, status: GoalStatus) -> GoalStateRecordPayloadV2 {
    payload_for(cause, Some(card_goal(status)))
}

/// 守：每一种 cause 映射到正确的卡片种类；clear 用 previousGoal 补条件；无前序 Goal 时
/// 产出无名 cleared 卡（不带 null 字段）；turn_finished/checkpoint/verifier_* 按 Goal 状态分流。
/// 反向对照：把 `migrated` 映射成 set 或让 clear 不回落 previousGoal，对应断言红。
#[test]
fn 卡片_每种cause映射到kind与字段() {
    for cause in [
        GoalStateCause::Create,
        GoalStateCause::Replace,
        GoalStateCause::Edit,
        GoalStateCause::Resume,
    ] {
        assert_eq!(
            project_goal_card(&card_payload(cause, GoalStatus::Active), None),
            GoalCard {
                kind: GoalCardKind::Set,
                condition: "ship it".to_string(),
                iterations: Some(4),
                set_at: Some(100),
                duration_ms: Some(2_000),
                last_reason: Some("continuing".to_string()),
            },
            "{cause:?}"
        );
    }

    let card = project_goal_card(
        &card_payload(GoalStateCause::Complete, GoalStatus::Complete),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Achieved);
    assert_eq!(card.condition, "ship it");
    assert_eq!(card.iterations, Some(4));
    assert_eq!(card.duration_ms, Some(2_000));

    let previous = card_goal(GoalStatus::Active);
    let card = project_goal_card(&payload_for(GoalStateCause::Clear, None), Some(&previous));
    assert_eq!(card.kind, GoalCardKind::Cleared);
    assert_eq!(card.condition, "ship it");

    let card = project_goal_card(&payload_for(GoalStateCause::Clear, None), None);
    assert_eq!(
        card,
        GoalCard {
            kind: GoalCardKind::Cleared,
            condition: String::new(),
            iterations: None,
            set_at: None,
            duration_ms: None,
            last_reason: None,
        }
    );

    let card = project_goal_card(
        &card_payload(GoalStateCause::Pause, GoalStatus::Paused),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Paused);

    let card = project_goal_card(
        &card_payload(GoalStateCause::Migrated, GoalStatus::Paused),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Paused);

    for (cause, status) in [
        (GoalStateCause::Blocked, GoalStatus::Blocked),
        (GoalStateCause::UsageLimited, GoalStatus::UsageLimited),
    ] {
        let card = project_goal_card(&card_payload(cause, status), None);
        assert_eq!(card.kind, GoalCardKind::Aborted);
        assert_eq!(card.condition, "ship it");
    }

    let card = project_goal_card(
        &card_payload(GoalStateCause::TurnFinished, GoalStatus::Active),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Checking);
    let card = project_goal_card(
        &card_payload(GoalStateCause::Checkpoint, GoalStatus::Active),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Checking);

    let card = project_goal_card(
        &card_payload(GoalStateCause::TurnFinished, GoalStatus::Paused),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Checking);
    let card = project_goal_card(
        &card_payload(GoalStateCause::TurnFinished, GoalStatus::Complete),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Achieved);
    let card = project_goal_card(
        &card_payload(GoalStateCause::VerifierReject, GoalStatus::Blocked),
        None,
    );
    assert_eq!(card.kind, GoalCardKind::Aborted);
}

/// 守：检查点记账抑制判据：形状完全相等且 cause 为 checkpoint（或紧跟 verifier_reject /
/// checkpoint 的 verifier_reject）才抑制；形状有任一字段不同、缺前序、cause 非记账型都不抑制。
/// 反向对照：把形状比较的任一字段删掉或让 verifier_reject 无条件抑制，对应断言红。
#[test]
fn 卡片_检查点记账记录抑制判据() {
    let goal = card_goal(GoalStatus::Active);
    let previous = snapshot(Some(goal.clone()));
    let next = snapshot(Some(goal.clone()));

    assert!(is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::Checkpoint,
        Some(GoalStateCause::TurnFinished),
        Some(&previous),
        &next
    ));
    assert!(is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::VerifierReject,
        Some(GoalStateCause::VerifierReject),
        Some(&previous),
        &next
    ));
    assert!(is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::VerifierReject,
        Some(GoalStateCause::Checkpoint),
        Some(&previous),
        &next
    ));
    assert!(!is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::VerifierReject,
        Some(GoalStateCause::TurnFinished),
        Some(&previous),
        &next
    ));
    assert!(!is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::VerifierReject,
        None,
        Some(&previous),
        &next
    ));
    assert!(!is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::Complete,
        Some(GoalStateCause::Checkpoint),
        Some(&previous),
        &next
    ));
    assert!(!is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::Checkpoint,
        None,
        None,
        &next
    ));
    assert!(!is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::Checkpoint,
        None,
        Some(&snapshot(None)),
        &next
    ));
    assert!(!is_goal_checkpoint_bookkeeping_record(
        GoalStateCause::Checkpoint,
        None,
        Some(&previous),
        &snapshot(None)
    ));

    let mutations: Vec<(&str, GoalRecord)> = vec![
        (
            "goalId",
            GoalRecord {
                goal_id: "goal-2".into(),
                ..goal.clone()
            },
        ),
        (
            "revision",
            GoalRecord {
                revision: 3,
                ..goal.clone()
            },
        ),
        (
            "objective",
            GoalRecord {
                objective: "other".into(),
                ..goal.clone()
            },
        ),
        (
            "status",
            GoalRecord {
                status: GoalStatus::Paused,
                ..goal.clone()
            },
        ),
        (
            "turnCount",
            GoalRecord {
                turn_count: 5,
                ..goal.clone()
            },
        ),
        (
            "createdAt",
            GoalRecord {
                created_at: 101,
                ..goal.clone()
            },
        ),
        (
            "lastReason",
            GoalRecord {
                last_reason: None,
                ..goal.clone()
            },
        ),
    ];
    for (field, mutated) in mutations {
        assert!(
            !is_goal_checkpoint_bookkeeping_record(
                GoalStateCause::Checkpoint,
                None,
                Some(&previous),
                &snapshot(Some(mutated))
            ),
            "字段 {field} 不同不应判为记账重写"
        );
    }
}

/// 守：卡片 JSON 键名 camelCase（setAt/durationMs/lastReason）、可选字段缺省省略、
/// 七种 kind 线值与上游一致（含当前不产出的 failed）。
/// 反向对照：去掉 `skip_serializing_if` 或改错 kind 序列化，断言红。
#[test]
fn 卡片_序列化键名与kind线值() {
    let card = project_goal_card(
        &card_payload(GoalStateCause::Create, GoalStatus::Active),
        None,
    );
    let value = serde_json::to_value(&card).expect("可序列化");
    assert_eq!(
        value,
        json!({
            "kind": "set",
            "condition": "ship it",
            "iterations": 4,
            "setAt": 100,
            "durationMs": 2000,
            "lastReason": "continuing"
        })
    );

    let card = project_goal_card(&payload_for(GoalStateCause::Clear, None), None);
    assert_eq!(
        serde_json::to_value(&card).expect("可序列化"),
        json!({"kind": "cleared", "condition": ""})
    );

    for (kind, wire) in [
        (GoalCardKind::Set, "set"),
        (GoalCardKind::Achieved, "achieved"),
        (GoalCardKind::Cleared, "cleared"),
        (GoalCardKind::Failed, "failed"),
        (GoalCardKind::Aborted, "aborted"),
        (GoalCardKind::Paused, "paused"),
        (GoalCardKind::Checking, "checking"),
    ] {
        assert_eq!(serde_json::to_value(kind).expect("可序列化"), json!(wire));
    }
}
