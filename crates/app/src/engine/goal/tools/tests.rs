//! tools.rs 的行为级用例（从 tools.rs 内联模块原样搬出：断言与夹具一行未改）。

use super::*;
use std::collections::HashSet;
use std::path::PathBuf;

use super::super::continuation::GoalContinuationTurn;
use super::super::runtime::GoalTurnHost;

// -----------------------------------------------------------------------
// 夹具
// -----------------------------------------------------------------------

struct FakeHost {
    shells: Mutex<HashSet<String>>,
    turns: Mutex<Vec<GoalContinuationTurn>>,
}

impl FakeHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            shells: Mutex::new(HashSet::new()),
            turns: Mutex::new(Vec::new()),
        })
    }

    fn add_shell(&self, task_id: &str) {
        self.shells.lock().unwrap().insert(task_id.to_string());
    }

    fn last_turn(&self) -> GoalContinuationTurn {
        self.turns
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("期望已排定一个续跑 turn")
    }
}

impl GoalTurnHost for FakeHost {
    fn is_background_shell_running(&self, task_id: &str) -> bool {
        self.shells.lock().unwrap().contains(task_id)
    }

    fn start_goal_turn(&self, turn: GoalContinuationTurn) {
        self.turns.lock().unwrap().push(turn);
    }

    fn preempt_goal_turn(&self, _reason: &str) {}
}

fn make(tag: &str) -> (SharedState, String, PathBuf) {
    let (state, dir) = crate::test_support::state(tag);
    let session = state.db.create_session("D:/ws").expect("创建会话");
    (state, session.id, dir)
}

fn cleanup(session_id: &str, dir: &PathBuf) {
    clear_pending_goal_proposal(session_id);
    let _ = std::fs::remove_dir_all(dir);
}

fn create_goal(svc: &GoalService, state: &SharedState, sid: &str, objective: &str) -> GoalRecord {
    svc.dispatch(
        state,
        sid,
        GoalControlRequest::Create {
            objective: objective.to_string(),
        },
        false,
    )
    .expect("create 应成功")
    .snapshot
    .goal
    .expect("create 应产出 goal")
}

fn turn_key_of(turn: &GoalContinuationTurn) -> String {
    format!("goal-runtime:{}", turn.permit.turn_id)
}

/// 绑定 FakeHost + 建一个 active Goal；返回 (host, goal, 首个 Goal turn 的 turn_key)。
fn started_goal(
    svc: &GoalService,
    state: &SharedState,
    sid: &str,
    objective: &str,
) -> (Arc<FakeHost>, GoalRecord, String) {
    let host = FakeHost::new();
    svc.bind_host(state, sid, host.clone());
    let goal = create_goal(svc, state, sid, objective);
    let turn = host.last_turn();
    let key = turn_key_of(&turn);
    (host, goal, key)
}

fn pause_goal(svc: &GoalService, state: &SharedState, sid: &str, goal: &GoalRecord) {
    svc.dispatch(
        state,
        sid,
        GoalControlRequest::Pause {
            expected_goal_id: goal.goal_id.clone(),
            expected_revision: goal.revision,
            reason: None,
        },
        false,
    )
    .expect("pause 应成功");
}

fn output_json(result: &Value) -> Value {
    parse_output(result).unwrap_or_else(|| panic!("output 不是 JSON: {}", result["output"]))
}

fn ok(result: &Value) -> bool {
    result["ok"].as_bool().unwrap_or(false)
}

fn terminate(result: &Value) -> bool {
    result["terminateTurn"].as_bool().unwrap_or(false)
}

// -----------------------------------------------------------------------
// 工具定义
// -----------------------------------------------------------------------

/// 守：工具名清单唯一且顺序固定；`tool_defs(false)` 不含 propose_goal（上游只在
/// modelProposed != disabled 时注册它）；schema 字段/边界照 goal-tools.ts。
/// 反向对照：让 `tool_defs` 忽略 `model_proposed_allowed`，第二条断言红。
#[test]
fn 工具名与定义_禁用提案时不下发propose_goal() {
    assert_eq!(tool_names(), &[GET_GOAL, UPDATE_GOAL, PROPOSE_GOAL]);

    let all = tool_defs(true);
    let names: Vec<&str> = all.iter().map(|def| def.name.as_str()).collect();
    assert_eq!(names, vec![GET_GOAL, UPDATE_GOAL, PROPOSE_GOAL]);

    let get = &all[0];
    assert_eq!(
        get.parameters,
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    );

    let update = &all[1].parameters;
    assert_eq!(
        update["properties"]["status"]["enum"],
        json!(["complete", "blocked", "waiting"])
    );
    assert_eq!(update["properties"]["task_id"]["minLength"], json!(1));
    assert_eq!(update["properties"]["reason"]["minLength"], json!(1));
    assert_eq!(update["properties"]["reason"]["maxLength"], json!(8000));
    assert_eq!(
        update["properties"]["blockerKind"]["enum"],
        json!(["authority", "external", "repeated", "infeasible"])
    );
    assert_eq!(update["required"], json!(["status", "reason"]));
    assert_eq!(update["additionalProperties"], json!(false));
    assert!(
        all[1].description.contains("readyForVerification")
            && all[1].description.contains("repeated")
            && all[1].description.contains("waiting"),
        "update_goal 描述必须覆盖 verifier / repeated / waiting 规则"
    );

    let propose = &all[2].parameters;
    assert_eq!(
        propose["properties"]["objective"]["maxLength"],
        json!(PROPOSE_GOAL_OBJECTIVE_MAX_CHARACTERS)
    );
    assert_eq!(propose["required"], json!(["objective"]));
    assert_eq!(propose["additionalProperties"], json!(false));
    assert!(
        all[2].description.contains("1500") && all[2].description.contains("批准"),
        "propose_goal 描述要说明单行上限与用户批准"
    );

    let without_propose = tool_defs(false);
    let names: Vec<&str> = without_propose
        .iter()
        .map(|def| def.name.as_str())
        .collect();
    assert_eq!(names, vec![GET_GOAL, UPDATE_GOAL]);
}

// -----------------------------------------------------------------------
// get_goal
// -----------------------------------------------------------------------

/// 守：无 permit 且没有 Goal → `{active:false}`；`view` 旧参数被忽略；未知键被拒；
/// 未注册 service 的契约入口 `execute` 按无运行时降级（不 panic）。
/// 反向对照：把 `view` 加进 allowed 之外（拒绝旧参数），`view` 断言红。
#[test]
fn get_goal_无许可回active_false_旧参数忽略_未知键拒绝() {
    let (state, sid, dir) = make("goal-tools-get-unpermitted");
    let svc = GoalService::new();

    let result = execute_with_service(&svc, &state, &sid, None, GET_GOAL, &json!({}));
    assert!(ok(&result), "{result}");
    assert_eq!(output_json(&result), json!({"active": false}));
    assert_eq!(
        result["display"],
        "No active Goal is available for this turn."
    );

    // 废弃参数 view 接受并忽略。
    let result = execute_with_service(&svc, &state, &sid, None, GET_GOAL, &json!({"view": "full"}));
    assert!(ok(&result), "{result}");
    assert_eq!(output_json(&result), json!({"active": false}));

    // 未知键拒绝（additionalProperties:false）。
    let result = execute_with_service(&svc, &state, &sid, None, GET_GOAL, &json!({"bogus": 1}));
    assert!(!ok(&result));
    assert!(
        result["error"].as_str().unwrap().contains("bogus"),
        "{result}"
    );

    // 契约入口在未注册 service 时也不 panic，直接按无运行时回答。
    let result = execute(&state, &sid, Some("run-x"), GET_GOAL, &json!({}));
    assert!(ok(&result));
    assert_eq!(output_json(&result), json!({"active": false}));

    cleanup(&sid, &dir);
}

/// 守：有 permit 时回 `{active:true, snapshot, verifierFeedback?}`；display 为
/// `Active goal · revision N`；用另一个 turn_key 调（无 permit）则回到
/// `{active:false, lastGoal}`，且 lastGoal **不含 objective**（只留标量）。
/// 反向对照：把 lastGoal 换成整条 GoalRecord（含 objective），第一条断言红。
#[test]
fn get_goal_有许可与无许可的lastGoal() {
    let (state, sid, dir) = make("goal-tools-get-permitted");
    let svc = GoalService::new();
    let (_host, goal, turn_key) = started_goal(&svc, &state, &sid, "Ship the release notes");

    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some(turn_key.as_str()),
        GET_GOAL,
        &json!({}),
    );
    assert!(ok(&result), "{result}");
    let payload = output_json(&result);
    assert_eq!(payload["active"], json!(true));
    assert_eq!(payload["snapshot"]["goal"]["goalId"], json!(goal.goal_id));
    assert_eq!(
        payload["snapshot"]["goal"]["objective"],
        json!("Ship the release notes")
    );
    assert_eq!(
        result["display"],
        format!("Active goal · revision {}", goal.revision)
    );
    assert!(payload.get("verifierFeedback").is_none(), "无反馈时不写键");

    // 另一个 turn_key：没有这张许可的 permit → 回到 unpermitted 结果 + lastGoal。
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some("some-other-turn"),
        GET_GOAL,
        &json!({}),
    );
    assert!(ok(&result), "{result}");
    let payload = output_json(&result);
    assert_eq!(payload["active"], json!(false));
    let last_goal = payload["lastGoal"].as_object().expect("lastGoal 应为对象");
    assert!(
        last_goal.get("objective").is_none(),
        "lastGoal 不得携带 objective"
    );
    assert_eq!(last_goal["goalId"], json!(goal.goal_id));
    assert_eq!(last_goal["status"], json!("active"));
    assert_eq!(last_goal["turnCount"], json!(0));
    assert_eq!(last_goal["tokensUsed"], json!(0));
    assert_eq!(
        last_goal["tokenBudget"],
        json!(settings::TOKEN_BUDGET_DEFAULT)
    );
    assert_eq!(
        result["display"],
        "No Goal turn is permitted · last Goal active after 0 turns"
    );

    cleanup(&sid, &dir);
}

// -----------------------------------------------------------------------
// update_goal
// -----------------------------------------------------------------------

/// 守：无 permit 时回上游错误原文；值级校验逐条照 goal-tools.ts:432-440
///（waiting 必须 task_id 且不得带 blockerKind；非 waiting 不得带 task_id；
/// reason 用 validate_goal_proposal_reason）；schema 级拒绝未知键/枚举/类型。
/// 反向对照：把 waiting 的 blockerKind 检查删掉，对应断言红。
#[test]
fn update_goal_无许可与参数校验() {
    let (state, sid, dir) = make("goal-tools-update-validate");
    let svc = GoalService::new();

    // 无 permit。
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        None,
        UPDATE_GOAL,
        &json!({"status":"complete","reason":"done"}),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], "No active Goal is available for this turn");

    let (_host, _goal, turn_key) = started_goal(&svc, &state, &sid, "Ship it");
    let call = |args: Value| {
        execute_with_service(
            &svc,
            &state,
            &sid,
            Some(turn_key.as_str()),
            UPDATE_GOAL,
            &args,
        )
    };

    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"status": "waiting", "reason": "waiting"}),
            "Waiting requires a task_id and no blockerKind.",
        ),
        (
            json!({"status": "waiting", "task_id": "", "reason": "waiting"}),
            "Waiting requires a task_id and no blockerKind.",
        ),
        (
            json!({"status": "waiting", "task_id": "t1", "blockerKind": "external", "reason": "waiting"}),
            "Waiting requires a task_id and no blockerKind.",
        ),
        (
            json!({"status": "complete", "task_id": "t1", "reason": "done"}),
            "task_id is only valid for waiting.",
        ),
        (
            json!({"status": "complete", "reason": "   "}),
            "Goal proposal reason must not be empty",
        ),
        (
            json!({"status": "complete", "reason": "x".repeat(8001)}),
            "Goal proposal reason exceeds 8000 characters",
        ),
        (
            json!({"status": "done", "reason": "done"}),
            "status is required and must be one of: \"complete\", \"blocked\", \"waiting\".",
        ),
        (
            json!({"status": "complete"}),
            "reason is required and must be a string.",
        ),
        (
            json!({"status": "blocked", "reason": "r", "blockerKind": "bogus"}),
            "blockerKind must be one of: \"authority\", \"external\", \"repeated\", \"infeasible\".",
        ),
    ];
    for (args, expected) in &cases {
        let result = call(args.clone());
        assert!(!ok(&result), "应拒绝: {args} → {result}");
        assert_eq!(result["error"], *expected, "args={args}");
    }

    // 未知键拒绝；废弃的 evidenceRefs 被接受（落到正常的提案登记，不因旧键被拒）。
    let result = call(json!({"status": "complete", "reason": "done", "bogus": 1}));
    assert!(!ok(&result));
    assert!(
        result["error"].as_str().unwrap().contains("bogus"),
        "{result}"
    );

    let result = call(json!({"status": "complete", "reason": "done", "evidenceRefs": ["x"]}));
    assert!(ok(&result), "evidenceRefs 应被剥离接受: {result}");
    assert_eq!(output_json(&result)["proposalRecorded"], json!(true));

    cleanup(&sid, &dir);
}

/// 守：complete → ready 回执 `{proposalRecorded:true, readyForVerification:true,
/// goalLifecycleChanged:false, nextAction:<READY>}` + `terminateTurn:true` +
/// display 为 queued 原文；同一 turn 再提 → `proposalRecorded:false` 且 display
/// 为 already-recorded 原文（ready 沿用）；`goalLifecycleChanged` 恒 false。
/// 反向对照：把 `terminateTurn` 恒设 false，第一条断言红。
#[test]
fn update_goal_complete_ready回执与terminateTurn() {
    let (state, sid, dir) = make("goal-tools-update-ready");
    let svc = GoalService::new();
    let (_host, _goal, turn_key) = started_goal(&svc, &state, &sid, "Ship it");

    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some(turn_key.as_str()),
        UPDATE_GOAL,
        &json!({"status": "complete", "reason": "  Done and verified  "}),
    );
    assert!(ok(&result), "{result}");
    let payload = output_json(&result);
    assert_eq!(
        payload,
        json!({
            "proposalRecorded": true,
            "readyForVerification": true,
            "goalLifecycleChanged": false,
            "nextAction": NEXT_ACTION_READY,
        })
    );
    assert!(terminate(&result), "ready 时必须 terminateTurn");
    assert_eq!(result["display"], DISPLAY_QUEUED);
    // 这个工具绝不改 Goal 状态：记下提案后快照仍是 active。
    let snapshot = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(
        snapshot.goal.as_ref().map(|goal| goal.status),
        Some(GoalStatus::Active)
    );

    // 同一 turn 第二次提交：recorded=false，ready 沿用已有值（仍 terminateTurn）。
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some(turn_key.as_str()),
        UPDATE_GOAL,
        &json!({"status": "complete", "reason": "again"}),
    );
    assert!(ok(&result), "{result}");
    let payload = output_json(&result);
    assert_eq!(payload["proposalRecorded"], json!(false));
    assert_eq!(payload["readyForVerification"], json!(true));
    assert_eq!(payload["goalLifecycleChanged"], json!(false));
    assert_eq!(result["display"], DISPLAY_ALREADY_RECORDED);
    assert!(terminate(&result));

    cleanup(&sid, &dir);
}

/// 守：blocked 的 blockerKind 语义分流——authority / external / infeasible 首次即
/// readyForVerification；省略或 repeated 走阻断审计（首次 not ready、nextAction 为
/// CONTINUE、display 为 blocker-audit 原文、无 terminateTurn）。
/// 反向对照：把 omitted/repeated 也当成立即 ready，后两条断言红。
#[test]
fn update_goal_blocked的blockerKind分流() {
    let immediate = ["authority", "external", "infeasible"];
    for kind in immediate {
        let (state, sid, dir) = make(&format!("goal-tools-blocked-{kind}"));
        let svc = GoalService::new();
        let (_host, _goal, turn_key) = started_goal(&svc, &state, &sid, "Ship it");
        let result = execute_with_service(
            &svc,
            &state,
            &sid,
            Some(turn_key.as_str()),
            UPDATE_GOAL,
            &json!({"status": "blocked", "reason": "blocked evidence", "blockerKind": kind}),
        );
        assert!(ok(&result), "{kind}: {result}");
        let payload = output_json(&result);
        assert_eq!(payload["readyForVerification"], json!(true), "{kind}");
        assert_eq!(payload["nextAction"], NEXT_ACTION_READY, "{kind}");
        assert!(terminate(&result), "{kind}");
        assert_eq!(result["display"], DISPLAY_QUEUED, "{kind}");
        cleanup(&sid, &dir);
    }

    for kind in [None, Some("repeated")] {
        let tag = kind.unwrap_or("omitted");
        let (state, sid, dir) = make(&format!("goal-tools-blocked-{tag}"));
        let svc = GoalService::new();
        let (_host, _goal, turn_key) = started_goal(&svc, &state, &sid, "Ship it");
        let mut args = json!({"status": "blocked", "reason": "same blocker, same words"});
        if let Some(kind) = kind {
            args["blockerKind"] = json!(kind);
        }
        let result = execute_with_service(
            &svc,
            &state,
            &sid,
            Some(turn_key.as_str()),
            UPDATE_GOAL,
            &args,
        );
        assert!(ok(&result), "{tag}: {result}");
        let payload = output_json(&result);
        assert_eq!(payload["proposalRecorded"], json!(true), "{tag}");
        assert_eq!(payload["readyForVerification"], json!(false), "{tag}");
        assert_eq!(payload["nextAction"], NEXT_ACTION_CONTINUE, "{tag}");
        assert!(!terminate(&result), "{tag}: 未 ready 不得结束本轮");
        assert_eq!(result["display"], DISPLAY_AUDIT, "{tag}");
        cleanup(&sid, &dir);
    }
}

/// 守：waiting 成功回 qwen 文案 + terminateTurn + display，并在 runtime 记下 shell wait；
/// shell 不在跑（或已结束）时回上游错误原文且不记 wait。
/// 反向对照：把 `request_shell_wait(...)` 的返回值忽略、恒回成功，拒绝断言红。
#[test]
fn update_goal_waiting_成功与拒绝() {
    let (state, sid, dir) = make("goal-tools-waiting");
    let svc = GoalService::new();
    let (host, _goal, turn_key) = started_goal(&svc, &state, &sid, "Ship it");
    host.add_shell("task-1");

    // 未在跑的任务 → 上游错误原文。
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some(turn_key.as_str()),
        UPDATE_GOAL,
        &json!({"status": "waiting", "task_id": "task-missing", "reason": "wait for build"}),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], WAITING_UNAVAILABLE_ERROR);
    assert!(!terminate(&result));
    assert!(svc.get_pending_shell_wait(&state, &sid).is_none());

    // 在跑的任务 → 成功 + terminateTurn + 文案。
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some(turn_key.as_str()),
        UPDATE_GOAL,
        &json!({"status": "waiting", "task_id": "task-1", "reason": "wait for build"}),
    );
    assert!(ok(&result), "{result}");
    assert_eq!(result["output"], WAITING_LLM_CONTENT);
    assert_eq!(result["display"], "Waiting for background shell task-1");
    assert!(terminate(&result));
    assert_eq!(
        svc.get_pending_shell_wait(&state, &sid).as_deref(),
        Some("task-1")
    );

    cleanup(&sid, &dir);
}

// -----------------------------------------------------------------------
// propose_goal
// -----------------------------------------------------------------------

/// 守：objective 校验（非空 / ≤1500 码点 / 单行 / 闭键），校验失败时不调审批器。
/// 反向对照：删掉单行检查，含 `\n` 的用例变成功（并调了审批器）断言红。
#[test]
fn propose_goal_参数校验() {
    let (state, sid, dir) = make("goal-tools-propose-validate");
    let svc = GoalService::new();
    let called = std::cell::Cell::new(false);
    let approve = |_prompt: &ProposalPrompt| {
        called.set(true);
        true
    };
    let call = |args: Value| {
        execute_with_approval(
            &svc,
            &state,
            &sid,
            Some("run-1"),
            PROPOSE_GOAL,
            &args,
            Some(&approve),
        )
    };

    for (args, expected) in [
        (json!({}), "objective must be a non-empty string."),
        (
            json!({"objective": "   "}),
            "objective must be a non-empty string.",
        ),
        (
            json!({"objective": "x".repeat(1501)}),
            "objective must be at most 1500 characters.",
        ),
        (
            json!({"objective": "line one\nline two"}),
            "objective must be written on one line.",
        ),
    ] {
        let result = call(args);
        assert!(!ok(&result));
        assert_eq!(result["error"], expected);
    }
    let result = call(json!({"objective": "ok", "extra": true}));
    assert!(!ok(&result));
    assert!(result["error"].as_str().unwrap().contains("extra"));
    assert!(!called.get(), "校验失败不得进入审批");
    assert!(!has_pending_goal_proposal(&sid));

    cleanup(&sid, &dir);
}

/// 守：blocker 顺序与报文——disabled（goal_model_proposed=disabled）→ 无 turn →
/// 已有 pending → runtime 不可用 → 当前 active Goal（含 /goal edit、/goal set 提示）。
/// 反向对照：把 disabled 检查删掉，第一条断言变成 NO_TURN 报文而红。
#[test]
fn propose_goal_blocker顺序与报文() {
    // ① model_proposed disabled。
    let (state, sid, dir) = make("goal-tools-propose-disabled");
    let svc = GoalService::new();
    state
        .db
        .set_setting(settings::GOAL_MODEL_PROPOSED_KEY, "disabled")
        .unwrap();
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some("run-1"),
        PROPOSE_GOAL,
        &json!({"objective": "Ship it"}),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_DISABLED_MESSAGE);
    cleanup(&sid, &dir);

    // ② 无 turn。
    let (state, sid, dir) = make("goal-tools-propose-noturn");
    let svc = GoalService::new();
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        None,
        PROPOSE_GOAL,
        &json!({"objective": "Ship it"}),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_NO_TURN_MESSAGE);
    cleanup(&sid, &dir);

    // ③ 已有 pending。
    let (state, sid, dir) = make("goal-tools-propose-pending");
    let svc = GoalService::new();
    assert!(set_pending_goal_proposal(
        &sid,
        PendingGoalProposal {
            objective: "old".to_string(),
            reviewed_goal: None,
            turn_key: "run-0".to_string(),
        }
    ));
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some("run-1"),
        PROPOSE_GOAL,
        &json!({"objective": "Ship it"}),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_PENDING_MESSAGE);
    cleanup(&sid, &dir);

    // ④ runtime 不可用：运行时不传（None）→ 契约入口未注册 service 同样如此。
    let (state, sid, dir) = make("goal-tools-propose-no-runtime");
    let result = execute(
        &state,
        &sid,
        Some("run-1"),
        PROPOSE_GOAL,
        &json!({"objective": "Ship it"}),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_UNAVAILABLE_MESSAGE);
    cleanup(&sid, &dir);

    // ⑤ 当前 Goal 仍 active → 报文含 /goal edit 与 /goal set 提示。
    let (state, sid, dir) = make("goal-tools-propose-active");
    let svc = GoalService::new();
    let _ = started_goal(&svc, &state, &sid, "Already running");
    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some("run-2"),
        PROPOSE_GOAL,
        &json!({"objective": "Ship it"}),
    );
    assert!(!ok(&result));
    let error = result["error"].as_str().unwrap();
    assert!(
        error.contains("A Goal is already active (revision 1)"),
        "{error}"
    );
    assert!(error.contains("/goal edit <objective>"), "{error}");
    assert!(error.contains("/goal set <objective>"), "{error}");
    cleanup(&sid, &dir);
}

/// 守：批准 → 只停 pending、不 dispatch Goal（库无 goal_state_records）、回上游
/// approved:true JSON + next 文案 + display；pending 绑定 turn_key（别的 turn 取不走）；
/// 同一会话再提被 PENDING 报文拒绝。
/// 反向对照：把 `set_pending_goal_proposal` 换成立即 dispatch Create，records 断言红。
#[test]
fn propose_goal_批准_只记pending不dispatch() {
    let (state, sid, dir) = make("goal-tools-propose-approved");
    let svc = GoalService::new();
    let seen = Mutex::new(Vec::<ProposalPrompt>::new());
    let approve = |prompt: &ProposalPrompt| {
        seen.lock().unwrap().push(prompt.clone());
        true
    };
    let objective = "Ship the release notes with checked output";

    let result = execute_with_approval(
        &svc,
        &state,
        &sid,
        Some("run-1"),
        PROPOSE_GOAL,
        &json!({"objective": format!("  {objective}  ")}),
        Some(&approve),
    );
    assert!(ok(&result), "{result}");
    let payload = output_json(&result);
    assert_eq!(
        payload,
        json!({
            "approved": true,
            "objective": objective,
            "next": PROPOSE_GOAL_APPROVED_NEXT,
        }),
        "无现有 Goal 时不得写 replacesGoalId"
    );
    assert_eq!(result["display"], format!("Goal approved · {objective}"));

    let prompts = seen.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].objective, objective);
    assert!(prompts[0].headline.starts_with("把它设为本次会话的 Goal？"));
    assert_eq!(
        prompts[0].prompt,
        format!("{}\n\n{objective}", prompts[0].headline)
    );
    drop(prompts);

    // 只停 pending：运行时的 Goal 未被创建，库无记录。
    assert!(svc.get_snapshot(&state, &sid).unwrap().goal.is_none());
    assert!(state.db.goal_state_records(&sid).unwrap().is_empty());

    let pending = pending_goal_proposal(&sid).expect("应已记 pending");
    assert_eq!(pending.objective, objective);
    assert_eq!(pending.turn_key, "run-1");
    assert_eq!(pending.reviewed_goal, None);

    // 归属校验：别的 turn 取不走、仍留在表里。
    assert!(take_pending_goal_proposal(&sid, "other-turn").is_none());
    assert!(has_pending_goal_proposal(&sid));

    // 同会话再提 → PENDING 报文（不再问审批器）。
    let result = execute_with_approval(
        &svc,
        &state,
        &sid,
        Some("run-1"),
        PROPOSE_GOAL,
        &json!({"objective": "another"}),
        Some(&approve),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_PENDING_MESSAGE);
    assert_eq!(seen.lock().unwrap().len(), 1);

    // 归属相符才取走。
    let taken = take_pending_goal_proposal(&sid, "run-1").expect("owner 可取走");
    assert_eq!(taken.objective, objective);
    assert!(!has_pending_goal_proposal(&sid));

    cleanup(&sid, &dir);
}

/// 守：拒绝 → 不记录 pending、回未批准报文；审批通道未注入 → 失败关闭（也不记 pending）。
/// 反向对照：把 `None` 分支当成批准，APPROVAL_UNAVAILABLE 断言红。
#[test]
fn propose_goal_拒绝与未接线审批都不记录() {
    let (state, sid, dir) = make("goal-tools-propose-declined");
    let svc = GoalService::new();

    let decline = |_prompt: &ProposalPrompt| false;
    let result = execute_with_approval(
        &svc,
        &state,
        &sid,
        Some("run-1"),
        PROPOSE_GOAL,
        &json!({"objective": "Ship it"}),
        Some(&decline),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_NOT_APPROVED_MESSAGE);
    assert!(!has_pending_goal_proposal(&sid));

    let result = execute_with_service(
        &svc,
        &state,
        &sid,
        Some("run-1"),
        PROPOSE_GOAL,
        &json!({"objective": "Ship it"}),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_APPROVAL_UNAVAILABLE_MESSAGE);
    assert!(!has_pending_goal_proposal(&sid));
    assert!(svc.get_snapshot(&state, &sid).unwrap().goal.is_none());

    cleanup(&sid, &dir);
}

/// 守：对已停止（paused）Goal 提案允许、headline 说明是替换、payload 带
/// replacesGoalId、reviewedGoal 记下当时版本；确认框开着时 Goal 被改版 → 批准后
/// 回 CHANGED 报文且不记 pending。
/// 反向对照：去掉批准后的 `matches_reviewed_goal` 核对，改版用例会错误地记 pending 而红。
#[test]
fn propose_goal_替换已停止目标与批准期间变更() {
    // ① 允许替换 paused Goal，记下 reviewedGoal 与 replacesGoalId。
    let (state, sid, dir) = make("goal-tools-propose-replace");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let goal = create_goal(&svc, &state, &sid, "Old objective");
    pause_goal(&svc, &state, &sid, &goal);

    let seen = Mutex::new(Vec::<ProposalPrompt>::new());
    let approve = |prompt: &ProposalPrompt| {
        seen.lock().unwrap().push(prompt.clone());
        true
    };
    let result = execute_with_approval(
        &svc,
        &state,
        &sid,
        Some("run-2"),
        PROPOSE_GOAL,
        &json!({"objective": "New objective"}),
        Some(&approve),
    );
    assert!(ok(&result), "{result}");
    let payload = output_json(&result);
    assert_eq!(payload["approved"], json!(true));
    assert_eq!(payload["objective"], json!("New objective"));
    assert_eq!(payload["replacesGoalId"], json!(goal.goal_id));
    assert_eq!(payload["next"], json!(PROPOSE_GOAL_APPROVED_NEXT));
    let prompts = seen.lock().unwrap();
    assert!(
        prompts[0].headline.starts_with("替换当前 paused 的 Goal"),
        "{}",
        prompts[0].headline
    );
    drop(prompts);
    let pending = pending_goal_proposal(&sid).expect("应记 pending");
    assert_eq!(
        pending.reviewed_goal,
        Some(GoalExpectedVersion {
            goal_id: goal.goal_id.clone(),
            revision: goal.revision,
        })
    );

    // apply 后得到替换的新 Goal（旧 goal_id 换新、revision 归 1、objective 变更）。
    let outcome = apply_pending_goal_proposal(&svc, &state, &sid);
    match outcome {
        ApplyOutcome::Applied(next) => {
            assert_eq!(next.objective, "New objective");
            assert_ne!(next.goal_id, goal.goal_id);
            assert_eq!(next.revision, 1);
            assert_eq!(next.status, GoalStatus::Active);
        }
        other => panic!("期望 Applied，得到 {other:?}"),
    }
    assert!(!has_pending_goal_proposal(&sid));
    assert_eq!(
        apply_pending_goal_proposal(&svc, &state, &sid),
        ApplyOutcome::None
    );
    cleanup(&sid, &dir);

    // ② 批准期间 Goal 被 edit（版本变了）→ 批准后回 CHANGED，且不记 pending。
    let (state, sid, dir) = make("goal-tools-propose-changed");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let goal = create_goal(&svc, &state, &sid, "Old objective");
    pause_goal(&svc, &state, &sid, &goal);
    let approve_and_edit = |_prompt: &ProposalPrompt| {
        svc.dispatch(
            &state,
            &sid,
            GoalControlRequest::Edit {
                objective: "Edited during dialog".to_string(),
                expected_goal_id: goal.goal_id.clone(),
                expected_revision: goal.revision,
            },
            false,
        )
        .expect("dialog 期间 edit 应成功");
        true
    };
    let result = execute_with_approval(
        &svc,
        &state,
        &sid,
        Some("run-3"),
        PROPOSE_GOAL,
        &json!({"objective": "New objective"}),
        Some(&approve_and_edit),
    );
    assert!(!ok(&result));
    assert_eq!(result["error"], PROPOSE_GOAL_CHANGED_MESSAGE);
    assert!(!has_pending_goal_proposal(&sid));
    cleanup(&sid, &dir);
}

// -----------------------------------------------------------------------
// apply_pending_goal_proposal
// -----------------------------------------------------------------------

/// 守：无目标时 apply → create 新 Goal（cause=create），pending 被消费；再调返回 None。
/// 反向对照：让 apply 走 replace 分支（无 current 时 dispatch 不带版本）会失败/不产出，
/// 断言红。
#[test]
fn apply_pending_create_无目标() {
    let (state, sid, dir) = make("goal-tools-apply-create");
    let svc = GoalService::new();
    assert!(set_pending_goal_proposal(
        &sid,
        PendingGoalProposal {
            objective: "  Ship it  ".to_string(),
            reviewed_goal: None,
            turn_key: "run-1".to_string(),
        }
    ));
    let outcome = apply_pending_goal_proposal(&svc, &state, &sid);
    match outcome {
        ApplyOutcome::Applied(goal) => {
            assert_eq!(goal.objective, "Ship it");
            assert_eq!(goal.status, GoalStatus::Active);
            assert_eq!(goal.revision, 1);
            assert_eq!(goal.token_budget, Some(settings::TOKEN_BUDGET_DEFAULT));
        }
        other => panic!("期望 Applied，得到 {other:?}"),
    }
    assert!(!has_pending_goal_proposal(&sid));
    assert_eq!(
        apply_pending_goal_proposal(&svc, &state, &sid),
        ApplyOutcome::None
    );
    assert_eq!(state.db.goal_state_records(&sid).unwrap().len(), 1);
    cleanup(&sid, &dir);
}

/// 守：apply 的三条「changed」路径——当前 active（专用报文）、reviewed 版本不匹配
/// （PROPOSE_GOAL_CHANGED_MESSAGE）、reviewed=Some 但当前已无 Goal；以及
/// 持久化不可用 → Unavailable。
/// 反向对照：把 active 检查删掉，第一条断言变成 CHANGED 而红。
#[test]
fn apply_pending_changed与unavailable() {
    // ① 当前 active → changed（专用文案带 revision）。
    let (state, sid, dir) = make("goal-tools-apply-active");
    let svc = GoalService::new();
    let goal = create_goal(&svc, &state, &sid, "Running");
    assert!(set_pending_goal_proposal(
        &sid,
        PendingGoalProposal {
            objective: "New".to_string(),
            reviewed_goal: Some(GoalExpectedVersion {
                goal_id: goal.goal_id.clone(),
                revision: goal.revision,
            }),
            turn_key: "run-1".to_string(),
        }
    ));
    let outcome = apply_pending_goal_proposal(&svc, &state, &sid);
    assert_eq!(
        outcome,
        ApplyOutcome::Changed(
            "A Goal became active (revision 1) before the approved proposal could be set."
                .to_string()
        )
    );
    cleanup(&sid, &dir);

    // ② reviewed=Some(rev 1) 但当前是 rev 2（pause 后 edit 涨版）→ CHANGED。
    let (state, sid, dir) = make("goal-tools-apply-mismatch");
    let svc = GoalService::new();
    let host = FakeHost::new();
    svc.bind_host(&state, &sid, host.clone());
    let goal = create_goal(&svc, &state, &sid, "Old");
    pause_goal(&svc, &state, &sid, &goal);
    svc.dispatch(
        &state,
        &sid,
        GoalControlRequest::Edit {
            objective: "Edited".to_string(),
            expected_goal_id: goal.goal_id.clone(),
            expected_revision: 1,
        },
        false,
    )
    .unwrap();
    assert!(set_pending_goal_proposal(
        &sid,
        PendingGoalProposal {
            objective: "New".to_string(),
            reviewed_goal: Some(GoalExpectedVersion {
                goal_id: goal.goal_id.clone(),
                revision: 1,
            }),
            turn_key: "run-1".to_string(),
        }
    ));
    assert_eq!(
        apply_pending_goal_proposal(&svc, &state, &sid),
        ApplyOutcome::Changed(PROPOSE_GOAL_CHANGED_MESSAGE.to_string())
    );
    cleanup(&sid, &dir);

    // ③ reviewed=Some 但当前已无 Goal → CHANGED。
    let (state, sid, dir) = make("goal-tools-apply-missing");
    let svc = GoalService::new();
    assert!(set_pending_goal_proposal(
        &sid,
        PendingGoalProposal {
            objective: "New".to_string(),
            reviewed_goal: Some(GoalExpectedVersion {
                goal_id: "gone".to_string(),
                revision: 1,
            }),
            turn_key: "run-1".to_string(),
        }
    ));
    assert_eq!(
        apply_pending_goal_proposal(&svc, &state, &sid),
        ApplyOutcome::Changed(PROPOSE_GOAL_CHANGED_MESSAGE.to_string())
    );
    cleanup(&sid, &dir);

    // ④ 最新记录不可解析 → 粘性 PersistenceUnavailable → apply 回 Unavailable。
    let (state, sid, dir) = make("goal-tools-apply-unavailable");
    let svc = GoalService::new();
    state
        .db
        .append_goal_state_record(&sid, "bad-record-uuid", None, "{}", 0)
        .unwrap();
    assert!(set_pending_goal_proposal(
        &sid,
        PendingGoalProposal {
            objective: "New".to_string(),
            reviewed_goal: None,
            turn_key: "run-1".to_string(),
        }
    ));
    match apply_pending_goal_proposal(&svc, &state, &sid) {
        ApplyOutcome::Unavailable(message) => {
            assert!(message.contains("bad-record-uuid"), "{message}")
        }
        other => panic!("期望 Unavailable，得到 {other:?}"),
    }
    cleanup(&sid, &dir);
}

/// 守：pending 表的容量上限与 clear；take/apply 取走后不残留。
/// 反向对照：把上限检查删掉，第 257 条会被接受而红。
/// 守：pending 表的容量上限与 clear；满了**拒绝**新提案（不驱逐已有）、清空后恢复可写。
/// 并发安全写法：别的用例可能同时持有 0~几 条，所以不假设表从空开始——一直插到第一次
/// 被拒为止，再断言「插成功的数量 ≤ 上限且确实发生了拒绝」。
/// 反向对照：把上限检查删掉，`refused` 恒 false，第一条断言红。
#[test]
fn pending表_有上限且clear可清() {
    let proposal = || PendingGoalProposal {
        objective: "x".to_string(),
        reviewed_goal: None,
        turn_key: "run".to_string(),
    };
    let mut inserted = Vec::new();
    let mut refused = false;
    for index in 0..MAX_PENDING_GOAL_PROPOSALS + 16 {
        let sid = format!("goal-tools-capacity-{index}");
        if set_pending_goal_proposal(&sid, proposal()) {
            inserted.push(sid);
        } else {
            refused = true;
            break;
        }
    }
    assert!(refused, "pending 表必须在某个上限处拒绝新提案");
    assert!(
        inserted.len() <= MAX_PENDING_GOAL_PROPOSALS,
        "接受到的数量不得超过上限: {}",
        inserted.len()
    );

    let overflow = "goal-tools-capacity-overflow".to_string();
    assert!(
        !set_pending_goal_proposal(&overflow, proposal()),
        "表满时溢出提案必须被拒"
    );
    assert!(!has_pending_goal_proposal(&overflow));

    for sid in &inserted {
        clear_pending_goal_proposal(sid);
    }
    assert!(set_pending_goal_proposal(&overflow, proposal()));
    clear_pending_goal_proposal(&overflow);
    assert!(!has_pending_goal_proposal(&overflow));
}
