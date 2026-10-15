//! 长期目标模块的测试：持久层、推进/终止决策、提问时限解析、参数校验。

use super::*;

fn state_and_dir(tag: &str) -> (SharedState, std::path::PathBuf) {
    let (state, dir) = crate::test_support::state(tag);
    // 测试直接调内部函数（绕过 HTTP 启动路径），因此这里显式建表——
    // 与 `bootstrap` 里 `goal::ensure_schema` 同一入口，保证 schema 与生产一致。
    ensure_schema(&state.db).unwrap();
    (state, dir)
}

/// 建一个会话（goal 必须挂在真实会话上）。
fn new_session(state: &SharedState, cwd: &str) -> String {
    state.db.create_session(cwd).unwrap().id
}

// ---------------------------------------------------------------------------
// 持久层
// ---------------------------------------------------------------------------

#[test]
fn 建表幂等且每会话至多一个活跃目标() {
    let (state, dir) = state_and_dir("goal-schema");
    ensure_schema(&state.db).unwrap(); // 二次调用不得报错
    let sid = new_session(&state, ".");
    // 直接插两条 active 目标：第二个必须被部分唯一索引拒绝（库级保证单活跃）。
    let mut g1 = Goal {
        id: "g1".into(),
        session_id: sid.clone(),
        objective: "目标一".into(),
        done_when: None,
        status: "active".into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g1).unwrap();
    assert!(active_for_session(&state.db, &sid).is_some());
    let mut g2 = g1.clone();
    g2.id = "g2".into();
    assert!(
        db_insert_goal(&state.db, &g2).is_err(),
        "同一会话的第二个活跃目标必须被库级索引拒绝"
    );
    // 终态后可以再开一个活性目标
    g1.status = "completed".into();
    g1.finished_at = Some(crate::clock::now_rfc3339());
    db_save_goal(&state.db, &g1).unwrap();
    assert!(active_for_session(&state.db, &sid).is_none());
    assert!(db_insert_goal(&state.db, &g2).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 最新目标查询取最近一条() {
    let (state, dir) = state_and_dir("goal-latest");
    let sid = new_session(&state, ".");
    let mut old = Goal {
        id: "old".into(),
        session_id: sid.clone(),
        objective: "旧".into(),
        done_when: None,
        status: "cancelled".into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: Some("停止".into()),
        created_at: "2020-01-01T00:00:00Z".into(),
        updated_at: "2020-01-01T00:00:00Z".into(),
        finished_at: Some("2020-01-01T00:00:00Z".into()),
    };
    db_insert_goal(&state.db, &old).unwrap();
    old.id = "new".into();
    old.objective = "新".into();
    old.created_at = "2026-01-01T00:00:00Z".into();
    old.updated_at = old.created_at.clone();
    db_insert_goal(&state.db, &old).unwrap();
    let latest = latest_for_session(&state.db, &sid).unwrap().unwrap();
    assert_eq!(latest.id, "new");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 设置读取与钳制
// ---------------------------------------------------------------------------

#[test]
fn 提问超时按上下文分流且被钳制() {
    let (state, dir) = state_and_dir("goal-timeout");
    let sid = new_session(&state, ".");
    // 无目标：用普通设置；默认 = ask::ANSWER_TIMEOUT_SECS
    assert_eq!(
        ask_timeout_secs(&state.db, &sid),
        crate::ask::ANSWER_TIMEOUT_SECS
    );
    state.db.set_setting(SETTING_ASK_TIMEOUT, "42").unwrap();
    assert_eq!(ask_timeout_secs(&state.db, &sid), 42);
    // 超范围的值必须被钳到上限（不让一个手改的巨大数字把等待变成无界）
    state
        .db
        .set_setting(SETTING_ASK_TIMEOUT, "99999999")
        .unwrap();
    assert_eq!(ask_timeout_secs(&state.db, &sid), ASK_TIMEOUT_MAX_SECS);
    // 坏值回落默认（宽容，不报错）
    state.db.set_setting(SETTING_ASK_TIMEOUT, "abc").unwrap();
    assert_eq!(
        ask_timeout_secs(&state.db, &sid),
        crate::ask::ANSWER_TIMEOUT_SECS
    );
    // 目标活跃：改用 goal 短时限
    state
        .db
        .set_setting(SETTING_GOAL_ASK_TIMEOUT, "77")
        .unwrap();
    let mut g = Goal {
        id: "g".into(),
        session_id: sid.clone(),
        objective: "o".into(),
        done_when: None,
        status: "active".into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    assert_eq!(
        ask_timeout_secs(&state.db, &sid),
        77,
        "目标活跃应改用 goal 时限"
    );
    // 目标终态后回到普通时限
    g.status = "completed".into();
    g.finished_at = Some(crate::clock::now_rfc3339());
    db_save_goal(&state.db, &g).unwrap();
    assert_eq!(
        ask_timeout_secs(&state.db, &sid),
        crate::ask::ANSWER_TIMEOUT_SECS
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 轮数上限被钳制在合法范围() {
    let (state, dir) = state_and_dir("goal-maxturns");
    assert_eq!(max_turns_setting(&state.db), DEFAULT_MAX_TURNS);
    state.db.set_setting(SETTING_MAX_TURNS, "3").unwrap();
    assert_eq!(max_turns_setting(&state.db), 3);
    state.db.set_setting(SETTING_MAX_TURNS, "99999").unwrap();
    assert_eq!(max_turns_setting(&state.db), MAX_TURNS_LIMIT);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// finish_goal 工具
// ---------------------------------------------------------------------------

#[test]
fn 无目标时finish_goal如实拒绝() {
    let (state, dir) = state_and_dir("goal-nogoal");
    let sid = new_session(&state, ".");
    let v = execute_finish(
        &state.db,
        &sid,
        &serde_json::json!({"report": "<div>x</div>"}),
    );
    assert_eq!(v["ok"], false);
    assert!(v["error"]
        .as_str()
        .unwrap()
        .contains("没有进行中的长期目标"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn finish_goal写入报告与声明标记() {
    let (state, dir) = state_and_dir("goal-finish");
    let sid = new_session(&state, ".");
    let g = Goal {
        id: "g".into(),
        session_id: sid.clone(),
        objective: "o".into(),
        done_when: None,
        status: "active".into(),
        turns: 2,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    let v = execute_finish(
        &state.db,
        &sid,
        &serde_json::json!({"report": "<div>done</div>"}),
    );
    assert_eq!(v["ok"], true);
    assert_eq!(
        v["goal"], true,
        "结果必须带 goal 标记供循环区分 finish_task"
    );
    let saved = active_for_session(&state.db, &sid).unwrap();
    assert_eq!(saved.finish_claimed, 1);
    assert_eq!(saved.report.as_deref(), Some("<div>done</div>"));
    assert_eq!(saved.status, "active", "归档由 supervise 完成，工具只标记");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// supervise 决策
// ---------------------------------------------------------------------------

/// 造一条「活跃目标 + 当前轮 run」的状态，返回 goal id。
///
/// 当前轮 run 建好后**立即置为终态 done**：supervise 只在「本轮的 run 已经结束」时被
/// 调用，而 `advance` 要为下一轮建新 run——会话的部分唯一索引 `idx_runs_one_active`
/// 要求同一会话至多一个非终态 run，留着 dummy run 活跃会让下一轮建不出来。
/// 真实运行时 supervise 是在 `finalize_run`（已落终态）之后被调用的，与此一致。
fn seeded_active_goal(state: &SharedState, sid: &str, objective: &str, turns: u32) -> String {
    let run = state.runs.create(sid, "dummy turn prompt").unwrap();
    state.db.update_run_status(&run.id, "running").unwrap();
    state.db.finish_run_or_log(&run.id, "done", None);
    let g = Goal {
        id: "g-active".into(),
        session_id: sid.to_string(),
        objective: objective.to_string(),
        done_when: None,
        status: "active".into(),
        turns,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: Some(run.id.clone()),
        finish_claimed: 0,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    g.id
}

#[test]
fn 已声明完成时supervise直接归档() {
    let (state, dir) = state_and_dir("goal-sup-complete");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 3);
    let mut g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    g.finish_claimed = 1;
    g.report = Some("<div>报告</div>".into());
    db_save_goal(&state.db, &g).unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "done", Some("<div>报告</div>"), None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, "completed");
    assert!(after.finished_at.is_some());
    assert!(after.report.is_some());
    // 归档后不再有活跃目标（允许再开新目标）
    assert!(active_for_session(&state.db, &sid).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 取消当前轮即取消整个目标() {
    let (state, dir) = state_and_dir("goal-sup-cancel");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 2);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "cancelled", None, None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, "cancelled");
    assert!(after.stop_reason.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 成功轮推进到下一轮并新建run() {
    let (state, dir) = state_and_dir("goal-sup-advance");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "把功能做完", 1);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(
        &state,
        &sid,
        &run_id,
        "done",
        Some("本轮完成了 A 部分"),
        None,
    );
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, "active");
    assert_eq!(after.turns, 2, "成功轮应 +1");
    assert_ne!(after.current_run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(after.consecutive_errors, 0);
    // 新建的 run 内容应含续跑提示里的目标与上一轮摘要
    let new_run = state
        .db
        .get_run(after.current_run_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        new_run.user_content.contains("把功能做完"),
        "{}",
        new_run.user_content
    );
    assert!(
        new_run.user_content.contains("本轮完成了 A 部分"),
        "{}",
        new_run.user_content
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 首轮失败续跑一次连续失败则终止() {
    let (state, dir) = state_and_dir("goal-sup-error");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 1);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    // 第一次失败：还应续跑（consecutive_errors=1 < MAX）
    supervise(&state, &sid, &run_id, "error", None, Some("编译不过"));
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, "active");
    assert_eq!(after.consecutive_errors, 1);
    assert_eq!(after.turns, 2);
    // 第二轮再失败：达到容忍度 → failed
    let run2 = after.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run2, "error", None, Some("还是不过"));
    let after2 = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after2.status, "failed");
    assert!(after2.stop_reason.as_deref().unwrap().contains("连续"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 超过轮数上限即判失败() {
    let (state, dir) = state_and_dir("goal-sup-maxturns");
    let sid = new_session(&state, ".");
    // turns 已到 max：下一次推进必超限
    let gid = seeded_active_goal(&state, &sid, "做事", 5);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "done", Some("又做了一点"), None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, "failed");
    assert!(after.stop_reason.as_deref().unwrap().contains("轮数上限"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn supervise不处理非当前轮的run() {
    let (state, dir) = state_and_dir("goal-sup-other");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 1);
    // 传一个不属于该目标的 run id：不得改动目标
    supervise(&state, &sid, "some-other-run", "done", Some("x"), None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, "active");
    assert_eq!(after.turns, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 启动恢复
// ---------------------------------------------------------------------------

#[tokio::test]
async fn 恢复时对已终态当前轮就地推进() {
    let (state, dir) = state_and_dir("goal-recover");
    let sid = new_session(&state, ".");
    // 造一个已经 done 的当前轮 run（模拟：run 收尾后进程在 supervise 前被杀）
    let run = state.runs.create(&sid, "first").unwrap();
    state.db.update_run_status(&run.id, "running").unwrap();
    state.db.finish_run_or_log(&run.id, "done", None);
    let g = Goal {
        id: "g-rec".into(),
        session_id: sid.clone(),
        objective: "恢复目标".into(),
        done_when: None,
        status: "active".into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: Some(run.id.clone()),
        finish_claimed: 0,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    recover_stale(state.clone()).await;
    let after = db_get_goal(&state.db, "g-rec").unwrap().unwrap();
    assert_eq!(after.turns, 2, "已终态的当前轮应被推进");
    assert_eq!(after.status, "active");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 恢复时对已声明完成的目标归档() {
    let (state, dir) = state_and_dir("goal-recover-done");
    let sid = new_session(&state, ".");
    let run = state.runs.create(&sid, "first").unwrap();
    state.db.update_run_status(&run.id, "running").unwrap();
    state.db.finish_run_or_log(&run.id, "done", None);
    let g = Goal {
        id: "g-recdone".into(),
        session_id: sid.clone(),
        objective: "恢复目标".into(),
        done_when: None,
        status: "active".into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: Some(run.id.clone()),
        finish_claimed: 1,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: Some("<div>done</div>".into()),
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    recover_stale(state.clone()).await;
    let after = db_get_goal(&state.db, "g-recdone").unwrap().unwrap();
    assert_eq!(after.status, "completed");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 提示词
// ---------------------------------------------------------------------------

#[test]
fn 首轮与续跑提示都含目标与完成标准() {
    let first = first_round_prompt("修好登录", Some("测试全绿"), 8, 0);
    assert!(first.contains("修好登录"));
    assert!(first.contains("测试全绿"));
    assert!(first.contains("finish_goal"));
    assert!(
        first.contains("不要调用 ask_user_question"),
        "无人值守必须讲清不要提问"
    );
    // 未给完成标准时如实说明，而不是编造一条
    assert!(first_round_prompt("x", None, 8, 0).contains("用户未显式给出完成标准"));

    let mut g = Goal {
        id: "g".into(),
        session_id: "s".into(),
        objective: "修好登录".into(),
        done_when: Some("测试全绿".into()),
        status: "active".into(),
        turns: 3,
        max_turns: 8,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,

        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    let cont = continuation_prompt(&g, "done", Some("已完成 A"), None);
    assert!(cont.contains("第 3 轮"));
    assert!(cont.contains("已完成 A"));
    assert!(cont.contains("不要重复已完成的部分"));
    // 失败轮的续跑提示必须带失败原因
    g.turns = 2;
    let cont_err = continuation_prompt(&g, "error", None, Some("编译错误 X"));
    assert!(cont_err.contains("编译错误 X"));
    assert!(cont_err.contains("失败"));
}

#[test]
fn 工具定义声明结局语义与HTML契约() {
    let d = tool_def_def();
    assert_eq!(d.name, TOOL_NAME);
    for needle in [
        "complete",
        "blocked",
        "HTML",
        "finish_goal",
        "禁止调用",
        "连续",
    ] {
        assert!(d.description.contains(needle), "描述缺少 {needle}");
    }
    assert_eq!(
        d.parameters["properties"]["report"]["type"],
        serde_json::json!("string")
    );
    // outcome 是 complete/blocked 枚举；blocker 是可选字符串
    assert_eq!(
        d.parameters["properties"]["outcome"]["enum"],
        serde_json::json!(["complete", "blocked"])
    );
    assert_eq!(
        d.parameters["properties"]["blocker"]["type"],
        serde_json::json!("string")
    );
}

#[test]
fn 只读状态工具定义无参数且只在目标工具清单出现() {
    let d = status_tool_def();
    assert_eq!(d.name, STATUS_TOOL_NAME);
    assert!(d.description.contains("token"));
    // 无参数对象：properties 为空
    assert_eq!(
        d.parameters["properties"],
        serde_json::json!({}),
        "只读查询不得有参数"
    );
    // 与 finish_goal 一起进条件性工具清单（goal_active=true 时两者都在）
    let mut defs = vec![];
    crate::tool_catalog::append_conditional_defs(&mut defs, &[], &[], false, false, true);
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&STATUS_TOOL_NAME));
    assert!(names.contains(&TOOL_NAME));
    // 非 goal 轮两个都不下发
    let mut defs2 = vec![];
    crate::tool_catalog::append_conditional_defs(&mut defs2, &[], &[], false, false, false);
    let names2: Vec<&str> = defs2.iter().map(|d| d.name.as_str()).collect();
    assert!(!names2.contains(&STATUS_TOOL_NAME));
    assert!(!names2.contains(&TOOL_NAME));
}

#[test]
fn 只读状态工具返回目标进度与预算() {
    let (state, dir) = state_and_dir("goal-status-tool");
    let sid = new_session(&state, ".");
    // 无活跃目标：active=false，不报错（模型在普通对话里误调也只得到空状态）
    let v = execute_status(&state.db, &sid);
    assert_eq!(v["ok"], true);
    assert_eq!(v["active"], false);

    let mut g = Goal {
        id: "gs".into(),
        session_id: sid.clone(),
        objective: "o".into(),
        done_when: None,
        status: STATUS_ACTIVE.into(),
        turns: 2,
        max_turns: 9,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,
        finish_outcome: None,
        blocked_count: 2,
        last_blocker: Some("缺权限".into()),
        report: None,
        token_budget: 1000,
        tokens_used: 300,
        usage_since: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    let v = execute_status(&state.db, &sid);
    assert_eq!(v["active"], true);
    assert_eq!(v["status"], "active");
    assert_eq!(v["objective"], "o");
    assert!(v["done_when"].is_null(), "无完成标准时为 null");
    assert_eq!(v["turns"], 2);
    assert_eq!(v["max_turns"], 9);
    assert_eq!(v["blocked_count"], 2);
    assert_eq!(v["blocked_limit"], MAX_CONSECUTIVE_BLOCKED);
    assert_eq!(v["last_blocker"], "缺权限");
    assert_eq!(v["token_budget"], 1000);
    assert_eq!(v["tokens_used"], 300);
    assert_eq!(v["token_remaining"], 700);

    // 不设预算时 remaining 为 null（不是 0：0 会被误读成「已耗尽」）
    g.id = "gs2".into();
    g.token_budget = 0;
    g.blocked_count = 0;
    g.last_blocker = None;
    db_insert_goal(&state.db, &g).unwrap_err(); // 同会话第二个 active 被索引拒绝——用独立会话
    let sid2 = new_session(&state, ".");
    g.id = "gs2".into();
    g.session_id = sid2.clone();
    db_insert_goal(&state.db, &g).unwrap();
    let v2 = execute_status(&state.db, &sid2);
    assert!(
        v2["token_remaining"].is_null(),
        "不设预算时剩余量必须为 null"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// blocked 语义（trae update_goal 口径：同一阻塞连续 3 轮才判 blocked）
// ---------------------------------------------------------------------------

/// 在**当前线程** runtime 里跑同步闭包：`start`/supervise 内部的 `tokio::spawn` 会被
/// 调度但闭包无 await 点 → 派生的真实 run 任务**一次都不会 poll**，runtime 丢弃时中止。
/// 多轮决策测试因此不受后台 agent 任务收尾竞态干扰（否则它会抢先 finalize 测试建的 run）。
fn scoped<T, F: FnOnce() -> T>(f: F) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move { f() })
}

/// 用当前轮 run 已终态的活跃目标，调一次 outcome=blocked 的 finish_goal，
/// 返回（更新后的 goal, 当前轮 run_id）。
fn claim_blocked(state: &SharedState, sid: &str, blocker: &str) -> (Goal, String) {
    let run = state.runs.create(sid, "turn").unwrap();
    state.db.update_run_status(&run.id, "running").unwrap();
    state.db.finish_run_or_log(&run.id, "done", None);
    // 挂一个 active goal 指向这个 run
    let g = Goal {
        id: "g-blk".into(),
        session_id: sid.to_string(),
        objective: "做事".into(),
        done_when: None,
        status: STATUS_ACTIVE.into(),
        turns: 1,
        max_turns: 50,
        consecutive_errors: 0,
        current_run_id: Some(run.id.clone()),
        finish_claimed: 0,
        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        report: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    let v = execute_finish(
        &state.db,
        sid,
        &serde_json::json!({"report": "<div>卡住</div>", "outcome": "blocked", "blocker": blocker}),
    );
    assert_eq!(v["ok"], true);
    assert_eq!(v["outcome"], "blocked");
    (db_get_goal(&state.db, "g-blk").unwrap().unwrap(), run.id)
}

/// 把「上一轮 supervice 后建出的新 run」置终态，再以同/新 blocker 声明一次。
fn blocked_again(state: &SharedState, sid: &str, prev_run: &str, blocker: &str) -> (Goal, String) {
    // supervise 已在调用之间推进；这里取 goal 当前指向的 run（由调用方先 supervise）。
    let g = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
    let new_run = g.current_run_id.clone().unwrap();
    assert_ne!(new_run, prev_run, "每轮必须是不同的 run");
    state.db.update_run_status(&new_run, "running").unwrap();
    state.db.finish_run_or_log(&new_run, "done", None);
    let v = execute_finish(
        &state.db,
        sid,
        &serde_json::json!({"report": "<div>还是卡</div>", "outcome": "blocked", "blocker": blocker}),
    );
    assert_eq!(v["ok"], true);
    (db_get_goal(&state.db, "g-blk").unwrap().unwrap(), new_run)
}

#[test]
fn blocked缺blocker或非法outcome被拒绝() {
    let (state, dir) = state_and_dir("goal-blk-args");
    let sid = new_session(&state, ".");
    let run = state.runs.create(&sid, "t").unwrap();
    state.db.finish_run_or_log(&run.id, "done", None);
    let mut g = Goal {
        id: "g".into(),
        session_id: sid.clone(),
        objective: "o".into(),
        done_when: None,
        status: STATUS_ACTIVE.into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: Some(run.id),
        finish_claimed: 0,
        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        report: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    // blocked 不给 blocker → 拒绝
    let v = execute_finish(
        &state.db,
        &sid,
        &serde_json::json!({"report": "x", "outcome": "blocked"}),
    );
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap().contains("blocker"));
    // 非法 outcome → 拒绝
    let v = execute_finish(
        &state.db,
        &sid,
        &serde_json::json!({"report": "x", "outcome": "paused"}),
    );
    assert_eq!(v["ok"], false);
    // 拒绝不得落 claim
    g = db_get_goal(&state.db, "g").unwrap().unwrap();
    assert_eq!(g.finish_claimed, 0);
    assert_eq!(g.blocked_count, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 直接插一条带指定 blocked 状态的活跃 goal（不建 run），供按轮计数测试复用。
fn insert_goal_with_blocked(
    state: &SharedState,
    sid: &str,
    id: &str,
    finish_claimed: i64,
    finish_outcome: Option<&str>,
    blocked_count: u32,
    last_blocker: Option<&str>,
) {
    let g = Goal {
        id: id.into(),
        session_id: sid.to_string(),
        objective: "o".into(),
        done_when: None,
        status: STATUS_ACTIVE.into(),
        turns: 1,
        max_turns: 50,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed,
        finish_outcome: finish_outcome.map(str::to_string),
        blocked_count,
        last_blocker: last_blocker.map(str::to_string),
        report: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
}

fn blocked_args(blocker: &str) -> serde_json::Value {
    serde_json::json!({"report": "<div>卡住</div>", "outcome": "blocked", "blocker": blocker})
}

#[test]
fn 阻塞计数每轮至多累加一次() {
    let (state, dir) = state_and_dir("goal-blk-per-turn");
    let sid = new_session(&state, ".");
    // 已连续 2 轮同一阻塞（上一轮 supervise 续跑后的状态：finish_claimed 已清零）
    insert_goal_with_blocked(&state, &sid, "g", 0, None, 2, Some("缺权限"));

    // 本 run 第一次 blocked（同条件）→ 3
    let v = execute_finish(&state.db, &sid, &blocked_args("缺权限"));
    assert_eq!(v["blocked_count"], 3);
    // 同一 run 内再调一次（同条件）→ 仍 3，不得虚增到 4
    let v = execute_finish(&state.db, &sid, &blocked_args("缺权限"));
    assert_eq!(v["blocked_count"], 3);
    // 同一 run 内第三次也一样（幂等）
    let v = execute_finish(&state.db, &sid, &blocked_args("  缺权限  "));
    assert_eq!(v["blocked_count"], 3);
    let g = db_get_goal(&state.db, "g").unwrap().unwrap();
    assert_eq!(g.blocked_count, 3);
    assert_eq!(g.finish_outcome.as_deref(), Some("blocked"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 同一轮内改写blocker按新条件重新计数() {
    let (state, dir) = state_and_dir("goal-blk-rewrite");
    let sid = new_session(&state, ".");
    // 上一轮已以「缺权限」阻塞 1 次，本 run 首次 claim 已落库（finish_claimed=1, count=2）
    insert_goal_with_blocked(&state, &sid, "g", 1, Some("blocked"), 2, Some("缺权限"));
    // 模型同一 run 内改口为另一个 blocker → 新条件从 1 重新累计，不能沿用 2
    let v = execute_finish(&state.db, &sid, &blocked_args("其实是缺网络"));
    assert_eq!(v["blocked_count"], 1);
    let g = db_get_goal(&state.db, "g").unwrap().unwrap();
    assert_eq!(g.last_blocker.as_deref(), Some("其实是缺网络"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 同一轮内先complete后blocked从1计数且不污染历史() {
    let (state, dir) = state_and_dir("goal-blk-flip");
    let sid = new_session(&state, ".");
    // 上一轮阻塞 2 次后续跑（claim 已清零，历史 blocker 保留）
    insert_goal_with_blocked(&state, &sid, "g", 0, None, 2, Some("缺权限"));
    // 本 run 模型先报 complete → 计数清零、blocker 清空
    let vc = execute_finish(
        &state.db,
        &sid,
        &serde_json::json!({"report": "<div>完成</div>"}),
    );
    assert_eq!(vc["outcome"], "complete");
    // 又改口 blocked（还是同一个 blocker）→ complete 已打断连续性，必须从 1 重新计数，
    // 不允许沿历史 2 直接累到 3 触发终止
    let v = execute_finish(&state.db, &sid, &blocked_args("缺权限"));
    assert_eq!(v["blocked_count"], 1, "同轮 complete→blocked 必须重新计数");
    let g = db_get_goal(&state.db, "g").unwrap().unwrap();
    assert_eq!(
        g.finish_outcome.as_deref(),
        Some("blocked"),
        "结局以最后一次调用为准"
    );
    assert_eq!(g.blocked_count, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 首次complete声明清零历史阻塞计数() {
    let (state, dir) = state_and_dir("goal-blk-complete-reset");
    let sid = new_session(&state, ".");
    // 上一轮阻塞 2 次后续跑（claim 已清零）
    insert_goal_with_blocked(&state, &sid, "g", 0, None, 2, Some("缺权限"));
    // 本轮成功交付：complete 必须打断连续阻塞
    let v = execute_finish(
        &state.db,
        &sid,
        &serde_json::json!({"report": "<div>完成</div>"}),
    );
    assert_eq!(v["ok"], true);
    let g = db_get_goal(&state.db, "g").unwrap().unwrap();
    assert_eq!(g.blocked_count, 0, "complete 后阻塞计数必须清零");
    assert!(g.last_blocker.is_none());
    assert_eq!(g.finish_outcome.as_deref(), Some("complete"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 同一阻塞连续两轮续跑第三轮判blocked() {
    let (state, dir) = state_and_dir("goal-blk-3");
    let sid = new_session(&state, ".");
    scoped(|| {
        // 第 1 轮 blocked
        let (g1, r1) = claim_blocked(&state, &sid, "  需要管理员权限  ");
        assert_eq!(g1.blocked_count, 1, "首次报告计数为 1");
        assert_eq!(g1.last_blocker.as_deref(), Some("需要管理员权限"));
        supervise(&state, &sid, &r1, "done", None, None);
        let after1 = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        assert_eq!(
            after1.status, STATUS_ACTIVE,
            "第 1 次阻塞必须续跑，不得终止"
        );
        assert_eq!(after1.finish_claimed, 0, "续跑要清掉本轮 claim");
        assert_eq!(after1.blocked_count, 1, "计数跨轮保留");
        assert_eq!(after1.turns, 2);

        // 第 2 轮：同一 blocker（仅空白差异）→ 计数 2，仍续跑
        let (_g2, r2) = blocked_again(&state, &sid, &r1, "需要管理员权限");
        let g2b = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        assert_eq!(g2b.blocked_count, 2);
        supervise(&state, &sid, &r2, "done", None, None);
        let after2 = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        assert_eq!(after2.status, STATUS_ACTIVE);
        assert_eq!(after2.turns, 3);

        // 第 3 轮：同一 blocker → 计数 3 → supervise 判 blocked 终态
        let (_g3, r3) = blocked_again(&state, &sid, &r2, "需要管理员权限");
        let g3b = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        assert_eq!(g3b.blocked_count, 3);
        supervise(&state, &sid, &r3, "done", None, None);
        let fin = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        assert_eq!(
            fin.status, STATUS_BLOCKED,
            "连续 3 轮同一阻塞必须判 blocked"
        );
        assert!(fin.finished_at.is_some());
        assert!(fin
            .stop_reason
            .as_deref()
            .unwrap()
            .contains("需要管理员权限"));
        assert!(
            active_for_session(&state.db, &sid).is_none(),
            "终态后无活跃目标"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：最后一轮（turns==max_turns）模型报告 blocked 且未达三连上限时，
/// settle_claimed 的 blocked 分支委托给 advance——轮数自增后超限必须判 failed，
/// 不允许「blocked 想续跑」就绕过轮数上限再开一轮。
#[test]
fn blocked发生在最后一轮时遵守轮数上限不额外续跑() {
    let (state, dir) = state_and_dir("goal-blk-lastturn");
    let sid = new_session(&state, ".");
    scoped(|| {
        // 当前轮（第 2 轮 = 上限轮）已终态；此前已连续报告 1 次同一阻塞（1 < 3）。
        let run = state.runs.create(&sid, "turn").unwrap();
        state.db.update_run_status(&run.id, "running").unwrap();
        state.db.finish_run_or_log(&run.id, "done", None);
        let g = Goal {
            id: "g-last".into(),
            session_id: sid.clone(),
            objective: "做事".into(),
            done_when: None,
            status: STATUS_ACTIVE.into(),
            turns: 2,
            max_turns: 2,
            consecutive_errors: 0,
            current_run_id: Some(run.id.clone()),
            finish_claimed: 1,
            finish_outcome: Some(OUTCOME_BLOCKED.into()),
            blocked_count: 1,
            last_blocker: Some("需要管理员权限".into()),
            report: Some("<div>卡住</div>".into()),
            token_budget: 0,
            tokens_used: 0,
            usage_since: None,
            stop_reason: None,
            created_at: crate::clock::now_rfc3339(),
            updated_at: crate::clock::now_rfc3339(),
            finished_at: None,
        };
        db_insert_goal(&state.db, &g).unwrap();
        supervise(&state, &sid, &run.id, "done", None, None);
        let after = db_get_goal(&state.db, "g-last").unwrap().unwrap();
        assert_eq!(
            after.status, STATUS_FAILED,
            "最后一轮 blocked 未达三连，仍受轮数上限约束，必须 failed 而非续跑"
        );
        assert!(after.stop_reason.as_deref().unwrap().contains("轮数上限"));
        assert_eq!(after.turns, 3, "轮数照常自增后才判超限");
        assert_eq!(
            after.current_run_id.as_deref(),
            Some(run.id.as_str()),
            "超限后不得新建续跑 run"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：blocked 续跑与正常推进走同一个 advance，token 预算耗尽时必须判 failed，
/// 不允许借「报告阻塞、要求换做法续跑」绕过预算再开一轮。
#[test]
fn blocked续跑时预算耗尽判失败而非绕过预算() {
    let (state, dir) = state_and_dir("goal-blk-budget");
    let sid = new_session(&state, ".");
    scoped(|| {
        let run = state.runs.create(&sid, "turn").unwrap();
        state.db.update_run_status(&run.id, "running").unwrap();
        state.db.finish_run_or_log(&run.id, "done", None);
        let g = Goal {
            id: "g-bbudget".into(),
            session_id: sid.clone(),
            objective: "做事".into(),
            done_when: None,
            status: STATUS_ACTIVE.into(),
            turns: 1,
            max_turns: 50,
            consecutive_errors: 0,
            current_run_id: Some(run.id.clone()),
            finish_claimed: 1,
            finish_outcome: Some(OUTCOME_BLOCKED.into()),
            blocked_count: 1,
            last_blocker: Some("需要管理员权限".into()),
            report: Some("<div>卡住</div>".into()),
            token_budget: 100,
            tokens_used: 0,
            usage_since: None,
            stop_reason: None,
            created_at: crate::clock::now_rfc3339(),
            updated_at: crate::clock::now_rfc3339(),
            finished_at: None,
        };
        db_insert_goal(&state.db, &g).unwrap();
        // goal 创建之后花了 120 tokens（超过 100 预算）。
        let now = crate::clock::now_rfc3339();
        state
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
                 VALUES(?1,'assistant','本轮回复',120,?2)",
                rusqlite::params![sid, now],
            )
            .unwrap();
        supervise(&state, &sid, &run.id, "done", None, None);
        let after = db_get_goal(&state.db, "g-bbudget").unwrap().unwrap();
        assert_eq!(
            after.status, STATUS_FAILED,
            "blocked 续跑同样受预算约束，超预算必须 failed"
        );
        assert!(after.stop_reason.as_deref().unwrap().contains("token 预算"));
        assert_eq!(after.tokens_used, 120);
        assert_eq!(
            after.current_run_id.as_deref(),
            Some(run.id.as_str()),
            "超预算后不得新建续跑 run"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 阻塞条件变化时计数重置为1() {
    let (state, dir) = state_and_dir("goal-blk-change");
    let sid = new_session(&state, ".");
    scoped(|| {
        let (_g1, r1) = claim_blocked(&state, &sid, "缺依赖 A");
        supervise(&state, &sid, &r1, "done", None, None);
        // 第二轮换了 blocker → 计数重置为 1，不允许直接累到 2
        let (g2, r2) = blocked_again(&state, &sid, &r1, "缺依赖 B（完全不同的条件）");
        assert_eq!(g2.blocked_count, 1, "新阻塞条件必须重新计数");
        assert_eq!(
            g2.last_blocker.as_deref(),
            Some("缺依赖 B（完全不同的条件）")
        );
        supervise(&state, &sid, &r2, "done", None, None);
        let after = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        assert_eq!(after.status, STATUS_ACTIVE, "换条件后远未到 3 轮，必须继续");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 正常推进轮清零阻塞计数() {
    let (state, dir) = state_and_dir("goal-blk-reset");
    let sid = new_session(&state, ".");
    scoped(|| {
        let (_g1, r1) = claim_blocked(&state, &sid, "条件 X");
        supervise(&state, &sid, &r1, "done", None, None);
        assert_eq!(
            db_get_goal(&state.db, "g-blk")
                .unwrap()
                .unwrap()
                .blocked_count,
            1
        );
        // 下一轮正常收尾（没有 finish_goal）：supervise 的 done 分支清零
        let g = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        let r2 = g.current_run_id.clone().unwrap();
        state.db.update_run_status(&r2, "running").unwrap();
        state
            .db
            .finish_run_or_log(&r2, "done", Some("本轮取得进展"));
        supervise(&state, &sid, &r2, "done", Some("本轮取得进展"), None);
        let after = db_get_goal(&state.db, "g-blk").unwrap().unwrap();
        assert_eq!(after.blocked_count, 0, "推进轮必须清零阻塞计数");
        assert!(after.last_blocker.is_none());
        assert_eq!(after.status, STATUS_ACTIVE);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn blocked续跑提示含次数与换做法要求() {
    let mut g = Goal {
        id: "g".into(),
        session_id: "s".into(),
        objective: "修好登录".into(),
        done_when: None,
        status: STATUS_ACTIVE.into(),
        turns: 2,
        max_turns: 8,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 1,
        finish_outcome: Some("blocked".into()),
        blocked_count: 2,
        last_blocker: Some("需要管理员权限".into()),
        report: Some("<div>已试过 A/B</div>".into()),
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    let p = continuation_prompt(
        &g,
        "blocked",
        Some("<div>已试过 A/B</div>"),
        Some("需要管理员权限"),
    );
    assert!(p.contains("连续第 2/3 轮"));
    assert!(p.contains("需要管理员权限"));
    assert!(p.contains("换一种"));
    // 预算行：预算 0 时不应出现
    assert!(!p.contains("Token 预算"));
    g.token_budget = 100_000;
    g.tokens_used = 25_000;
    let p2 = continuation_prompt(&g, "blocked", None, Some("x"));
    assert!(p2.contains("Token 预算"));
    assert!(p2.contains("剩余约 75000"));
    // 首轮提示在有预算时也要带预算行
    let first = first_round_prompt("o", None, 8, 100_000);
    assert!(first.contains("Token 预算"));
    let first0 = first_round_prompt("o", None, 8, 0);
    assert!(!first0.contains("Token 预算"));
}

#[test]
fn token预算设置解析与快照() {
    let (state, dir) = state_and_dir("goal-budget-set");
    assert_eq!(token_budget_setting(&state.db), 0, "默认不设限");
    state.db.set_setting(SETTING_TOKEN_BUDGET, "50000").unwrap();
    assert_eq!(token_budget_setting(&state.db), 50_000);
    state.db.set_setting(SETTING_TOKEN_BUDGET, "0").unwrap();
    assert_eq!(token_budget_setting(&state.db), 0);
    state.db.set_setting(SETTING_TOKEN_BUDGET, "-5").unwrap();
    assert_eq!(token_budget_setting(&state.db), 0, "负数视为不设限");
    state
        .db
        .set_setting(SETTING_TOKEN_BUDGET, "999999999999")
        .unwrap();
    assert_eq!(
        token_budget_setting(&state.db),
        TOKEN_BUDGET_LIMIT as i64,
        "超上限被钳制"
    );
    state.db.set_setting(SETTING_TOKEN_BUDGET, "abc").unwrap();
    assert_eq!(token_budget_setting(&state.db), 0, "坏值视为不设限");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 开启目标时必须**带上用户选的模式**（2026-10-15 用户报的缺陷：
/// 「用 goal 会强制切换为默认 mode，我想用的是自定义 mode」）。
///
/// 旧实现硬编码 `resolve_with_lock(None, locked)`：首轮 run 的 system 是默认模式的，
/// 而且这一下就把**会话锁死**为默认全能力（此后普通任务也跟着错）。
///
/// 判据分三层（缺一层就会看着「没改」）：
///   ① 未锁定的会话 + 传具体模式 → 首轮 run.mode = 该模式，且会话锁定值也是它；
///   ② 不传模式（None）→ 保持旧行为：锁为默认全能力（那些不传的调用点语义不变）；
///   ③ 已锁定的会话 + 传**不同**模式 → 报错（与 `POST /api/chat` 同口径，不静默忽略）。
#[test]
fn 开启目标带上用户选的模式_并锁为该模式() {
    let (state, dir) = state_and_dir("goal-mode-selection");

    // ① 未锁定 + 显式 minimal → 首轮 run 用它，且会话锁成它
    let sid = new_session(&state, ".");
    let g =
        scoped(|| start_with_budget(&state, &sid, "做事", None, None, Some("minimal")).unwrap());
    let run_id = g.current_run_id.clone().unwrap();
    let run = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(
        run.mode.as_deref(),
        Some("minimal"),
        "首轮 run 必须跑在用户选的模式上（旧缺陷：硬编码 None → 默认全能力）"
    );
    let lock = state
        .db
        .session_mode_lock(&sid)
        .unwrap()
        .expect("开启目标后会话应已锁定");
    assert!(lock.0, "开启目标会把会话锁住（与 POST /api/chat 同口径）");
    assert_eq!(
        lock.1.as_deref(),
        Some("minimal"),
        "锁定值必须是用户选的模式（旧缺陷：锁成了默认全能力，此后普通任务也跟着跑错模式）"
    );

    // ② 不传模式 → 旧行为：锁为默认全能力
    let sid2 = new_session(&state, ".");
    let g2 = scoped(|| start_with_budget(&state, &sid2, "做事", None, None, None).unwrap());
    let run2 = state
        .db
        .get_run(g2.current_run_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        run2.mode, None,
        "不传模式 = 默认全能力（既有调用点的语义不得变）"
    );

    // ③ 已锁定 + 传不同模式 → 报错（不得静默忽略，否则用户以为切换生效了）
    let sid3 = new_session(&state, ".");
    scoped(|| start_with_budget(&state, &sid3, "第一件事", None, None, Some("minimal")).unwrap());
    // 先把首轮结束掉（否则「已有进行中的目标」先拦下，测不到模式冲突）
    // ——这里直接换成另一个**新会话但预先锁定**的场景，避免依赖 run 收尾
    let sid4 = new_session(&state, ".");
    state.db.lock_session_mode(&sid4, Some("minimal")).unwrap();
    let err = scoped(|| start_with_budget(&state, &sid4, "做事", None, None, Some("plan")))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("模式") || err.contains("锁定"),
        "已锁定的会话传不同模式必须报错（与 POST /api/chat 同口径），实际：{err}"
    );

    // 同值重传不算冲突（用户没改模式，goal 应该能开）
    let sid5 = new_session(&state, ".");
    state.db.lock_session_mode(&sid5, Some("minimal")).unwrap();
    let g5 = scoped(|| start_with_budget(&state, &sid5, "做事", None, None, Some("minimal")));
    assert!(
        g5.is_ok(),
        "已锁定会话传**相同**模式不得报错：{:?}",
        g5.err().map(|e| e.to_string())
    );

    // ④ 非法模式名必须被拦下（2026-10-15 实测发现的缺口）：
    // `resolve_with_lock` 只比字符串、不做名字校验，因此必须靠 `RunMode::parse_requested`
    // 先拦一道（与 `routes::chat` 同一顺序）。漏了它，`/goal` 能带任意模式名开跑，
    // 而那次任务实际拿到的能力与用户以为的不一致（与「被切成默认 mode」同一类失败）。
    for bad in ["这个模式不存在", "plan"] {
        let sid6 = new_session(&state, ".");
        let err = scoped(|| start_with_budget(&state, &sid6, "做事", None, None, Some(bad)))
            .err()
            .map(|e| e.to_string());
        assert!(
            err.is_some(),
            "非法模式名 {bad:?} 必须被拒（旧缺口：直接放行）"
        );
    }

    let _ = dir;
}

/// 开启目标时可按**本目标**显式覆盖全局预算（trae create_goal 的 token_budget 参数）。
#[test]
fn 开启目标时token预算可按目标覆盖且钳制() {
    let (state, dir) = state_and_dir("goal-budget-override");
    // 全局设置给一个非零值，覆盖必须优先于它
    state.db.set_setting(SETTING_TOKEN_BUDGET, "50000").unwrap();

    // 显式小预算：覆盖全局
    let sid = new_session(&state, ".");
    let g = scoped(|| start_with_budget(&state, &sid, "做事", None, Some(1000), None).unwrap());
    assert_eq!(g.token_budget, 1000, "显式预算必须覆盖全局设置");

    // 超上限：钳到 TOKEN_BUDGET_LIMIT（不报错，实际生效值在返回行里）
    let sid2 = new_session(&state, ".");
    let g2 = scoped(|| {
        start_with_budget(
            &state,
            &sid2,
            "做事",
            None,
            Some(TOKEN_BUDGET_LIMIT as i64 + 1),
            None,
        )
        .unwrap()
    });
    assert_eq!(g2.token_budget, TOKEN_BUDGET_LIMIT as i64, "超上限必须钳制");

    // 0/负数：不设限（即使全局设置非零，显式 0 是有意为之）
    let sid3 = new_session(&state, ".");
    let g3 = scoped(|| start_with_budget(&state, &sid3, "做事", None, Some(0), None).unwrap());
    assert_eq!(g3.token_budget, 0, "显式 0 表示不设限");
    let sid4 = new_session(&state, ".");
    let g4 = scoped(|| start_with_budget(&state, &sid4, "做事", None, Some(-99), None).unwrap());
    assert_eq!(g4.token_budget, 0, "负数视为不设限");

    // None：回落全局设置快照（50000）
    let sid5 = new_session(&state, ".");
    let g5 = scoped(|| start_with_budget(&state, &sid5, "做事", None, None, None).unwrap());
    assert_eq!(g5.token_budget, 50_000, "缺省覆盖时用全局设置");

    // 全局改设置不影响已开启目标（快照不变）
    state.db.set_setting(SETTING_TOKEN_BUDGET, "777").unwrap();
    let back = db_get_goal(&state.db, &g5.id).unwrap().unwrap();
    assert_eq!(
        back.token_budget, 50_000,
        "预算是快照，改设置不影响进行中的目标"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn token预算耗尽时不再续跑() {
    let (state, dir) = state_and_dir("goal-budget-run");
    let sid = new_session(&state, ".");
    state.db.set_setting(SETTING_TOKEN_BUDGET, "100").unwrap();
    scoped(|| {
        // 直接 start：首轮 run 已建（未产生 usage）；把首轮 run 置终态并写入 120 tokens 的
        // assistant 消息（created_at 在 goal 创建之后），supervise 应判预算耗尽。
        let goal = start_with_budget(&state, &sid, "做事", None, None, None).unwrap();
        assert_eq!(goal.token_budget, 100, "预算开启时快照进 goal 行");
        let run_id = goal.current_run_id.clone().unwrap();
        state.db.update_run_status(&run_id, "running").unwrap();
        state.db.finish_run_or_log(&run_id, "done", None);
        let now = crate::clock::now_rfc3339();
        state
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
                 VALUES(?1,'assistant','本轮回复',120,?2)",
                rusqlite::params![sid, now],
            )
            .unwrap();
        supervise(&state, &sid, &run_id, "done", Some("做了一点"), None);
        let after = db_get_goal(&state.db, &goal.id).unwrap().unwrap();
        assert_eq!(after.status, STATUS_FAILED, "预算耗尽应判 failed");
        assert!(after.stop_reason.as_deref().unwrap().contains("token 预算"));
        assert_eq!(after.tokens_used, 120, "用量要落 goal 行");
        // 不得再建新 run
        assert_eq!(after.current_run_id.as_deref(), Some(run_id.as_str()));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// 预算计量必须包含子代理子会话消耗——否则模型可借 spawn_subagent 绕过预算。
#[test]
fn token预算计量含同期子代理消耗() {
    let (state, dir) = state_and_dir("goal-budget-subagent");
    crate::subagent::ensure_schema(&state.db).unwrap();
    let sid = new_session(&state, ".");
    state.db.set_setting(SETTING_TOKEN_BUDGET, "100").unwrap();
    scoped(|| {
        let goal = start_with_budget(&state, &sid, "做事", None, Some(100), None).unwrap();
        let run_id = goal.current_run_id.clone().unwrap();
        state.db.update_run_status(&run_id, "running").unwrap();
        state.db.finish_run_or_log(&run_id, "done", None);
        // 主会话只花 40（未超 100）
        let now = crate::clock::now_rfc3339();
        // 先建子会话（不能在持锁时调 create_session：std Mutex 不可重入）
        let sub_sid = state.db.create_session(".").unwrap().id;
        let db = state.db.lock().unwrap();
        db.execute(
            "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
             VALUES(?1,'assistant','主回复',40,?2)",
            rusqlite::params![sid, now],
        )
        .unwrap();
        // 派了一个子代理（goal 创建后），子会话花 80 —— 合计 120 > 100
        db.execute(
            "INSERT INTO subagent_runs(id, parent_session_id, parent_run_id, name, task, \
             status, session_id, attempts, created_at, updated_at) \
             VALUES('sa1',?1,?2,'调研','t','done',?3,0,?4,?4)",
            rusqlite::params![sid, run_id, sub_sid, now],
        )
        .unwrap();
        db.execute(
            "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
             VALUES(?1,'assistant','子回复',80,?2)",
            rusqlite::params![sub_sid, now],
        )
        .unwrap();
        drop(db);

        supervise(&state, &sid, &run_id, "done", None, None);
        let after = db_get_goal(&state.db, &goal.id).unwrap().unwrap();
        assert_eq!(after.tokens_used, 120, "主会话+子代理合计 40+80");
        assert_eq!(
            after.status, STATUS_FAILED,
            "含子代理后超预算，必须判 failed"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子代理在 goal 创建**之前**派出的（理论上不会发生，但按时间截断必须正确）：不计入。
#[test]
fn token预算不计goal创建前的子代理() {
    let (state, dir) = state_and_dir("goal-budget-sub-before");
    crate::subagent::ensure_schema(&state.db).unwrap();
    let sid = new_session(&state, ".");
    state.db.set_setting(SETTING_TOKEN_BUDGET, "100").unwrap();
    scoped(|| {
        let goal = start_with_budget(&state, &sid, "做事", None, Some(100), None).unwrap();
        let run_id = goal.current_run_id.clone().unwrap();
        state.db.update_run_status(&run_id, "running").unwrap();
        state.db.finish_run_or_log(&run_id, "done", None);
        let now = crate::clock::now_rfc3339();
        // 早于 goal 创建时间的子代理（created_at 用一个更早的时间戳）
        let before = "2000-01-01T00:00:00+08:00";
        let sub_sid = state.db.create_session(".").unwrap().id;
        let db = state.db.lock().unwrap();
        db.execute(
            "INSERT INTO subagent_runs(id, parent_session_id, parent_run_id, name, task, \
             status, session_id, attempts, created_at, updated_at) \
             VALUES('saold',?1,?2,'旧','t','done',?3,0,?4,?4)",
            rusqlite::params![sid, run_id, sub_sid, before],
        )
        .unwrap();
        db.execute(
            "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
             VALUES(?1,'assistant','旧子回复',999,?2)",
            rusqlite::params![sub_sid, before],
        )
        .unwrap();
        // 主会话 40
        db.execute(
            "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
             VALUES(?1,'assistant','主回复',40,?2)",
            rusqlite::params![sid, now],
        )
        .unwrap();
        drop(db);
        supervise(&state, &sid, &run_id, "done", None, None);
        let after = db_get_goal(&state.db, &goal.id).unwrap().unwrap();
        assert_eq!(after.tokens_used, 40, "goal 前的子代理 999 不得计入");
        assert_eq!(after.status, STATUS_ACTIVE, "40<100，未超预算应续跑");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn goal旧表补列迁移幂等() {
    let (state, dir) = state_and_dir("goal-migrate");
    // ensure_schema 在 state_and_dir 已调过一次（含新列）；再调不得报错（幂等）。
    ensure_schema(&state.db).unwrap();
    // 新列必须存在且可写
    let sid = new_session(&state, ".");
    let mut g = Goal {
        id: "gm".into(),
        session_id: sid,
        objective: "o".into(),
        done_when: None,
        status: STATUS_ACTIVE.into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,
        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        report: None,
        token_budget: 123,
        tokens_used: 45,
        usage_since: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    db_insert_goal(&state.db, &g).unwrap();
    let back = db_get_goal(&state.db, "gm").unwrap().unwrap();
    assert_eq!(back.token_budget, 123);
    assert_eq!(back.tokens_used, 45);
    g.id = "gm2".into();
    g.status = "completed".into();
    g.finished_at = Some(crate::clock::now_rfc3339());
    db_insert_goal(&state.db, &g).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 真正的旧库迁移：手建**旧版** goals 表（2026-10-11 加列之前的 15 列）并写入一行，
/// 再调 ensure_schema —— 必须自动补齐新列，旧行以默认值读出，且之后能正常更新。
///
/// 为什么不能只测幂等：在已是新表的库上调两次 ensure_schema，即使 ALTER 分支写错了
/// （列名/默认值错误）也永远走「duplicate column」容错，测试照样绿——那是假护栏。
#[test]
fn goal旧版表自动补齐新列且默认值正确() {
    let (state, dir) = crate::test_support::state("goal-migrate-old");
    // 旧表：无 finish_outcome/blocked_count/last_blocker/token_budget/tokens_used
    state
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TABLE goals(
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                objective TEXT NOT NULL,
                done_when TEXT,
                status TEXT NOT NULL DEFAULT 'active',
                turns INTEGER NOT NULL DEFAULT 1,
                max_turns INTEGER NOT NULL,
                consecutive_errors INTEGER NOT NULL DEFAULT 0,
                current_run_id TEXT,
                finish_claimed INTEGER NOT NULL DEFAULT 0,
                report TEXT,
                stop_reason TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                finished_at TEXT
            );
            CREATE UNIQUE INDEX idx_goals_one_active ON goals(session_id) WHERE status='active';
            INSERT INTO goals(id, session_id, objective, status, turns, max_turns,
                consecutive_errors, created_at, updated_at)
            VALUES('old1','s-old','旧目标','active',1,50,0,'2026-10-10T10:00:00+08:00','2026-10-10T10:00:00+08:00');",
        )
        .unwrap();

    ensure_schema(&state.db).unwrap();

    // 旧行经新 SELECT 读出：五个新列取默认（blocked 计数 0、预算 0=不限、用量 0）
    let g = db_get_goal(&state.db, "old1").unwrap().unwrap();
    assert_eq!(g.objective, "旧目标");
    assert_eq!(g.finish_outcome, None);
    assert_eq!(g.blocked_count, 0);
    assert_eq!(g.last_blocker, None);
    assert_eq!(g.token_budget, 0);
    assert_eq!(g.tokens_used, 0);
    assert_eq!(g.usage_since, None, "旧库新列必须可空读出（恢复过才有值）");

    // 迁移后全量回写必须工作（新列一并 UPDATE，不报「列不存在」）
    let mut g = g;
    g.token_budget = 5000;
    g.tokens_used = 12;
    g.blocked_count = 1;
    g.last_blocker = Some("旧库阻塞".into());
    db_save_goal(&state.db, &g).unwrap();
    let back = db_get_goal(&state.db, "old1").unwrap().unwrap();
    assert_eq!(back.token_budget, 5000);
    assert_eq!(back.tokens_used, 12);
    assert_eq!(back.blocked_count, 1);
    assert_eq!(back.last_blocker.as_deref(), Some("旧库阻塞"));
    assert_eq!(
        back.usage_since, None,
        "回写后未恢复过的目标仍回落 created_at"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 修改 / 删除目标
// ---------------------------------------------------------------------------

/// 插一条指定状态的 goal（无当前轮 run），返回 goal id。
fn insert_goal(state: &SharedState, sid: &str, id: &str, status: &str) -> String {
    let g = Goal {
        id: id.into(),
        session_id: sid.to_string(),
        objective: "原目标".into(),
        done_when: None,
        status: status.into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: if status == "completed" { 1 } else { 0 },
        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        report: None,
        stop_reason: if status == "active" {
            None
        } else {
            Some("终态".into())
        },
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: if status == "active" {
            None
        } else {
            Some(crate::clock::now_rfc3339())
        },
    };
    db_insert_goal(&state.db, &g).unwrap();
    g.id
}

#[test]
fn 修改进行中目标的描述() {
    let (state, dir) = state_and_dir("goal-edit");
    let sid = new_session(&state, ".");
    let gid = insert_goal(&state, &sid, "g-edit", STATUS_ACTIVE);
    let updated = edit(&state, &gid, "  改后的新目标  ").unwrap();
    assert_eq!(updated.objective, "改后的新目标", "返回值要 trim");
    let saved = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(saved.objective, "改后的新目标");
    assert_eq!(saved.status, "active", "修改不得改变状态");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 修改目标校验不存在_终态_空文本_超长() {
    let (state, dir) = state_and_dir("goal-edit-err");
    let sid = new_session(&state, ".");
    assert!(edit(&state, "missing", "x").is_err(), "不存在要报错");
    let gid = insert_goal(&state, &sid, "g-done", STATUS_COMPLETED);
    assert!(edit(&state, &gid, "想改").is_err(), "终态目标不得修改");
    let ga = insert_goal(&state, &sid, "g-active", STATUS_ACTIVE);
    assert!(edit(&state, &ga, "   ").is_err(), "空文本不得放行");
    assert!(
        edit(&state, &ga, &"字".repeat(8001)).is_err(),
        "超 8000 字符不得放行"
    );
    let saved = db_get_goal(&state.db, &ga).unwrap().unwrap();
    assert_eq!(saved.objective, "原目标", "校验失败不得落库");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 删除进行中目标后行消失且可再开新目标() {
    let (state, dir) = state_and_dir("goal-del-active");
    let sid = new_session(&state, ".");
    let gid = insert_goal(&state, &sid, "g-del", STATUS_ACTIVE);
    remove(&state, &gid).unwrap();
    assert!(
        db_get_goal(&state.db, &gid).unwrap().is_none(),
        "行必须真删掉"
    );
    assert!(
        active_for_session(&state.db, &sid).is_none(),
        "删掉后该会话没有活跃目标，允许重新开启"
    );
    // 再插一条 active：唯一索引不应拦截（旧行已不在）
    assert!(db_insert_goal(
        &state.db,
        &Goal {
            id: "g-new".into(),
            session_id: sid.clone(),
            objective: "新目标".into(),
            done_when: None,
            status: STATUS_ACTIVE.into(),
            turns: 1,
            max_turns: 5,
            consecutive_errors: 0,
            current_run_id: None,
            finish_claimed: 0,
            finish_outcome: None,
            blocked_count: 0,
            last_blocker: None,
            token_budget: 0,
            tokens_used: 0,
            usage_since: None,
            report: None,
            stop_reason: None,
            created_at: crate::clock::now_rfc3339(),
            updated_at: crate::clock::now_rfc3339(),
            finished_at: None,
        }
    )
    .is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 删除终态目标与不存在目标() {
    let (state, dir) = state_and_dir("goal-del-term");
    let sid = new_session(&state, ".");
    let gid = insert_goal(&state, &sid, "g-done", STATUS_FAILED);
    remove(&state, &gid).unwrap();
    assert!(db_get_goal(&state.db, &gid).unwrap().is_none());
    assert!(remove(&state, "missing").is_err(), "删不存在的目标要报错");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 恢复（resume）：未达成终态 → 新周期
// ---------------------------------------------------------------------------

/// 造一条「终态 + 带上一周期痕迹」的目标（直接写行，不建 run）：
/// report / stop_reason / blocked_count / finish_claimed / tokens_used 都是「上周期遗留」，
/// 恢复必须把它们全部清掉。返回 goal id。
fn insert_terminal_goal(state: &SharedState, sid: &str, id: &str, status: &str) -> String {
    let g = Goal {
        id: id.into(),
        session_id: sid.to_string(),
        objective: "把功能做完".into(),
        done_when: Some("测试全绿".into()),
        status: status.into(),
        turns: 4,
        max_turns: 5,
        consecutive_errors: 2,
        current_run_id: Some("run-old".into()),
        finish_claimed: 1,
        finish_outcome: Some(OUTCOME_COMPLETE.into()),
        blocked_count: 3,
        last_blocker: Some("缺依赖".into()),
        report: Some("<div>旧报告</div>".into()),
        token_budget: 999,
        tokens_used: 777,
        usage_since: None,
        stop_reason: Some("上一周期的终止原因".into()),
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: Some(crate::clock::now_rfc3339()),
    };
    db_insert_goal(&state.db, &g).unwrap();
    g.id
}

#[test]
fn 恢复未达成终态的目标重算并开新轮() {
    let (state, dir) = state_and_dir("goal-resume");
    let sid = new_session(&state, ".");
    // 设置额度（恢复时快照）：轮数上限 7、预算 5000
    state.db.set_setting(SETTING_MAX_TURNS, "7").unwrap();
    state.db.set_setting(SETTING_TOKEN_BUDGET, "5000").unwrap();
    for status in [STATUS_CANCELLED, STATUS_FAILED, STATUS_BLOCKED] {
        let gid = insert_terminal_goal(&state, &sid, &format!("g-{status}"), status);
        let before = db_get_goal(&state.db, &gid).unwrap().unwrap();
        let updated = scoped(|| resume(&state, &gid).unwrap());
        // 重算：轮数从 1、用量清零、计量起点前移
        assert_eq!(
            updated.status, STATUS_ACTIVE,
            "{status} 恢复后必须变 active"
        );
        assert_eq!(updated.turns, 1, "{status}: 轮数必须从 1 重算");
        assert_eq!(updated.tokens_used, 0, "{status}: 用量必须清零");
        assert!(updated.usage_since.is_some(), "{status}: 计量起点必须前移");
        // 新周期额度：按恢复时刻的设置重新快照
        assert_eq!(updated.max_turns, 7, "{status}: 轮数上限取恢复时刻设置");
        assert_eq!(updated.token_budget, 5000, "{status}: 预算取恢复时刻设置");
        // 上一周期遗留一律清掉
        assert_eq!(updated.stop_reason, None, "{status}: 终止原因清掉");
        assert_eq!(updated.finished_at, None, "{status}: 完成时间清掉");
        assert_eq!(updated.report, None, "{status}: 旧报告清掉");
        assert_eq!(updated.finish_claimed, 0, "{status}: 结局声明清掉");
        assert_eq!(updated.finish_outcome, None, "{status}: 结局取值清掉");
        assert_eq!(updated.consecutive_errors, 0, "{status}: 失败计数清掉");
        assert_eq!(updated.blocked_count, 0, "{status}: 阻塞计数不带入新周期");
        assert_eq!(updated.last_blocker, None, "{status}: 阻塞条件不带入新周期");
        // 目标本身不动
        assert_eq!(
            updated.objective, before.objective,
            "{status}: 目标描述不变"
        );
        assert_eq!(
            updated.done_when, before.done_when,
            "{status}: 完成标准不变"
        );
        assert_eq!(updated.session_id, sid, "{status}: 会话归属不变");
        assert_eq!(updated.created_at, before.created_at, "创建时间不得被改写");
        // 新一轮真的建出来了，且是**另一个** run
        let run_id = updated.current_run_id.clone().unwrap();
        assert_ne!(run_id, "run-old", "{status}: 当前轮必须指向新建的 run");
        let run = state.db.get_run(&run_id).unwrap().unwrap();
        assert!(
            run.user_content.contains("把功能做完"),
            "{status}: 恢复轮提示词必须带目标原文：{}",
            run.user_content
        );
        // 落库事实与返回值一致（不是只改了内存）
        let saved = db_get_goal(&state.db, &gid).unwrap().unwrap();
        assert_eq!(saved.status, STATUS_ACTIVE);
        assert_eq!(saved.turns, 1);
        assert_eq!(saved.tokens_used, 0);
        assert!(saved.usage_since.is_some());
        // 下一条目标要独占活跃位：把这条先删掉（与 unique 索引口径一致）
        remove(&state, &gid).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 恢复后用量计量自恢复时刻起算() {
    let (state, dir) = state_and_dir("goal-resume-usage");
    let sid = new_session(&state, ".");
    state.db.set_setting(SETTING_TOKEN_BUDGET, "100").unwrap();
    scoped(|| {
        // 第一周期：首轮产生 120 tokens → supervise 判预算耗尽 failed
        let goal = start_with_budget(&state, &sid, "做事", None, None, None).unwrap();
        let run_id = goal.current_run_id.clone().unwrap();
        state.db.update_run_status(&run_id, "running").unwrap();
        state.db.finish_run_or_log(&run_id, "done", None);
        let now = crate::clock::now_rfc3339();
        state
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
                 VALUES(?1,'assistant','第一周期',120,?2)",
                rusqlite::params![sid, now],
            )
            .unwrap();
        supervise(&state, &sid, &run_id, "done", None, None);
        let failed = db_get_goal(&state.db, &goal.id).unwrap().unwrap();
        assert_eq!(failed.status, STATUS_FAILED);
        assert_eq!(failed.tokens_used, 120);

        // 恢复：用量清零、起点前移
        let resumed = resume(&state, &goal.id).unwrap();
        assert_eq!(resumed.tokens_used, 0);
        assert_eq!(resumed.token_budget, 100, "预算按恢复时刻设置重新快照");

        // 新周期再花 10 → 只应计入 10（若起点没前移，这里会读到 130 并立刻再判 failed）
        let run2 = resumed.current_run_id.clone().unwrap();
        state.db.update_run_status(&run2, "running").unwrap();
        state.db.finish_run_or_log(&run2, "done", None);
        let now2 = crate::clock::now_rfc3339();
        state
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO messages(session_id, role, content, total_tokens, created_at) \
                 VALUES(?1,'assistant','第二周期',10,?2)",
                rusqlite::params![sid, now2],
            )
            .unwrap();
        supervise(&state, &sid, &run2, "done", None, None);
        let after = db_get_goal(&state.db, &goal.id).unwrap().unwrap();
        assert_eq!(
            after.tokens_used, 10,
            "恢复前的 120 不得计入新周期（否则一次恢复就立即再判预算耗尽）"
        );
        assert_eq!(
            after.status, STATUS_ACTIVE,
            "新周期用量远未到预算，应该继续推进"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 恢复的拒绝路径都不留副作用() {
    let (state, dir) = state_and_dir("goal-resume-reject");
    let sid = new_session(&state, ".");
    // ① 不存在
    let e = format!("{:#}", resume(&state, "missing").unwrap_err());
    assert!(
        e.contains("目标不存在"),
        "不存在要报「目标不存在」（handler 据此回 404）：{e}"
    );
    // ② 进行中：不建新 run
    let gid_active = insert_goal(&state, &sid, "g-active", STATUS_ACTIVE);
    let running_before = db_get_goal(&state.db, &gid_active).unwrap().unwrap();
    let e = format!("{:#}", resume(&state, &gid_active).unwrap_err());
    assert!(e.contains("正在运行"), "进行中要说明无需恢复：{e}");
    let running_after = db_get_goal(&state.db, &gid_active).unwrap().unwrap();
    assert_eq!(
        running_after.status, running_before.status,
        "失败不得改状态"
    );
    assert_eq!(running_after.turns, running_before.turns);
    assert_eq!(running_after.current_run_id, running_before.current_run_id);
    // ③ 已达成（把 active 那条删掉，以免它先触发 ④ 的判据）
    remove(&state, &gid_active).unwrap();
    let gid_done = insert_goal(&state, &sid, "g-done", STATUS_COMPLETED);
    let e = format!("{:#}", resume(&state, &gid_done).unwrap_err());
    assert!(e.contains("已达成"), "已达成不得恢复：{e}");
    let done = db_get_goal(&state.db, &gid_done).unwrap().unwrap();
    assert_eq!(done.status, STATUS_COMPLETED, "失败不得改状态");
    // ④ 同会话已有另一个进行中的目标：cancelled 目标要恢复时被拦
    let gid_term = insert_terminal_goal(&state, &sid, "g-cancelled", STATUS_CANCELLED);
    let gid_active2 = insert_goal(&state, &sid, "g-active2", STATUS_ACTIVE);
    let term_before = db_get_goal(&state.db, &gid_term).unwrap().unwrap();
    let e = format!("{:#}", resume(&state, &gid_term).unwrap_err());
    assert!(
        e.contains("已有进行中的长期目标"),
        "要给出可解释的原因（而不是底层唯一索引报错）：{e}"
    );
    let term_after = db_get_goal(&state.db, &gid_term).unwrap().unwrap();
    assert_eq!(term_after.status, STATUS_CANCELLED, "失败不得改状态");
    assert_eq!(term_after.turns, term_before.turns);
    assert_eq!(term_after.usage_since, None, "失败不得写入计量起点");
    assert_eq!(term_after.report, term_before.report, "失败不得清掉旧报告");
    let _ = gid_active2;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 恢复时会话忙则报错且目标行不动() {
    let (state, dir) = state_and_dir("goal-resume-busy");
    let sid = new_session(&state, ".");
    let gid = insert_terminal_goal(&state, &sid, "g-busy", STATUS_CANCELLED);
    let before = db_get_goal(&state.db, &gid).unwrap().unwrap();
    scoped(|| {
        // 会话里留一条 pending run（用户刚发了一个普通任务）→ 恢复必须失败
        let _run = state.runs.create(&sid, "普通任务").unwrap();
        let e = format!("{:#}", resume(&state, &gid).unwrap_err());
        assert!(!e.is_empty(), "会话忙必须给出可读错误");
    });
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, before.status, "失败不得改动目标状态");
    assert_eq!(after.turns, before.turns);
    assert_eq!(after.current_run_id, before.current_run_id);
    assert_eq!(after.usage_since, None, "失败不得写入计量起点");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 恢复轮的提示词带上周期结局且要求不重复劳动() {
    let (state, dir) = state_and_dir("goal-resume-prompt");
    let sid = new_session(&state, ".");
    scoped(|| {
        // 三种终止各来一次：提示词必须点明中断原因，并要求接着做、不重复
        for (status, reason, expect) in [
            (STATUS_CANCELLED, "用户停止了目标", "停止"),
            (
                STATUS_FAILED,
                "连续 2 轮执行失败，最后错误: 编译不过",
                "失败",
            ),
            (
                STATUS_BLOCKED,
                "连续 3 轮报告同一阻塞条件，目标终止：缺依赖",
                "阻塞",
            ),
        ] {
            let gid = insert_terminal_goal(&state, &sid, &format!("g-{status}"), status);
            {
                let mut g = db_get_goal(&state.db, &gid).unwrap().unwrap();
                g.stop_reason = Some(reason.to_string());
                db_save_goal(&state.db, &g).unwrap();
            }
            let updated = resume(&state, &gid).unwrap();
            let run = state
                .db
                .get_run(updated.current_run_id.as_deref().unwrap())
                .unwrap()
                .unwrap();
            let p = &run.user_content;
            assert!(
                p.contains("恢复"),
                "{status}: 提示词必须说明这是恢复执行：{p}"
            );
            assert!(
                p.contains(reason),
                "{status}: 提示词必须带上上一周期的终止原因：{p}"
            );
            assert!(
                p.contains("第 1 轮"),
                "{status}: 轮数口径必须与新周期一致（第 1 轮）：{p}"
            );
            assert!(
                p.contains("不重复") || p.contains("别重复"),
                "{status}: 必须要求不重复已完成的劳动：{p}"
            );
            assert!(
                p.contains(expect) || p.contains("已终止"),
                "{status}: 结局措辞缺少线索"
            );
            remove(&state, &gid).unwrap();
        }
        // 对照：全新开启的目标首轮提示词**不含**恢复语义（证明恢复走的是另一条提示词）
        let fresh = start_with_budget(&state, &sid, "把功能做完", None, None, None).unwrap();
        let fresh_run = state
            .db
            .get_run(fresh.current_run_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert!(
            !fresh_run.user_content.contains("恢复执行"),
            "新开启的目标不得出现恢复字样：{}",
            fresh_run.user_content
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}
