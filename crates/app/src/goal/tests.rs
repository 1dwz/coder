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
    let first = first_round_prompt("修好登录", Some("测试全绿"), 8);
    assert!(first.contains("修好登录"));
    assert!(first.contains("测试全绿"));
    assert!(first.contains("finish_goal"));
    assert!(
        first.contains("不要调用 ask_user_question"),
        "无人值守必须讲清不要提问"
    );
    // 未给完成标准时如实说明，而不是编造一条
    assert!(first_round_prompt("x", None, 8).contains("用户未显式给出完成标准"));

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
fn 工具定义声明完成语义与HTML契约() {
    let d = tool_def_def();
    assert_eq!(d.name, TOOL_NAME);
    for needle in ["结束整个目标", "HTML", "finish_goal", "禁止调用"] {
        assert!(d.description.contains(needle), "描述缺少 {needle}");
    }
    assert_eq!(
        d.parameters["properties"]["report"]["type"],
        serde_json::json!("string")
    );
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
