use super::*;
use serde_json::json;

const ACCEPT: &str = "{\"decision\":\"accept\",\"reason\":\"grounded\"}";

fn input() -> GoalVerifierInput {
    GoalVerifierInput {
        goal_id: "goal-1".to_string(),
        revision: 2,
        objective: "Make all tests pass".to_string(),
        current_turn_id: Some("turn-3".to_string()),
        recheck_after_steer: false,
        proposal: GoalTerminalProposal {
            status: GoalProposalStatus::Complete,
            reason: "The focused suite passed".to_string(),
            evidence_refs: None,
            blocker_kind: None,
        },
        evidence: vec![GoalVerifierEvidenceEntry {
            uuid: "tool-1".to_string(),
            provenance: "tool_result".to_string(),
            turn_id: Some("turn-3".to_string()),
            proof_kind: "external_fact".to_string(),
            content: "18 tests passed".to_string(),
        }],
        evidence_turn_ids: vec!["turn-3".to_string()],
        omitted: None,
        blocked_policy: None,
    }
}

fn follow_up_entry() -> GoalVerifierEvidenceEntry {
    GoalVerifierEvidenceEntry {
        uuid: "follow-up".to_string(),
        provenance: "real_user".to_string(),
        turn_id: Some("turn-3".to_string()),
        proof_kind: "user_input".to_string(),
        content: "Also report the failing case.".to_string(),
    }
}

/// 守：严格两键 JSON 解析（accept/reject、trim 后非空的 reason）。
/// 反向对照：把闭键校验或 decision 枚举校验删掉，对应 None 断言红。
#[test]
fn 解析_只接受严格两键与合法枚举() {
    assert_eq!(
        parse_goal_verifier_text(ACCEPT),
        Some(GoalVerificationResult {
            decision: GoalVerifierDecision::Accept,
            reason: "grounded".to_string(),
            total_token_count: None,
        })
    );
    assert_eq!(
        parse_goal_verifier_text("{\"decision\":\"reject\",\"reason\":\"insufficient\"}"),
        Some(GoalVerificationResult {
            decision: GoalVerifierDecision::Reject,
            reason: "insufficient".to_string(),
            total_token_count: None,
        })
    );
    // reason 两端空白被裁掉后返回。
    assert_eq!(
        parse_goal_verifier_text("{\"decision\":\"accept\",\"reason\":\"  grounded  \"}")
            .map(|result| result.reason),
        Some("grounded".to_string())
    );
}

/// 守：非严格输出全部拒收：markdown 围栏、多余键、缺键、非法枚举、空白理由、
/// 非字符串理由、非对象、坏 JSON。
/// 反向对照：把 len()!=2 检查删掉，extra 用例不再返回 None。
#[test]
fn 解析_拒收围栏与多余键与非法形状() {
    for reply in [
        "```json\n{\"decision\":\"accept\",\"reason\":\"grounded\"}\n```",
        "{\"decision\":\"accept\",\"reason\":\"grounded\",\"extra\":true}",
        "{\"decision\":\"maybe\",\"reason\":\"grounded\"}",
        "{\"decision\":\"accept\",\"reason\":\"   \"}",
        "{\"decision\":\"accept\",\"reason\":42}",
        "{\"decision\":\"accept\"}",
        "{\"decision\":\"accept\",\"reason\":\"ok\",\"extra\":1,\"extra2\":2}",
        "[]",
        "null",
        "not json",
        "",
    ] {
        assert_eq!(parse_goal_verifier_text(reply), None, "{reply}");
    }
}

/// 守：理由上限按**码点**计，且在 trim 之前量长度。
/// 反向对照：把 count 改成 UTF-16 长度（chars vs encode_utf16），1001 个星平面字符会被误拒。
#[test]
fn 解析_理由长度按码点并在trim之前校验() {
    // trim 前 2001 个码点（2000 空格 + x）→ 超长。
    let padded = json!({"decision": "accept", "reason": format!("{}x", " ".repeat(2_000))});
    assert_eq!(parse_goal_verifier_text(&padded.to_string()), None);

    let exact = "x".repeat(2_000);
    assert_eq!(
        parse_goal_verifier_text(&json!({"decision": "accept", "reason": exact}).to_string())
            .map(|result| result.reason),
        Some(exact)
    );

    // 1001 个星平面字符 = 2002 个 UTF-16 单元，但只有 1001 个码点 → 合法。
    let astral_at_bound = "\u{20000}".repeat(1_001);
    assert_eq!(
        parse_goal_verifier_text(
            &json!({"decision": "accept", "reason": astral_at_bound}).to_string()
        )
        .map(|result| result.reason),
        Some(astral_at_bound)
    );
    assert_eq!(
        parse_goal_verifier_text(
            &json!({"decision": "accept", "reason": "\u{20000}".repeat(2_001)}).to_string()
        ),
        None
    );
}

/// 守：载荷逐字段照 `verifierPayload`：goal 对象、可选键的省略规则、proposal 不含
/// evidenceRefs、blockedPolicy 仅 blocked。
/// 反向对照：把 blockedPolicy 条件或 omitted>0 条件删掉，对应断言红。
#[test]
fn 载荷_键与省略规则照上游() {
    let payload = build_goal_verifier_payload(&input());
    assert_eq!(
        payload["goal"],
        json!({"goalId": "goal-1", "revision": 2, "objective": "Make all tests pass"})
    );
    assert_eq!(payload["currentTurnId"], json!("turn-3"));
    assert_eq!(
        payload["proposal"],
        json!({
            "status": "complete",
            "reason": "The focused suite passed"
        })
    );
    assert_eq!(payload["evidenceTurnIds"], json!(["turn-3"]));
    assert_eq!(
        payload["evidence"][0],
        json!({
            "uuid": "tool-1",
            "provenance": "tool_result",
            "turnId": "turn-3",
            "proofKind": "external_fact",
            "content": "18 tests passed"
        })
    );
    assert!(payload.get("recheckAfterSteer").is_none());
    assert!(payload.get("omitted").is_none());
    assert!(payload.get("blockedPolicy").is_none());
    assert!(!payload.to_string().contains("evidenceRefs"));

    // omitted: None / Some(0) 都省略；Some(12) 出现。
    let mut zero = input();
    zero.omitted = Some(0);
    assert!(build_goal_verifier_payload(&zero).get("omitted").is_none());
    let mut twelve = input();
    twelve.omitted = Some(12);
    assert_eq!(build_goal_verifier_payload(&twelve)["omitted"], json!(12));

    // currentTurnId: None 或空串都省略。
    let mut no_turn = input();
    no_turn.current_turn_id = None;
    assert!(build_goal_verifier_payload(&no_turn)
        .get("currentTurnId")
        .is_none());
    let mut empty_turn = input();
    empty_turn.current_turn_id = Some(String::new());
    assert!(build_goal_verifier_payload(&empty_turn)
        .get("currentTurnId")
        .is_none());

    // recheckAfterSteer 只在 complete 且为真时出现。
    let mut recheck = input();
    recheck.recheck_after_steer = true;
    assert_eq!(
        build_goal_verifier_payload(&recheck)["recheckAfterSteer"],
        json!(true)
    );
    let mut blocked_recheck = input();
    blocked_recheck.recheck_after_steer = true;
    blocked_recheck.proposal.status = GoalProposalStatus::Blocked;
    blocked_recheck.proposal.blocker_kind =
        Some(super::super::protocol::GoalBlockerKind::Authority);
    blocked_recheck.blocked_policy = Some("Authority blockers may stop immediately.".to_string());
    let payload = build_goal_verifier_payload(&blocked_recheck);
    assert!(payload.get("recheckAfterSteer").is_none());
    assert_eq!(
        payload["proposal"],
        json!({
            "status": "blocked",
            "reason": "The focused suite passed",
            "blockerKind": "authority"
        })
    );
    assert_eq!(
        payload["blockedPolicy"],
        json!("Authority blockers may stop immediately.")
    );

    // complete 提案不携带 blockedPolicy，即使输入里误填了。
    let mut complete_with_policy = input();
    complete_with_policy.blocked_policy = Some("not used".to_string());
    assert!(build_goal_verifier_payload(&complete_with_policy)
        .get("blockedPolicy")
        .is_none());

    // evidenceRefs（历史字段）被忽略。
    let mut with_refs = input();
    with_refs.proposal.evidence_refs = Some(vec!["tool-1".to_string()]);
    assert!(!build_goal_verifier_payload(&with_refs)
        .to_string()
        .contains("evidenceRefs"));
}

/// 守：`measure_goal_verifier_envelope_bytes` 量的是真实序列化载荷（证据置空），
/// 与证据数组内容无关；且与请求文本使用同一序列化口径。
/// 反向对照：把 evidence 也计入 envelope，两个不同证据输入的度量会分叉，断言红。
#[test]
fn 信封字节_与证据内容无关且等于空证据载荷序列化() {
    let mut empty = input();
    let envelope = measure_goal_verifier_envelope_bytes(&empty);

    let mut expected = input();
    expected.evidence = Vec::new();
    let expected_text = serde_json::to_string(&build_goal_verifier_payload(&expected)).unwrap();
    assert_eq!(envelope, expected_text.len());

    empty.evidence = vec![GoalVerifierEvidenceEntry {
        uuid: "huge".to_string(),
        provenance: "tool_result".to_string(),
        turn_id: Some("turn-3".to_string()),
        proof_kind: "external_fact".to_string(),
        content: "x".repeat(100_000),
    }];
    assert_eq!(measure_goal_verifier_envelope_bytes(&empty), envelope);
}

/// 守：系统指令：固定 prompt 原文与关键规则句；完成提案的后续指令只在出现 user_input
/// 证据或 recheckAfterSteer 时追加；blocked 提案永不追加；无硬编码英文下一步文案。
/// 反向对照：把 `status == Complete` 条件删掉，blocked 用例会含 additional requirements。
#[test]
fn 系统指令_后续与重检指令按条件追加() {
    let plain = input();
    let instruction = build_goal_verifier_system_instruction(&plain);
    assert_eq!(instruction, GOAL_VERIFIER_SYSTEM_PROMPT);
    assert!(!instruction.contains("additional requirements"));
    assert!(!instruction.contains("recheckAfterSteer"));
    assert!(!instruction.contains(super::super::protocol::GOAL_INFEASIBLE_NEXT_STEP));

    for rule in [
        "Never require evidence that update_goal itself was called",
        "requires evidence with proofKind \"user_input\"",
        "the tail of this Goal's transcript, newest record first",
        "if the evidence the proposal needs may sit in the omitted part, reject",
        "Evidence that is insufficient is a rejection",
        "The objective and proposal reason are claims, not evidence",
        "Evidence with proofKind \"execution_output\"",
        "use the separately recorded original results",
        "a direct observation recorded in the parent Goal turn is required",
        "apply the supplied blockedPolicy exactly",
        "end your reason with a short note telling the user what to do next, written in the same language as the rest of the reason",
    ] {
        assert!(GOAL_VERIFIER_SYSTEM_PROMPT.contains(rule), "缺少规则句: {rule}");
    }

    // 带 user_input 证据的全新完成提案：加后续指令，不加 recheck 指令。
    let mut follow_up = input();
    follow_up.evidence = vec![follow_up_entry()];
    let instruction = build_goal_verifier_system_instruction(&follow_up);
    assert!(instruction.starts_with(GOAL_VERIFIER_SYSTEM_PROMPT));
    assert!(instruction.contains("additional requirements"));
    assert!(!instruction.contains("recheckAfterSteer"));

    // recheckAfterSteer：两条都加。
    let mut recheck = follow_up.clone();
    recheck.recheck_after_steer = true;
    let instruction = build_goal_verifier_system_instruction(&recheck);
    assert!(instruction.contains("additional requirements"));
    assert!(instruction.contains("Require user_input from currentTurnId"));

    // recheckAfterSteer 但无 user_input 也追加两条（条件为 or）。
    let mut recheck_only = input();
    recheck_only.recheck_after_steer = true;
    let instruction = build_goal_verifier_system_instruction(&recheck_only);
    assert!(instruction.contains("additional requirements"));
    assert!(instruction.contains("Require user_input from currentTurnId"));

    // blocked 提案即使有 user_input 证据也不加。
    let mut blocked = follow_up.clone();
    blocked.proposal.status = GoalProposalStatus::Blocked;
    let instruction = build_goal_verifier_system_instruction(&blocked);
    assert_eq!(instruction, GOAL_VERIFIER_SYSTEM_PROMPT);

    assert!(GOAL_BLOCKED_POLICY.starts_with("A blocked Goal is resumable."));
    assert!(GOAL_BLOCKED_POLICY.contains(
        "An ordinary technical blocker requires evidence of the same cause from the current and two immediately preceding Goal turns."
    ));
    assert_eq!(GOAL_VERIFIER_BLOCKED_POLICY, GOAL_BLOCKED_POLICY);
}

// -----------------------------------------------------------------------
// 与模型层的端到端（桩网关）
// -----------------------------------------------------------------------

async fn stub_verifier_gateway(
    reply: &'static str,
    total_tokens: u64,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
) {
    use axum::extract::State as AxumState;
    use axum::routing::post;
    use axum::Router;

    #[derive(Clone)]
    struct St {
        bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        reply: &'static str,
        total_tokens: u64,
    }

    async fn handler(
        AxumState(st): AxumState<St>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        st.bodies.lock().unwrap().push(body);
        axum::Json(serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": st.reply},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 5,
                "total_tokens": st.total_tokens
            }
        }))
    }

    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St {
            bodies: bodies.clone(),
            reply,
            total_tokens,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), bodies)
}

fn point_chat_model_at(state: &SharedState, base_url: &str) {
    let cfg = crate::config::settings::ModelCfg {
        name: "stub".to_string(),
        base_url: base_url.to_string(),
        api_key: "k".to_string(),
        model: "stub-model".to_string(),
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(&state.db, &[cfg], "stub").unwrap();
}

/// 守：run_goal_verifier 走 coder 模型层（resolve_model + chat_full）：system 是原文
/// prompt、user 是载荷 JSON 纯文本、无 tools、不落 messages；裁决与 usage 一起回来。
/// 反向对照：把 user 文本换成非 JSON 或把 usage 丢掉，对应断言红。
#[tokio::test]
async fn 运行_走模型层返回裁决与用量且不落库() {
    let (state, dir) = crate::test_support::state("goal-verifier-run");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let (base, bodies) = stub_verifier_gateway(ACCEPT, 42).await;
    point_chat_model_at(&state, &base);

    let result = run_goal_verifier(&state, &sid, &input(), GOAL_VERIFIER_TIMEOUT_MS)
        .await
        .expect("verifier 调用成功");
    assert_eq!(
        result,
        GoalVerificationResult {
            decision: GoalVerifierDecision::Accept,
            reason: "grounded".to_string(),
            total_token_count: Some(42),
        }
    );

    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 1, "单次尝试：恰好一个请求");
    assert_eq!(sent[0]["model"], "stub-model");
    let messages = sent[0]["messages"].as_array().expect("messages 数组");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], GOAL_VERIFIER_SYSTEM_PROMPT);
    assert_eq!(messages[1]["role"], "user");
    let payload: serde_json::Value =
        serde_json::from_str(messages[1]["content"].as_str().expect("user 是 JSON 文本"))
            .expect("payload 是合法 JSON");
    assert_eq!(payload, build_goal_verifier_payload(&input()));
    assert!(sent[0].get("tools").is_none(), "verifier 不带工具");

    assert!(
        state.db.list_messages(&sid).unwrap().is_empty(),
        "verifier 不落 messages"
    );
}

/// 守：带 user_input 证据的完成提案，追加指令随 system 消息一起发出。
/// 反向对照：把 system_instruction 写死为固定 prompt，gateway 收到的 system 不含追加句。
#[tokio::test]
async fn 运行_后续指令随system消息发出() {
    let (state, dir) = crate::test_support::state("goal-verifier-followup");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let (base, bodies) =
        stub_verifier_gateway("{\"decision\":\"accept\",\"reason\":\"both verified\"}", 7).await;
    point_chat_model_at(&state, &base);

    let mut follow_up = input();
    follow_up.evidence = vec![follow_up_entry()];
    let result = run_goal_verifier(&state, &sid, &follow_up, 5_000)
        .await
        .expect("verifier 调用成功");
    assert_eq!(result.decision, GoalVerifierDecision::Accept);
    let sent = bodies.lock().unwrap();
    let system = sent[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("additional requirements"));
}

/// 守：请求超过 256_000 字节在**调用模型之前**被拒（即使没有配置模型，报的也是体积错）。
/// 反向对照：把尺寸检查挪到 resolve_model 之后，本用例会拿到「未配置模型」而不是体积错。
#[tokio::test]
async fn 运行_超限请求先于模型解析被拒() {
    let (state, dir) = crate::test_support::state("goal-verifier-too-large");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let mut oversized = input();
    oversized.objective = "x".repeat(256_000);
    let error = run_goal_verifier(&state, &sid, &oversized, 5_000)
        .await
        .expect_err("超限必须报错");
    assert!(
        error.contains("256000-byte limit"),
        "应报体积上限而不是别的失败: {error}"
    );
}

/// 守：上游失败如实上抛且**不重试**（单次尝试），错误文本非空。
/// 反向对照：把 chat_full 换成 chat_with_retry，gateway 收到的请求数会 >1。
#[tokio::test]
async fn 运行_上游失败原样上抛且只尝试一次() {
    use axum::extract::State as AxumState;
    use axum::routing::post;
    use axum::Router;

    #[derive(Clone)]
    struct St {
        calls: std::sync::Arc<std::sync::Mutex<usize>>,
    }
    async fn handler(
        AxumState(st): AxumState<St>,
    ) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
        *st.calls.lock().unwrap() += 1;
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({"error": {"message": "provider unavailable"}})),
        )
    }

    let calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St {
            calls: calls.clone(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (state, dir) = crate::test_support::state("goal-verifier-provider-error");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    point_chat_model_at(&state, &format!("http://{addr}/v1"));

    let error = run_goal_verifier(&state, &sid, &input(), 5_000)
        .await
        .expect_err("上游失败必须返回 Err");
    assert!(!error.trim().is_empty());
    assert_eq!(*calls.lock().unwrap(), 1, "单次尝试不得重试");
}

/// 守：超时由外层 `tokio::time::timeout` 包住整笔（上游挂起时按时返回 Err，文案含
/// timeout_ms）；反向对照：去掉 timeout，用例会一直等到网关回来（结果 Ok，断言红）。
#[tokio::test]
async fn 运行_超时返回带毫秒数的错误() {
    use axum::extract::State as AxumState;
    use axum::routing::post;
    use axum::Router;

    #[derive(Clone)]
    struct St;
    async fn handler(AxumState(_): AxumState<St>) -> axum::Json<serde_json::Value> {
        // 远超调用方的 timeout_ms（30ms）：只有外层 timeout 能让这次调用按时失败。
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        axum::Json(serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": ACCEPT},
                "finish_reason": "stop"
            }]
        }))
    }

    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (state, dir) = crate::test_support::state("goal-verifier-timeout");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    point_chat_model_at(&state, &format!("http://{addr}/v1"));

    let error = run_goal_verifier(&state, &sid, &input(), 30)
        .await
        .expect_err("超时必须返回 Err");
    assert_eq!(error, "Goal verifier timed out after 30ms");
}

/// 守：模型输出不是严格两键 JSON 时 run 返回 Err（严格解析兜底，不把杂糅输出当裁决）。
/// 反向对照：把 parse 的 exact keys 检查删掉，多余键的模型输出会被当成成功。
#[tokio::test]
async fn 运行_模型输出不严格时返回解析错误() {
    let (state, dir) = crate::test_support::state("goal-verifier-bad-output");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let (base, _bodies) = stub_verifier_gateway(
        "{\"decision\":\"accept\",\"reason\":\"grounded\",\"extra\":true}",
        9,
    )
    .await;
    point_chat_model_at(&state, &base);

    let error = run_goal_verifier(&state, &sid, &input(), 5_000)
        .await
        .expect_err("不严格输出必须报错");
    assert_eq!(error, "Goal verifier response must contain exact keys");
}
