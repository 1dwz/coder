//! `runtime.rs` 的行为级用例：临时 Db + fake host + 可注入 verifier（不拨网络）。
//!
//! 覆盖：dispatch 全动作与乐观锁 / token 预算 wind-down / 无进展暂停 / verifier 接受与拒绝 /
//! verifier 失败与证据窗错误 / blockedAudit 三连 / stale permit / restore / deferredCompletion /
//! shell wait / objective_updated 内容比较 / pendingProposal。

use super::*;
use crate::engine::goal::protocol::{GoalBlockerKind, GOAL_PAUSE_REASON_NO_PROGRESS};
use crate::engine::goal::reducer::parse_goal_state_record_payload_v2;
use crate::platform::db::{GoalContext, NewMessage};
use std::collections::HashSet;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// 测试夹具
// ---------------------------------------------------------------------------

struct FakeHost {
    turns: Mutex<Vec<GoalContinuationTurn>>,
    preempt_reasons: Mutex<Vec<String>>,
    steer: AtomicBool,
    shells: Mutex<HashSet<String>>,
    panic_on_start: AtomicBool,
}

impl FakeHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(Vec::new()),
            preempt_reasons: Mutex::new(Vec::new()),
            steer: AtomicBool::new(false),
            shells: Mutex::new(HashSet::new()),
            panic_on_start: AtomicBool::new(false),
        })
    }

    fn turn_count(&self) -> usize {
        self.turns.lock().unwrap().len()
    }

    fn turn_at(&self, index: usize) -> GoalContinuationTurn {
        self.turns
            .lock()
            .unwrap()
            .get(index)
            .cloned()
            .unwrap_or_else(|| panic!("期望存在第 {index} 个续跑 turn"))
    }

    fn last_turn(&self) -> GoalContinuationTurn {
        let turns = self.turns.lock().unwrap();
        turns.last().cloned().expect("期望已排定一个续跑 turn")
    }

    fn add_shell(&self, task_id: &str) {
        self.shells.lock().unwrap().insert(task_id.to_string());
    }

    fn set_steer(&self, value: bool) {
        self.steer.store(value, Ordering::SeqCst);
    }

    fn set_panic_on_start(&self, value: bool) {
        self.panic_on_start.store(value, Ordering::SeqCst);
    }

    fn preempt_reasons(&self) -> Vec<String> {
        self.preempt_reasons.lock().unwrap().clone()
    }
}

impl GoalTurnHost for FakeHost {
    fn is_background_shell_running(&self, task_id: &str) -> bool {
        self.shells.lock().unwrap().contains(task_id)
    }

    fn has_pending_steer(&self) -> bool {
        self.steer.load(Ordering::SeqCst)
    }

    fn start_goal_turn(&self, turn: GoalContinuationTurn) {
        if self.panic_on_start.load(Ordering::SeqCst) {
            panic!("fake host start failure");
        }
        self.turns.lock().unwrap().push(turn);
    }

    fn preempt_goal_turn(&self, reason: &str) {
        self.preempt_reasons
            .lock()
            .unwrap()
            .push(reason.to_string());
    }
}

type EventLog = Arc<Mutex<Vec<(GoalSnapshotV2, Option<GoalStateCause>)>>>;

fn install_listener(svc: &GoalService) -> EventLog {
    let log: EventLog = Arc::new(Mutex::new(Vec::new()));
    let sink = log.clone();
    svc.set_listener(Arc::new(move |_sid, snapshot, cause| {
        sink.lock().unwrap().push((snapshot.clone(), cause));
    }));
    log
}

fn make(tag: &str) -> (SharedState, String, PathBuf) {
    let (state, dir) = crate::test_support::state(tag);
    let session = state.db.create_session("D:/ws").expect("创建会话");
    (state, session.id, dir)
}

fn create(svc: &GoalService, state: &SharedState, sid: &str, objective: &str) -> GoalStateResponse {
    svc.dispatch(
        state,
        sid,
        GoalControlRequest::Create {
            objective: objective.to_string(),
        },
        false,
    )
    .expect("create 应成功")
}

fn turn_key_of(turn: &GoalContinuationTurn) -> String {
    format!("goal-runtime:{}", turn.permit.turn_id)
}

fn goal_ctx<'a>(permit: &'a GoalTurnPermit) -> GoalContext<'a> {
    GoalContext {
        goal_id: permit.goal_id.as_str(),
        revision: permit.revision,
        turn_id: permit.turn_id.as_str(),
    }
}

fn insert_assistant(
    state: &SharedState,
    sid: &str,
    permit: &GoalTurnPermit,
    text: &str,
    total_tokens: i64,
) {
    let message = NewMessage {
        total_tokens: Some(total_tokens),
        ..NewMessage::assistant(text)
    }
    .with_goal(Some(goal_ctx(permit)));
    state
        .db
        .insert_message(sid, message)
        .expect("插入 assistant 消息");
}

fn insert_tool(state: &SharedState, sid: &str, permit: &GoalTurnPermit, tool_name: &str) {
    let message =
        NewMessage::tool_result("call-1", tool_name, "{}", "ok").with_goal(Some(goal_ctx(permit)));
    state
        .db
        .insert_message(sid, message)
        .expect("插入 tool 消息");
}

fn insert_user(state: &SharedState, sid: &str, permit: &GoalTurnPermit, text: &str) {
    let message = NewMessage::user(text).with_goal(Some(goal_ctx(permit)));
    state
        .db
        .insert_message(sid, message)
        .expect("插入 user 消息");
}

fn payloads(state: &SharedState, sid: &str) -> Vec<GoalStateRecordPayloadV2> {
    state
        .db
        .goal_state_records(sid)
        .expect("读 goal_state_records")
        .iter()
        .map(|row| {
            let value: Value =
                serde_json::from_str(&row.payload).expect("记录 payload 必须是 JSON");
            parse_goal_state_record_payload_v2(&value).expect("记录必须可解析")
        })
        .collect()
}

fn causes(state: &SharedState, sid: &str) -> Vec<GoalStateCause> {
    payloads(state, sid)
        .into_iter()
        .map(|payload| payload.cause)
        .collect()
}

fn complete_proposal(reason: &str) -> GoalTerminalProposal {
    GoalTerminalProposal {
        status: GoalProposalStatus::Complete,
        reason: reason.to_string(),
        evidence_refs: None,
        blocker_kind: None,
    }
}

fn blocked_proposal(reason: &str, blocker_kind: Option<GoalBlockerKind>) -> GoalTerminalProposal {
    GoalTerminalProposal {
        status: GoalProposalStatus::Blocked,
        reason: reason.to_string(),
        evidence_refs: None,
        blocker_kind,
    }
}

type CapturedInputs = Arc<Mutex<Vec<GoalVerifierInput>>>;

fn verifier_accepting(
    captured: CapturedInputs,
    reason: &str,
    tokens: Option<i64>,
) -> GoalVerifierHook {
    let reason = reason.to_string();
    Arc::new(move |input| -> GoalVerifierFuture {
        captured.lock().unwrap().push(input);
        let reason = reason.clone();
        Box::pin(async move {
            Ok(GoalVerificationResult {
                decision: GoalVerifierDecision::Accept,
                reason,
                total_token_count: tokens,
            })
        })
    })
}

fn verifier_rejecting(
    captured: CapturedInputs,
    reason: &str,
    tokens: Option<i64>,
) -> GoalVerifierHook {
    let reason = reason.to_string();
    Arc::new(move |input| -> GoalVerifierFuture {
        captured.lock().unwrap().push(input);
        let reason = reason.clone();
        Box::pin(async move {
            Ok(GoalVerificationResult {
                decision: GoalVerifierDecision::Reject,
                reason,
                total_token_count: tokens,
            })
        })
    })
}

fn verifier_failing(message: &str) -> GoalVerifierHook {
    let message = message.to_string();
    Arc::new(move |_input| -> GoalVerifierFuture {
        let message = message.clone();
        Box::pin(async move { Err(message) })
    })
}

fn captured() -> CapturedInputs {
    Arc::new(Mutex::new(Vec::new()))
}

// ---------------------------------------------------------------------------
// dispatch：create / replace / edit / pause / resume / clear 与乐观锁
// ---------------------------------------------------------------------------

#[test]
fn dispatch_全动作与乐观锁() {
    let (state, sid, dir) = make("goal-rt-dispatch");
    let svc = GoalService::new();
    let events = install_listener(&svc);

    let created = create(&svc, &state, &sid, "Ship release");
    let goal = created.snapshot.goal.clone().expect("应有 goal");
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.revision, 1);
    assert_eq!(goal.objective, "Ship release");
    assert_eq!(created.snapshot.activity, GoalActivity::Idle);

    // create 落库一条 cause=create，activity 恒 idle；证据游标锚在这条记录的 uuid。
    let rows = state.db.goal_state_records(&sid).unwrap();
    assert_eq!(rows.len(), 1);
    let first = payloads(&state, &sid).remove(0);
    assert_eq!(first.cause, GoalStateCause::Create);
    assert_eq!(first.snapshot.activity, GoalActivity::Idle);
    assert_eq!(
        goal.evidence_cursor.record_id.as_deref(),
        Some(rows[0].uuid.as_str())
    );

    // 再 create → 冲突。
    let err = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Create {
                objective: "另一个".to_string(),
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, GoalRuntimeError::Conflict(_)), "{err:?}");

    // edit 版本不符 → Conflict 且带当前快照。
    let err = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Edit {
                objective: "改目标".to_string(),
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: 99,
            },
            false,
        )
        .unwrap_err();
    match err {
        GoalRuntimeError::Conflict(snapshot) => {
            assert_eq!(snapshot.goal.expect("冲突带当前 goal").revision, 1)
        }
        other => panic!("期望 Conflict，得到 {other:?}"),
    }

    // refuse_if_active：active Goal 不能被 replace。
    let err = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Replace {
                objective: "替换".to_string(),
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: 1,
            },
            true,
        )
        .unwrap_err();
    match &err {
        GoalRuntimeError::InvalidTransition(message, snapshot) => {
            assert_eq!(
                message,
                "An active Goal cannot be replaced by an approved proposal"
            );
            assert_eq!(snapshot.goal.as_ref().unwrap().revision, 1);
        }
        other => panic!("期望 InvalidTransition，得到 {other:?}"),
    }

    // replace（不带 refuse）：新 goalId / revision 1 / objective 去首尾空白。
    let replaced = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Replace {
                objective: "  Replacement objective  ".to_string(),
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: 1,
            },
            false,
        )
        .unwrap();
    let goal2 = replaced.snapshot.goal.clone().unwrap();
    assert_ne!(goal2.goal_id, goal.goal_id, "replace 铸新 id");
    assert_eq!(goal2.revision, 1);
    assert_eq!(goal2.objective, "Replacement objective");
    assert_eq!(goal2.turn_count, 0);
    assert_eq!(goal2.tokens_used, 0);

    // edit：revision+1，游标沿用 edit 这条记录的 uuid。
    let edited = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Edit {
                objective: "  Replacement objective v2  ".to_string(),
                expected_goal_id: goal2.goal_id.clone(),
                expected_revision: 1,
            },
            false,
        )
        .unwrap();
    let goal3 = edited.snapshot.goal.clone().unwrap();
    assert_eq!(goal3.revision, 2);
    assert_eq!(goal3.objective, "Replacement objective v2");
    assert_ne!(
        goal3.evidence_cursor.record_id,
        goal2.evidence_cursor.record_id
    );
    let records = state.db.goal_state_records(&sid).unwrap();
    assert_eq!(
        goal3.evidence_cursor.record_id.as_deref(),
        records.last().map(|row| row.uuid.as_str())
    );

    // pause（带理由）→ paused + lastReason；resume → active 且清 lastReason（paused → active）。
    let paused = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Pause {
                expected_goal_id: goal3.goal_id.clone(),
                expected_revision: 2,
                reason: Some("等待评审".to_string()),
            },
            false,
        )
        .unwrap();
    let paused_goal = paused.snapshot.goal.clone().unwrap();
    assert_eq!(paused_goal.status, GoalStatus::Paused);
    assert_eq!(paused_goal.last_reason.as_deref(), Some("等待评审"));

    let resumed = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Resume {
                expected_goal_id: goal3.goal_id.clone(),
                expected_revision: 2,
            },
            false,
        )
        .unwrap();
    let resumed_goal = resumed.snapshot.goal.clone().unwrap();
    assert_eq!(resumed_goal.status, GoalStatus::Active);
    assert_eq!(resumed_goal.last_reason, None);

    // 已经是 active 再 resume → InvalidTransition。
    let err = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Resume {
                expected_goal_id: goal3.goal_id.clone(),
                expected_revision: 2,
            },
            false,
        )
        .unwrap_err();
    assert!(
        matches!(&err, GoalRuntimeError::InvalidTransition(message, _) if message.contains("active")),
        "{err:?}"
    );

    // 不带理由的 pause → lastReason 无（不沿用旧文案）。
    let paused2 = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Pause {
                expected_goal_id: goal3.goal_id.clone(),
                expected_revision: 2,
                reason: None,
            },
            false,
        )
        .unwrap();
    assert_eq!(paused2.snapshot.goal.as_ref().unwrap().last_reason, None);

    // clear：goal=null，clearedGoal 记下被删 goal 的版本。
    let cleared = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Clear {
                expected_goal_id: goal3.goal_id.clone(),
                expected_revision: 2,
            },
            false,
        )
        .unwrap();
    assert!(cleared.snapshot.goal.is_none());
    let cleared_goal = cleared.snapshot.cleared_goal.clone().unwrap();
    assert_eq!(cleared_goal.goal_id, goal3.goal_id);
    assert_eq!(cleared_goal.revision, 2);
    assert_eq!(
        cleared_goal.updated_at,
        paused2.snapshot.goal.as_ref().unwrap().updated_at
    );

    // clear 之后没有 goal：pause 是 Conflict（版本对不上）。
    let err = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Pause {
                expected_goal_id: goal3.goal_id.clone(),
                expected_revision: 2,
                reason: None,
            },
            false,
        )
        .unwrap_err();
    assert!(matches!(err, GoalRuntimeError::Conflict(_)));

    // 失败的操作不落库：记录序列只有成功迁移。
    assert_eq!(
        causes(&state, &sid),
        vec![
            GoalStateCause::Create,
            GoalStateCause::Replace,
            GoalStateCause::Edit,
            GoalStateCause::Pause,
            GoalStateCause::Resume,
            GoalStateCause::Pause,
            GoalStateCause::Clear,
        ]
    );

    // 广播 cover 每次成功迁移，且 clear 的广播快照带 clearedGoal。
    let logged = events.lock().unwrap().clone();
    assert_eq!(logged.len(), 7, "每次成功 dispatch 广播一次");
    assert_eq!(logged[0].1, Some(GoalStateCause::Create));
    assert_eq!(logged[6].1, Some(GoalStateCause::Clear));
    assert!(logged[6].0.goal.is_none());
    assert!(logged[6].0.cleared_goal.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 预算：token 花光 → wind-down → usage_limited
// ---------------------------------------------------------------------------

#[tokio::test]
async fn token_预算花光先给wind_down再usage_limited() {
    let (state, sid, dir) = make("goal-rt-budget");
    state.db.set_setting("goal_token_budget", "100").unwrap();
    let svc = GoalService::new();
    let host = FakeHost::new();
    host.add_shell("task-42");
    svc.bind_host(&state, &sid, host.clone());
    let events = install_listener(&svc);

    let created = create(&svc, &state, &sid, "Spend tokens");
    let goal = created.snapshot.goal.clone().unwrap();
    assert_eq!(goal.token_budget, Some(100), "create 武装有限 grant");
    assert_eq!(created.snapshot.activity, GoalActivity::Running);
    assert_eq!(host.turn_count(), 1);

    let turn1 = host.last_turn();
    assert!(!turn1.wind_down);
    assert_eq!(turn1.usage.as_ref().unwrap().token_budget, Some(100));
    assert_eq!(turn1.usage.as_ref().unwrap().tokens_used, 0);
    let permit1 = turn1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&turn1));
    insert_assistant(&state, &sid, &permit1, "burned budget", 100);
    svc.finish_turn(&state, &sid, &permit1, TurnSettlement::default())
        .await;

    // 预算花光：先给一次 wind-down 交接，不立刻停。
    assert_eq!(host.turn_count(), 2);
    let turn2 = host.last_turn();
    assert_ne!(turn2.permit.turn_id, permit1.turn_id);
    assert!(turn2.wind_down);
    assert_eq!(turn2.usage.as_ref().unwrap().tokens_used, 100);
    assert!(!turn2.objective_updated);
    let mid = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(mid.goal.as_ref().unwrap().status, GoalStatus::Active);
    assert_eq!(mid.goal.as_ref().unwrap().wind_down_turn_id, None);
    // wind-down 轮不接受 shell wait。
    assert!(!svc.request_shell_wait(&state, &sid, &turn2.permit, "task-42"));

    // wind-down 交付并收尾：写 windDownTurnId，紧接着 usage_limited。
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&turn2));
    svc.finish_turn(&state, &sid, &turn2.permit, TurnSettlement::default())
        .await;
    let end = svc.get_snapshot(&state, &sid).unwrap();
    let goal = end.goal.expect("goal 仍在");
    assert_eq!(goal.status, GoalStatus::UsageLimited);
    assert_eq!(goal.limit_kind, Some(GoalLimitKind::TokenBudget));
    assert_eq!(
        goal.last_reason.as_deref(),
        Some(goal_token_budget_reason(100).as_str())
    );
    assert_eq!(
        goal.wind_down_turn_id.as_deref(),
        Some(turn2.permit.turn_id.as_str())
    );
    assert_eq!(goal.turn_count, 2);
    assert_eq!(end.activity, GoalActivity::Idle);
    assert_eq!(host.turn_count(), 2, "usage_limited 之后不再续跑");
    assert_eq!(
        events.lock().unwrap().last().unwrap().1,
        Some(GoalStateCause::UsageLimited)
    );

    // 落库最后一条是 usage_limited，快照 activity=idle、带 limitKind。
    let last = payloads(&state, &sid).pop().unwrap();
    assert_eq!(last.cause, GoalStateCause::UsageLimited);
    assert_eq!(last.snapshot.activity, GoalActivity::Idle);
    assert_eq!(
        last.snapshot.goal.unwrap().limit_kind,
        Some(GoalLimitKind::TokenBudget)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 无进展上限
// ---------------------------------------------------------------------------

#[tokio::test]
async fn 连续三轮零进展暂停goal() {
    let (state, sid, dir) = make("goal-rt-noprogress");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Make progress");

    for expected in 1..=2 {
        let turn = host.last_turn();
        assert_eq!(host.turn_count(), expected);
        svc.mark_turn_delivered(&state, &sid, &turn_key_of(&turn));
        svc.finish_turn(&state, &sid, &turn.permit, TurnSettlement::default())
            .await;
        let snapshot = svc.get_snapshot(&state, &sid).unwrap();
        let goal = snapshot.goal.unwrap();
        assert_eq!(goal.status, GoalStatus::Active);
        assert_eq!(goal.no_progress_turns, Some(expected as i64));
    }

    // 第 3 轮：noProgressTurns = 3 → paused（先写 turn_finished 再写 pause）。
    let turn3 = host.last_turn();
    assert_eq!(host.turn_count(), 3);
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&turn3));
    svc.finish_turn(&state, &sid, &turn3.permit, TurnSettlement::default())
        .await;
    let snapshot = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snapshot.goal.unwrap();
    assert_eq!(goal.status, GoalStatus::Paused);
    assert_eq!(goal.no_progress_turns, Some(3));
    assert_eq!(
        goal.last_reason.as_deref(),
        Some(GOAL_PAUSE_REASON_NO_PROGRESS)
    );
    assert_eq!(host.turn_count(), 3, "暂停后不再续跑");

    let all = payloads(&state, &sid);
    assert_eq!(
        all.iter().map(|payload| payload.cause).collect::<Vec<_>>(),
        vec![
            GoalStateCause::Create,
            GoalStateCause::TurnFinished,
            GoalStateCause::TurnFinished,
            GoalStateCause::TurnFinished,
            GoalStateCause::Pause,
        ],
        "paused 快照之前必须先落 turn_finished"
    );
    assert_eq!(
        all.last().unwrap().snapshot.goal.as_ref().unwrap().status,
        GoalStatus::Paused
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 目标工具不计证据而普通工具重置无进展计数() {
    let (state, sid, dir) = make("goal-rt-progress-tools");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Do the work");

    // 第 1 轮：零工具 → 1。
    let t1 = host.last_turn();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    svc.finish_turn(&state, &sid, &t1.permit, TurnSettlement::default())
        .await;
    assert_eq!(
        svc.get_snapshot(&state, &sid)
            .unwrap()
            .goal
            .unwrap()
            .no_progress_turns,
        Some(1)
    );

    // 第 2 轮：只有 get_goal（目标工具不算证据）→ 计数继续涨到 2。
    let t2 = host.last_turn();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t2));
    insert_tool(&state, &sid, &t2.permit, "get_goal");
    svc.finish_turn(&state, &sid, &t2.permit, TurnSettlement::default())
        .await;
    assert_eq!(
        svc.get_snapshot(&state, &sid)
            .unwrap()
            .goal
            .unwrap()
            .no_progress_turns,
        Some(2)
    );

    // 第 3 轮：一条普通工具结果 → 计数清零（0 不写字段），继续续跑不暂停。
    let t3 = host.last_turn();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t3));
    insert_tool(&state, &sid, &t3.permit, "read_file");
    svc.finish_turn(&state, &sid, &t3.permit, TurnSettlement::default())
        .await;
    let snap = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snap.goal.unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.no_progress_turns, None);
    assert_eq!(host.turn_count(), 4, "重置后应继续排下一轮");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// verifier：accept / reject / 失败 / 证据窗错误
// ---------------------------------------------------------------------------

#[tokio::test]
async fn verifier_accept_把goal置为complete() {
    let (state, sid, dir) = make("goal-rt-accept");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let events = install_listener(&svc);
    create(&svc, &state, &sid, "Deliver the report");

    let turn = host.last_turn();
    let permit = turn.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&turn));
    insert_user(&state, &sid, &permit, "please finish the report");
    insert_assistant(&state, &sid, &permit, "Report delivered", 10);
    insert_tool(&state, &sid, &permit, "write_file");
    let receipt = svc
        .record_terminal_proposal(&state, &sid, &permit, complete_proposal("Report delivered"))
        .unwrap();
    assert!(receipt.recorded);
    assert!(receipt.ready_for_verification);

    let inputs = captured();
    svc.set_verifier_hook(verifier_accepting(
        inputs.clone(),
        "Every requirement is backed by evidence",
        Some(40),
    ));
    svc.finish_turn(&state, &sid, &permit, TurnSettlement::default())
        .await;

    let snap = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snap.goal.clone().unwrap();
    assert_eq!(goal.status, GoalStatus::Complete);
    assert_eq!(
        goal.last_reason.as_deref(),
        Some("Every requirement is backed by evidence")
    );
    assert_eq!(goal.tokens_used, 50, "assistant 10 + verifier 40");
    assert_eq!(snap.activity, GoalActivity::Idle);
    assert_eq!(host.turn_count(), 1, "complete 后不再续跑");

    {
        let captured_inputs = inputs.lock().unwrap();
        assert_eq!(captured_inputs.len(), 1);
        let input = &captured_inputs[0];
        assert_eq!(input.proposal.status, GoalProposalStatus::Complete);
        assert_eq!(
            input.current_turn_id.as_deref(),
            Some(permit.turn_id.as_str())
        );
        assert!(!input.recheck_after_steer);
        assert!(input.blocked_policy.is_none());
        assert!(input
            .evidence
            .iter()
            .any(|entry| entry.proof_kind == "delivered_output"
                && entry.content == "Report delivered"));
        assert!(input
            .evidence
            .iter()
            .any(|entry| entry.proof_kind == "user_input"));
        assert!(input
            .evidence
            .iter()
            .any(|entry| entry.proof_kind == "external_fact"));
    }

    assert_eq!(
        causes(&state, &sid),
        vec![
            GoalStateCause::Create,
            GoalStateCause::TurnFinished,
            GoalStateCause::VerifierAccept,
            GoalStateCause::Complete,
        ]
    );
    let all = payloads(&state, &sid);
    assert_eq!(
        all[2].snapshot.goal.as_ref().unwrap().status,
        GoalStatus::Active,
        "verifier_accept 记录里 goal 仍是 active"
    );
    assert_eq!(
        all[2]
            .snapshot
            .goal
            .as_ref()
            .unwrap()
            .last_reason
            .as_deref(),
        Some("Every requirement is backed by evidence")
    );
    assert_eq!(
        all[3].snapshot.goal.as_ref().unwrap().status,
        GoalStatus::Complete
    );
    assert_eq!(all[3].snapshot.activity, GoalActivity::Idle);
    assert_eq!(
        events.lock().unwrap().last().unwrap().1,
        Some(GoalStateCause::Complete)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn verifier_reject_续跑并带回feedback() {
    let (state, sid, dir) = make("goal-rt-reject");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let events = install_listener(&svc);
    create(&svc, &state, &sid, "Ship it");
    let t1 = host.last_turn();
    let p1 = t1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_assistant(&state, &sid, &p1, "almost done", 0);
    insert_tool(&state, &sid, &p1, "write_file");
    svc.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
        .unwrap();
    let inputs = captured();
    let reason = "Add the missing test output";
    svc.set_verifier_hook(verifier_rejecting(inputs.clone(), reason, Some(5)));
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    assert_eq!(inputs.lock().unwrap().len(), 1);
    assert_eq!(host.turn_count(), 2);
    let t2 = host.last_turn();
    assert_ne!(t2.permit.turn_id, p1.turn_id);
    assert_eq!(t2.verifier_feedback.as_deref(), Some(reason));
    assert!(!t2.wind_down);

    let snap = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snap.goal.clone().unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.last_reason.as_deref(), Some(reason));
    assert_eq!(goal.tokens_used, 5);
    assert_eq!(snap.activity, GoalActivity::Running);
    assert_eq!(
        svc.get_verifier_feedback(&state, &sid, &t2.permit)
            .as_deref(),
        Some(reason)
    );
    let worker = svc.get_goal_for_worker(&state, &sid, &t2.permit).unwrap();
    assert_eq!(worker.verifier_feedback.as_deref(), Some(reason));
    assert_eq!(worker.goal_id, goal.goal_id);
    assert_eq!(
        events.lock().unwrap().last().unwrap().1,
        Some(GoalStateCause::VerifierReject)
    );
    let all = payloads(&state, &sid);
    let reject = all
        .iter()
        .rev()
        .find(|payload| payload.cause == GoalStateCause::VerifierReject)
        .expect("应有 verifier_reject 记录");
    assert_eq!(
        reject
            .snapshot
            .goal
            .as_ref()
            .unwrap()
            .last_reason
            .as_deref(),
        Some(reason)
    );

    // 未交付就释放：feedback 退回欠给下一个续跑。
    assert!(svc.release_turn(&state, &sid, &turn_key_of(&t2), true));
    assert_eq!(host.turn_count(), 3);
    let t3 = host.last_turn();
    assert_eq!(
        t3.verifier_feedback.as_deref(),
        Some(reason),
        "未交付释放不消耗 feedback"
    );
    assert_eq!(
        svc.get_verifier_feedback(&state, &sid, &t3.permit)
            .as_deref(),
        Some(reason)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn verifier_失败暂停goal而不再续跑() {
    let (state, sid, dir) = make("goal-rt-verifier-fail");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Judge me");
    let t1 = host.last_turn();
    let p1 = t1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_tool(&state, &sid, &p1, "read_file");
    svc.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
        .unwrap();
    let message = "Goal verifier timed out after 120000ms";
    svc.set_verifier_hook(verifier_failing(message));
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    let snap = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snap.goal.unwrap();
    assert_eq!(goal.status, GoalStatus::Paused);
    assert_eq!(
        goal.last_reason.as_deref(),
        Some(goal_pause_reason_for_verifier_failure(message).as_str())
    );
    assert_eq!(snap.activity, GoalActivity::Idle);
    assert_eq!(host.turn_count(), 1, "paused 后不再续跑");
    let all = payloads(&state, &sid);
    assert_eq!(all.last().unwrap().cause, GoalStateCause::Pause);
    assert_eq!(
        all.last().unwrap().snapshot.goal.as_ref().unwrap().status,
        GoalStatus::Paused
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 证据游标找不到按usage_limited停且不调用verifier() {
    let (state, sid, dir) = make("goal-rt-cursor");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Need evidence");
    let t1 = host.last_turn();
    let p1 = t1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_assistant(&state, &sid, &p1, "done?", 0);
    insert_tool(&state, &sid, &p1, "write_file");
    svc.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
        .unwrap();
    // 删掉 create 那条记录 → 证据游标（recordId）在 goal_state_records 里找不到。
    state
        .db
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM goal_state_records WHERE session_id=?1",
            [sid.as_str()],
        )
        .unwrap();
    let inputs = captured();
    svc.set_verifier_hook(verifier_accepting(inputs.clone(), "should not run", None));
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    assert!(
        inputs.lock().unwrap().is_empty(),
        "证据窗不可锚定时不调 verifier"
    );
    let snap = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snap.goal.unwrap();
    assert_eq!(goal.status, GoalStatus::UsageLimited);
    assert_eq!(
        goal.last_reason.as_deref(),
        Some(EvidenceSourceUnavailableCode::CursorNotFound.message())
    );
    assert_eq!(goal.limit_kind, None);
    assert_eq!(host.turn_count(), 1);
    let last = payloads(&state, &sid).pop().unwrap();
    assert_eq!(last.cause, GoalStateCause::UsageLimited);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// blockedAudit 三连
// ---------------------------------------------------------------------------

#[tokio::test]
async fn blocked审计同一措辞连续三轮才送验() {
    let (state, sid, dir) = make("goal-rt-blocked-audit");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Unblock the task");
    let inputs = captured();
    svc.set_verifier_hook(verifier_accepting(inputs.clone(), "Blocked accepted", None));

    let reasons = [
        "Need credentials",
        "Need credentials",
        "External outage",
        "External outage",
        "External outage",
    ];
    let mut receipts = Vec::new();
    for (index, reason) in reasons.iter().enumerate() {
        let turn = host.last_turn();
        assert_eq!(host.turn_count(), index + 1);
        svc.mark_turn_delivered(&state, &sid, &turn_key_of(&turn));
        insert_tool(&state, &sid, &turn.permit, "read_file");
        let receipt = svc
            .record_terminal_proposal(&state, &sid, &turn.permit, blocked_proposal(reason, None))
            .unwrap();
        receipts.push((receipt.recorded, receipt.ready_for_verification));
        svc.finish_turn(&state, &sid, &turn.permit, TurnSettlement::default())
            .await;
    }
    assert_eq!(
        receipts,
        vec![
            (true, false),
            (true, false),
            (true, false),
            (true, false),
            (true, true)
        ]
    );
    {
        let captured_inputs = inputs.lock().unwrap();
        assert_eq!(captured_inputs.len(), 1, "只有第三次 ready 才送 verifier");
        assert!(captured_inputs[0].blocked_policy.is_some());
        assert_eq!(
            captured_inputs[0].proposal.status,
            GoalProposalStatus::Blocked
        );
    }

    let audit_counts: Vec<(String, i64)> = payloads(&state, &sid)
        .into_iter()
        .filter(|payload| payload.cause == GoalStateCause::TurnFinished)
        .map(|payload| {
            let audit = payload
                .blocked_audit
                .expect("turn_finished 携带 blockedAudit");
            (audit.fingerprint, audit.count)
        })
        .collect();
    assert_eq!(
        audit_counts,
        vec![
            ("repeated\nNeed credentials".to_string(), 1),
            ("repeated\nNeed credentials".to_string(), 2),
            ("repeated\nExternal outage".to_string(), 1),
            ("repeated\nExternal outage".to_string(), 2),
            ("repeated\nExternal outage".to_string(), 3),
        ]
    );
    let all = payloads(&state, &sid);
    let final_goal = all.last().unwrap().snapshot.goal.clone().unwrap();
    assert_eq!(final_goal.status, GoalStatus::Blocked);
    assert_eq!(final_goal.last_reason.as_deref(), Some("Blocked accepted"));
    assert_eq!(host.turn_count(), 5, "blocked 终态后不再续跑");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn authority阻断首次提案即可送验且理由校验严格() {
    let (state, sid, dir) = make("goal-rt-authority");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Ask the user");
    let turn = host.last_turn();
    let permit = turn.permit.clone();
    let err = svc
        .record_terminal_proposal(
            &state,
            &sid,
            &permit,
            blocked_proposal("   ", Some(GoalBlockerKind::Authority)),
        )
        .unwrap_err();
    assert!(err.contains("must not be empty"), "{err}");
    let receipt = svc
        .record_terminal_proposal(
            &state,
            &sid,
            &permit,
            blocked_proposal("Need the user's decision", Some(GoalBlockerKind::Authority)),
        )
        .unwrap();
    assert!(receipt.recorded && receipt.ready_for_verification);
    // 同一 turn 再提案：recorded=false，沿用已有 ready 值。
    let again = svc
        .record_terminal_proposal(&state, &sid, &permit, complete_proposal("other"))
        .unwrap();
    assert!(!again.recorded);
    assert!(again.ready_for_verification);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// stale permit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edit使旧permit失效且旧permit的操作全被拒() {
    let (state, sid, dir) = make("goal-rt-stale");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let created = create(&svc, &state, &sid, "Original objective");
    let goal = created.snapshot.goal.unwrap();
    let t1 = host.last_turn();
    let p1 = t1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));

    let edited = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Edit {
                objective: "New objective".to_string(),
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: 1,
            },
            false,
        )
        .unwrap();
    assert_eq!(edited.snapshot.goal.as_ref().unwrap().revision, 2);
    assert_eq!(
        host.preempt_reasons().last().map(String::as_str),
        Some("Goal edit")
    );
    assert_eq!(host.turn_count(), 2, "edit 后重新排了一次续跑");
    let t2 = host.last_turn();
    assert_eq!(t2.permit.revision, 2);
    // 旧续跑被 edit 失效时已交付，公告提交了旧正文 → 新正文触发一次更新提示。
    assert!(t2.objective_updated);

    let snapshot_before = svc.get_snapshot(&state, &sid).unwrap();
    let record_count_before = state.db.goal_state_records(&sid).unwrap().len();

    assert_eq!(
        svc.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
            .unwrap_err(),
        STALE_GOAL_TURN_MESSAGE
    );
    assert_eq!(
        svc.get_goal_for_worker(&state, &sid, &p1).unwrap_err(),
        STALE_GOAL_TURN_MESSAGE
    );
    assert_eq!(svc.get_verifier_feedback(&state, &sid, &p1), None);
    assert!(!svc.request_shell_wait(&state, &sid, &p1, "task-1"));
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;
    assert_eq!(
        svc.get_snapshot(&state, &sid).unwrap(),
        snapshot_before,
        "stale permit 的 finish_turn 不得改动状态"
    );
    assert_eq!(
        state.db.goal_state_records(&sid).unwrap().len(),
        record_count_before,
        "stale permit 的 finish_turn 不得写记录"
    );
    assert!(!svc.release_turn(&state, &sid, &turn_key_of(&t1), true));
    // 新 permit 仍可用。
    let worker = svc.get_goal_for_worker(&state, &sid, &t2.permit).unwrap();
    assert_eq!(worker.objective, "New objective");
    assert!(svc
        .permit_for_turn(&state, &sid, &turn_key_of(&t2))
        .is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// restore
// ---------------------------------------------------------------------------

#[test]
fn restore_读取最新记录并重播恢复cause() {
    let (state, sid, dir) = make("goal-rt-restore");
    let svc1 = GoalService::new();
    let created = create(&svc1, &state, &sid, "Restore me");
    let goal = created.snapshot.goal.unwrap();
    svc1.dispatch(
        &state,
        &sid,
        GoalControlRequest::Pause {
            expected_goal_id: goal.goal_id.clone(),
            expected_revision: 1,
            reason: Some("paused before restart".to_string()),
        },
        false,
    )
    .unwrap();

    let svc2 = GoalService::new();
    let events = install_listener(&svc2);
    let restored = svc2.restore(&state, &sid).unwrap();
    let restored_goal = restored.goal.clone().unwrap();
    assert_eq!(restored_goal.status, GoalStatus::Paused);
    assert_eq!(restored_goal.objective, "Restore me");
    assert_eq!(restored_goal.revision, 1);
    assert_eq!(
        restored_goal.last_reason.as_deref(),
        Some("paused before restart")
    );
    assert_eq!(restored.activity, GoalActivity::Idle);
    {
        let logged = events.lock().unwrap();
        assert_eq!(logged.len(), 1, "恢复重播一次");
        assert_eq!(logged[0].1, Some(GoalStateCause::Pause));
        assert_eq!(
            logged[0].0.goal.as_ref().unwrap().status,
            GoalStatus::Paused
        );
    }
    // 二次 restore 不重复广播。
    assert_eq!(svc2.restore(&state, &sid).unwrap(), restored);
    assert_eq!(events.lock().unwrap().len(), 1);
    // 惰性 restore：get_snapshot 直接读回。
    let svc3 = GoalService::new();
    assert_eq!(svc3.get_snapshot(&state, &sid).unwrap(), restored);
    // latest_goal_record 不创建运行时状态也能读到最新记录。
    let svc4 = GoalService::new();
    assert_eq!(
        svc4.latest_goal_record(&state, &sid)
            .map(|goal| goal.status),
        Some(GoalStatus::Paused)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restore_active_goal刷新updatedAt并由宿主续跑() {
    let (state, sid, dir) = make("goal-rt-restore-active");
    let svc1 = GoalService::new();
    let created = create(&svc1, &state, &sid, "Keep running");
    let original = created.snapshot.goal.unwrap();
    let before = now_ms();
    std::thread::sleep(std::time::Duration::from_millis(5));

    let svc2 = GoalService::new();
    let restored = svc2.restore(&state, &sid).unwrap();
    let goal = restored.goal.clone().unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
    assert!(
        goal.updated_at >= before.max(original.updated_at),
        "active goal 的 updatedAt 刷到恢复时刻"
    );
    assert_eq!(restored.activity, GoalActivity::Idle, "激活前是 idle");

    let host = FakeHost::new();
    svc2.bind_host(&state, &sid, host.clone());
    assert_eq!(host.turn_count(), 1, "绑定宿主后恢复中的 active goal 续跑");
    let turn = host.last_turn();
    assert_eq!(turn.permit.revision, 1);
    assert_eq!(turn.usage.as_ref().unwrap().tokens_used, 0);
    assert!(!turn.objective_updated);
    assert_eq!(
        svc2.get_snapshot(&state, &sid).unwrap().activity,
        GoalActivity::Running
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn restore_从verifier_reject恢复时把lastReason带给下一个续跑() {
    let (state, sid, dir) = make("goal-rt-restore-reject");
    let svc1 = GoalService::new();
    let host1 = FakeHost::new();
    svc1.bind_host(&state, &sid, host1.clone());
    create(&svc1, &state, &sid, "Continue after reject");
    let t1 = host1.last_turn();
    let p1 = t1.permit.clone();
    svc1.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_assistant(&state, &sid, &p1, "done", 0);
    insert_tool(&state, &sid, &p1, "write_file");
    svc1.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
        .unwrap();
    let inputs = captured();
    svc1.set_verifier_hook(verifier_rejecting(
        inputs.clone(),
        "Missing checks",
        Some(0),
    ));
    svc1.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;
    assert_eq!(
        causes(&state, &sid).last(),
        Some(&GoalStateCause::VerifierReject)
    );

    let svc2 = GoalService::new();
    let host2 = FakeHost::new();
    let restored = svc2.restore(&state, &sid).unwrap();
    assert_eq!(
        restored.goal.as_ref().unwrap().last_reason.as_deref(),
        Some("Missing checks")
    );
    svc2.bind_host(&state, &sid, host2.clone());
    assert_eq!(host2.turn_count(), 1);
    let turn = host2.last_turn();
    assert_eq!(
        turn.verifier_feedback.as_deref(),
        Some("Missing checks"),
        "cause=verifier_reject 恢复时把 lastReason 欠给下一个续跑"
    );
    assert_eq!(
        svc2.get_verifier_feedback(&state, &sid, &turn.permit)
            .as_deref(),
        Some("Missing checks")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restore_遇到不可解析记录进入粘性持久化不可用() {
    let (state, sid, dir) = make("goal-rt-restore-bad");
    state
        .db
        .append_goal_state_record(&sid, "bad-record-uuid", None, "{}", 0)
        .unwrap();
    let svc = GoalService::new();
    let err = svc.get_snapshot(&state, &sid).unwrap_err();
    assert!(
        matches!(&err, GoalRuntimeError::PersistenceUnavailable(message) if message.contains("bad-record-uuid")),
        "{err:?}"
    );
    // 粘性：第二次仍是同一个错，操作类调用同样被拒。
    assert!(matches!(
        svc.get_snapshot(&state, &sid),
        Err(GoalRuntimeError::PersistenceUnavailable(_))
    ));
    assert!(matches!(
        svc.dispatch(
            &state,
            &sid,
            GoalControlRequest::Create {
                objective: "x".to_string()
            },
            false
        ),
        Err(GoalRuntimeError::PersistenceUnavailable(_))
    ));
    assert!(svc.begin_turn(&state, &sid, "k").is_none());
    assert!(svc.permit_for_turn(&state, &sid, "k").is_none());
    let permit = GoalTurnPermit {
        goal_id: "g".to_string(),
        revision: 1,
        turn_id: "t".to_string(),
    };
    assert!(svc.get_goal_for_worker(&state, &sid, &permit).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn restore_把旧blockedAudit指纹规范化为repeated前缀() {
    let (state, sid, dir) = make("goal-rt-restore-audit");
    let svc1 = GoalService::new();
    let host1 = FakeHost::new();
    svc1.bind_host(&state, &sid, host1.clone());
    create(&svc1, &state, &sid, "Needs key");
    let t1 = host1.last_turn();
    let p1 = t1.permit.clone();
    svc1.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_tool(&state, &sid, &p1, "read_file");
    let receipt = svc1
        .record_terminal_proposal(&state, &sid, &p1, blocked_proposal("Need key", None))
        .unwrap();
    assert!(!receipt.ready_for_verification);
    svc1.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    let rows = state.db.goal_state_records(&sid).unwrap();
    let latest = rows.last().unwrap().clone();
    assert!(
        latest.payload.contains("repeated\\nNeed key"),
        "payload 应带 repeated 前缀指纹: {}",
        latest.payload
    );
    let patched = latest.payload.replace("repeated\\nNeed key", "\\nNeed key");
    state
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE goal_state_records SET payload=?1 WHERE uuid=?2",
            rusqlite::params![patched, latest.uuid],
        )
        .unwrap();

    let svc2 = GoalService::new();
    let host2 = FakeHost::new();
    svc2.restore(&state, &sid).unwrap();
    svc2.bind_host(&state, &sid, host2.clone());
    let t = host2.last_turn();
    svc2.mark_turn_delivered(&state, &sid, &turn_key_of(&t));
    insert_tool(&state, &sid, &t.permit, "read_file");
    let second = svc2
        .record_terminal_proposal(&state, &sid, &t.permit, blocked_proposal("Need key", None))
        .unwrap();
    assert!(
        !second.ready_for_verification,
        "规范化后同指纹应计到 count=2 而不是 1"
    );
    svc2.finish_turn(&state, &sid, &t.permit, TurnSettlement::default())
        .await;
    let t_next = host2.last_turn();
    svc2.mark_turn_delivered(&state, &sid, &turn_key_of(&t_next));
    let third = svc2
        .record_terminal_proposal(
            &state,
            &sid,
            &t_next.permit,
            blocked_proposal("Need key", None),
        )
        .unwrap();
    assert!(
        third.ready_for_verification,
        "规范化后第三轮同指纹应 ready（count=3）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// deferredCompletion / steer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn steer_把complete提案延后到下一个用户turn重检() {
    let (state, sid, dir) = make("goal-rt-deferred-a");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Finish the task");
    let p1_turn = host.last_turn();
    let p1 = p1_turn.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&p1_turn));
    insert_assistant(&state, &sid, &p1, "did it", 0);
    insert_tool(&state, &sid, &p1, "write_file");
    svc.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
        .unwrap();
    host.set_steer(true);
    let inputs = captured();
    svc.set_verifier_hook(verifier_accepting(
        inputs.clone(),
        "Verified after steer",
        Some(0),
    ));
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    // 延后：不送验、不终结，继续给一次续跑。
    assert!(inputs.lock().unwrap().is_empty());
    let mid = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(mid.goal.as_ref().unwrap().status, GoalStatus::Active);
    assert_eq!(mid.activity, GoalActivity::Running);
    assert_eq!(host.turn_count(), 2);
    assert!(svc.has_pending_steer_or_queued(&state, &sid));

    // steer 被消费；用户 turn 到达：先排队，释放当前续跑后 promote 给用户 turn。
    host.set_steer(false);
    let p2_turn = host.last_turn();
    let p2 = p2_turn.permit.clone();
    assert!(svc.begin_turn(&state, &sid, "user-turn-1").is_none());
    assert!(
        svc.has_pending_steer_or_queued(&state, &sid),
        "排队中的用户 turn 也算待处理"
    );
    assert!(svc.release_turn(&state, &sid, &turn_key_of(&p2_turn), true));
    let user_permit = svc
        .permit_for_turn(&state, &sid, "user-turn-1")
        .expect("用户 turn 应被 promote");
    assert_eq!(user_permit.revision, 1);
    assert_ne!(user_permit.turn_id, p2.turn_id);
    svc.mark_turn_delivered(&state, &sid, "user-turn-1");
    insert_user(&state, &sid, &user_permit, "also include the summary");
    insert_assistant(&state, &sid, &user_permit, "summary added", 0);
    svc.finish_turn(
        &state,
        &sid,
        &user_permit,
        TurnSettlement {
            interrupted_for_user_input: false,
            completed_user_turn: true,
        },
    )
    .await;

    {
        let captured_inputs = inputs.lock().unwrap();
        assert_eq!(captured_inputs.len(), 1);
        assert!(
            captured_inputs[0].recheck_after_steer,
            "deferredCompletion 以 recheckAfterSteer 重检"
        );
        assert_eq!(
            captured_inputs[0].current_turn_id.as_deref(),
            Some(user_permit.turn_id.as_str())
        );
    }
    let end = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(end.goal.unwrap().status, GoalStatus::Complete);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 验证期间到达的steer使accept延后终结() {
    let (state, sid, dir) = make("goal-rt-deferred-b");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Complete carefully");
    let t1 = host.last_turn();
    let p1 = t1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_assistant(&state, &sid, &p1, "done", 0);
    insert_tool(&state, &sid, &p1, "write_file");
    svc.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
        .unwrap();
    let host_for_hook = host.clone();
    let hook: GoalVerifierHook = Arc::new(move |_input| -> GoalVerifierFuture {
        let host = host_for_hook.clone();
        Box::pin(async move {
            // 验证器在飞时用户按了 Enter。
            host.set_steer(true);
            Ok(GoalVerificationResult {
                decision: GoalVerifierDecision::Accept,
                reason: "Verified".to_string(),
                total_token_count: Some(7),
            })
        })
    });
    svc.set_verifier_hook(hook);
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    let snap = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snap.goal.clone().unwrap();
    assert_eq!(
        goal.status,
        GoalStatus::Active,
        "steer 存在时 accept 不终结"
    );
    assert_eq!(goal.last_reason.as_deref(), Some("Verified"));
    assert_eq!(goal.tokens_used, 7, "verifier 用量仍记账");
    assert_eq!(snap.activity, GoalActivity::Running);
    assert_eq!(host.turn_count(), 2, "accept 后再给一次续跑 turn");
    let all = payloads(&state, &sid);
    assert_eq!(
        all.last().unwrap().cause,
        GoalStateCause::VerifierAccept,
        "没有写 complete 终态记录"
    );
    assert!(all
        .iter()
        .all(|payload| payload.cause != GoalStateCause::Complete));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// shell wait / objective_updated / pendingProposal / start failure
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shell_wait_在收尾时参与并把waitForShellId带给下一次续跑() {
    let (state, sid, dir) = make("goal-rt-shell");
    let svc = GoalService::new();
    let host = FakeHost::new();
    host.add_shell("task-42");
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Wait for the build");
    let t1 = host.last_turn();
    let p1 = t1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    assert!(!svc.request_shell_wait(&state, &sid, &p1, "unknown-task"));
    assert!(svc.request_shell_wait(&state, &sid, &p1, "task-42"));
    assert_eq!(
        svc.get_pending_shell_wait(&state, &sid).as_deref(),
        Some("task-42")
    );
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    assert_eq!(host.turn_count(), 2);
    let t2 = host.last_turn();
    assert_eq!(t2.wait_for_shell_id.as_deref(), Some("task-42"));
    assert!(!t2.wind_down);
    assert_eq!(
        svc.get_pending_shell_wait(&state, &sid),
        None,
        "收尾清掉 shell wait"
    );
    let snap = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snap.goal.as_ref().unwrap().clone();
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.no_progress_turns, None, "shell wait 轮不计无进展");
    assert_eq!(snap.activity, GoalActivity::Running);
    assert!(
        !svc.request_shell_wait(&state, &sid, &p1, "task-42"),
        "stale permit 不能再登记 shell wait"
    );

    // 有提案时 requestShellWait 被拒。
    svc.record_terminal_proposal(
        &state,
        &sid,
        &t2.permit,
        blocked_proposal("still waiting", None),
    )
    .unwrap();
    assert!(!svc.request_shell_wait(&state, &sid, &t2.permit, "task-42"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn objective_updated_按内容比较且未交付不提交公告() {
    let (state, sid, dir) = make("goal-rt-objective");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let created = create(&svc, &state, &sid, "Objective A");
    let goal = created.snapshot.goal.unwrap();

    let t1 = host.turn_at(0);
    assert!(!t1.objective_updated, "首次续跑不发一次性更新提示");
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_tool(&state, &sid, &t1.permit, "read_file");
    svc.finish_turn(&state, &sid, &t1.permit, TurnSettlement::default())
        .await;
    let t2 = host.turn_at(1);
    assert!(!t2.objective_updated);

    // edit：正文变了 → 下一轮 objective_updated=true。
    svc.dispatch(
        &state,
        &sid,
        GoalControlRequest::Edit {
            objective: "Objective B".to_string(),
            expected_goal_id: goal.goal_id.clone(),
            expected_revision: 1,
        },
        false,
    )
    .unwrap();
    let t3 = host.turn_at(2);
    assert!(t3.objective_updated);
    // 未交付就释放 → 公告不提交，下一个续跑仍带提示。
    assert!(svc.release_turn(&state, &sid, &turn_key_of(&t3), true));
    let t4 = host.turn_at(3);
    assert!(t4.objective_updated, "未交付的续跑不提交公告");
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t4));
    insert_tool(&state, &sid, &t4.permit, "read_file");
    svc.finish_turn(&state, &sid, &t4.permit, TurnSettlement::default())
        .await;
    let t5 = host.turn_at(4);
    assert!(!t5.objective_updated, "交付后正文未变不再提示");

    // edit 到同一正文（只涨 revision）：按内容比较不触发提示。
    svc.dispatch(
        &state,
        &sid,
        GoalControlRequest::Edit {
            objective: "Objective B".to_string(),
            expected_goal_id: goal.goal_id.clone(),
            expected_revision: 2,
        },
        false,
    )
    .unwrap();
    let t6 = host.turn_at(5);
    assert!(!t6.objective_updated, "正文没变不该发一次性提示");
    assert_eq!(t6.permit.revision, 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 无验证器时ready提案进入pending由宿主取走() {
    let (state, sid, dir) = make("goal-rt-pending");
    let svc = GoalService::new();
    svc.set_verifier_enabled(false);
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    create(&svc, &state, &sid, "Manual proposal");
    let t1 = host.last_turn();
    let p1 = t1.permit.clone();
    svc.mark_turn_delivered(&state, &sid, &turn_key_of(&t1));
    insert_tool(&state, &sid, &t1.permit, "read_file");
    svc.record_terminal_proposal(&state, &sid, &p1, complete_proposal("done"))
        .unwrap();
    svc.finish_turn(&state, &sid, &p1, TurnSettlement::default())
        .await;

    let snap = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(snap.activity, GoalActivity::Verifying);
    assert_eq!(host.turn_count(), 1);
    let pending = svc
        .take_pending_terminal_proposal(&state, &sid)
        .expect("提案应等待宿主手取");
    assert_eq!(pending.permit.turn_id, p1.turn_id);
    assert_eq!(pending.proposal.status, GoalProposalStatus::Complete);
    assert!(svc.take_pending_terminal_proposal(&state, &sid).is_none());
    // verifying 期间 begin_turn 把用户 turn 排进队列。
    assert!(svc.begin_turn(&state, &sid, "queued-user").is_none());
    assert!(svc.has_pending_steer_or_queued(&state, &sid));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 宿主启动失败回滚许可并解除绑定() {
    let (state, sid, dir) = make("goal-rt-start-failure");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let created = create(&svc, &state, &sid, "Objective");
    let goal = created.snapshot.goal.unwrap();
    host.set_panic_on_start(true);
    let edited = svc
        .dispatch(
            &state,
            &sid,
            GoalControlRequest::Edit {
                objective: "Objective 2".to_string(),
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: 1,
            },
            false,
        )
        .unwrap();
    let snap = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(snap.goal.as_ref().unwrap().revision, 2);
    assert_eq!(snap.activity, GoalActivity::Idle, "启动失败后没有在飞许可");
    assert_eq!(host.turn_count(), 1, "panic 的 turn 没有入队");
    // dispatch 返回的快照是回滚前的（上游同步抛出时 response 在回滚前构造）。
    assert_eq!(edited.snapshot.activity, GoalActivity::Running);

    // 宿主已被解除绑定；恢复不 panic 后需重新 bind 才会续跑。
    host.set_panic_on_start(false);
    svc.bind_host(&state, &sid, host.clone());
    assert_eq!(host.turn_count(), 2, "重新绑定后补上续跑");
    assert_eq!(host.last_turn().permit.revision, 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn forget_session_清内存态且惰性恢复仍可读回() {
    let (state, sid, dir) = make("goal-rt-forget");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let created = create(&svc, &state, &sid, "Forget me");
    let goal = created.snapshot.goal.unwrap();
    let pause_reason = "paused";
    svc.dispatch(
        &state,
        &sid,
        GoalControlRequest::Pause {
            expected_goal_id: goal.goal_id.clone(),
            expected_revision: 1,
            reason: Some(pause_reason.to_string()),
        },
        false,
    )
    .unwrap();
    let before = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(before.goal.as_ref().unwrap().status, GoalStatus::Paused);

    svc.forget_session(&state, &sid);
    // 内存态已清：重读走惰性 restore，结果与落库快照一致。
    let after = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(after, before);
    assert_eq!(
        after.goal.as_ref().unwrap().last_reason.as_deref(),
        Some(pause_reason),
        "惰性恢复从 goal_state_records 读回 paused + lastReason"
    );
    // 编译期：GoalService 可供宿主线程共享。
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<GoalService>();
    let _ = std::fs::remove_dir_all(&dir);
}
