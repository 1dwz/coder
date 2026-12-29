//! `schedule` 的单元测试：草稿校验、到点触发、跳过与停用。
//!
//! 三条被测判据都是**真实副作用**（库里真的多了一条会话与一轮任务），不靠返回值自证：
//!
//! - 「到点必推进排期」→ 连跑两轮，第二轮必须一条都不触发；
//! - 「不叠加」→ 上一次触发的 run 仍是 pending/running 时只推进排期，不建会话、不建 run；
//! - 「坏排期停用」→ 那一行被写成 `enabled=0` 并留下可读原因（而不是每轮再撞一次）。

use super::*;
use crate::test_support;

/// 造一份合法草稿（工作目录用真实临时目录：`normalize` 要求目录存在）。
fn draft(dir: &std::path::Path, kind: &str, spec: &str) -> Draft {
    Draft {
        title: "每日巡检".to_string(),
        cwd: dir.to_string_lossy().to_string(),
        prompt: "看一眼构建日志，把失败的步骤列出来".to_string(),
        kind: kind.to_string(),
        spec: spec.to_string(),
        enabled: true,
    }
}

#[test]
fn 草稿校验_标题与指令不能为空() {
    let dir = test_support::fresh_temp_dir("sched-validate-1");
    let mut d = draft(&dir, crate::platform::db::KIND_CRON, "0 9 * * *");
    d.title = "   ".into();
    let err = normalize(&d, 1_000).expect_err("空标题必须被拒");
    assert!(err.contains("标题"), "{err}");

    let mut d = draft(&dir, crate::platform::db::KIND_CRON, "0 9 * * *");
    d.prompt = "\n\t ".into();
    let err = normalize(&d, 1_000).expect_err("空指令必须被拒");
    assert!(err.contains("指令"), "{err}");

    // 超长指令：上限是按字节算的，报错要点名两个数
    let mut d = draft(&dir, crate::platform::db::KIND_CRON, "0 9 * * *");
    d.prompt = "x".repeat(MAX_PROMPT_BYTES + 1);
    let err = normalize(&d, 1_000).expect_err("超长指令必须被拒");
    assert!(err.contains("过大"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 草稿校验_工作目录必须绝对且真实存在() {
    let dir = test_support::fresh_temp_dir("sched-validate-2");
    let mut d = draft(&dir, crate::platform::db::KIND_CRON, "0 9 * * *");
    d.cwd = "relative/dir".into();
    let err = normalize(&d, 1_000).expect_err("相对路径必须被拒");
    assert!(err.contains("绝对路径"), "{err}");

    let missing = dir.join("nope-does-not-exist");
    let mut d = draft(&dir, crate::platform::db::KIND_CRON, "0 9 * * *");
    d.cwd = missing.to_string_lossy().to_string();
    let err = normalize(&d, 1_000).expect_err("不存在的目录必须被拒");
    assert!(err.contains("不存在"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 草稿校验_种类与排期() {
    let dir = test_support::fresh_temp_dir("sched-validate-3");
    let d = draft(&dir, "weekly", "0 9 * * *");
    let err = normalize(&d, 1_000).expect_err("未知种类必须被拒");
    assert!(err.contains("未知的排期种类"), "{err}");

    let d = draft(&dir, crate::platform::db::KIND_CRON, "0 9 * *");
    let err = normalize(&d, 1_000).expect_err("cron 段数不对必须被拒");
    assert!(err.contains("5 段"), "{err}");

    let d = draft(&dir, crate::platform::db::KIND_INTERVAL, "30");
    let err = normalize(&d, 1_000).expect_err("低于下限的间隔必须被拒");
    assert!(err.contains("超出范围"), "{err}");

    let d = draft(&dir, crate::platform::db::KIND_INTERVAL, "abc");
    let err = normalize(&d, 1_000).expect_err("非数字间隔必须被拒");
    assert!(err.contains("整数秒数"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 归一后的下一次落在未来且与种类一致() {
    let dir = test_support::fresh_temp_dir("sched-validate-4");
    let now = crate::platform::clock::unix_secs();

    let cron_draft = draft(&dir, crate::platform::db::KIND_CRON, "0  9  * *  *");
    let n = normalize(&cron_draft, now).expect("合法草稿");
    assert_eq!(n.spec, "0 9 * * *", "cron 表达式要折叠空白（入库形态稳定）");
    assert!(
        n.next_run_at > now,
        "下一次必须在未来：{} vs {now}",
        n.next_run_at
    );

    let interval = draft(&dir, crate::platform::db::KIND_INTERVAL, " 3600 ");
    let n = normalize(&interval, now).expect("合法草稿");
    assert_eq!(n.spec, "3600", "间隔要归一成纯数字");
    assert_eq!(n.next_run_at, now + 3600);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 上限真的是上限() {
    let (db, dir) = test_support::db("sched-limit");
    let norm = Normalized {
        title: "t".into(),
        cwd: dir.to_string_lossy().to_string(),
        prompt: "p".into(),
        kind: crate::platform::db::KIND_INTERVAL.into(),
        spec: "3600".into(),
        enabled: true,
        next_run_at: crate::platform::clock::unix_secs() + 60,
    };
    for i in 0..MAX_SCHEDULES {
        create(&db, &norm).unwrap_or_else(|e| panic!("第 {i} 条应当插入成功: {e}"));
    }
    assert_eq!(db.count_scheduled_tasks().expect("计数"), MAX_SCHEDULES);
    let err = create(&db, &norm).expect_err("超限必须被拒");
    assert!(
        err.is::<crate::platform::db::ScheduleFull>(),
        "要返回可识别的类型错误（HTTP 层据此给 409）: {err}"
    );
    // 上限判据是原子的：被拒的那一次不能留下半条行
    assert_eq!(db.count_scheduled_tasks().expect("计数"), MAX_SCHEDULES);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 新建列出更新删除往返() {
    let (db, dir) = test_support::db("sched-crud");
    let n = normalize(
        &draft(&dir, crate::platform::db::KIND_CRON, "0 9 * * *"),
        1_000,
    )
    .expect("合法");
    let created = create(&db, &n).expect("插入");
    assert!(created.enabled);
    assert!(created.session_id.is_none(), "首触发之前没有会话");
    assert_eq!(created.run_count, 0);

    let all = db.list_scheduled_tasks().expect("列表");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, created.id);

    let mut patched = n.clone();
    patched.title = "改了标题".into();
    patched.enabled = false;
    let updated = db
        .update_scheduled_task(&created.id, &patch_of(&patched))
        .expect("更新")
        .expect("行还在");
    assert_eq!(updated.title, "改了标题");
    assert!(!updated.enabled, "停用要落库");

    assert!(db.delete_scheduled_task(&created.id).expect("删除"));
    assert!(
        !db.delete_scheduled_task(&created.id).expect("再删"),
        "幂等：第二次返回 false"
    );
    assert!(db.list_scheduled_tasks().expect("列表").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 到点触发：真的多出一条会话 + 一轮任务，且排期被推进（第二轮不再触发）。
#[tokio::test]
async fn 到点触发_建会话建任务并推进排期() {
    let (state, dir) = test_support::state("sched-fire");
    let now = crate::platform::clock::unix_secs();
    // 直接插一条「已经到点」的行：`normalize` 只会算出未来时刻
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "巡检".into(),
                cwd: dir.to_string_lossy().to_string(),
                prompt: "列出当前目录的文件".into(),
                kind: crate::platform::db::KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");

    let report = run_due(&state);
    assert_eq!(report.fired, 1, "到点应当触发一条: {report:?}");
    assert_eq!(report.skipped, 0, "{report:?}");
    assert_eq!(report.failed, 0, "{report:?}");

    let after = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert!(
        after.next_run_at > now,
        "排期必须被推进到未来：{}",
        after.next_run_at
    );
    assert_eq!(after.run_count, 1);
    let session_id = after
        .session_id
        .clone()
        .expect("触发后必须记下本次新建的会话");
    let run_id = after.last_run_id.clone().expect("触发后必须记下 run");

    let session = state
        .db
        .get_session(&session_id)
        .expect("读会话")
        .expect("会话必须真实存在");
    assert!(
        session.title.starts_with("定时 · "),
        "会话标题要能看出是哪个定时任务跑出来的：{}",
        session.title
    );
    assert_eq!(
        session.cwd,
        dir.to_string_lossy(),
        "会话工作目录必须就是任务的路径"
    );
    let run = state
        .db
        .get_run(&run_id)
        .expect("读 run")
        .expect("run 必须真实存在");

    // 第二轮：下一次在未来 → 一条都不触发（这条测的就是「到点必推进排期」）
    let again = run_due(&state);
    assert_eq!(again.fired, 0, "第二轮不该再触发: {again:?}");
    assert_eq!(
        state.db.list_scheduled_tasks().expect("列表")[0].run_count,
        1
    );
    // 任务真的派发给了执行器：它要么在排队要么在跑，绝不会停在「库里没有」
    let status = state
        .db
        .get_run(&run.id)
        .expect("再读")
        .expect("run 还在")
        .status;
    assert!(
        ["pending", "running", "done", "error", "cancelled"].contains(&status.as_str()),
        "非预期的 run 状态：{status}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 每次触发新建的会话都落在任务**当前**工作目录；旧库留下的 `session_id` 不被复用。
///
/// 反向对照：把 `trigger` 改回按 `task.session_id` 复用会话（旧 `resolve_session` 的行为）→
/// 触发返回的会话仍是 `old.id`（旧目录），本用例红。
#[tokio::test]
async fn 触发新建的会话落在任务当前工作目录() {
    let (state, dir) = test_support::state("sched-cwd-change");
    let a = dir.join("a");
    let b = dir.join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let old = state
        .db
        .create_scheduled_session(&a.to_string_lossy(), "定时 · 巡检")
        .expect("建旧会话");
    let now = crate::platform::clock::unix_secs();
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "巡检".into(),
                cwd: a.to_string_lossy().to_string(),
                prompt: "看一眼".into(),
                kind: crate::platform::db::KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");
    state
        .db
        .bind_scheduled_session(&task.id, &old.id)
        .expect("绑定旧会话");
    let updated = state
        .db
        .update_scheduled_task(
            &task.id,
            &crate::platform::db::ScheduledTaskPatch {
                cwd: Some(b.to_string_lossy().to_string()),
                ..Default::default()
            },
        )
        .expect("更新")
        .expect("行仍在");

    let (sid, run_id) = trigger(&state, &updated, None).expect("触发");
    assert_ne!(
        sid, old.id,
        "每次触发都要新建会话，不得复用旧会话（哪怕它的 cwd 曾经匹配过）"
    );
    let fresh = state.db.get_session(&sid).unwrap().expect("新会话");
    assert_eq!(fresh.cwd, b.to_string_lossy(), "新会话必须落在新工作目录");
    assert!(
        state.db.latest_run(&old.id).expect("查旧会话").is_none(),
        "旧会话不得被续写"
    );
    let _ = state.runs.request_cancel(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 每次触发都必须**新建一条会话**：旧会话不再被续写，`session_id` 只指向最近一次触发新建的会话。
///
/// 反向对照：把 `trigger` 改回按 `task.session_id` 复用会话（旧 `resolve_session` 的行为）→
/// 第二次触发返回同一个会话 id、第二个 run 落在旧会话里，本用例红。
#[tokio::test]
async fn 每次触发都新建会话且旧会话不再被续写() {
    let (state, dir) = test_support::state("sched-fresh-session");
    let now = crate::platform::clock::unix_secs();
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "巡检".into(),
                cwd: dir.to_string_lossy().to_string(),
                prompt: "看一眼".into(),
                kind: crate::platform::db::KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");
    // 旧版本留下的「专属会话」绑定（向后兼容：字段仍读得出来，但触发不得复用它）
    let legacy = state
        .db
        .create_scheduled_session(&dir.to_string_lossy(), "定时 · 巡检")
        .expect("旧会话");
    state
        .db
        .bind_scheduled_session(&task.id, &legacy.id)
        .expect("绑定旧会话");

    let first = run_due(&state);
    assert_eq!(first.fired, 1, "第一次到点应当触发: {first:?}");
    let after_first = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    let s1 = after_first
        .session_id
        .clone()
        .expect("第一次触发要记下本次新建的会话");
    let r1 = after_first
        .last_run_id
        .clone()
        .expect("第一次触发要记下 run");
    assert_ne!(s1, legacy.id, "触发不得复用旧库里留下的 session_id");
    assert!(
        state.db.latest_run(&legacy.id).expect("查旧会话").is_none(),
        "旧会话不得被续写"
    );

    // 让上一次的 run 结束（否则下一次被「不叠加」跳过），再把排期重新拨到点
    state.db.finish_run(&r1, "done", None).expect("上一轮收尾");
    state
        .db
        .update_scheduled_task(
            &task.id,
            &crate::platform::db::ScheduledTaskPatch {
                next_run_at: Some(now.saturating_sub(5)),
                ..Default::default()
            },
        )
        .expect("重拨排期")
        .expect("行还在");

    let second = run_due(&state);
    assert_eq!(second.fired, 1, "第二次到点应当触发: {second:?}");
    let after_second = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    let s2 = after_second
        .session_id
        .clone()
        .expect("第二次触发要记下本次新建的会话");
    let r2 = after_second
        .last_run_id
        .clone()
        .expect("第二次触发要记下 run");
    assert_ne!(s2, s1, "每次触发都必须新建会话，不得续写旧会话");
    assert_eq!(after_second.run_count, 2);
    let run2 = state
        .db
        .get_run(&r2)
        .expect("读第二轮 run")
        .expect("第二轮 run 必须落库");
    assert_eq!(run2.session_id, s2, "第二轮 run 必须落在新建的会话里");
    assert_eq!(
        state.db.latest_run(&s1).expect("查旧会话").map(|r| r.id),
        Some(r1.clone()),
        "旧会话不得出现新的 run（只读历史）"
    );
    let fresh = state
        .db
        .get_session(&s2)
        .expect("读新会话")
        .expect("新会话存在");
    assert_eq!(
        fresh.cwd,
        dir.to_string_lossy(),
        "新会话落在任务当前工作目录"
    );
    assert!(
        fresh.title.starts_with("定时 · "),
        "新会话标题：{}",
        fresh.title
    );
    let _ = state.runs.request_cancel(&r2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `trigger` 返回 Ok 时记账已经落库（`record_schedule_fired` 在 trigger 临界区内）：
/// - 传 `Some(next)` → `last_run_id` / `session_id` 是本次的，`next_run_at` 写成 next；
/// - 传 `None` → `next_run_at` 保持库里重读到的最新值不动（不拿调用方旧快照的排期写回）。
///
/// 反向对照：把 `record_schedule_fired` 挪回调用方（trigger 不再记账）→ 触发后
/// `last_run_id` / `session_id` 仍是旧值，本用例红；把 `next_run_at.unwrap_or(fresh.next_run_at)`
/// 改成 `unwrap_or(task.next_run_at)` → 第二次触发把排期写回旧快照的过去时刻，本用例红。
#[tokio::test]
async fn trigger内部记账_推进排期与保持排期() {
    let (state, dir) = test_support::state("sched-trigger-record");
    let now = crate::platform::clock::unix_secs();
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "巡检".into(),
                cwd: dir.to_string_lossy().to_string(),
                prompt: "看一眼".into(),
                kind: crate::platform::db::KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");
    // 调用方拿到的**旧快照**：last_run_id 空、next_run_at 是过去时刻。
    let stale = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");

    let next = now + 7200;
    let (s1, r1) = trigger(&state, &stale, Some(next)).expect("第一次触发");
    let after1 = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert_eq!(
        after1.last_run_id.as_deref(),
        Some(r1.as_str()),
        "trigger 返回 Ok 时 last_run_id 必须已落库"
    );
    assert_eq!(
        after1.session_id.as_deref(),
        Some(s1.as_str()),
        "trigger 返回 Ok 时 session_id 必须已落库"
    );
    assert_eq!(
        after1.next_run_at, next,
        "传 Some(next) 必须把 next_run_at 写成 next"
    );
    assert_eq!(after1.run_count, 1, "成功触发要累计次数");

    // 让第一轮结束（否则下一次被不叠加挡住），再用**同一份旧快照**传 None 触发：
    // 锁内会重读最新行，排期应保持库里当前值 next，不能被旧快照的 next_run_at 覆盖。
    state.db.finish_run(&r1, "done", None).expect("第一轮收尾");
    let (s2, r2) = trigger(&state, &stale, None).expect("第二次触发");
    let after2 = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert_ne!(s2, s1, "每次触发新建会话");
    assert_eq!(
        after2.next_run_at, next,
        "传 None 必须保持库里最新排期不动（不得写回旧快照的过去时刻）"
    );
    assert_eq!(after2.last_run_id.as_deref(), Some(r2.as_str()));
    assert_eq!(after2.session_id.as_deref(), Some(s2.as_str()));
    assert_eq!(after2.run_count, 2, "两次成功触发的计数");
    let _ = state.runs.request_cancel(&r2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 并发安全：拿**过期快照**调 `trigger`，锁内必须重读最新任务行再判忙。
///
/// 场景：调用方快照里 `last_run_id` 为空（或已终态）；随后另一个触发把库里该任务的
/// `last_run_id` 指到一条仍 pending 的 run。此时拿旧快照调 trigger 必须返回 `Busy` 且
/// **不新建会话**——去掉锁内重读就会红。
#[tokio::test]
async fn 过期快照触发也必须重读最新行判忙() {
    let (state, dir) = test_support::state("sched-stale-snapshot");
    let now = crate::platform::clock::unix_secs();
    let cwd = dir.to_string_lossy().to_string();
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "巡检".into(),
                cwd: cwd.clone(),
                prompt: "看一眼".into(),
                kind: crate::platform::db::KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");
    // 调用方拿到的旧快照：此时 last_run_id 为空
    let stale = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert!(
        stale.last_run_id.is_none(),
        "前置条件：旧快照里 last_run_id 为空"
    );

    // 模拟另一个并发触发已完成记账：库里 last_run_id 指向一条仍 pending 的 run
    let session = state
        .db
        .create_scheduled_session(&cwd, "定时 · 巡检")
        .expect("建会话");
    let active_run = state
        .db
        .create_run_if_idle(&session.id, "上一轮", None)
        .expect("建 pending run");
    state
        .db
        .record_schedule_fired(
            &task.id,
            now,
            stale.next_run_at,
            &session.id,
            &active_run.id,
        )
        .expect("记上一次触发");
    let sessions_before = state.db.all_session_ids().expect("列会话");

    match trigger(&state, &stale, Some(now + 3600)) {
        Err(TriggerError::Busy(_)) => {}
        Err(other) => panic!("应返回 Busy（锁内重读看到仍活跃的上一轮），实际: {other:?}"),
        Ok((sid, rid)) => panic!("不得再次触发，实际新建会话 {sid} / run {rid}"),
    }
    assert_eq!(
        state.db.all_session_ids().expect("列会话"),
        sessions_before,
        "Busy 不得新建会话"
    );
    let after = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert_eq!(
        after.last_run_id.as_deref(),
        Some(active_run.id.as_str()),
        "被拒不得改掉上一次的 run 指向"
    );
    assert_eq!(after.run_count, 1, "被拒不算跑过");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 任务在调用方拿到快照之后、`trigger` 锁内重读之前被删：必须报 `NotFound`（不是
/// `Failed`——HTTP 据此回 404 而不是 500），且不新建会话、不建 run。
///
/// 反向对照：把 `trigger` 里 `Ok(None)` 分支改回 `TriggerError::Failed` → 本用例红。
#[tokio::test]
async fn 任务被删后触发返回未找到() {
    let (state, dir) = test_support::state("sched-gone");
    let now = crate::platform::clock::unix_secs();
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "巡检".into(),
                cwd: dir.to_string_lossy().to_string(),
                prompt: "看一眼".into(),
                kind: crate::platform::db::KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");
    // 调用方拿到的快照是「任务还在」的那一版
    let snapshot = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert!(state.db.delete_scheduled_task(&task.id).expect("删除"));
    let sessions_before = state.db.all_session_ids().expect("列会话");

    match trigger(&state, &snapshot, Some(now + 3600)) {
        Err(TriggerError::NotFound(_)) => {}
        Err(other) => panic!("应返回 NotFound（锁内重读发现已被删除），实际: {other:?}"),
        Ok((sid, rid)) => panic!("任务已删不得触发，实际新建会话 {sid} / run {rid}"),
    }
    assert_eq!(
        state.db.all_session_ids().expect("列会话"),
        sessions_before,
        "已删的任务不得新建会话"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 上一次触发的 run 还在跑（库里 `pending` / `running`）：本次只跳过并留痕，
/// **不**新建会话、**不**建 run（定时任务不排队、不叠加）。
///
/// 反向对照：把 `previous_trigger_still_running` 改成恒 `false`（或改回只看内存
/// `active_run_for_session(task.session_id)`——本用例没有内存 entry）→ 本次会真触发，
/// `skipped == 1` 与「跳过不得新建会话」的断言红。
#[tokio::test]
async fn 上一次还在跑_本次跳过且留痕() {
    let (state, dir) = test_support::state("sched-busy");
    let cwd = dir.to_string_lossy().to_string();
    let now = crate::platform::clock::unix_secs();
    // 上一次触发留下的会话与**仍活跃**（pending）的 run：直接建库，不启动执行器
    let session = state
        .db
        .create_scheduled_session(&cwd, "定时 · 巡检")
        .expect("建会话");
    let prev_run = state
        .db
        .create_run_if_idle(&session.id, "上一轮", None)
        .expect("建上一轮 run");
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "巡检".into(),
                cwd: cwd.clone(),
                prompt: "再跑一次".into(),
                kind: crate::platform::db::KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");
    // 按生产记账路径记下「上一次触发」：last_run_id 指向仍 pending 的 run；
    // next_run_at 仍留在过去（本次 run_due 会捞到它）。
    state
        .db
        .record_schedule_fired(
            &task.id,
            now.saturating_sub(10),
            now.saturating_sub(5),
            &session.id,
            &prev_run.id,
        )
        .expect("记上一次触发");
    let sessions_before = state.db.all_session_ids().expect("列会话");

    let report = run_due(&state);
    assert_eq!(report.skipped, 1, "应当记为跳过: {report:?}");
    assert_eq!(report.fired, 0, "忙的时候不得再建 run: {report:?}");

    let after = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert!(
        after.next_run_at > now,
        "跳过也要推进排期（否则每 20 秒撞一次）"
    );
    assert_eq!(after.run_count, 1, "跳过不算跑过一次");
    let reason = after.last_skip_reason.clone().unwrap_or_default();
    assert!(reason.contains("还在跑"), "跳过原因要可读：{reason}");
    assert!(after.last_skip_at.is_some());
    assert_eq!(
        after.last_run_id.as_deref(),
        Some(prev_run.id.as_str()),
        "跳过不得改掉上一次的 run 指向"
    );
    assert_eq!(
        after.session_id.as_deref(),
        Some(session.id.as_str()),
        "跳过不得改绑会话"
    );
    assert_eq!(
        state.db.all_session_ids().expect("列会话"),
        sessions_before,
        "跳过不得新建会话"
    );
    assert_eq!(
        state
            .db
            .latest_run(&session.id)
            .expect("查最新")
            .map(|r| r.id),
        Some(prev_run.id.clone()),
        "跳过不得在会话里留下新任务"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 排期已损坏（手改过库）：自动停用并留痕，且**不再**每轮重试。
#[tokio::test]
async fn 排期损坏的行被自动停用() {
    let (state, dir) = test_support::state("sched-broken");
    let now = crate::platform::clock::unix_secs();
    let task = state
        .db
        .insert_scheduled_task(
            &crate::platform::db::NewScheduledTask {
                title: "坏排期".into(),
                cwd: dir.to_string_lossy().to_string(),
                prompt: "不该被触发".into(),
                kind: crate::platform::db::KIND_CRON.into(),
                // 直接写进库、绕过 `normalize` 的校验：模拟手改库/旧形态
                spec: "not a cron".into(),
                enabled: true,
                next_run_at: now.saturating_sub(5),
            },
            MAX_SCHEDULES,
        )
        .expect("插入");

    let report = run_due(&state);
    assert_eq!(report.disabled, 1, "坏排期应当被停用: {report:?}");
    assert_eq!(report.fired, 0, "坏排期不得触发: {report:?}");

    let after = state
        .db
        .get_scheduled_task(&task.id)
        .expect("读回")
        .expect("行还在");
    assert!(!after.enabled, "必须停用（否则每 20 秒再撞一次）");
    let reason = after.last_error.clone().unwrap_or_default();
    assert!(reason.contains("无法解析"), "要留下可读原因：{reason}");

    // 停用之后第二轮完全不会再碰它（没有任何计数变化）
    let again = run_due(&state);
    assert_eq!(
        again,
        RoundReport::default(),
        "停用后不该再有动作: {again:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
