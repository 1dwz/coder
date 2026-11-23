//! `/goal` 的判据：状态迁移、预算、工具语义、命令解析与续跑闸门。
//!
//! 这些用例都刻意钉住「反向对照」写在注释里：把对应的一行改坏时，哪条会红。
//! 没有反向对照的断言在本仓被视为未验证（`.coder/memory/验证方法与工作区卫生.md`）。

use serde_json::json;

use crate::db;

/// 造一个带会话与事件出口的最小环境。
fn fixture(
    tag: &str,
) -> (
    crate::state::SharedState,
    std::path::PathBuf,
    String,
    crate::runs::RunSink,
) {
    let (state, dir) = crate::test_support::state(tag);
    let sid = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建会话")
        .id;
    let sink = state
        .runs
        .ensure_active(&format!("run-{tag}"), &sid)
        .expect("注册事件出口");
    (state, dir, sid, sink)
}

// ---------------------------------------------------------------------------
// 持久层
// ---------------------------------------------------------------------------

/// 覆盖式写入与「未完成目标不能被工具顶掉」。
///
/// 反向对照：把 `insert_session_goal` 里的状态判断删掉 → 第二次 insert 会成功，本用例红。
#[test]
fn 目标的插入与覆盖语义() {
    let (db, dir) = crate::test_support::db("goal-insert");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    assert!(db.session_goal(&sid).unwrap().is_none(), "新会话没有目标");

    let first = db
        .insert_session_goal(&sid, "把 p95 降到 120ms", Some(1000))
        .unwrap()
        .expect("首次插入必须成功");
    assert_eq!(first.status, db::GOAL_STATUS_ACTIVE);
    assert_eq!(first.tokens_used, 0);
    assert_eq!(first.token_budget, Some(1000));

    assert!(
        db.insert_session_goal(&sid, "另一个目标", None)
            .unwrap()
            .is_none(),
        "已有未完成目标时，工具新建必须失败"
    );

    // 用户命令是覆盖式的：不检查旧状态，直接替换。
    let replaced = db.replace_session_goal(&sid, "新目标", None).unwrap();
    assert_ne!(replaced.goal_id, first.goal_id, "替换 = 新一代目标");
    assert_eq!(replaced.objective, "新目标");
    assert_eq!(replaced.tokens_used, 0, "替换后计数器归零");

    // 完成之后，工具可以新建下一代目标。
    db.update_session_goal(
        &sid,
        db::GoalUpdate {
            objective: None,
            status: Some(db::GOAL_STATUS_COMPLETE.into()),
            token_budget: None,
            expected_goal_id: Some(replaced.goal_id),
        },
    )
    .unwrap();
    assert!(
        db.insert_session_goal(&sid, "完成后新目标", None)
            .unwrap()
            .is_some(),
        "complete 是终态，可以再新建"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 预算记账：跨过预算的那一次翻 `budget_limited`，之后不再记账。
///
/// 反向对照：把 `tokens_used >= budget` 改成 `>` → 恰好用光时不翻，本用例红。
#[test]
fn 预算恰好用光即停下且之后不记账() {
    let (db, dir) = crate::test_support::db("goal-budget");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let goal = db
        .insert_session_goal(&sid, "预算目标", Some(100))
        .unwrap()
        .unwrap();

    let after_40 = db
        .account_session_goal(&sid, 5, 40, Some(&goal.goal_id))
        .unwrap()
        .unwrap();
    assert_eq!(after_40.status, db::GOAL_STATUS_ACTIVE);
    assert_eq!(after_40.tokens_used, 40);
    assert_eq!(after_40.time_used_seconds, 5);

    let after_100 = db
        .account_session_goal(&sid, 3, 60, Some(&goal.goal_id))
        .unwrap()
        .unwrap();
    assert_eq!(after_100.tokens_used, 100);
    assert_eq!(
        after_100.status,
        db::GOAL_STATUS_BUDGET_LIMITED,
        "恰好用光预算必须停下"
    );

    // 记账本身仍可继续（codex 的 ActiveOnly 也覆盖 budget_limited：停下后的收尾轮
    // 花掉的 tokens 仍是真实消耗），只是状态不会再变回 active。
    let still = db
        .account_session_goal(&sid, 1, 10, Some(&goal.goal_id))
        .unwrap()
        .expect("budget_limited 仍要记账");
    assert_eq!(still.status, db::GOAL_STATUS_BUDGET_LIMITED);
    assert_eq!(still.tokens_used, 110);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `budget_limited` 优先于暂停/阻塞；提高预算后可以恢复。
///
/// 反向对照：删掉 `resolve_status` 里第一条优先判断 → 暂停会覆盖预算耗尽，本用例红。
#[test]
fn 预算耗尽优先于暂停且可提高预算恢复() {
    let (db, dir) = crate::test_support::db("goal-budget-pause");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let goal = db
        .insert_session_goal(&sid, "目标", Some(10))
        .unwrap()
        .unwrap();
    db.account_session_goal(&sid, 0, 10, Some(&goal.goal_id))
        .unwrap();

    let paused = db
        .update_session_goal(
            &sid,
            db::GoalUpdate {
                objective: None,
                status: Some(db::GOAL_STATUS_PAUSED.into()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id.clone()),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(paused.status, db::GOAL_STATUS_BUDGET_LIMITED);

    let resumed = db
        .update_session_goal(
            &sid,
            db::GoalUpdate {
                objective: None,
                status: Some(db::GOAL_STATUS_ACTIVE.into()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id.clone()),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        resumed.status,
        db::GOAL_STATUS_BUDGET_LIMITED,
        "预算没提高时恢复也要落回预算耗尽"
    );

    let raised = db
        .update_session_goal(
            &sid,
            db::GoalUpdate {
                objective: None,
                status: Some(db::GOAL_STATUS_ACTIVE.into()),
                token_budget: Some(Some(200)),
                expected_goal_id: Some(goal.goal_id),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(raised.status, db::GOAL_STATUS_ACTIVE);
    assert_eq!(raised.token_budget, Some(200));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删会话必须连带删目标行（孤儿行只涨不缩且不报错）。
#[test]
fn 删除会话级联删除目标() {
    let (db, dir) = crate::test_support::db("goal-cascade");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    db.insert_session_goal(&sid, "目标", None).unwrap();
    assert!(db.session_goal(&sid).unwrap().is_some());
    db.delete_session(&sid).unwrap();
    assert!(db.session_goal(&sid).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 命令解析与校验
// ---------------------------------------------------------------------------

#[test]
fn 斜杠命令解析() {
    // 裸 `/goal` = 按工作区规格书开跑（执行侧没找到文件才退化成查看）。
    // 与 `/goal view` 分开：显式的「看目标」任何时候都不该启动任务。
    assert_eq!(
        crate::goal::parse_command("/goal"),
        Some(crate::goal::Command::SetFromFile)
    );
    assert_eq!(
        crate::goal::parse_command("  /goal   "),
        Some(crate::goal::Command::SetFromFile)
    );
    assert_eq!(
        crate::goal::parse_command("  /goal view "),
        Some(crate::goal::Command::View)
    );
    assert_eq!(
        crate::goal::parse_command("/goal pause"),
        Some(crate::goal::Command::Pause)
    );
    assert_eq!(
        crate::goal::parse_command("/goal resume"),
        Some(crate::goal::Command::Resume)
    );
    assert_eq!(
        crate::goal::parse_command("/goal clear"),
        Some(crate::goal::Command::Clear)
    );
    assert_eq!(
        crate::goal::parse_command("/goal 把 p95 降到 120ms"),
        Some(crate::goal::Command::Set {
            objective: "把 p95 降到 120ms".into()
        })
    );
    // 不是命令：前缀必须后接空白。
    assert_eq!(crate::goal::parse_command("/goalkeeper 进球"), None);
    assert_eq!(crate::goal::parse_command("普通消息 /goal"), None);
    // 命令词大小写敏感：`Pause` 是一个目标正文，否则用户无法写这种目标。
    assert_eq!(
        crate::goal::parse_command("/goal Pause"),
        Some(crate::goal::Command::Set {
            objective: "Pause".into()
        })
    );
}

#[test]
fn 目标正文与预算校验() {
    assert!(crate::goal::validate_objective("  ").is_err());
    assert!(crate::goal::validate_objective(&"x".repeat(crate::goal::MAX_OBJECTIVE_CHARS)).is_ok());
    assert!(
        crate::goal::validate_objective(&"x".repeat(crate::goal::MAX_OBJECTIVE_CHARS + 1)).is_err()
    );
    assert!(crate::goal::validate_budget(Some(0), None).is_err());
    assert!(crate::goal::validate_budget(Some(101), Some(100)).is_err());
    assert!(crate::goal::validate_budget(Some(100), Some(100)).is_ok());
    assert!(crate::goal::validate_budget(None, Some(100)).is_ok());
}

/// 续跑提示的识别只认前缀（`run_dispatch` 靠它给消息打 kind）。
#[test]
fn 续跑提示可被识别() {
    let goal = db::SessionGoal {
        session_id: "s".into(),
        goal_id: "g".into(),
        objective: "目标".into(),
        status: db::GOAL_STATUS_ACTIVE.into(),
        token_budget: None,
        tokens_used: 0,
        time_used_seconds: 0,
        created_at: String::new(),
        updated_at: String::new(),
    };
    let prompt = crate::goal::continuation_prompt(&goal);
    assert!(crate::goal::is_continuation_prompt(&prompt));
    assert!(!crate::goal::is_continuation_prompt("普通消息"));
}

// ---------------------------------------------------------------------------
// 模型工具
// ---------------------------------------------------------------------------

/// `create_goal`：无显式预算时取设置上限；未完成目标存在时失败；`update_goal` 完成后
/// 回执带预算报告。
#[test]
fn 目标工具的创建与完成语义() {
    let (state, dir, sid, sink) = fixture("goal-tools");
    state
        .db
        .set_setting(crate::goal::MAX_TOKEN_BUDGET_KEY, "500")
        .unwrap();

    let created = crate::goal::tool::execute(
        &state,
        &sid,
        &sink,
        crate::goal::tool::CREATE_GOAL_TOOL_NAME,
        &json!({ "objective": "把测试全部修绿" }),
    );
    assert_eq!(created["ok"], json!(true), "{created}");
    assert_eq!(created["goal"]["status"], json!("active"));
    assert_eq!(
        created["goal"]["tokenBudget"],
        json!(500),
        "未显式给预算时使用设置上限（与 codex 同口径）"
    );

    let again = crate::goal::tool::execute(
        &state,
        &sid,
        &sink,
        crate::goal::tool::CREATE_GOAL_TOOL_NAME,
        &json!({ "objective": "另一个" }),
    );
    assert_eq!(again["ok"], json!(false));
    assert!(again["error"].as_str().unwrap().contains("unfinished goal"));

    let bad = crate::goal::tool::execute(
        &state,
        &sid,
        &sink,
        crate::goal::tool::UPDATE_GOAL_TOOL_NAME,
        &json!({ "status": "active" }),
    );
    assert_eq!(bad["ok"], json!(false), "模型不能自己把目标设回 active");

    let done = crate::goal::tool::execute(
        &state,
        &sid,
        &sink,
        crate::goal::tool::UPDATE_GOAL_TOOL_NAME,
        &json!({ "status": "complete" }),
    );
    assert_eq!(done["ok"], json!(true), "{done}");
    assert_eq!(done["goal"]["status"], json!("complete"));
    assert!(
        done["completionBudgetReport"].as_str().is_some(),
        "带预算的目标完成时必须给出用量报告指令"
    );
    assert_eq!(done["remainingTokens"], json!(500));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `get_goal` 在没有任何目标时返回 `goal:null`，不是错误。
#[test]
fn 读取不存在的目标不是错误() {
    let (state, dir, sid, sink) = fixture("goal-get-empty");
    let got = crate::goal::tool::execute(
        &state,
        &sid,
        &sink,
        crate::goal::tool::GET_GOAL_TOOL_NAME,
        &json!({}),
    );
    assert_eq!(got["ok"], json!(true));
    assert_eq!(got["goal"], serde_json::Value::Null);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 终态迁移与续跑闸门
// ---------------------------------------------------------------------------

/// `done` 保持 active；`cancelled` → paused；`error` → blocked；
/// `rate_limit` 的 error → usage_limited。
///
/// 反向对照：把 cancelled 分支删掉（或改成 blocked）→ 对应断言红。
#[tokio::test]
async fn 终态迁移() {
    let (state, dir, sid, sink) = fixture("goal-after-run");
    let goal = state.db.replace_session_goal(&sid, "目标", None).unwrap();

    assert!(
        crate::goal::engine::after_run(&state, &sid, "done", None, 7, &sink).await,
        "正常收尾且目标仍 active → 允许续跑"
    );
    let g = state.db.session_goal(&sid).unwrap().unwrap();
    assert_eq!(g.status, db::GOAL_STATUS_ACTIVE);
    assert!(g.time_used_seconds >= 7, "耗时必须记账");

    assert!(!crate::goal::engine::after_run(&state, &sid, "cancelled", None, 0, &sink).await);
    assert_eq!(
        state.db.session_goal(&sid).unwrap().unwrap().status,
        db::GOAL_STATUS_PAUSED,
        "用户点停止 = 暂停目标"
    );

    state
        .db
        .update_session_goal(
            &sid,
            db::GoalUpdate {
                objective: None,
                status: Some(db::GOAL_STATUS_ACTIVE.into()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id.clone()),
            },
        )
        .unwrap();
    assert!(
        !crate::goal::engine::after_run(&state, &sid, "error", Some("rate_limit"), 0, &sink).await
    );
    assert_eq!(
        state.db.session_goal(&sid).unwrap().unwrap().status,
        db::GOAL_STATUS_USAGE_LIMITED
    );

    state
        .db
        .update_session_goal(
            &sid,
            db::GoalUpdate {
                objective: None,
                status: Some(db::GOAL_STATUS_ACTIVE.into()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id.clone()),
            },
        )
        .unwrap();
    assert!(!crate::goal::engine::after_run(&state, &sid, "error", None, 0, &sink).await);
    assert_eq!(
        state.db.session_goal(&sid).unwrap().unwrap().status,
        db::GOAL_STATUS_BLOCKED
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 没有可用模型时**不续跑**（否则 mock 回复会让目标无限空转），并标成 blocked。
#[test]
fn 无模型时续跑被拒并标记阻塞() {
    let (state, dir) = crate::test_support::state("goal-no-model");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    state.db.replace_session_goal(&sid, "目标", None).unwrap();
    assert!(!crate::goal::engine::continue_if_idle(&state, &sid));
    assert_eq!(
        state.db.session_goal(&sid).unwrap().unwrap().status,
        db::GOAL_STATUS_BLOCKED
    );
    assert!(
        state.db.latest_run(&sid).unwrap().is_none(),
        "没有模型就不该建 run"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 有活跃 run 时不续跑（同会话至多一个活跃 run）。
#[test]
fn 活跃任务存在时不续跑() {
    let (state, dir, sid, _sink) = fixture("goal-busy");
    state
        .db
        .set_setting(
            "llm_models",
            r#"[{"name":"m","base_url":"http://127.0.0.1:9","model":"m"}]"#,
        )
        .unwrap();
    state.db.set_setting("llm_active", "m").unwrap();
    state.db.replace_session_goal(&sid, "目标", None).unwrap();
    // fixture 的 sink 已经为该会话注册了活跃 entry（run-…），续跑必须让位。
    assert!(!crate::goal::engine::continue_if_idle(&state, &sid));
    assert_eq!(
        state.db.session_goal(&sid).unwrap().unwrap().status,
        db::GOAL_STATUS_ACTIVE,
        "让位不是失败，目标保持 active"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 空闲 + 有模型 + active → 建出一轮续跑，用户消息以续跑前缀开头（前端据此渲染 notice）。
#[tokio::test]
async fn 空闲时续跑使用专用提示() {
    let (state, dir) = crate::test_support::state("goal-continue");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    state
        .db
        .set_setting(
            "llm_models",
            r#"[{"name":"m","base_url":"http://127.0.0.1:9","model":"m"}]"#,
        )
        .unwrap();
    state.db.set_setting("llm_active", "m").unwrap();
    state
        .db
        .replace_session_goal(&sid, "把 p95 降到 120ms", None)
        .unwrap();

    assert!(
        crate::goal::engine::continue_if_idle(&state, &sid),
        "空闲且配置了模型时必须续跑"
    );
    let run = state.db.latest_run(&sid).unwrap().expect("必须建出 run");
    assert!(
        crate::goal::is_continuation_prompt(&run.user_content),
        "续跑轮的正文必须是续跑提示（否则会被当成用户说的话）"
    );
    assert!(run.user_content.contains("把 p95 降到 120ms"));
    // 收尾：取消这轮，避免它在后台打真实网络。
    state.runs.request_cancel(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话忙碌时改目标：不新建 run，而是把「目标已更新」补入当前任务（轮边界可见）。
///
/// 反向对照：删掉 `set_goal_and_start` 里的 `request_input` 分支 → 本用例红
/// （当前这一轮会继续按旧目标烧 token，而目标条已经变了）。
#[tokio::test]
async fn 忙碌时改目标会补入当前任务() {
    let (state, dir, sid, sink) = fixture("goal-busy-set");
    // 先占用活跃位（DB 里有一条 pending run 即算忙）。
    let busy = state
        .db
        .create_run_if_idle(&sid, "先跑着", None)
        .expect("占住活跃位");
    let out = crate::goal::engine::set_goal_and_start(&state, &sid, "新目标", None, None)
        .expect("设置目标本身必须成功");
    assert!(out.run.is_none(), "忙碌时不应再建 run");
    assert_eq!(out.goal.unwrap().objective, "新目标");
    assert!(sink.has_pending_inputs(), "目标更新必须补入正在执行的任务");
    let pending = sink.take_inputs();
    assert!(
        pending.iter().any(|p| p.content.contains("新目标")),
        "补入内容必须带新目标: {pending:?}"
    );
    assert_eq!(
        pending[0].kind.as_deref(),
        Some(crate::goal::OBJECTIVE_KIND),
        "目标更新必须打上专用 kind（否则前端会渲染成用户气泡）"
    );
    state.db.finish_run_or_log(&busy.id, "cancelled", None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 关闭总开关后：设置/恢复被拒，但**暂停与清除仍然可用**（否则已有目标停不下来）。
///
/// 反向对照：把 enabled 判断放回 `run_command` 开头统一拒绝 → 这条红。
#[test]
fn 关闭功能后仍可暂停与清除() {
    let (state, dir, sid, _sink) = fixture("goal-disabled-stop");
    state
        .db
        .replace_session_goal(&sid, "已有目标", None)
        .unwrap();
    state.db.set_setting(crate::goal::ENABLED_KEY, "0").unwrap();

    let paused = crate::goal::engine::run_command(&state, &sid, crate::goal::Command::Pause, None)
        .expect("关闭后仍必须能暂停");
    assert_eq!(paused.goal.unwrap().status, db::GOAL_STATUS_PAUSED);

    let set = crate::goal::engine::run_command(
        &state,
        &sid,
        crate::goal::Command::Set {
            objective: "新目标".into(),
        },
        None,
    );
    assert!(set.is_err(), "关闭后设置目标必须被拒");

    crate::goal::engine::run_command(&state, &sid, crate::goal::Command::Clear, None)
        .expect("关闭后仍必须能清除");
    assert!(state.db.session_goal(&sid).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用户命令：Set 覆盖目标并建 run；Pause/Resume/Clear 改同一行。
#[tokio::test]
async fn 用户命令全链路() {
    let (state, dir) = crate::test_support::state("goal-command");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;

    let set = crate::goal::engine::run_command(
        &state,
        &sid,
        crate::goal::Command::Set {
            objective: "重构存储层".into(),
        },
        None,
    )
    .unwrap();
    assert_eq!(set.goal.as_ref().unwrap().objective, "重构存储层");
    let run = set.run.expect("Set 必须建出目标轮");
    state.runs.request_cancel(&run.id);

    let paused =
        crate::goal::engine::run_command(&state, &sid, crate::goal::Command::Pause, None).unwrap();
    assert_eq!(paused.goal.unwrap().status, db::GOAL_STATUS_PAUSED);

    let resumed =
        crate::goal::engine::run_command(&state, &sid, crate::goal::Command::Resume, None).unwrap();
    assert_eq!(resumed.goal.unwrap().status, db::GOAL_STATUS_ACTIVE);

    crate::goal::engine::run_command(&state, &sid, crate::goal::Command::Clear, None).unwrap();
    assert!(state.db.session_goal(&sid).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 裸 `/goal` 认领工作区规格书
// ---------------------------------------------------------------------------

/// 工整地写一份规格书并返回它所在的临时目录。
fn write_goal_file(tag: &str, rel: &str, body: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("coder-test-goalfile-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    dir
}

/// 裸 `/goal`：工作区有规格书时按它设置目标并开一轮，正文逐字等于文件内容。
///
/// 反向对照：把 `read_goal_file` 的 `GOAL_FILES` 顺序调成 `.pi` 在前 → 第一条断言红
/// （`.coder` 那份优先）。
#[tokio::test]
async fn 裸goal按工作区规格书设置目标() {
    let (state, data_dir) = crate::test_support::state("goal-from-file");
    let ws = write_goal_file("basic", ".coder/goal.md", "# 目标\n\n把 p95 降到 120ms。\n");
    let sid = state.db.create_session(&ws.to_string_lossy()).unwrap().id;

    let out =
        crate::goal::engine::run_command(&state, &sid, crate::goal::Command::SetFromFile, None)
            .unwrap();
    let goal = out.goal.expect("必须设成目标");
    assert_eq!(
        goal.objective, "# 目标\n\n把 p95 降到 120ms。",
        "目标正文必须逐字等于规格书（只剥首尾空白）"
    );
    assert!(out.run.is_some(), "裸 /goal 且找到规格书必须开一轮");
    state.runs.request_cancel(&out.run.expect("有 run").id);

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// `.coder/goal.md` 优先于 `.pi/goal.md`；只有后者时用后者。
///
/// 反向对照：把 `GOAL_FILES` 的两项顺序对调 → 第一条断言红。
#[tokio::test]
async fn 规格书层叠_coder优先pi垫底() {
    let (state, data_dir) = crate::test_support::state("goal-from-file-layer");
    let ws = write_goal_file("layer", ".coder/goal.md", "coder 版");
    std::fs::create_dir_all(ws.join(".pi")).unwrap();
    std::fs::write(ws.join(".pi/goal.md"), "pi 版").unwrap();
    let sid = state.db.create_session(&ws.to_string_lossy()).unwrap().id;

    let out =
        crate::goal::engine::run_command(&state, &sid, crate::goal::Command::SetFromFile, None)
            .unwrap();
    assert_eq!(
        out.goal.unwrap().objective,
        "coder 版",
        "两份都在时必须用 .coder"
    );
    state.runs.request_cancel(&out.run.unwrap().id);

    // 删掉 .coder 那份 → 回落到 .pi
    std::fs::remove_file(ws.join(".coder/goal.md")).unwrap();
    let out =
        crate::goal::engine::run_command(&state, &sid, crate::goal::Command::SetFromFile, None)
            .unwrap();
    assert_eq!(
        out.goal.unwrap().objective,
        "pi 版",
        "只有 .pi 一份时必须用它（兼容层）"
    );
    if let Some(run) = out.run {
        state.runs.request_cancel(&run.id);
    }

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// 没有规格书时裸 `/goal` 退化成「查看」，**不建 run**、不报错。
///
/// 反向对照：把 `SetFromFile` 的无文件分支改成 `Err(...)` → 第一条断言红；
/// 改成照样建 run → 第二条断言红。
#[tokio::test]
async fn 裸goal没有规格书时退化成查看() {
    let (state, data_dir) = crate::test_support::state("goal-from-file-none");
    let ws = write_goal_file("none", ".coder/keep.txt", "占位");
    let sid = state.db.create_session(&ws.to_string_lossy()).unwrap().id;
    assert!(state.runs.active_run_for_session(&sid).is_none());

    let out =
        crate::goal::engine::run_command(&state, &sid, crate::goal::Command::SetFromFile, None)
            .unwrap();
    assert!(out.goal.is_none(), "没有规格书时不应造出目标");
    assert!(out.run.is_none(), "没有规格书时不得开一轮");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// 超长规格书必须被**可读地**拒绝，而不是静默截断。
///
/// `MAX_OBJECTIVE_CHARS` 之所以从 codex 的 4,000 抬到 20,000，就是因为实测的两份
/// 真实规格书是 10,756 / 10,526 字符——沿用旧上限会让这条路径 100% 失败。
#[test]
fn 规格书超上限被可读拒绝_且真实样本放得下() {
    // 真实样本量级必须放得下：拿实测最长那份的字符数**真走一遍校验**，
    // 而不是断言常量大小（那样 clippy 会指出断言在编译期恒真，等于没测）。
    assert!(
        crate::goal::validate_objective(&"x".repeat(10_756)).is_ok(),
        "实测最长的规格书是 10,756 字符，校验必须放行，否则 /goal 读文件这条路径永远失败"
    );
    let too_long = "x".repeat(crate::goal::MAX_OBJECTIVE_CHARS + 1);
    assert!(
        crate::goal::validate_objective(&too_long)
            .unwrap_err()
            .contains("过长"),
        "超上限必须给出可读错误"
    );
    assert!(
        crate::goal::validate_objective(&"x".repeat(crate::goal::MAX_OBJECTIVE_CHARS)).is_ok(),
        "恰好等于上限必须放行"
    );
}
