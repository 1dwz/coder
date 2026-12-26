//! `schedule` 的单元测试：草稿校验、到点触发、跳过与停用。
//!
//! 三条被测判据都是**真实副作用**（库里真的多了一条会话与一轮任务），不靠返回值自证：
//!
//! - 「到点必推进排期」→ 连跑两轮，第二轮必须一条都不触发；
//! - 「不叠加」→ 同一会话已有活跃任务时只推进排期，库里不多出 run；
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
    let session_id = after.session_id.clone().expect("触发后必须绑定会话");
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

/// 修改工作目录后必须重建专属会话，不得继续在旧目录跑。
///
/// 反向对照：把 `resolve_session` 的 `s.cwd == task.cwd` 条件删回 `Ok(Some(_))` →
/// 返回的会话仍指向旧目录、`created` 为 false，本用例红。
#[tokio::test]
async fn 修改工作目录后不复用旧会话() {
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

    let (sid, run_id) = trigger(&state, &updated).expect("触发");
    assert_ne!(
        sid, old.id,
        "工作目录变了就必须新建会话，不得复用旧目录的会话"
    );
    let fresh = state.db.get_session(&sid).unwrap().expect("新会话");
    assert_eq!(fresh.cwd, b.to_string_lossy(), "新会话必须落在新工作目录");
    let _ = state.runs.request_cancel(&run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 上一次还在跑：本次只跳过并留痕，**不**再建一条 run（定时任务不排队、不叠加）。
#[tokio::test]
async fn 上一次还在跑_本次跳过且留痕() {
    let (state, dir) = test_support::state("sched-busy");
    let cwd = dir.to_string_lossy().to_string();
    let session = state
        .db
        .create_scheduled_session(&cwd, "定时 · 巡检")
        .expect("建会话");
    // 手工登记一条活跃 entry：模拟「上一次的 run 还没结束」（不真的启动执行器）
    assert!(
        state
            .runs
            .ensure_active("run-manual", &session.id)
            .is_some(),
        "首次登记应当成功"
    );
    let now = crate::platform::clock::unix_secs();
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
    state
        .db
        .bind_scheduled_session(&task.id, &session.id)
        .expect("绑定会话");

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
    assert_eq!(after.run_count, 0, "跳过不算跑过一次");
    let reason = after.last_skip_reason.clone().unwrap_or_default();
    assert!(reason.contains("还在跑"), "跳过原因要可读：{reason}");
    assert!(after.last_skip_at.is_some());
    // 库里没有新 run（那一轮根本没建）
    assert!(
        state.db.latest_run(&session.id).expect("查最新").is_none(),
        "跳过不得在会话里留下任务"
    );
    state.runs.finish("run-manual");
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
