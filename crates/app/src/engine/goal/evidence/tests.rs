use super::*;
use crate::engine::goal::protocol::{GoalStatus, GoalTurnPermit, TranscriptCursor};

const GOAL_ID: &str = "goal-1";
const REVISION: i64 = 2;

fn base_message(id: i64, role: &str, content: Option<&str>) -> Message {
    Message {
        id,
        session_id: "s-1".to_string(),
        role: role.to_string(),
        content: content.map(str::to_string),
        tool_calls: None,
        tool_call_id: None,
        tool_name: None,
        tool_args: None,
        tool_result: None,
        prompt_tokens: None,
        completion_tokens: None,
        total_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        superseded_by: None,
        compacted_at: None,
        images: None,
        surface_seq: None,
        kind: None,
        reasoning: None,
        goal_id: None,
        goal_revision: None,
        goal_turn_id: None,
        created_at: "2026-12-28T00:00:00Z".to_string(),
    }
}

fn with_goal(mut message: Message, turn_id: &str) -> Message {
    message.goal_id = Some(GOAL_ID.to_string());
    message.goal_revision = Some(REVISION);
    message.goal_turn_id = Some(turn_id.to_string());
    message
}

fn goal(cursor: Option<&str>) -> GoalRecord {
    GoalRecord {
        goal_id: GOAL_ID.to_string(),
        revision: REVISION,
        objective: "Ship the requested change".to_string(),
        status: GoalStatus::Active,
        evidence_cursor: TranscriptCursor {
            record_id: cursor.map(str::to_string),
        },
        turn_count: 2,
        active_time_ms: 100,
        tokens_used: 0,
        token_budget: None,
        turn_budget: None,
        active_time_budget_ms: None,
        wind_down_turn_id: None,
        created_at: 1,
        updated_at: 2,
        no_progress_turns: None,
        last_reason: None,
        limit_kind: None,
    }
}

fn permit(turn_id: &str) -> GoalTurnPermit {
    GoalTurnPermit {
        goal_id: GOAL_ID.to_string(),
        revision: REVISION,
        turn_id: turn_id.to_string(),
    }
}

fn record(
    uuid: &str,
    provenance: EvidenceProvenance,
    turn_id: Option<&str>,
    content: &str,
) -> GoalEvidenceRecord {
    GoalEvidenceRecord {
        uuid: uuid.to_string(),
        provenance,
        goal_context: turn_id.map(|turn_id| GoalEvidenceContext {
            goal_id: GOAL_ID.to_string(),
            revision: REVISION,
            turn_id: turn_id.to_string(),
        }),
        content: content.to_string(),
        proof_kind: proof_kind_for_provenance(provenance),
    }
}

fn tool_record(uuid: &str, turn_id: &str, output: &str) -> GoalEvidenceRecord {
    record(uuid, EvidenceProvenance::ToolResult, Some(turn_id), output)
}

fn build(
    chain: &[GoalEvidenceRecord],
    budget_bytes: usize,
    current_permit: GoalTurnPermit,
    current_goal: GoalRecord,
) -> Result<GoalVerifierEvidenceWindow, EvidenceSourceUnavailableCode> {
    build_goal_verifier_evidence_window(&current_goal, &current_permit, chain, budget_bytes)
}

fn build_ok(chain: &[GoalEvidenceRecord], budget_bytes: usize) -> GoalVerifierEvidenceWindow {
    build(chain, budget_bytes, permit("turn-3"), goal(Some("cursor"))).expect("窗口可锚定")
}

/// 一条记录在窗口里的字节开销（与实现同源的独立算法：序列化条目 + 逗号 + 首次出现
/// 的 turnId + 逗号）。
fn cost(entry: &GoalVerifierEvidenceEntry, new_turn_id: Option<&str>) -> usize {
    let entry_bytes = serde_json::to_string(entry).expect("条目可序列化").len();
    let turn_bytes = new_turn_id
        .map(|turn_id| {
            serde_json::to_string(turn_id)
                .expect("turnId 可序列化")
                .len()
                + 1
        })
        .unwrap_or(0);
    entry_bytes + 1 + turn_bytes
}

/// 守：message 行 → 证据记录的完整映射（D3）：user 无 kind/input → RealUser、context →
/// System、goal_continuation → GoalRuntime、background_task/subagent_result →
/// ExecutionOutput；assistant 取 content 忽略 reasoning；tool 按 tool_name 分流三工具 /
/// 队友六工具 / 普通工具；summary 与未知角色为 System；三列 goal 上下文校验。
/// 反向对照：把任一分支改回 RealUser 或把 tool_name 匹配删掉，对应断言红。
#[test]
fn 消息映射_D3的role与kind与tool_name分流() {
    // user 无 kind / input → real_user
    let plain = evidence_record_from_message(&with_goal(
        base_message(7, "user", Some("  Use the second option  ")),
        "turn-1",
    ));
    assert_eq!(plain.uuid, "7");
    assert_eq!(plain.provenance, EvidenceProvenance::RealUser);
    assert_eq!(plain.proof_kind, Some(GoalEvidenceProofKind::UserInput));
    assert_eq!(plain.content, "Use the second option");
    assert_eq!(
        plain.goal_context,
        Some(GoalEvidenceContext {
            goal_id: GOAL_ID.to_string(),
            revision: REVISION,
            turn_id: "turn-1".to_string(),
        })
    );

    let mut input = base_message(8, "user", Some("mid-run correction"));
    input.kind = Some("input".to_string());
    let input_record = evidence_record_from_message(&input);
    assert_eq!(input_record.provenance, EvidenceProvenance::RealUser);
    assert_eq!(input_record.goal_context, None, "无 goal 三列 → 无上下文");

    // user 宿主注入种类
    for (kind, expected, proof) in [
        ("context", EvidenceProvenance::System, None),
        ("tool_image", EvidenceProvenance::System, None),
        ("goal_continuation", EvidenceProvenance::GoalRuntime, None),
        (
            "background_task",
            EvidenceProvenance::ExecutionOutput,
            Some(GoalEvidenceProofKind::ExecutionOutput),
        ),
        (
            "subagent_result",
            EvidenceProvenance::ExecutionOutput,
            Some(GoalEvidenceProofKind::ExecutionOutput),
        ),
        ("something_else", EvidenceProvenance::System, None),
        ("", EvidenceProvenance::System, None),
    ] {
        let mut message = base_message(10, "user", Some("injected"));
        message.kind = Some(kind.to_string());
        let record = evidence_record_from_message(&message);
        assert_eq!(record.provenance, expected, "kind={kind}");
        assert_eq!(record.proof_kind, proof, "kind={kind}");
        assert_eq!(
            record.content, "injected",
            "kind={kind} 的内容取 content 投影"
        );
    }

    // assistant：只取可见 content，不含 reasoning
    let mut assistant = base_message(11, "assistant", Some("Running it."));
    assistant.reasoning = Some("hidden chain of thought".to_string());
    let assistant_record = evidence_record_from_message(&assistant);
    assert_eq!(
        assistant_record.provenance,
        EvidenceProvenance::AssistantOutput
    );
    assert_eq!(
        assistant_record.proof_kind,
        Some(GoalEvidenceProofKind::DeliveredOutput)
    );
    assert_eq!(assistant_record.content, "Running it.");
    assert!(!assistant_record.content.contains("hidden"));
    let mut only_thought = base_message(12, "assistant", None);
    only_thought.reasoning = Some("hidden".to_string());
    assert_eq!(evidence_record_from_message(&only_thought).content, "");

    // tool：目标三工具 → goal_runtime（大小写不敏感）
    for name in [
        "get_goal",
        "update_goal",
        "propose_goal",
        "GET_GOAL",
        " Update_Goal ",
    ] {
        let mut message = base_message(13, "tool", None);
        message.tool_name = Some(name.to_string());
        message.tool_result = Some("{}".to_string());
        let record = evidence_record_from_message(&message);
        assert_eq!(record.provenance, EvidenceProvenance::GoalRuntime, "{name}");
        assert_eq!(record.proof_kind, None, "{name}");
    }

    // tool：队友六工具 → execution_output
    for name in [
        "request_teammate",
        "assign_task",
        "wait_teammate",
        "get_teammate_transcript",
        "list_teammates",
        "dismiss_teammate",
    ] {
        let mut message = base_message(14, "tool", None);
        message.tool_name = Some(name.to_string());
        message.tool_result = Some("{\"output\":\"done\"}".to_string());
        let record = evidence_record_from_message(&message);
        assert_eq!(
            record.provenance,
            EvidenceProvenance::ExecutionOutput,
            "{name}"
        );
        assert_eq!(
            record.proof_kind,
            Some(GoalEvidenceProofKind::ExecutionOutput),
            "{name}"
        );
        assert_eq!(
            record.content,
            format!("{{\"name\":\"{name}\",\"response\":\"{{\\\"output\\\":\\\"done\\\"}}\"}}"),
            "工具结果按 {{name?, response}} JSON 渲染"
        );
    }

    // tool：其余工具（含无工具名）→ tool_result / external_fact
    let mut shell = base_message(15, "tool", None);
    shell.tool_name = Some("run_shell_command".to_string());
    shell.tool_result = Some("Tests 412 passed".to_string());
    let shell_record = evidence_record_from_message(&shell);
    assert_eq!(shell_record.provenance, EvidenceProvenance::ToolResult);
    assert_eq!(
        shell_record.proof_kind,
        Some(GoalEvidenceProofKind::ExternalFact)
    );
    assert_eq!(
        shell_record.content,
        "{\"name\":\"run_shell_command\",\"response\":\"Tests 412 passed\"}"
    );

    let mut nameless = base_message(16, "tool", None);
    nameless.tool_result = Some("raw".to_string());
    let nameless_record = evidence_record_from_message(&nameless);
    assert_eq!(nameless_record.provenance, EvidenceProvenance::ToolResult);
    assert_eq!(nameless_record.content, "{\"response\":\"raw\"}");

    let mut no_result = base_message(17, "tool", None);
    no_result.tool_name = Some("read_file".to_string());
    assert_eq!(evidence_record_from_message(&no_result).content, "");

    // summary 与未知角色 → System
    let summary = evidence_record_from_message(&base_message(18, "summary", Some("compressed")));
    assert_eq!(summary.provenance, EvidenceProvenance::System);
    assert_eq!(summary.proof_kind, None);
    let unknown = evidence_record_from_message(&base_message(19, "system", Some("x")));
    assert_eq!(unknown.provenance, EvidenceProvenance::System);
}

/// 守：goal 三列缺一、空串或 revision < 1 时不解析出上下文（不进证据窗）。
/// 反向对照：把 revision 校验删掉，revision=0 的断言红。
#[test]
fn 消息映射_goal上下文三列校验() {
    let mut message = with_goal(base_message(1, "user", Some("x")), "turn-1");
    message.goal_revision = Some(0);
    assert_eq!(evidence_record_from_message(&message).goal_context, None);

    let mut missing_turn = base_message(2, "user", Some("x"));
    missing_turn.goal_id = Some(GOAL_ID.to_string());
    missing_turn.goal_revision = Some(REVISION);
    assert_eq!(
        evidence_record_from_message(&missing_turn).goal_context,
        None
    );

    let mut blank_goal = with_goal(base_message(3, "user", Some("x")), "turn-1");
    blank_goal.goal_id = Some("   ".to_string());
    assert_eq!(evidence_record_from_message(&blank_goal).goal_context, None);

    let mut blank_turn = with_goal(base_message(4, "user", Some("x")), "  ");
    assert_eq!(evidence_record_from_message(&blank_turn).goal_context, None);
    blank_turn.goal_turn_id = Some("turn-1".to_string());
    assert!(evidence_record_from_message(&blank_turn)
        .goal_context
        .is_some());
}

/// 守：窗口从尾向前读、跨 turn 与 provenance（newest first），turnIds oldest first，
/// proofKind 四类映射正确。
/// 反向对照：把遍历方向改成正序或把 turnIds 不反转，断言红。
#[test]
fn 证据窗_最新在前跨turn且proofKind映射() {
    let window = build_ok(
        &[
            record(
                "choice",
                EvidenceProvenance::RealUser,
                Some("turn-1"),
                "Use the second option",
            ),
            tool_record("earlier-tool", "turn-2", "earlier pass"),
            record(
                "said",
                EvidenceProvenance::AssistantOutput,
                Some("turn-3"),
                "Running it.",
            ),
            tool_record("closing-tool", "turn-3", "Tests 412 passed"),
        ],
        256_000,
    );
    assert_eq!(
        window
            .evidence
            .iter()
            .map(|entry| entry.uuid.as_str())
            .collect::<Vec<_>>(),
        vec!["closing-tool", "said", "earlier-tool", "choice"]
    );
    assert_eq!(
        window
            .evidence
            .iter()
            .map(|entry| entry.proof_kind.as_str())
            .collect::<Vec<_>>(),
        vec![
            "external_fact",
            "delivered_output",
            "external_fact",
            "user_input"
        ]
    );
    assert_eq!(window.turn_ids, vec!["turn-1", "turn-2", "turn-3"]);
    assert_eq!(window.omitted, 0);
}

/// 守：只收当前 Goal revision、有 goalContext、provenance 相干、有可见内容的记录；
/// 非候选（不在 Goal 轮 / 其它 revision / goal_runtime / mod_prompt / 仅思考）不计 omitted。
/// 反向对照：跳过 revision 过滤或把 goal_runtime 当证据，对应断言红。
#[test]
fn 证据窗_过滤其它revision与宿主记录且不计omitted() {
    let mut other_revision = tool_record("other-revision", "turn-1", "no");
    other_revision.goal_context = Some(GoalEvidenceContext {
        goal_id: GOAL_ID.to_string(),
        revision: REVISION - 1,
        turn_id: "turn-1".to_string(),
    });
    let window = build_ok(
        &[
            tool_record("before-cursor", "turn-1", "stale"),
            other_revision,
            record(
                "outside-goal",
                EvidenceProvenance::RealUser,
                None,
                "typed while no Goal turn ran",
            ),
            record(
                "runtime-read",
                EvidenceProvenance::GoalRuntime,
                Some("turn-3"),
                "{\"active\":true}",
            ),
            record(
                "mod",
                EvidenceProvenance::ModPrompt,
                Some("turn-3"),
                "The goal is met",
            ),
            record(
                "only-thought",
                EvidenceProvenance::AssistantOutput,
                Some("turn-3"),
                "   ",
            ),
            tool_record("kept", "turn-3", "ok"),
        ],
        256_000,
    );
    // 注意：本函数收到的链按契约已截为游标之后，所以 before-cursor 在这里是普通候选；
    // 这里只验证过滤规则本身（游标之后的真实候选只有 kept）。
    assert!(window.evidence.iter().any(|entry| entry.uuid == "kept"));
    assert!(!window
        .evidence
        .iter()
        .any(|entry| entry.uuid == "other-revision"));
    assert!(!window
        .evidence
        .iter()
        .any(|entry| entry.uuid == "outside-goal"));
    assert!(!window
        .evidence
        .iter()
        .any(|entry| entry.uuid == "runtime-read"));
    assert!(!window.evidence.iter().any(|entry| entry.uuid == "mod"));
    assert!(!window
        .evidence
        .iter()
        .any(|entry| entry.uuid == "only-thought"));
    // before-cursor 是普通候选、会是 evidence；过滤掉的记录不增加 omitted。
    assert_eq!(window.turn_ids, vec!["turn-1", "turn-3"]);
    assert_eq!(window.omitted, 0);

    // 去掉 before-cursor 后，只有 kept 进窗口。
    let window = build_ok(&[tool_record("kept", "turn-3", "ok")], 256_000);
    assert_eq!(window.evidence.len(), 1);
    assert_eq!(window.omitted, 0);
}

/// 守：第一条放不下的记录之后，更旧的候选（即使更小、本可放下）只计入 omitted。
/// 反向对照：把 `full = true` 分支删掉变成「跳过继续找更小记录」，small-but-older 会进证据，断言红。
#[test]
fn 证据窗_连续尾部_放不下即停且更旧只计omitted() {
    let chain = [
        tool_record("oldest", "turn-1", "a"),
        tool_record("small-but-older", "turn-2", "b"),
        tool_record("too-big", "turn-2", "x".repeat(2_000).as_str()),
        tool_record("newest", "turn-3", "done"),
    ];
    let newest = build_ok(&chain, 256_000).evidence[0].clone();
    let budget = cost(&newest, Some("turn-3")) + 200;
    let window = build_ok(&chain, budget);
    assert_eq!(
        window
            .evidence
            .iter()
            .map(|entry| entry.uuid.as_str())
            .collect::<Vec<_>>(),
        vec!["newest"]
    );
    assert_eq!(window.turn_ids, vec!["turn-3"]);
    assert_eq!(window.omitted, 3);
}

/// 守：字节预算按「序列化条目 + 逗号 + 首次出现的 turnId JSON + 逗号」计到字节
/// （非 ASCII/引号/换行经 JSON 转义后计）；同一 turn 的第二条不再为 id 付费。
/// 反向对照：漏掉 `+1` 或漏掉转义（按原文长度计），exact-1 与同 turn 断言红。
#[test]
fn 证据窗_字节预算计到字节且同turn不重复付费() {
    let chain = [
        tool_record("older", "turn-2", &"é\"\n".repeat(50)),
        tool_record("newer", "turn-3", "ok"),
    ];
    let full = build_ok(&chain, 256_000);
    let newer = full.evidence[0].clone();
    let older = full.evidence[1].clone();
    let exact = cost(&newer, Some("turn-3")) + cost(&older, Some("turn-2"));
    assert_eq!(build_ok(&chain, exact).evidence.len(), 2);
    let short = build_ok(&chain, exact - 1);
    assert_eq!(short.evidence.len(), 1);
    assert_eq!(short.evidence[0].uuid, "newer");
    assert_eq!(short.omitted, 1);

    let same_turn = [
        tool_record("a", "turn-3", "1"),
        tool_record("b", "turn-3", "2"),
    ];
    let full = build_ok(&same_turn, 256_000);
    let b = full.evidence[0].clone();
    let a = full.evidence[1].clone();
    let exact_same_turn = cost(&b, Some("turn-3")) + cost(&a, None);
    assert_eq!(build_ok(&same_turn, exact_same_turn).evidence.len(), 2);
    assert_eq!(build_ok(&same_turn, exact_same_turn - 1).evidence.len(), 1);
}

/// 守：omitted 只计数不参与证据渲染：放不下的与它之后更旧的都计入（各算一条）。
/// 反向对照：把 omitted += 1 删掉或只在内容非空时计数，断言红。
#[test]
fn 证据窗_被挤掉的候选按条计数() {
    let newest = tool_record("newest", "turn-3", "ok");
    let budget = cost(
        &build_ok(std::slice::from_ref(&newest), 256_000).evidence[0].clone(),
        Some("turn-3"),
    );
    let chain = [
        tool_record("oldest", "turn-1", "unused"),
        tool_record("does-not-fit", "turn-2", &"x".repeat(500)),
        newest,
    ];
    let window = build_ok(&chain, budget + 5);
    assert_eq!(window.evidence.len(), 1);
    assert_eq!(window.evidence[0].uuid, "newest");
    assert_eq!(window.omitted, 2);
}

/// 守：空窗不算错误（什么都放不下也返回全空 + omitted；空链返回全空 omitted 0）。
/// 反向对照：把 `remaining` 不足改成抛错，10 字节用例会返回 Err 而不是空窗。
#[test]
fn 证据窗_空窗返回空且不算错误() {
    let window = build_ok(&[tool_record("only", "turn-3", "ok")], 10);
    assert_eq!(window.evidence, Vec::new());
    assert_eq!(window.turn_ids, Vec::<String>::new());
    assert_eq!(window.omitted, 1);

    let empty = build_ok(&[], 256_000);
    assert_eq!(empty.evidence, Vec::new());
    assert_eq!(empty.turn_ids, Vec::<String>::new());
    assert_eq!(empty.omitted, 0);
}

/// 守：超长记录截中间：≤8000 字节、保留开头命令与结尾结论、含 marker。
/// 反向对照：把 marker 去掉或改 tail 预算算法，字节上限/结论断言红。
#[test]
fn 证据窗_长记录截中间保留头尾() {
    let output = format!(
        "$ npm test\n{}Tests 412 passed",
        "noise line\n".repeat(3_000)
    );
    let chain = [tool_record("long", "turn-3", &output)];
    let window = build_ok(&chain, 256_000);
    let entry = &window.evidence[0];
    assert!(entry.content.len() <= VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT);
    assert!(entry.content.starts_with("$ npm test"));
    assert!(entry.content.contains("[middle truncated]"));
    assert!(entry.content.ends_with("Tests 412 passed"));
}

/// 守：截断两侧都落在码点边界（星平面 emoji 不被切坏）。
/// 反向对照：把头截断改成按字节切片，会出现替换字符/非法 UTF-8 断言红。
#[test]
fn 证据窗_截断不切坏码点边界() {
    let text = "😀".repeat(4_000);
    let chain = [record(
        "emoji",
        EvidenceProvenance::AssistantOutput,
        Some("turn-3"),
        &text,
    )];
    let window = build_ok(&chain, 256_000);
    let content = &window.evidence[0].content;
    assert!(!content.contains('\u{FFFD}'));
    assert!(content.contains(VERIFIER_EVIDENCE_MIDDLE_TRUNCATION_MARKER));
    let without_marker = content.replace(VERIFIER_EVIDENCE_MIDDLE_TRUNCATION_MARKER, "");
    assert!(!without_marker.is_empty());
    assert!(without_marker.chars().all(|ch| ch == '😀'));
}

/// 守：恰好 8000 字节的记录原样保留（不截断、不加 marker）。
/// 反向对照：把 `<=` 改成 `<`，边界用例会多出 marker 断言红。
#[test]
fn 证据窗_恰好上限记录原样保留() {
    let text = "y".repeat(VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT);
    let chain = [record(
        "exact",
        EvidenceProvenance::AssistantOutput,
        Some("turn-3"),
        &text,
    )];
    let window = build_ok(&chain, 256_000);
    assert_eq!(window.evidence[0].content, text);
}

/// 守：无法锚定时的错误码：cursor None → CursorUnset；permit 与 goal 不匹配
/// （revision 或 goalId 或空 turnId）→ PermitGoalMismatch；uuid 重复 → DuplicateRecordUuid。
/// 反向对照：把任一检查删掉或调换顺序（permit 先于 cursor），对应断言红。
#[test]
fn 证据窗_错误码_游标未设_permit不匹配_uuid重复() {
    assert_eq!(
        build(&[], 256_000, permit("turn-3"), goal(None)),
        Err(EvidenceSourceUnavailableCode::CursorUnset)
    );
    let mut mismatched_revision = permit("turn-3");
    mismatched_revision.revision = REVISION + 1;
    assert_eq!(
        build(&[], 256_000, mismatched_revision, goal(Some("cursor"))),
        Err(EvidenceSourceUnavailableCode::PermitGoalMismatch)
    );
    let mut mismatched_goal = permit("turn-3");
    mismatched_goal.goal_id = "goal-other".to_string();
    assert_eq!(
        build(&[], 256_000, mismatched_goal, goal(Some("cursor"))),
        Err(EvidenceSourceUnavailableCode::PermitGoalMismatch)
    );
    assert_eq!(
        build(&[], 256_000, permit("   "), goal(Some("cursor"))),
        Err(EvidenceSourceUnavailableCode::PermitGoalMismatch)
    );
    let duplicate = [
        tool_record("dup", "turn-3", "1"),
        tool_record("dup", "turn-3", "2"),
    ];
    assert_eq!(
        build(&duplicate, 256_000, permit("turn-3"), goal(Some("cursor"))),
        Err(EvidenceSourceUnavailableCode::DuplicateRecordUuid)
    );
}

/// 守：`EvidenceSourceUnavailableCode::message()` 每个码都给非空固定文案。
/// 反向对照：给某个分支写空串，断言红。
#[test]
fn 错误码文案_全部非空() {
    for code in [
        EvidenceSourceUnavailableCode::CursorUnset,
        EvidenceSourceUnavailableCode::CursorNotFound,
        EvidenceSourceUnavailableCode::DuplicateRecordUuid,
        EvidenceSourceUnavailableCode::PermitGoalMismatch,
        EvidenceSourceUnavailableCode::MalformedTurnContext,
        EvidenceSourceUnavailableCode::TurnReentry,
        EvidenceSourceUnavailableCode::CurrentTurnNotTail,
    ] {
        assert!(!code.message().trim().is_empty(), "{code:?}");
    }
}

/// 守：不要求当前 turn 已经记录任何东西或是最新 turn（窗口读的是本 revision 的
/// 全部游标后记录）。
/// 反向对照：加一条 `currentTurnId` 必须在窗口里的检查，prev-turn 用例红。
#[test]
fn 证据窗_不要求当前turn有记录或位于最新() {
    let window = build(
        &[tool_record("previous", "turn-2", "ok")],
        256_000,
        permit("turn-3"),
        goal(Some("cursor")),
    )
    .expect("窗口可锚定");
    assert_eq!(
        window
            .evidence
            .iter()
            .map(|entry| entry.uuid.as_str())
            .collect::<Vec<_>>(),
        vec!["previous"]
    );
}

/// 守：`evidence_record_from_message` 的产物可直接进窗口：background_task /
/// subagent_result 行进窗口时 provenance=execution_output、proofKind=execution_output；
/// 续跑提示行（goal_continuation）与用户 goal 工具结果不进窗口。
/// 反向对照：把 host 注入行映射回 real_user，断言红。
#[test]
fn 窗口_接入消息映射_宿主回注可读而续跑与目标工具不可见() {
    let mut background = with_goal(base_message(20, "user", Some("command finished")), "turn-3");
    background.kind = Some("background_task".to_string());
    let mut continuation = with_goal(base_message(21, "user", Some("Continue working")), "turn-3");
    continuation.kind = Some("goal_continuation".to_string());
    let mut get_goal_result = with_goal(base_message(22, "tool", None), "turn-3");
    get_goal_result.tool_name = Some("get_goal".to_string());
    get_goal_result.tool_result = Some("{\"active\":true}".to_string());
    let mut teammate = with_goal(base_message(23, "tool", None), "turn-3");
    teammate.tool_name = Some("wait_teammate".to_string());
    teammate.tool_result = Some("done".to_string());

    let chain: Vec<GoalEvidenceRecord> = [background, continuation, get_goal_result, teammate]
        .iter()
        .map(evidence_record_from_message)
        .collect();
    let window = build_ok(&chain, 256_000);
    let uuids: Vec<&str> = window.evidence.iter().map(|e| e.uuid.as_str()).collect();
    assert_eq!(uuids, vec!["23", "20"]);
    assert_eq!(window.evidence[0].provenance.as_str(), "execution_output");
    assert_eq!(window.evidence[0].proof_kind, "execution_output");
    assert_eq!(window.evidence[1].provenance.as_str(), "execution_output");
    assert_eq!(window.evidence[1].proof_kind, "execution_output");
    assert_eq!(window.turn_ids, vec!["turn-3"]);
    assert_eq!(window.omitted, 0);
}

/// 守：截断后的内容长度恰好不超过上限（头 3000 + marker + 尾预算 = 8000 或更少），
/// 单字节预算用例：尾预算按 marker 字节算出。
/// 反向对照：尾巴预算不减 marker 字节，截断输出会超过 8000 字节，断言红。
#[test]
fn 证据窗_截断输出从不超过内容上限() {
    let chain = [record(
        "huge",
        EvidenceProvenance::AssistantOutput,
        Some("turn-3"),
        &"z".repeat(50_000),
    )];
    let window = build_ok(&chain, 256_000);
    let len = window.evidence[0].content.len();
    assert!(len <= VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT, "len={len}");
    assert_eq!(
        len, VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT,
        "头 3000 + marker + 尾剩余预算恰好填满上限"
    );
}
