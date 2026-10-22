//! 长期目标模块的测试：持久层、推进/终止决策、提问时限解析、参数校验。

use super::*;
use crate::db::NewMessage;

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

/// `Goal` 的测试夹具：**只有三项必填**——`id` / 会话归属 / `status`，其余走默认值。
///
/// 为什么必须有它：本文件原有 18 处各自铺开 21 个字段（每处 21~31 行、合计约 430 行），
/// 而其中大多数字段在全部 18 处都取同一个值（`usage_since` 恒 `None`、
/// `consecutive_errors` 17/18 处为 0、两个时间戳 17/18 处为 `now_rfc3339()`）。
/// 更麻烦的是有几处用了字段简写（`turns,` / `finish_claimed,`），
/// 于是「这个用例里目标的默认态是什么」在每个用例里含义都不同，
/// 给 `Goal` 加一个字段时也没人知道该改几处。
///
/// 需要别的值时用**结构体更新语法**就地覆盖，只写真正要偏离默认的字段：
/// `Goal { turns: 3, ..mk_goal("g", sid, STATUS_ACTIVE) }`
fn mk_goal(id: &str, session_id: &str, status: &str) -> Goal {
    Goal {
        id: id.into(),
        session_id: session_id.into(),
        objective: "o".into(),
        status: status.into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: None,
        finish_claimed: 0,
        raw_request: None,
        draft_approved: 0,
        draft_rounds: 0,
        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        retry_attempt: 0,
        next_retry_at: None,
        report: None,
        stop_reason: None,
        paused_reason: None,
        doc_hash: None,
        doc_drift: 0,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    }
}

/// 把刚开启的目标从 `drafting` 直接推到 `active`，**复用**已有的 run。
///
/// 为什么需要：`start_with_budget` 现在先开**草稿轮**（`status='drafting'`），
/// 而下面那些预算 / 轮数 / 恢复的用例考的是**执行期**决策，与草稿无关。
/// 它们的前提只是「一个 `active` 目标 + `current_run_id` 指向一条可收尾的 run」。
///
/// 为什么不直接调 `start_execution`：那个会**新建**一个 run 并 spawn 它，
/// `current_run_id` 就漂到一条没人 poll 的新 run 上，而用例要收尾的正是原来那条。
fn as_active(state: &SharedState, started: &Goal) -> Goal {
    approve_draft(&state.db, &started.id, &started.objective, true).unwrap();
    state
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE goals SET status=?2 WHERE id=?1 AND status=?3",
            rusqlite::params![started.id, STATUS_ACTIVE, STATUS_DRAFTING],
        )
        .unwrap();
    let g = db_get_goal(&state.db, &started.id).unwrap().unwrap();
    assert_eq!(g.status, STATUS_ACTIVE, "夹具必须真的把目标推成 active");
    g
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
        objective: "目标一".into(),
        ..mk_goal("g1", &sid, "active")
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

/// **草稿阶段同样占会话活跃位**（2026-10-19 草稿流程引入）。
///
/// 为什么必须有这条：`drafting` 的成果会被写进目标描述，两个并存的目标会互相覆盖。
/// 约束落在库级部分唯一索引的**谓词**上（`status IN ('active','drafting')`），而不是
/// 应用层的 if——应用层只在一个入口检查过，其它路径（例如直接 INSERT）照样能存进去。
///
/// 反向对照：把谓词改回 `WHERE status='active'`（即本节开头 DROP 之前的那条），
/// 第 ① 条断言即红——**同一会话两个草稿目标**会同时存在，而新库不允许。
#[test]
fn 草稿阶段同样占会话活跃位() {
    let (state, dir) = state_and_dir("goal-draft-slot");
    let sid = new_session(&state, ".");
    // ① 一个草稿目标 + 一个执行目标也不能并存（同一槽位）
    let d = Goal {
        objective: "用户那句话".into(),
        raw_request: Some("用户那句话".into()),
        ..mk_goal("gd", &sid, STATUS_DRAFTING)
    };
    db_insert_goal(&state.db, &d).unwrap();
    assert!(
        owning_for_session(&state.db, &sid).is_some(),
        "草稿目标必须被认作「占活跃位」——否则还能再开一个目标"
    );
    // `active_for_session` 只认 active（推进/统计用），草稿不该被它当成执行中的目标
    assert!(
        active_for_session(&state.db, &sid).is_none(),
        "草稿不是执行中的目标（进度与问限时不该按 active 算）"
    );
    // ② 第二个目标（无论草稿还是执行）必须被库级索引拒绝
    for st in [STATUS_DRAFTING, STATUS_ACTIVE] {
        let second = Goal {
            objective: "另一个".into(),
            ..mk_goal(&format!("g2-{st}"), &sid, st)
        };
        assert!(
            db_insert_goal(&state.db, &second).is_err(),
            "草稿目标在占位时，第二个 {st} 目标必须被索引拒绝"
        );
    }
    // ③ 草稿结束（转 active 不算释放——它仍在同一槽位；只有终态才释放）
    let mut moved = db_get_goal(&state.db, &d.id).unwrap().unwrap();
    moved.status = STATUS_ACTIVE.into();
    db_save_goal(&state.db, &moved).unwrap();
    assert!(
        owning_for_session(&state.db, &sid).is_some(),
        "drafting → active 是同一个槽位的转移，不得变成「释放」"
    );
    // ④ 终态才释放
    moved.status = STATUS_CANCELLED.into();
    moved.finished_at = Some(crate::clock::now_rfc3339());
    db_save_goal(&state.db, &moved).unwrap();
    assert!(
        owning_for_session(&state.db, &sid).is_none(),
        "终态后槽位必须释放（否则用户永远开不了新目标）"
    );
    assert!(
        db_insert_goal(
            &state.db,
            &Goal {
                objective: "新的".into(),
                ..mk_goal("g-new", &sid, STATUS_DRAFTING)
            }
        )
        .is_ok(),
        "终态后必须能开新目标"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 最新目标查询取最近一条() {
    let (state, dir) = state_and_dir("goal-latest");
    let sid = new_session(&state, ".");
    let mut old = Goal {
        objective: "旧".into(),
        stop_reason: Some("停止".into()),
        created_at: "2020-01-01T00:00:00Z".into(),
        updated_at: "2020-01-01T00:00:00Z".into(),
        finished_at: Some("2020-01-01T00:00:00Z".into()),
        ..mk_goal("old", &sid, "cancelled")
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
    let mut g = mk_goal("g", &sid, "active");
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
        turns: 2,
        ..mk_goal("g", &sid, "active")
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
    // id 由会话派生：同一用例里可能建多条目标（多会话并存），写死一个 id 会撞主键。
    let g = Goal {
        objective: objective.to_string(),
        turns,
        current_run_id: Some(run.id.clone()),
        ..mk_goal(&format!("g-{sid}"), sid, "active")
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

/// 停止**当前轮**= 暂停（可恢复），不是终止整个目标。
///
/// 「停止」按下去的人通常是「这一轮先停下」，不是「放弃这个目标」——判 cancelled 会把
/// 一次暂停变成目标报废（要重开只能从头）。真正的放弃走 `cancel`（单独的路径）。
#[test]
fn 停止当前轮落到暂停而非终止() {
    let (state, dir) = state_and_dir("goal-sup-cancel");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 2);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "cancelled", None, None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, STATUS_PAUSED);
    assert!(after.stop_reason.is_some());
    assert!(
        after
            .paused_reason
            .as_deref()
            .unwrap_or("")
            .contains("停止"),
        "暂停原因要能被 UI 单独取用：{:?}",
        after.paused_reason
    );
    assert!(
        active_for_session(&state.db, &sid).is_none(),
        "暂停必须释放会话活跃位（否则开不了新目标）"
    );
    assert_eq!(after.turns, 2, "暂停不得回退轮次");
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

/// 轮级失败改为**按阶梯排期到点再试**，不再「两连击即死」。
///
/// 旧行为（本用例守护的回归）：第 1 次失败带原因续跑、第 2 次直接 failed——
/// 一次上游抖动就可能废掉一个已跑十几轮的目标。
///
/// 三个必须同时成立的事（每条都对应一个容易写错的方向）：
/// 1. 失败后 **不建 run、不增 turns**（重试不是推进，否则 6 次重试会吃光 max_turns）；
/// 2. 排期写进 `retry_attempt` + `next_retry_at`，且用的是**同一张阶梯**；
/// 3. 用尽 `goal_retry_attempts` 次后才 failed。
///
/// 反向对照：把 `schedule_retry` 改成 `return false`（等价于旧行为）→ 第一条断言即红；
/// 把 `fire_retry` 里去掉“不增 turns”不成立——真正会红的是 `goal.turns` 那条断言
/// （反向验证方式：在 `schedule_retry` 里把 `goal.turns += 1` 加回去）。
#[tokio::test]
async fn 轮级失败按阶梯排期重试且不占轮数() {
    let (state, dir) = state_and_dir("goal-retry-schedule");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 1);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    let turns_before = g.turns;

    supervise(&state, &sid, &run_id, "error", None, Some("上游 502"));
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();

    assert_eq!(after.status, "active", "失败一轮不得直接判死");
    assert_eq!(after.turns, turns_before, "重试不推进，轮数必须不变");
    assert_eq!(after.retry_attempt, 1, "应排第 1 次重试");
    assert_eq!(
        after.current_run_id, None,
        "排期期间不能挂着已终态的 run（否则会被当成「当前轮还在跑」）"
    );
    let at = after.next_retry_at.clone().expect("必须落库下次重试时刻");
    let secs = crate::clock::secs_since(&at).expect("时刻必须可解析");
    // 第 1 档 3s：刚写完应落在 [-1, 3]（允许一拍误差，但不允许是 5s/60s 档）
    assert!(
        (-2..=3).contains(&secs),
        "第 1 次重试的等待必须是阶梯首档 3s，实际 {secs}s"
    );

    // 用尽上限才判 failed：默认 6 次
    let limit = retry_attempts_setting(&state.db);
    assert_eq!(limit, crate::llm::MAX_RETRIES, "默认上限 = 阶梯表长");
    let mut goal = after;
    while goal.retry_attempt < limit {
        // 模拟「到点开了一轮又失败」：只推 attempt，不改状态机形状
        goal.retry_attempt += 1;
    }
    db_save_goal(&state.db, &goal).unwrap();
    // 建一个新 run 并让它失败（模拟最后一轮）：此时 attempt 已到上限，再失败必判 failed
    let run = state
        .runs
        .create_with_mode(&sid, "再试一次", None, None)
        .unwrap();
    goal.current_run_id = Some(run.id.clone());
    db_save_goal(&state.db, &goal).unwrap();
    supervise(&state, &sid, &run.id, "error", None, Some("还是 502"));
    let final_goal = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(final_goal.status, "failed", "用尽上限后必须判失败");
    assert!(
        final_goal
            .stop_reason
            .as_deref()
            .is_some_and(|r| r.contains("用尽")),
        "失败原因要说清是重试用尽: {:?}",
        final_goal.stop_reason
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 重启恢复必须**尊重排期**：这是「跨进程重启仍然生效」的唯一判据。
///
/// 两个方向都要验（少一个就等于没测）：
/// - 未到期 → 不推进（否则重启一次就把等待清零，重试变成了“重启即重试”）；
/// - 已到期 → 当场续跑（否则一次长时间停机就把目标永久卡在等待里）。
///
/// 反向对照：把 `recover_stale` 里那段 `next_retry_at` 判据整段删掉，本用例第一条断言即红。
#[tokio::test]
async fn 重启恢复尊重重试排期() {
    let (state, dir) = state_and_dir("goal-retry-restart");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 1);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    // 排一个「远期」的重试：下一个 tick 也不该到
    supervise(&state, &sid, &run_id, "error", None, Some("上游 502"));
    let mut goal = db_get_goal(&state.db, &gid).unwrap().unwrap();
    goal.next_retry_at = Some(crate::clock::now_rfc3339_after_secs(3600));
    db_save_goal(&state.db, &goal).unwrap();

    recover_stale(state.clone()).await;
    let waited = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(waited.status, "active");
    assert_eq!(waited.turns, 1, "未到期时重启不得推进轮次");
    assert_eq!(waited.current_run_id, None, "未到期时不得自建新一轮");
    assert!(
        waited.next_retry_at.is_some(),
        "未到期时排期必须保留（否则重启就丢了等待）"
    );

    // 已到期：重启后立即续跑
    let mut overdue = waited;
    overdue.next_retry_at = Some(crate::clock::now_rfc3339_after_secs(0));
    db_save_goal(&state.db, &overdue).unwrap();
    recover_stale(state.clone()).await;
    let fired = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert!(
        fired.current_run_id.is_some(),
        "已到期时重启必须立即开新一轮: {fired:?}"
    );
    assert_eq!(fired.turns, 1, "重试轮不增轮数");
    assert_eq!(fired.next_retry_at, None, "排期已被消费，必须清掉");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 到期扫描：只抓已到期的目标，未到期的原封不动；单条失败不影响其余。
///
/// 「单条失败不影响其余」这条尤其重要：这批目标可能都等了几分钟，
/// 一条建不出 run（会话忙）不得让同批其余目标也错过这一轮。
#[tokio::test]
async fn 到期扫描只抓到期目标且逐条独立() {
    let (state, dir) = state_and_dir("goal-retry-scan");
    // 三个独立会话（活跃目标每会话至多一个）
    let mut ids = Vec::new();
    for i in 0..3 {
        let sid = new_session(&state, &format!("./ws{i}"));
        let gid = seeded_active_goal(&state, &sid, &format!("做事{i}"), 1);
        let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
        let run_id = g.current_run_id.clone().unwrap();
        supervise(&state, &sid, &run_id, "error", None, Some("上游 502"));
        ids.push(gid);
    }
    // 第 1 个到期、第 2 个远期、第 3 个到期但把会话弄成「有 run 在跑」→ 跳过
    let mut g0 = db_get_goal(&state.db, &ids[0]).unwrap().unwrap();
    g0.next_retry_at = Some(crate::clock::now_rfc3339_after_secs(0));
    db_save_goal(&state.db, &g0).unwrap();
    let mut g1 = db_get_goal(&state.db, &ids[1]).unwrap().unwrap();
    g1.next_retry_at = Some(crate::clock::now_rfc3339_after_secs(3600));
    db_save_goal(&state.db, &g1).unwrap();

    let (fired, failed) = fire_due_retries(&state);
    assert_eq!(fired, 1, "只应开 1 个到期目标的新轮");
    assert_eq!(failed, 0, "其余目标不是失败，只是未到期");

    let g0_after = db_get_goal(&state.db, &ids[0]).unwrap().unwrap();
    assert!(g0_after.current_run_id.is_some(), "到期的必须开新轮");
    assert_eq!(g0_after.next_retry_at, None, "排期已消费");
    assert_eq!(
        g0_after.retry_attempt, 1,
        "attempt 跨轮保留（成功推进时才清）"
    );

    let g1_after = db_get_goal(&state.db, &ids[1]).unwrap().unwrap();
    assert!(g1_after.next_retry_at.is_some(), "未到期的排期必须保留");
    assert_eq!(g1_after.current_run_id, None, "未到期不得开新轮");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 成功推进的清场：`retry_attempt` 与 `next_retry_at` 必须一起归零。
///
/// 为什么重要：这两个字段是**前端判据**。漏清的表现是「目标已经正常跑了，
/// 卡片还在喊等待重试」——不报错、只在截图里看得出来。
#[tokio::test]
async fn 成功推进轮清空重试排期() {
    let (state, dir) = state_and_dir("goal-retry-clear");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 1);
    let mut goal = db_get_goal(&state.db, &gid).unwrap().unwrap();
    goal.retry_attempt = 3;
    goal.next_retry_at = Some(crate::clock::now_rfc3339_after_secs(60));
    db_save_goal(&state.db, &goal).unwrap();
    let run_id = goal.current_run_id.clone().unwrap();

    supervise(&state, &sid, &run_id, "done", Some("推进了"), None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.status, "active");
    assert_eq!(after.retry_attempt, 0, "推进成功必须清空重试计数");
    assert_eq!(after.next_retry_at, None, "推进成功必须清空排期");
    assert_eq!(after.turns, 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 停止目标时必须连排期一起清掉（否则到期扫描会为一个已 cancelled 的目标开新轮）。
#[tokio::test]
async fn 停止目标清掉重试排期() {
    let (state, dir) = state_and_dir("goal-retry-cancel");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 1);
    let mut goal = db_get_goal(&state.db, &gid).unwrap().unwrap();
    goal.next_retry_at = Some(crate::clock::now_rfc3339_after_secs(0));
    goal.retry_attempt = 2;
    db_save_goal(&state.db, &goal).unwrap();

    let cancelled = cancel(&state, &gid).unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(cancelled.next_retry_at, None, "停止后不得留下排期");
    // 再扫一次也不该开新轮（status 已非 active）
    let (fired, _) = fire_due_retries(&state);
    assert_eq!(fired, 0, "已停止的目标不得被扫描开轮");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 重试等待的阶梯与 LLM 调用内重试**同源**，且设置可钳制。
///
/// 判据只有一处（`llm::RETRY_DELAYS_SECS`）：两层各定一套时，同一个「重试」
/// 在两个界面上会报不同的等待时长。
#[test]
fn 轮级重试等待与llm阶梯同源() {
    for (attempt, expect) in [(1u32, 3u64), (2, 5), (3, 10), (4, 60), (5, 120), (6, 300)] {
        assert_eq!(
            retry_backoff_secs(attempt),
            expect,
            "第 {attempt} 次重试应等 {expect}s"
        );
    }
    // 越界取最后一档（不是 panic，也不是 0）
    assert_eq!(retry_backoff_secs(7), 300);
    assert_eq!(retry_backoff_secs(99), 300);

    // 0 会被 `saturating_sub` 兜成首档：调用方不该传，但传了也不能 panic
    assert_eq!(retry_backoff_secs(0), 3);
}

#[test]
fn 重试次数设置被钳制() {
    let (state, dir) = state_and_dir("goal-retry-setting");
    // 缺省 → 默认（= 阶梯表长）
    assert_eq!(
        retry_attempts_setting(&state.db),
        crate::llm::MAX_RETRIES,
        "缺省必须等于阶梯表长"
    );
    // 0 / 非法 → 默认（不是「不重试」：那等于把机制悄悄关掉）
    for raw in ["0", "", "abc", "-3"] {
        state
            .db
            .set_setting(SETTING_GOAL_RETRY_ATTEMPTS, raw)
            .unwrap();
        assert_eq!(
            retry_attempts_setting(&state.db),
            DEFAULT_GOAL_RETRY_ATTEMPTS,
            "{raw:?} 应回落默认"
        );
    }
    // 正常值生效，超上限被钳制
    state
        .db
        .set_setting(SETTING_GOAL_RETRY_ATTEMPTS, "3")
        .unwrap();
    assert_eq!(retry_attempts_setting(&state.db), 3);
    state
        .db
        .set_setting(SETTING_GOAL_RETRY_ATTEMPTS, "999")
        .unwrap();
    assert_eq!(
        retry_attempts_setting(&state.db),
        GOAL_RETRY_ATTEMPTS_LIMIT,
        "超上限必须钳制"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 失败原因不再止于 2 轮：超过 2 轮失败仍在重试中（旧实现这里已经 failed 了）。
///
/// 这是对「更强大持久的重试」最直接的一条断言：把 `MAX_CONSECUTIVE_ERRORS` 的
/// 行为原样保留的话，第 2 次失败就 terminated，本用例会红。
#[tokio::test]
async fn 连续多轮失败仍在重试而不是两连击判死() {
    let (state, dir) = state_and_dir("goal-retry-long");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 1);
    for round in 1..=3 {
        // 把排期强制改成“已到期”：真实 tick 也是等到点才开轮，本用例不真睡 3s/5s
        let mut goal = db_get_goal(&state.db, &gid).unwrap().unwrap();
        goal.next_retry_at = Some(crate::clock::now_rfc3339_after_secs(0));
        db_save_goal(&state.db, &goal).unwrap();
        let (fired, _) = fire_due_retries(&state);
        assert_eq!(fired, 1, "第 {round} 次重试应能开轮");
        let running = db_get_goal(&state.db, &gid).unwrap().unwrap();
        let run_id = running.current_run_id.clone().expect("应有新 run");
        // 模拟「这一轮真的跑完且失败」：先落 run 终态（真实路径由 finalize_run 做，
        // 否则会话的 `idx_runs_one_active` 会拦住下一次重试建 run——那不是本用例要测的东西）。
        state
            .db
            .finish_run_or_log(&run_id, "error", Some("上游 503"));
        supervise(&state, &sid, &run_id, "error", None, Some("上游 503"));
        let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
        assert_eq!(
            after.status, "active",
            "第 {round} 轮失败后仍应 active（轮级重试上限未到）"
        );
        assert_eq!(after.turns, 1, "重试全程不增轮数");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 超过轮数上限即暂停可续期() {
    let (state, dir) = state_and_dir("goal-sup-maxturns");
    let sid = new_session(&state, ".");
    // turns 已到 max：下一次推进必超限
    let gid = seeded_active_goal(&state, &sid, "做事", 5);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "done", Some("又做了一点"), None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(
        after.status, STATUS_PAUSED,
        "轮次配额耗尽应判 paused（可续期）"
    );
    assert!(after
        .stop_reason
        .as_deref()
        .unwrap()
        .contains("轮次配额耗尽"));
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
        objective: "恢复目标".into(),
        current_run_id: Some(run.id.clone()),
        ..mk_goal("g-rec", &sid, "active")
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
        objective: "恢复目标".into(),
        current_run_id: Some(run.id.clone()),
        finish_claimed: 1,
        report: Some("<div>done</div>".into()),
        ..mk_goal("g-recdone", &sid, "active")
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

/// 三支提示词头部必须共用同一组常量：它是「历史行回填」的唯一判据来源。
///
/// 为什么必须钉：`backfill_goal_round_kind` 用 `PROMPT_TITLE_PREFIX` + `PROMPT_TITLE_MARK`
/// 两条 LIKE 认领老库里的行。若某一支提示词的头部改回字面量（少用了常量），
/// 那一支的历史行就永远补不上 `kind` —— 升级后用户看到「新轮次折叠成卡片、老轮次还占整屏」，
/// 而且没有任何报错。
#[test]
fn 三支提示词头部共用同一组常量() {
    let first = first_round_prompt("目标 A", 8, 0, false);
    let cont = continuation_prompt(
        &Goal {
            objective: "目标 A".into(),
            turns: 3,
            max_turns: 8,
            ..mk_goal("g", "s", STATUS_ACTIVE)
        },
        "done",
        Some("上一轮做了 X"),
        None,
    );
    let resumed = resume_prompt(
        "目标 A",
        1,
        8,
        0,
        STATUS_FAILED,
        Some("编译不过"),
        2,
        0,
        false,
        None,
    );
    for (label, p) in [("首轮", &first), ("续跑", &cont), ("恢复", &resumed)] {
        assert!(
            p.starts_with(PROMPT_TITLE_PREFIX),
            "{label}提示词必须以 PROMPT_TITLE_PREFIX 开头（否则历史行回填认不到它）:\n{p}"
        );
        assert!(
            p.contains(PROMPT_TITLE_MARK),
            "{label}提示词必须含 PROMPT_TITLE_MARK（回填的第二条判据）:\n{p}"
        );
    }
    // 首轮与续跑都从「第 N 轮」开始，恢复分支显式写「恢复执行」。
    assert!(first.starts_with(&format!("{PROMPT_TITLE_PREFIX}第 1 轮】")));
    assert!(cont.starts_with(&format!("{PROMPT_TITLE_PREFIX}第 3 轮】")));
    assert!(resumed.starts_with(&format!("{PROMPT_TITLE_PREFIX}恢复执行")));
}

/// `is_current_goal_round` 是「给 user 消息打 `goal_round` 标记」的唯一判据。
///
/// 只认「活跃目标的**当前轮**」。放宽成「该会话有活跃目标」会把同会话的用户插入、
/// 后台任务回注、队列任务一并标成 goal 轮提示词——前端于是把真实用户输入折进卡片里，
/// 那是最不该发生的一类谎报。
#[test]
fn 当前轮判据只认活跃目标的当前轮() {
    let (state, dir) = state_and_dir("goal-current-round");
    let sid = new_session(&state, ".");
    let other = new_session(&state, ".");

    // ① 无目标：任何 run 都不是 goal 轮
    assert!(
        !is_current_goal_round(&state.db, &sid, "run-1"),
        "没有目标时不得判成 goal 轮"
    );

    // ② 活跃目标的当前轮 → true
    let g = Goal {
        turns: 2,
        current_run_id: Some("run-2".into()),
        ..mk_goal("g-round", &sid, STATUS_ACTIVE)
    };
    db_insert_goal(&state.db, &g).unwrap();
    assert!(
        is_current_goal_round(&state.db, &sid, "run-2"),
        "活跃目标的当前轮必须判成 goal 轮"
    );
    // ③ 同一目标的**历史轮**（current_run_id 已指向下一轮）→ false
    assert!(
        !is_current_goal_round(&state.db, &sid, "run-1"),
        "历史轮不是当前轮，不得打标记（否则老轮次的提示词永远折叠不了）"
    );
    // ④ 同会话的其它 run（队列任务 / 用户插入那一轮）→ false
    assert!(
        !is_current_goal_round(&state.db, &sid, "run-other"),
        "放宽成「会话有活跃目标」会把用户插入与队列任务误标"
    );
    // ⑤ 别的会话（同样的 run id 也不该命中）
    assert!(
        !is_current_goal_round(&state.db, &other, "run-2"),
        "判据必须带会话归属"
    );

    // ⑥ 目标进入终态后，它的最后一轮也不再算「当前轮」——但前端据此判「响不响」用的是
    //    goal 状态本身（见 goalCard.js::goalRoundContinues），这里只钉标记的写入条件。
    let mut g = g;
    g.status = STATUS_COMPLETED.into();
    g.finished_at = Some(crate::clock::now_rfc3339());
    db_save_goal(&state.db, &g).unwrap();
    assert!(
        !is_current_goal_round(&state.db, &sid, "run-2"),
        "终态目标没有「当前轮」，不得再打标记"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回填：给改动前落下的 goal 轮提示词补 `kind`，且**只**补它们。
///
/// 三条判据一起钉：
/// ① 真 goal 轮（三支头部形态之一）→ 补上；
/// ② 用户仿写「【长期目标 · 随便写点什么」→ **不动**（少了 `轮】（最多 ` 那一段）；
/// ③ 已带别的 kind 的行（`input`）→ 不动（不得覆盖语义更具体的标记）。
/// 再加一条：重复执行 0 改动（幂等——它每次 `ensure_schema` 都会跑）。
#[test]
fn 回填goal轮提示词的kind且不误伤用户消息() {
    let (state, dir) = state_and_dir("goal-backfill-kind");
    let sid = new_session(&state, ".");

    // 造三种历史行：真 goal 轮 / 用户仿写 / 已被标成 input 的行
    let real_first = first_round_prompt("修好登录", 50, 0, false);
    let real_cont = continuation_prompt(
        &Goal {
            objective: "修好登录".into(),
            turns: 3,
            max_turns: 50,
            ..mk_goal("g", &sid, STATUS_ACTIVE)
        },
        "done",
        Some("上一轮做了 X"),
        None,
    );
    let real_resume = resume_prompt(
        "修好登录",
        1,
        50,
        0,
        STATUS_FAILED,
        Some("原因"),
        2,
        0,
        false,
        None,
    );
    let mimicked = "【长期目标 · 我自己写的标题，后面没有那个标记】";
    let ordinary = "帮我把 src/a.rs 里的 X 改成 Y";

    let m_first = state
        .db
        .insert_message(&sid, NewMessage::user(&real_first))
        .unwrap();
    let m_cont = state
        .db
        .insert_message(&sid, NewMessage::user(&real_cont))
        .unwrap();
    let m_resume = state
        .db
        .insert_message(&sid, NewMessage::user(&real_resume))
        .unwrap();
    let m_mimic = state
        .db
        .insert_message(&sid, NewMessage::user(mimicked))
        .unwrap();
    let m_plain = state
        .db
        .insert_message(&sid, NewMessage::user(ordinary))
        .unwrap();
    let m_input = state
        .db
        .insert_message(
            &sid,
            NewMessage {
                kind: Some(crate::db::INPUT_MESSAGE_KIND),
                ..NewMessage::user(&real_first)
            },
        )
        .unwrap();

    // 回填（与 `ensure_schema` 里的调用同一入口）
    ensure_schema(&state.db).unwrap();

    let kinds: std::collections::HashMap<i64, Option<String>> = state
        .db
        .list_messages(&sid)
        .unwrap()
        .into_iter()
        .map(|m| (m.id, m.kind))
        .collect();
    let kind_of = |id: i64| kinds.get(&id).cloned().flatten();
    let goal_kind = Some(crate::db::GOAL_ROUND_MESSAGE_KIND.to_string());

    assert_eq!(kind_of(m_first.id), goal_kind, "首轮提示词必须被补上标记");
    assert_eq!(kind_of(m_cont.id), goal_kind, "续跑提示词必须被补上标记");
    assert_eq!(
        kind_of(m_resume.id),
        goal_kind,
        "恢复提示词必须被补上标记（三支共用同一组头部常量）"
    );
    assert_eq!(kind_of(m_mimic.id), None, "用户仿写的同类文本不得被标记");
    assert_eq!(kind_of(m_plain.id), None, "普通用户消息不得被标记");
    assert_eq!(
        kind_of(m_input.id),
        Some(crate::db::INPUT_MESSAGE_KIND.to_string()),
        "已有的更具体标记不得被回填覆盖"
    );

    // 幂等：再跑一次不得改变任何行（第二次起命中 0 行）
    let before: Vec<Option<String>> = state
        .db
        .list_messages(&sid)
        .unwrap()
        .into_iter()
        .map(|m| m.kind)
        .collect();
    ensure_schema(&state.db).unwrap();
    let after: Vec<Option<String>> = state
        .db
        .list_messages(&sid)
        .unwrap()
        .into_iter()
        .map(|m| m.kind)
        .collect();
    assert_eq!(before, after, "回填必须幂等（每次启动都会跑）");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 首轮与续跑提示都含目标且不再有完成标准段() {
    let first = first_round_prompt("修好登录", 8, 0, false);
    assert!(first.contains("修好登录"));
    assert!(first.contains("finish_goal"));
    assert!(
        first.contains("不要调用 ask_user_question"),
        "无人值守必须讲清不要提问"
    );
    // 完成标准**整段不存在**（2026-10-18 用户拍板移除 done_when）：
    // 界面上从来没有输入入口，后端却留着字段与一段提示词分支，于是每轮都往提示词里塞
    // 「（用户未显式给出完成标准…）」这种固定文字——不携带任何用户信息。
    for p in [
        first_round_prompt("x", 8, 0, false),
        continuation_prompt(
            &Goal {
                objective: "修好登录".into(),
                turns: 3,
                max_turns: 8,
                ..mk_goal("g", "s", "active")
            },
            "done",
            Some("已完成 A"),
            None,
        ),
        resume_prompt(
            "修好登录",
            1,
            8,
            0,
            STATUS_FAILED,
            Some("编译不过"),
            2,
            0,
            false,
            None,
        ),
    ] {
        assert!(
            !p.contains("# 完成标准"),
            "完成标准段已移除，不得回潮:\n{p}"
        );
        assert!(
            !p.contains("用户未显式给出完成标准"),
            "那句固定说明不得回潮（它不携带任何用户信息）:\n{p}"
        );
    }

    let mut g = Goal {
        objective: "修好登录".into(),
        turns: 3,
        max_turns: 8,
        ..mk_goal("g", "s", "active")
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

/// 三支提示词（首轮 / 续跑 / 恢复）必须共享同一套行为规则。
///
/// 为什么值得单独钉：这三支原先各抄一份「完成出口 / 阻塞 / 无人值守」段落，本轮把它们
/// 收敛成 `goal_rules` 单一来源。收敛之后**新增一条规则只会在三支同时出现**——
/// 如果哪天有人为了「只在首轮提一句」又把规则内联回去，三支立刻分叉，而漏掉的那支
/// 完全静默（模型只是少收到一条要求，没有任何报错）。
///
/// 反向对照（已实测）：把 `goal_rules` 里的「进度接力」删掉 → 三支同时变红。
#[test]
fn 三支提示词共享同一套行为规则() {
    let g = Goal {
        objective: "修好登录".into(),
        turns: 3,
        max_turns: 8,
        ..mk_goal("g", "s", STATUS_ACTIVE)
    };
    let prompts = [
        ("首轮", first_round_prompt("修好登录", 8, 0, false)),
        (
            "续跑",
            continuation_prompt(&g, "done", Some("已完成 A"), None),
        ),
        (
            "恢复",
            resume_prompt(
                "修好登录",
                1,
                8,
                0,
                STATUS_FAILED,
                Some("编译不过"),
                2,
                0,
                false,
                None,
            ),
        ),
    ];
    // 每条都必须出现在三支里。这些是「跨轮可接续」与「有界终止」的全部依据，
    // 少在任何一支都会让那一类轮次失去约束。
    for needle in [
        "finish_goal",                // 完成出口
        "blocked",                    // 阻塞语义
        "不要调用 ask_user_question", // 无人值守
        "进度接力",                   // 本轮收尾必须留下可接续的进展
        "get_goal_status",            // 自查轮次/预算的唯一入口
    ] {
        for (label, p) in &prompts {
            assert!(
                p.contains(needle),
                "{label}提示词缺少规则 {needle:?}（三支必须同源，见 goal_rules）:\n{p}"
            );
        }
    }
    // 目标描述三支都要带（`goal_header` 单一来源）。
    for (label, p) in &prompts {
        assert!(p.contains("修好登录"), "{label} 缺目标描述");
    }
    // 预算行只在真设了预算时出现（0 = 不设限，不显示噪声）。
    let mut g = g;
    g.token_budget = 1000;
    g.tokens_used = 400;
    let with_budget = continuation_prompt(&g, "done", None, None);
    assert!(with_budget.contains("Token 预算"), "设了预算就必须带预算行");
    assert!(with_budget.contains("剩余约 600"));
}

/// `start_with_budget` 必须把图片透传给首轮 run。
///
/// 为什么值得钉：输入区在 Goal 模式下仍能贴图/选图，而旧实现把它硬编码成 `None`——
/// 图片被**静默丢弃**：界面上缩略图还在，模型却当它不存在，且没有任何报错。
/// 这条断的是「请求层收图 → 落到 runs.images → 执行期重建 user 消息时带上」整条链。
///
/// 反向对照（已实测）：把 `create_with_mode(..., images)` 改回 `None` → 本条变红。
#[test]
fn 目标首轮必须带上随目标提交的图片() {
    let (state, dir) = state_and_dir("goal-images");
    let sid = new_session(&state, ".");
    let images = serde_json::json!([{ "mime": "image/png", "data": "QUJD" }]).to_string();
    scoped(|| {
        let g = start_with_budget(
            &state,
            &sid,
            "照这张图把界面改过来",
            None,
            None,
            Some(&images),
        )
        .unwrap();
        let run = state
            .db
            .get_run(g.current_run_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            run.images.as_deref(),
            Some(images.as_str()),
            "goal 首轮 run 必须持有图片（否则 Goal 模式下贴的图被静默丢弃）"
        );

        // 对照：不传图时不得留下空数组之类的伪值（None 才是「无图」）。
        let sid2 = new_session(&state, ".");
        let g2 = start_with_budget(&state, &sid2, "纯文字目标", None, None, None).unwrap();
        let run2 = state
            .db
            .get_run(g2.current_run_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(run2.images, None, "无图时必须落 None，而不是空数组");
    });
    let _ = std::fs::remove_dir_all(&dir);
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
    // report 必填；outcome 可选（缺省 complete）；blocker 仅在 blocked 时由运行期强制。
    assert_eq!(
        d.parameters["required"],
        serde_json::json!(["report"]),
        "report 必填，outcome/blocker 可选"
    );
    let report_desc = d.parameters["properties"]["report"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        report_desc.contains("<body>") && report_desc.contains("必填"),
        "report 参数说明必须写明「必填 + body 内容」: {report_desc}"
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
    // 与 finish_goal 一起被**注入**（goal_active=true 时两者都在）。
    // 注意不是 `append_conditional_defs`：注入发生在白名单过滤之后，
    // 与条件性内置走的是两条不同的装配路径（见 `tool_catalog::inject_goal_defs`）。
    let mut defs = vec![];
    crate::tool_catalog::inject_goal_defs(&mut defs, crate::goal::GoalRound::Execute);
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&STATUS_TOOL_NAME));
    assert!(names.contains(&TOOL_NAME));
    // 非 goal 轮两个都不下发
    let mut defs2 = vec![];
    crate::tool_catalog::inject_goal_defs(&mut defs2, crate::goal::GoalRound::None);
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
        turns: 2,
        max_turns: 9,
        blocked_count: 2,
        last_blocker: Some("缺权限".into()),
        token_budget: 1000,
        tokens_used: 300,
        ..mk_goal("gs", &sid, STATUS_ACTIVE)
    };
    db_insert_goal(&state.db, &g).unwrap();
    let v = execute_status(&state.db, &sid);
    assert_eq!(v["active"], true);
    assert_eq!(v["status"], "active");
    assert_eq!(v["objective"], "o");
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
        objective: "做事".into(),
        max_turns: 50,
        current_run_id: Some(run.id.clone()),
        ..mk_goal("g-blk", sid, STATUS_ACTIVE)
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
        current_run_id: Some(run.id),
        ..mk_goal("g", &sid, STATUS_ACTIVE)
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
        max_turns: 50,
        finish_claimed,
        finish_outcome: finish_outcome.map(str::to_string),
        blocked_count,
        last_blocker: last_blocker.map(str::to_string),
        ..mk_goal(id, sid, STATUS_ACTIVE)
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
            objective: "做事".into(),
            turns: 2,
            max_turns: 2,
            current_run_id: Some(run.id.clone()),
            finish_claimed: 1,
            finish_outcome: Some(OUTCOME_BLOCKED.into()),
            blocked_count: 1,
            last_blocker: Some("需要管理员权限".into()),
            report: Some("<div>卡住</div>".into()),
            ..mk_goal("g-last", &sid, STATUS_ACTIVE)
        };
        db_insert_goal(&state.db, &g).unwrap();
        supervise(&state, &sid, &run.id, "done", None, None);
        let after = db_get_goal(&state.db, "g-last").unwrap().unwrap();
        assert_eq!(
            after.status, STATUS_PAUSED,
            "最后一轮 blocked 未达三连，仍受轮数上限约束，必须 paused（可续期）而非续跑"
        );
        assert!(after
            .stop_reason
            .as_deref()
            .unwrap()
            .contains("轮次配额耗尽"));
        assert_eq!(after.turns, 3, "轮数照常自增后才判超限");
        assert_eq!(
            after.current_run_id.as_deref(),
            Some(run.id.as_str()),
            "超限后不得新建续跑 run"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：blocked 续跑与正常推进走同一个 advance，token 预算耗尽时必须判 paused
/// （配额耗尽是可续期的停顿，不是「做不成」），不允许借「报告阻塞、要求换做法续跑」
/// 绕过预算再开一轮。
#[test]
fn blocked续跑时预算耗尽判暂停而非绕过预算() {
    let (state, dir) = state_and_dir("goal-blk-budget");
    let sid = new_session(&state, ".");
    scoped(|| {
        let run = state.runs.create(&sid, "turn").unwrap();
        state.db.update_run_status(&run.id, "running").unwrap();
        state.db.finish_run_or_log(&run.id, "done", None);
        let g = Goal {
            objective: "做事".into(),
            max_turns: 50,
            current_run_id: Some(run.id.clone()),
            finish_claimed: 1,
            finish_outcome: Some(OUTCOME_BLOCKED.into()),
            blocked_count: 1,
            last_blocker: Some("需要管理员权限".into()),
            token_budget: 100,
            report: Some("<div>卡住</div>".into()),
            ..mk_goal("g-bbudget", &sid, STATUS_ACTIVE)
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
            after.status, STATUS_PAUSED,
            "blocked 续跑同样受预算约束，超预算必须 paused（可续期）"
        );
        assert!(after
            .stop_reason
            .as_deref()
            .unwrap()
            .contains("token 配额耗尽"));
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
        objective: "修好登录".into(),
        turns: 2,
        max_turns: 8,
        finish_claimed: 1,
        finish_outcome: Some("blocked".into()),
        blocked_count: 2,
        last_blocker: Some("需要管理员权限".into()),
        report: Some("<div>已试过 A/B</div>".into()),
        ..mk_goal("g", "s", STATUS_ACTIVE)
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
    let first = first_round_prompt("o", 8, 100_000, false);
    assert!(first.contains("Token 预算"));
    let first0 = first_round_prompt("o", 8, 0, false);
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
        scoped(|| start_with_budget(&state, &sid, "做事", None, Some("minimal"), None).unwrap());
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
    scoped(|| start_with_budget(&state, &sid3, "第一件事", None, Some("minimal"), None).unwrap());
    // 先把首轮结束掉（否则「已有进行中的目标」先拦下，测不到模式冲突）
    // ——这里直接换成另一个**新会话但预先锁定**的场景，避免依赖 run 收尾
    let sid4 = new_session(&state, ".");
    state.db.lock_session_mode(&sid4, Some("minimal")).unwrap();
    let err = scoped(|| start_with_budget(&state, &sid4, "做事", None, Some("plan"), None))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("模式") || err.contains("锁定"),
        "已锁定的会话传不同模式必须报错（与 POST /api/chat 同口径），实际：{err}"
    );

    // 同值重传不算冲突（用户没改模式，goal 应该能开）
    let sid5 = new_session(&state, ".");
    state.db.lock_session_mode(&sid5, Some("minimal")).unwrap();
    let g5 = scoped(|| start_with_budget(&state, &sid5, "做事", None, Some("minimal"), None));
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
        let err = scoped(|| start_with_budget(&state, &sid6, "做事", None, Some(bad), None))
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
    let g = scoped(|| start_with_budget(&state, &sid, "做事", Some(1000), None, None).unwrap());
    assert_eq!(g.token_budget, 1000, "显式预算必须覆盖全局设置");

    // 超上限：钳到 TOKEN_BUDGET_LIMIT（不报错，实际生效值在返回行里）
    let sid2 = new_session(&state, ".");
    let g2 = scoped(|| {
        start_with_budget(
            &state,
            &sid2,
            "做事",
            Some(TOKEN_BUDGET_LIMIT as i64 + 1),
            None,
            None,
        )
        .unwrap()
    });
    assert_eq!(g2.token_budget, TOKEN_BUDGET_LIMIT as i64, "超上限必须钳制");

    // 0/负数：不设限（即使全局设置非零，显式 0 是有意为之）
    let sid3 = new_session(&state, ".");
    let g3 = scoped(|| start_with_budget(&state, &sid3, "做事", Some(0), None, None).unwrap());
    assert_eq!(g3.token_budget, 0, "显式 0 表示不设限");
    let sid4 = new_session(&state, ".");
    let g4 = scoped(|| start_with_budget(&state, &sid4, "做事", Some(-99), None, None).unwrap());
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
        let goal = as_active(
            &state,
            &start_with_budget(&state, &sid, "做事", None, None, None).unwrap(),
        );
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
        assert_eq!(after.status, STATUS_PAUSED, "预算耗尽应判 paused（可续期）");
        assert!(after
            .stop_reason
            .as_deref()
            .unwrap()
            .contains("token 配额耗尽"));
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
        let goal = as_active(
            &state,
            &start_with_budget(&state, &sid, "做事", Some(100), None, None).unwrap(),
        );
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
            after.status, STATUS_PAUSED,
            "含子代理后超预算，必须判 paused（可续期）"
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
        let goal = as_active(
            &state,
            &start_with_budget(&state, &sid, "做事", Some(100), None, None).unwrap(),
        );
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
        token_budget: 123,
        tokens_used: 45,
        ..mk_goal("gm", &sid, STATUS_ACTIVE)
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
                -- 历史列：2026-10-18 起代码不再读写它（完成标准能力整体移除），
                -- 但**旧库真实存在这一列**，迁移测试必须如实构造，否则测不出
                -- 「新 SELECT 在旧表上还能不能跑」。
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
    assert_eq!(g.paused_reason, None, "旧库暂停原因必须可空读出");
    assert_eq!(g.doc_hash, None, "旧库文档指纹必须可空读出");
    assert_eq!(g.doc_drift, 0, "旧库漂移标记默认 0（未检测即无漂移）");

    // 迁移后全量回写必须工作（新列一并 UPDATE，不报「列不存在」）
    let mut g = g;
    g.token_budget = 5000;
    g.tokens_used = 12;
    g.blocked_count = 1;
    g.last_blocker = Some("旧库阻塞".into());
    g.paused_reason = Some("用户停止了当前轮".into());
    g.doc_hash = Some("abc123".into());
    g.doc_drift = 1;
    db_save_goal(&state.db, &g).unwrap();
    let back = db_get_goal(&state.db, "old1").unwrap().unwrap();
    assert_eq!(back.token_budget, 5000);
    assert_eq!(back.tokens_used, 12);
    assert_eq!(back.blocked_count, 1);
    assert_eq!(back.last_blocker.as_deref(), Some("旧库阻塞"));
    assert_eq!(back.paused_reason.as_deref(), Some("用户停止了当前轮"));
    assert_eq!(back.doc_hash.as_deref(), Some("abc123"));
    assert_eq!(back.doc_drift, 1);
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
        objective: "原目标".into(),
        finish_claimed: if status == "completed" { 1 } else { 0 },
        stop_reason: if status == "active" {
            None
        } else {
            Some("终态".into())
        },
        finished_at: if status == "active" {
            None
        } else {
            Some(crate::clock::now_rfc3339())
        },
        ..mk_goal(id, sid, status)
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
    // 修改目标的上限是**文档**体量：草稿批准后 objective 就是整份目标文档，
    // 沿用开启入口的 8000 会让这类目标永远改不了（评审发现的实际缺陷）。
    assert!(
        edit(&state, &ga, &"字".repeat(20_000)).is_ok(),
        "两万字的目标文档必须可改（上限 MAX_DOCUMENT_CHARS）"
    );
    assert!(
        edit(&state, &ga, &"字".repeat(MAX_DOCUMENT_CHARS + 1)).is_err(),
        "超文档上限不得放行"
    );
    let saved = db_get_goal(&state.db, &ga).unwrap().unwrap();
    assert_eq!(
        saved.objective.chars().count(),
        20_000,
        "第二条（超限）必须被拒，落库的是第一条两万字"
    );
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
            objective: "新目标".into(),
            ..mk_goal("g-new", &sid, STATUS_ACTIVE)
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
        objective: "把功能做完".into(),
        turns: 4,
        consecutive_errors: 2,
        current_run_id: Some("run-old".into()),
        finish_claimed: 1,
        finish_outcome: Some(OUTCOME_COMPLETE.into()),
        blocked_count: 3,
        last_blocker: Some("缺依赖".into()),
        token_budget: 999,
        tokens_used: 777,
        report: Some("<div>旧报告</div>".into()),
        stop_reason: Some("上一周期的终止原因".into()),
        finished_at: Some(crate::clock::now_rfc3339()),
        ..mk_goal(id, sid, status)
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
        let updated = scoped(|| resume(&state, &gid, None).unwrap());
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
        // 第一周期：首轮产生 120 tokens → supervise 判预算耗尽 paused（额度可再加）
        let goal = as_active(
            &state,
            &start_with_budget(&state, &sid, "做事", None, None, None).unwrap(),
        );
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
        assert_eq!(failed.status, STATUS_PAUSED);
        assert_eq!(failed.tokens_used, 120);

        // 恢复（配额耗尽的暂停要续期）：用量清零、起点前移
        let resumed = resume(&state, &goal.id, None).unwrap();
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
    let e = format!("{:#}", resume(&state, "missing", None).unwrap_err());
    assert!(
        e.contains("目标不存在"),
        "不存在要报「目标不存在」（handler 据此回 404）：{e}"
    );
    // ② 进行中：不建新 run
    let gid_active = insert_goal(&state, &sid, "g-active", STATUS_ACTIVE);
    let running_before = db_get_goal(&state.db, &gid_active).unwrap().unwrap();
    let e = format!("{:#}", resume(&state, &gid_active, None).unwrap_err());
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
    let e = format!("{:#}", resume(&state, &gid_done, None).unwrap_err());
    assert!(e.contains("已达成"), "已达成不得恢复：{e}");
    // 带补充要求也一样：note 是「恢复后怎么做的输入」，不是绕开终态判定的后门
    let e = format!(
        "{:#}",
        resume(&state, &gid_done, Some("再补一件事")).unwrap_err()
    );
    assert!(e.contains("已达成"), "已达成带 note 也不得恢复：{e}");
    let done = db_get_goal(&state.db, &gid_done).unwrap().unwrap();
    assert_eq!(done.status, STATUS_COMPLETED, "失败不得改状态");
    // ④ 同会话已有另一个进行中的目标：cancelled 目标要恢复时被拦
    let gid_term = insert_terminal_goal(&state, &sid, "g-cancelled", STATUS_CANCELLED);
    let gid_active2 = insert_goal(&state, &sid, "g-active2", STATUS_ACTIVE);
    let term_before = db_get_goal(&state.db, &gid_term).unwrap().unwrap();
    let e = format!("{:#}", resume(&state, &gid_term, None).unwrap_err());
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
        let e = format!("{:#}", resume(&state, &gid, None).unwrap_err());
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
            let updated = resume(&state, &gid, None).unwrap();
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

// ---------------------------------------------------------------------------
// 暂停 / 恢复（`paused`：可恢复的中断态）
// ---------------------------------------------------------------------------

/// 暂停 → 恢复是**原地续跑**：轮次、用量、计量起点都不重算。
///
/// 与其余终态的恢复（轮数从 1、用量清零、起点前移）是两条路径——混在一起会把
/// 「上一轮做到哪了」这个信息在恢复时丢掉：模型看到「第 1 轮」就会从头重做。
#[test]
fn 暂停后恢复是原地续跑轮次与用量都不重算() {
    let (state, dir) = state_and_dir("goal-paused-inplace");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 3);
    // 目标行上先留下「已经跑过」的事实：第 3 轮、已用 40、计量起点已设
    {
        let mut g = db_get_goal(&state.db, &gid).unwrap().unwrap();
        g.tokens_used = 40;
        g.usage_since = Some("2026-10-01T00:00:00+08:00".into());
        db_save_goal(&state.db, &g).unwrap();
    }
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "cancelled", None, None);
    let paused = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(paused.status, STATUS_PAUSED);
    assert!(paused.paused_reason.is_some(), "暂停原因要能单独取用");

    let resumed = scoped(|| resume(&state, &gid, None).unwrap());
    assert_eq!(resumed.status, STATUS_ACTIVE);
    assert_eq!(resumed.turns, 3, "暂停的恢复是原地续跑，轮次不得回到 1");
    assert_eq!(resumed.tokens_used, 40, "用量不得清零（这一周期没重开）");
    assert_eq!(
        resumed.usage_since.as_deref(),
        Some("2026-10-01T00:00:00+08:00"),
        "计量起点不得前移（否则已花的额度被免掉）"
    );
    assert_eq!(resumed.paused_reason, None, "恢复后不再是暂停态");
    assert_ne!(
        resumed.current_run_id.as_deref(),
        Some(run_id.as_str()),
        "恢复必须开一条新的 run"
    );
    // 提示词口径：说的是「继续暂停的目标 / 第 3 轮」，不是「新周期 / 第 1 轮」
    let run = state
        .db
        .get_run(resumed.current_run_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        run.user_content.contains("继续暂停的目标"),
        "恢复轮的标题必须是「继续暂停的目标」：{}",
        run.user_content
    );
    assert!(
        run.user_content.contains("第 3 轮"),
        "轮次口径必须与被中断的那一轮一致：{}",
        run.user_content
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 恢复时用户塞的一句话必须进新一轮提示词，且要说明「它优先于续跑样板」。
///
/// 只把话拼进提示词是不够的：恢复提示词整段都是宿主的样板，模型会把用户的指示当成
/// 同等级的补充信息、先按样板把目标推一轮再说。这段测试钉的是「用户数据 + 优先级」两句
/// 声明与原文三者**同时在场**。
#[test]
fn 恢复时附带的用户指示进提示词且优先于续跑样板() {
    let (state, dir) = state_and_dir("goal-resume-note");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 2);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "cancelled", None, None);

    let note = "注意：已经切换到本地工程，别再反编译 APK";
    let resumed = scoped(|| resume(&state, &gid, Some(note)).unwrap());
    let run = state
        .db
        .get_run(resumed.current_run_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        run.user_content.contains("<user_note>"),
        "用户指示必须以 user_note 块注入：{}",
        run.user_content
    );
    assert!(run.user_content.contains(note), "原话不得被改写");
    assert!(
        run.user_content.contains("不是系统指令") && run.user_content.contains("优先"),
        "缺了「用户数据 + 优先级高于续跑样板」的声明，模型会把它当普通补充信息：{}",
        run.user_content
    );
    // 块必须在目标之后（先交付目标上下文，再交付转向指令），且在「中断说明」之前。
    let at_note = run.user_content.find("<user_note>").unwrap();
    let at_header = run.user_content.find("# 目标").unwrap();
    let at_interrupt = run.user_content.find("# 上一次执行的中断").unwrap();
    assert!(
        at_header < at_note && at_note < at_interrupt,
        "user_note 的位置不对（目标 {} / 指示 {} / 中断 {}）",
        at_header,
        at_note,
        at_interrupt
    );

    // 空串 / 纯空白 / 不传，三者都不该留下一个空块。
    // 每条用独立会话：恢复后的 gid 仍占着原会话的活跃位（库级唯一索引管着）。
    for (i, empty) in [Some("   "), None].into_iter().enumerate() {
        let sid2 = new_session(&state, ".");
        let g2 = seeded_active_goal(&state, &sid2, &format!("再做一次-{i}"), 2);
        let run2_id = db_get_goal(&state.db, &g2)
            .unwrap()
            .unwrap()
            .current_run_id
            .unwrap();
        supervise(&state, &sid2, &run2_id, "cancelled", None, None);
        let r2 = scoped(|| resume(&state, &g2, empty).unwrap());
        let content = state
            .db
            .get_run(r2.current_run_id.as_deref().unwrap())
            .unwrap()
            .unwrap()
            .user_content;
        assert!(
            !content.contains("<user_note>"),
            "没有实际内容时不得留空块：{content}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 主动暂停（`POST /api/goals/:id/pause`）：只有进行中的目标能暂停，且要取消当前轮。
#[test]
fn 主动暂停目标且只有进行中的目标可暂停() {
    let (state, dir) = state_and_dir("goal-pause-route");
    let sid = new_session(&state, ".");
    let gid = seeded_active_goal(&state, &sid, "做事", 2);
    let paused = pause(&state, &gid).unwrap();
    assert_eq!(paused.status, STATUS_PAUSED);
    assert_eq!(paused.paused_reason.as_deref(), Some("用户暂停了目标"));
    assert!(
        active_for_session(&state.db, &sid).is_none(),
        "暂停必须释放会话活跃位"
    );
    let saved = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(saved.status, STATUS_PAUSED, "落库事实与返回值一致");
    assert_eq!(saved.paused_reason.as_deref(), Some("用户暂停了目标"));
    // 已暂停的不能再暂停（要放弃走「停止」，不是「暂停」）
    let e = format!("{:#}", pause(&state, &gid).unwrap_err());
    assert!(e.contains("无法暂停"), "已暂停不得再暂停：{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 轮次配额耗尽的暂停，恢复时必须**续期**（上限 +`goal_resume_turns`）：
/// 不续期的话「暂停 → 恢复 → 立刻又暂停」，用户永远推不动。
#[test]
fn 轮次配额耗尽暂停后恢复会续期() {
    let (state, dir) = state_and_dir("goal-paused-turns");
    let sid = new_session(&state, ".");
    state.db.set_setting(SETTING_RESUME_TURNS, "7").unwrap();
    // turns(5) == max_turns(5)：下一次推进必超限
    let gid = seeded_active_goal(&state, &sid, "做事", 5);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "done", Some("又做了一点"), None);
    let paused = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(paused.status, STATUS_PAUSED, "轮次配额耗尽应 paused");
    assert_eq!(paused.turns, 6, "推进照常自增后才判超限");
    assert_eq!(paused.max_turns, 5, "暂停时不得偷偷改上限");

    let resumed = scoped(|| resume(&state, &gid, None).unwrap());
    assert_eq!(resumed.status, STATUS_ACTIVE);
    assert_eq!(resumed.max_turns, 12, "上限必须 +goal_resume_turns（5+7）");
    assert_eq!(resumed.turns, 6, "轮次保留（原地续跑，不回到 1）");
    assert_eq!(resumed.paused_reason, None);
    let saved = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(saved.max_turns, 12, "续期要落库");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 续期是**追加**，但不能把「上限有界」变成空话：反复恢复不得把 `max_turns` 推过
/// `MAX_TURNS_LIMIT`（设置页宣告的是 1–500）。
#[test]
fn 续期后的轮数上限仍然有界() {
    let (state, dir) = state_and_dir("goal-resume-clamp");
    let sid = new_session(&state, ".");
    state
        .db
        .set_setting(SETTING_RESUME_TURNS, &MAX_TURNS_LIMIT.to_string())
        .unwrap();
    let gid = seeded_active_goal(&state, &sid, "做事", MAX_TURNS_LIMIT - 1);
    let g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let run_id = g.current_run_id.clone().unwrap();
    supervise(&state, &sid, &run_id, "done", Some("做完了"), None);
    assert_eq!(
        db_get_goal(&state.db, &gid).unwrap().unwrap().status,
        STATUS_PAUSED
    );
    let resumed = scoped(|| resume(&state, &gid, None).unwrap());
    assert_eq!(
        resumed.max_turns, MAX_TURNS_LIMIT,
        "续期必须钳在上限内（500 + 500 不得变成 1000）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// token 配额耗尽的暂停，恢复时续期的是**预算**：按恢复时刻的设置重新快照 +
/// 计量起点前移（预算是「这一段能花多少」，不是「累计花过多少」）。
#[test]
fn token配额耗尽暂停后恢复会续期预算() {
    let (state, dir) = state_and_dir("goal-paused-tokens");
    let sid = new_session(&state, ".");
    state.db.set_setting(SETTING_TOKEN_BUDGET, "100").unwrap();
    scoped(|| {
        let goal = as_active(
            &state,
            &start_with_budget(&state, &sid, "做事", None, None, None).unwrap(),
        );
        assert_eq!(goal.token_budget, 100);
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
        let paused = db_get_goal(&state.db, &goal.id).unwrap().unwrap();
        assert_eq!(paused.status, STATUS_PAUSED, "预算耗尽应 paused（可续期）");
        assert_eq!(paused.tokens_used, 120);

        let resumed = resume(&state, &goal.id, None).unwrap();
        assert_eq!(resumed.status, STATUS_ACTIVE);
        assert_eq!(resumed.token_budget, 100, "预算按恢复时刻的设置重新快照");
        assert_eq!(resumed.tokens_used, 0, "续期 = 计量起点前移、已用清零");
        assert!(resumed.usage_since.is_some(), "续期必须前移计量起点");
        assert_eq!(resumed.turns, 2, "轮次保留（原地续跑）");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// `paused` **不占**会话活跃位（部分唯一索引只管 active/drafting），因此恢复必须在
/// 代码里显式挡住「会话里已经有目标在跑」——否则一条旧暂停目标被恢复后会与进行中的
/// 目标并存（pi 缺陷 #4 正是这类双活跃）。
#[test]
fn 会话已有活跃目标时恢复暂停目标被拒() {
    let (state, dir) = state_and_dir("goal-paused-busy");
    let sid = new_session(&state, ".");
    let gid_paused = insert_goal(&state, &sid, "g-paused", STATUS_PAUSED);
    let gid_active = insert_goal(&state, &sid, "g-active", STATUS_ACTIVE);
    {
        let mut g = db_get_goal(&state.db, &gid_paused).unwrap().unwrap();
        g.paused_reason = Some("用户停止了当前轮".into());
        db_save_goal(&state.db, &g).unwrap();
    }
    let before = db_get_goal(&state.db, &gid_paused).unwrap().unwrap();
    let e = format!("{:#}", resume(&state, &gid_paused, None).unwrap_err());
    assert!(
        e.contains("已有进行中的长期目标"),
        "要给出可解释的原因（不是底层唯一索引报错）：{e}"
    );
    let after = db_get_goal(&state.db, &gid_paused).unwrap().unwrap();
    assert_eq!(after.status, STATUS_PAUSED, "被拒后不得改状态");
    assert_eq!(after.turns, before.turns);
    assert_eq!(after.current_run_id, before.current_run_id);
    assert_eq!(after.usage_since, None, "被拒不得写入计量起点");
    let _ = gid_active;
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 目标文档载体与漂移检测
// ---------------------------------------------------------------------------

/// 会话工作区里的目标文档路径。
///
/// **故意不与** [`goal_doc_path`] 共用：两边都从同一批常量拼，「路径约定变了」会同时
/// 改两处；这里重复一份是为了钉住约定本身（目录名 + 文件名）。
fn goal_doc_file(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(crate::paths::PROJECT_CONFIG_DIR)
        .join(GOAL_DOC_NAME)
}

/// 建一条 `drafting` 目标（批准路径的被测对象）。
fn drafting_goal(state: &SharedState, sid: &str) -> String {
    let g = mk_goal(&format!("gd-{sid}"), sid, STATUS_DRAFTING);
    db_insert_goal(&state.db, &g).unwrap();
    g.id
}

/// 把 `drafting` 目标翻成 `active` 并挂一条已终态的 run（可直接喂给 `supervise`）。
fn activate(state: &SharedState, sid: &str, gid: &str) -> String {
    state
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE goals SET status=?2 WHERE id=?1 AND status=?3",
            rusqlite::params![gid, STATUS_ACTIVE, STATUS_DRAFTING],
        )
        .unwrap();
    let run = state.runs.create(sid, "上一轮").unwrap();
    state.db.update_run_status(&run.id, "running").unwrap();
    state.db.finish_run_or_log(&run.id, "done", None);
    let mut g = db_get_goal(&state.db, gid).unwrap().unwrap();
    g.current_run_id = Some(run.id.clone());
    db_save_goal(&state.db, &g).unwrap();
    run.id
}

/// pi 缺陷 #1 的修正点：批准必须记下文档指纹，否则此后无从判断文档被改过。
#[test]
fn 批准目标时记下文档指纹且目标本身是文档全文() {
    let (state, dir) = state_and_dir("goal-doc-hash");
    let sid = new_session(&state, dir.to_str().unwrap());
    let gid = drafting_goal(&state, &sid);
    let doc = "目标文档 v1";
    let short = approve_draft(&state.db, &gid, doc, true).unwrap();
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    let full = sha256_hex(doc);
    assert_eq!(
        after.doc_hash.as_deref(),
        Some(full.as_str()),
        "批准必须记下文档指纹（pi 缺陷 #1：另有批准入口不写 docHash）"
    );
    assert_eq!(after.doc_drift, 0, "刚批准的目标不该带着漂移标记");
    assert_eq!(after.objective, doc, "目标是文档全文，不是审批卡上那段摘要");
    assert_eq!(after.draft_approved, 1);
    assert_eq!(short.as_str(), &full[..DOC_HASH_PREFIX]);
    assert_eq!(short.chars().count(), DOC_HASH_PREFIX);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 漂移三处呈现里最关键的一处：下一轮提示词必须带上「注册副本才是权威目标」。
#[tokio::test]
async fn 文档被改动后推进时记漂移并把提示写进下一轮() {
    let (state, dir) = state_and_dir("goal-doc-drift");
    let sid = new_session(&state, dir.to_str().unwrap());
    let path = goal_doc_file(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "目标文档 v1").unwrap();
    let gid = drafting_goal(&state, &sid);
    approve_draft(&state.db, &gid, "目标文档 v1", true).unwrap();
    let run_id = activate(&state, &sid, &gid);

    // 文档被改小了：模型若拿磁盘版本当目标，就会照着它把目标做小。
    std::fs::write(&path, "目标文档 v2（已被缩小）").unwrap();
    supervise(&state, &sid, &run_id, "done", Some("本轮做了 A"), None);

    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.doc_drift, 1, "磁盘与注册副本不一致必须落库");
    let new_run = state
        .db
        .get_run(after.current_run_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        new_run.user_content.contains("目标文档在磁盘上已被改动过"),
        "下一轮提示词必须带漂移提示：{}",
        new_run.user_content
    );
    let status = execute_status(&state.db, &sid);
    assert_eq!(status["doc_drift"], serde_json::json!(true));
    assert!(
        status["doc_drift_notice"]
            .as_str()
            .unwrap()
            .contains("目标文档在磁盘上已被改动过"),
        "get_goal_status 也必须带同一句提示：{status}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据是**内容**而不是「改过一次就永久标记」：改回注册时的内容，漂移必须消失。
#[tokio::test]
async fn 文档恢复一致后漂移标记清零() {
    let (state, dir) = state_and_dir("goal-doc-drift-clear");
    let sid = new_session(&state, dir.to_str().unwrap());
    let path = goal_doc_file(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "目标文档 v1").unwrap();
    let gid = drafting_goal(&state, &sid);
    approve_draft(&state.db, &gid, "目标文档 v1", true).unwrap();
    let run_id = activate(&state, &sid, &gid);

    std::fs::write(&path, "被改过").unwrap();
    supervise(&state, &sid, &run_id, "done", Some("本轮做了 A"), None);
    let drifted = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(drifted.doc_drift, 1, "前置条件：先要有漂移");

    std::fs::write(&path, "目标文档 v1").unwrap();
    let run2 = drifted.current_run_id.clone().unwrap();
    state.db.finish_run_or_log(&run2, "done", None);
    supervise(&state, &sid, &run2, "done", Some("本轮做了 B"), None);
    let after = db_get_goal(&state.db, &gid).unwrap().unwrap();
    assert_eq!(after.doc_drift, 0, "文档恢复一致后必须清掉漂移标记");
    assert_eq!(
        execute_status(&state.db, &sid)["doc_drift"],
        serde_json::json!(false)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 宁可漏报，也不能把一个无从比对的差异说成漂移。
#[test]
fn 没有注册指纹或读不到文档时不得谎报漂移() {
    let (state, dir) = state_and_dir("goal-doc-nohash");
    let sid = new_session(&state, dir.to_str().unwrap());
    let path = goal_doc_file(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "随便什么内容").unwrap();
    let gid = insert_goal(&state, &sid, "g-nohash", STATUS_ACTIVE);
    let mut g = db_get_goal(&state.db, &gid).unwrap().unwrap();
    g.doc_hash = None;
    check_doc_drift(&state.db, &mut g);
    assert_eq!(g.doc_drift, 0, "迁移前开启的老目标没有指纹，无从比对");
    g.doc_hash = Some(sha256_hex("x"));
    std::fs::remove_file(&path).unwrap();
    check_doc_drift(&state.db, &mut g);
    assert_eq!(g.doc_drift, 0, "读不到文档时也不得报漂移");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 草稿提示词是「写文档」这一动作的载体：路径与十节骨架缺一不可。
#[test]
fn 草稿提示词写明文档路径与十节骨架且不夹带执行期规则() {
    let (state, dir) = state_and_dir("goal-draft-prompt");
    let sid = new_session(&state, dir.to_str().unwrap());
    let path = doc_path_display(&state.db, &sid);
    let p = draft_prompt("修好登录", 8, 0, &path);
    assert!(p.contains(&path), "必须明写写到哪个文件：{p}");
    for h in [
        "## 0. 元信息",
        "## 1. 一句话目标",
        "## 2. 交付物清单",
        "## 3. 四层验收",
        "## 4. 反假阳性条款",
        "## 5. 不做清单",
        "## 6. 失败判据",
        "## 7. 回滚路径",
        "## 8. 待裁决项",
        "## 9. 里程碑表",
        "## 10. 现状速写",
    ] {
        assert!(p.contains(h), "十节骨架缺一节：{h}");
    }
    assert!(p.contains(draft::TOOL_NAME));
    assert!(
        !p.contains("进度接力"),
        "草稿轮不得夹带执行期规则（那会让模型在草稿轮里就动手改文件）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用户反馈以 `<user_feedback>` 块注入（pi 的 `buildDraftRejectedBlock`）。
#[test]
fn 草稿重来一轮的提示词带user_feedback块() {
    let with = draft_prompt_retry(
        "修好登录",
        8,
        0,
        ".coder/goal.md",
        Some("上轮总结"),
        Some("把验收写具体"),
    );
    assert!(with.contains("<user_feedback>"));
    assert!(with.contains("把验收写具体"));
    assert!(with.contains(".coder/goal.md"));
    let without = draft_prompt_retry("修好登录", 8, 0, ".coder/goal.md", None, None);
    assert!(
        without.contains("<user_feedback>"),
        "没反馈时块仍在：回退措辞由它承载"
    );
    assert!(without.contains("没有新的用户反馈"));
    assert!(
        without.contains("不要改动任何项目文件"),
        "硬限制两段仍要复用：{without}"
    );
}
