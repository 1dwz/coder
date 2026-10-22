//! 目标草稿审批注册表与工具参数的测试。
//!
//! 注册表是「人批准 / 给反馈 / 超时自动批准」三条路径的交汇点，因此这里的用例集中在
//! **注册表的生命周期**（登记 → 投递 → 清理）与**参数校验**上；
//! 「批准后目标真的开跑」在 `goal/tests.rs` 里端到端验（那条要真跑 run）。

use super::*;

fn registry() -> Arc<DraftRegistry> {
    DraftRegistry::new()
}

fn req(approve: bool, feedback: &str) -> ReviewReq {
    ReviewReq {
        call_id: "c1".into(),
        approve,
        feedback: feedback.into(),
    }
}

#[test]
fn 批准投递后登记被摘掉且计数递增() {
    let reg = registry();
    let _waiter = reg.begin("c1", "r1", "草稿一").unwrap();
    assert_eq!(reg.pending(), 1);
    let (decision, instruction) = reg.submit("c1", "r1", &req(true, "")).unwrap();
    assert_eq!(decision, Decision::Approved);
    assert_eq!(
        instruction, "草稿一",
        "批准时调用方要拿到草稿正文写进 objective"
    );
    assert_eq!(reg.pending(), 0, "投递成功后登记必须立刻摘掉");
}

#[test]
fn 反馈按原文回传且不计数为批准() {
    let reg = registry();
    let _waiter = reg.begin("c1", "r1", "草稿一").unwrap();
    let (decision, _) = reg
        .submit("c1", "r1", &req(false, "  边界写清一点  "))
        .unwrap();
    assert_eq!(
        decision,
        Decision::Feedback("边界写清一点".into()),
        "反馈必须 trim 后原文回传（模型看的就这段）"
    );
    assert_eq!(reg.pending(), 0);
}

/// 空反馈与「批准」在语义上无法区分——必须拒，而不是默默当成批准。
///
/// 反向对照：删掉 `submit` 开头的空反馈检查，本用例即红。
#[test]
fn 空反馈被拒绝且不影响已登记条目() {
    let reg = registry();
    let _waiter = reg.begin("c1", "r1", "草稿一").unwrap();
    let err = reg.submit("c1", "r1", &req(false, "   ")).unwrap_err();
    assert!(matches!(err, SubmitError::Rejected(_)), "{err:?}");
    assert_eq!(
        reg.pending(),
        1,
        "被拒的提交不得摘掉登记（人还要能继续批准）"
    );
}

#[test]
fn 反馈超长被拒绝() {
    let reg = registry();
    let _waiter = reg.begin("c1", "r1", "草稿一").unwrap();
    let long = "字".repeat(MAX_FEEDBACK_CHARS + 1);
    let err = reg.submit("c1", "r1", &req(false, &long)).unwrap_err();
    match err {
        SubmitError::Rejected(m) => assert!(m.contains("超长"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn 跨任务投递被拒() {
    let reg = registry();
    let _waiter = reg.begin("c1", "r1", "草稿一").unwrap();
    let err = reg.submit("c1", "r2", &req(true, "")).unwrap_err();
    assert_eq!(err, SubmitError::RunMismatch);
    assert_eq!(reg.pending(), 1, "跨任务提交不得摘掉登记");
}

#[test]
fn 未登记的call_id返回notfound() {
    let reg = registry();
    let err = reg.submit("nope", "r1", &req(true, "")).unwrap_err();
    assert_eq!(err, SubmitError::NotFound);
}

/// 守卫在 drop 时自清理（批准 / 反馈 / 超时 / 取消 / panic 五条路径都靠它）。
///
/// 反向对照：把 `DraftGuard::drop` 里的 `remove` 删掉，本用例即红。
#[test]
fn 守卫drop后登记自动摘掉() {
    let reg = registry();
    {
        let _waiter = reg.begin("c1", "r1", "草稿一").unwrap();
        assert_eq!(reg.pending(), 1);
    }
    assert_eq!(reg.pending(), 0, "等待端 drop 必须摘掉登记（否则泄漏）");
}

/// 注册表有界：达到上限后**拒绝新提交**而不是驱逐旧的。
///
/// 驱逐一个正在等待的条目会让那次工具调用再也等不到决定（挂到超时）。
///
/// 反向对照：删掉 `begin` 里的容量检查，本用例即红。
#[test]
fn 注册表达到上限后拒绝新提交() {
    let reg = registry();
    let mut held = Vec::new();
    for i in 0..MAX_PENDING_DRAFTS {
        held.push(reg.begin(&format!("c{i}"), "r1", "草稿").unwrap());
    }
    let err = reg.begin("overflow", "r1", "草稿").unwrap_err();
    assert_eq!(err, BeginError::Full);
    assert_eq!(reg.pending(), MAX_PENDING_DRAFTS);
    // 满额时旧条目仍可正常投递（拒绝新提交没有连带破坏已有等待）。
    assert!(reg.submit("c0", "r1", &req(true, "")).is_ok());
}

/// 同一 `call_id` 重复登记是宿主缺陷，必须显式报错而不是覆盖旧等待端。
///
/// 覆盖会让先前那次工具调用永远等不到（它的 tx 被丢掉），而症状是「草稿提交没反应」。
#[test]
fn 同一call_id重复登记被拒() {
    let reg = registry();
    let _a = reg.begin("c1", "r1", "草稿一").unwrap();
    let err = reg.begin("c1", "r1", "草稿二").unwrap_err();
    assert_eq!(err, BeginError::AlreadyPending);
}

// ---------------------------------------------------------------------------
// 工具参数校验
// ---------------------------------------------------------------------------

#[test]
fn 草稿正文必须非空且不超上限() {
    assert!(parse_instruction(&serde_json::json!({})).is_err());
    assert!(parse_instruction(&serde_json::json!({"instruction": null})).is_err());
    assert!(parse_instruction(&serde_json::json!({"instruction": 42})).is_err());
    let err = parse_instruction(&serde_json::json!({"instruction": "   "})).unwrap_err();
    assert!(err.contains("不能为空"), "{err}");
    let long = "字".repeat(MAX_INSTRUCTION_CHARS + 1);
    let err = parse_instruction(&serde_json::json!({"instruction": long})).unwrap_err();
    assert!(err.contains("超长"), "{err}");
    // 正常值：去首尾空白后返回
    assert_eq!(
        parse_instruction(&serde_json::json!({"instruction": "  做点事  "})).unwrap(),
        "做点事"
    );
}

/// 工具定义的名字与常量同源（改名时注入判据自动跟随）。
#[test]
fn 工具定义与常量同名且声明了超时与上限() {
    let d = tool_def();
    assert_eq!(d.name, TOOL_NAME);
    assert!(d.description.contains("submit_goal_draft"));
    assert!(
        d.description.contains(&REVIEW_TIMEOUT_SECS.to_string()),
        "描述里的超时必须是常量插值（改数字时描述不会说谎）"
    );
    assert!(
        d.description.contains(&MAX_INSTRUCTION_CHARS.to_string()),
        "描述里的上限必须是常量插值"
    );
    assert_eq!(
        d.parameters["properties"]["instruction"]["type"],
        serde_json::json!("string")
    );
    assert_eq!(
        d.parameters["required"],
        serde_json::json!(["instruction"]),
        "instruction 是必填"
    );
}

// ---------------------------------------------------------------------------
// 目标文档的定稿路径（`document` 参数 / 读盘）
// ---------------------------------------------------------------------------

/// 带真实工作区的夹具：`resolve_document` 要读写 `.coder/goal.md`，cwd 必须是真目录。
fn db_and_session(tag: &str) -> (crate::state::SharedState, String, std::path::PathBuf) {
    let (st, dir) = crate::test_support::state(tag);
    let sid = st.db.create_session(&dir.to_string_lossy()).unwrap().id;
    (st, sid, dir)
}

/// 省略 `document` → 读盘上的目标文档（用户自己改过文档时，提交的就是他改的那份）。
#[test]
fn 省略document时读盘上的目标文档() {
    let (st, sid, dir) = db_and_session("draft-doc-read");
    let path = crate::goal::goal_doc_path(&st.db, &sid).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "# 目标\n盘上的").unwrap();
    let got = resolve_document(&st.db, &sid, None).unwrap();
    assert_eq!(got, "# 目标\n盘上的");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 缺文档 / 空文档一律报错：拿一份空文本去当目标，比当场告诉模型「文档不存在」更糟
/// （它会以为目标就是空的，然后自己编一个）。
#[test]
fn 缺文档或空文档时报错() {
    let (st, sid, dir) = db_and_session("draft-doc-missing");
    let err = resolve_document(&st.db, &sid, None).unwrap_err();
    assert!(err.contains("找不到目标文档"), "{err}");
    let path = crate::goal::goal_doc_path(&st.db, &sid).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "   ").unwrap();
    let err = resolve_document(&st.db, &sid, None).unwrap_err();
    assert!(err.contains("是空的"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 给了 `document` → 用它并写盘。**磁盘与审批必须是逐字同一份**：分两次写会留下
/// 「磁盘上是 A、注册的是 B」的中间态，漂移检测在第一轮就会假警报。
#[test]
fn 给了document就写盘且回同一份文本() {
    let (st, sid, dir) = db_and_session("draft-doc-write");
    let doc = "# 目标\n传入的";
    let got = resolve_document(&st.db, &sid, Some(doc.to_string())).unwrap();
    assert_eq!(got, doc);
    let path = crate::goal::goal_doc_path(&st.db, &sid).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        doc,
        "传入的文档必须落到磁盘（父目录不存在就创建）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `document` 的三种坏输入都按**错误**处理，不悄悄回落成「当作没给」——
/// 模型以为自己交了文档、宿主却去读另一个版本，是比报错更难查的错位。
#[test]
fn document的空串与非字符串与超长都报错() {
    assert_eq!(parse_document(&serde_json::json!({})), Ok(None));
    assert_eq!(
        parse_document(&serde_json::json!({"document": null})),
        Ok(None)
    );
    assert!(parse_document(&serde_json::json!({"document": "  "})).is_err());
    assert!(parse_document(&serde_json::json!({"document": 1})).is_err());
    let long = "字".repeat(MAX_DOCUMENT_CHARS + 1);
    let err = parse_document(&serde_json::json!({"document": long})).unwrap_err();
    assert!(err.contains("超长"), "{err}");
}

/// 工具定义必须让模型知道 `document` 是可选的（它常见写法是只把摘要传上来）。
#[test]
fn 工具定义声明了可选的document参数() {
    let d = tool_def();
    assert_eq!(
        d.parameters["properties"]["document"]["type"],
        serde_json::json!("string")
    );
    assert!(
        !d.parameters["required"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("document")),
        "document 必须可选"
    );
    assert!(
        d.description.contains(&MAX_DOCUMENT_CHARS.to_string()),
        "描述里的上限必须是常量插值"
    );
}

/// 执行轮里误调 `submit_goal_draft` 时，**一个字节都不许写**。
///
/// 旧顺序（先 `resolve_document` 写盘、再阻塞、最后靠 `approve_draft` 的
/// `WHERE status='drafting'` 拒绝）会把用户手改过的目标文档覆盖掉，还要白等 180 秒
/// 才收到「不在草稿阶段」。状态校验前移后：立刻报错、磁盘原样。
///
/// 反向对照：把状态检查挪回 `resolve_document` 之后，本用例即红（文件被覆盖）。
#[tokio::test]
async fn 非草稿阶段提交不改写目标文档() {
    let (st, sid, dir) = db_and_session("draft-status-gate");
    crate::goal::ensure_schema(&st.db).unwrap();
    let g = crate::goal::start_with_budget(&st, &sid, "把登录修好", None, None, None).unwrap();
    // 把它推进成 active（等价于草稿已批准、执行轮已开始）：只改状态，保持 current_run_id。
    st.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE goals SET status='active', draft_approved=1 WHERE id=?1",
            rusqlite::params![g.id],
        )
        .unwrap();
    let path = crate::goal::goal_doc_path(&st.db, &sid).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "# 目标\n用户手改的权威版本\n").unwrap();

    let run_id = g.current_run_id.clone().unwrap();
    let reg = registry();
    let args = serde_json::json!({
        "instruction": "摘要",
        "document": "# 目标\n被误提交的草稿\n",
    });
    let res = execute(
        &st.db,
        &g.id,
        &reg,
        &run_id,
        "call_x",
        &args,
        std::time::Duration::from_millis(50),
    )
    .await;
    assert!(!res.ok, "非草稿阶段必须直接报错（而不是阻塞 180 秒后再说）");
    let text = res.error.clone().unwrap_or_default();
    assert!(
        text.contains("不在草稿阶段"),
        "错误要写明原因（执行轮的收尾用 finish_task）：{text}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# 目标\n用户手改的权威版本\n",
        "磁盘上的目标文档不得被这份草稿覆盖"
    );
    assert_eq!(reg.pending(), 0, "被拒的提交不得留下登记项");
    let _ = std::fs::remove_dir_all(&dir);
}
