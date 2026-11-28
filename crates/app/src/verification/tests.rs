//! 验证门禁的判定口径：改动为空放行、有改动无执行拒绝、blocked 放行、成员执行计入。

use super::*;

fn fresh(tag: &str) -> (Db, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("coder-test-verification-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    (Db::open(&dir).unwrap(), dir)
}

fn edits(db: &Db, run_id: &str, session_id: &str, path: &str) {
    db.record_file_edits(run_id, session_id, &[(path.to_string(), 3, 1)])
        .unwrap();
}

fn ok_result() -> serde_json::Value {
    serde_json::json!({"ok": true, "exit_code": 0})
}

/// 直接读执行表的命令明细（按写入顺序）：用例要验的是落库形态。
fn details(db: &Db) -> Vec<String> {
    let conn = db.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT detail FROM run_execs ORDER BY rowid")
        .unwrap();
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

/// 没改文件的任务不要求执行：纯问答 / 调研本来就没有可跑的东西。
///
/// 反向对照：把 `if edits.is_empty()` 那句删掉（改成一律要求执行）→ 本用例红。
#[test]
fn 没有改动时放行() {
    let (db, dir) = fresh("no-edits");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "解释一下这段代码", None).unwrap();
    assert_eq!(
        gate(&db, &s.id, &run.id, "done"),
        Ok(()),
        "没有改动 → 不要求执行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 改了文件却一次都没跑：拒绝，且文案要点出改了哪些文件、给出两条正确做法。
///
/// 反向对照：把 `if execs > 0 { return Ok(()) }` 下面的分支改成 `Ok(())`（= 门禁失效）
/// → 本用例红。
#[test]
fn 有改动无执行时拒绝并给出可执行指引() {
    let (db, dir) = fresh("no-exec");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "改个 bug", None).unwrap();
    edits(&db, &run.id, &s.id, "src/a.rs");
    let err = gate(&db, &s.id, &run.id, "done").expect_err("改过文件却没跑过，必须拒绝");
    assert!(err.contains("src/a.rs"), "文案要点出改了哪个文件：{err}");
    assert!(
        err.contains("run_command") && err.contains("blocked"),
        "文案必须给出两条正确做法（跑命令 / 按 blocked 交付）：{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 失败的执行不算数：只有 `ok:true` 才落库。
///
/// 反向对照：把 `record` 里那行 `if result.get("ok") != Some(true) { return }` 删掉
/// → 本用例从「拒绝」变成「放行」，红。
#[test]
fn 失败的执行不构成验证() {
    let (db, dir) = fresh("failed-exec");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "改个 bug", None).unwrap();
    edits(&db, &run.id, &s.id, "src/a.rs");
    let args = serde_json::json!({"command": "cargo test"});
    record(
        &db,
        &s.id,
        &run.id,
        "run_command",
        command_of(&args),
        &serde_json::json!({"ok": false, "error": "编译失败"}),
    );
    assert!(
        gate(&db, &s.id, &run.id, "done").is_err(),
        "失败的调用不得让门禁放行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 真实的成功执行 → 放行（`run_command` 与 `run_background` 都算）。
#[test]
fn 成功执行后放行() {
    let (db, dir) = fresh("exec-ok");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "改个 bug", None).unwrap();
    edits(&db, &run.id, &s.id, "src/a.rs");
    let ok_args = serde_json::json!({"command": "cargo test -p app --lib"});
    record(
        &db,
        &s.id,
        &run.id,
        "run_command",
        command_of(&ok_args),
        &ok_result(),
    );
    assert_eq!(gate(&db, &s.id, &run.id, "done"), Ok(()), "跑过了就该放行");

    // 另一种执行形态：后台任务。**另起一个会话**：同一会话同时只允许一个活跃 run
    // （`idx_runs_one_active`），而这里的第一个 run 还没收尾。
    let s2 = db.create_session("D:/ws").unwrap();
    let run2 = db.create_run(&s2.id, "再改一处", None).unwrap();
    edits(&db, &run2.id, &s2.id, "src/b.rs");
    let bg_args = serde_json::json!({"command": "npm run build"});
    record(
        &db,
        &s2.id,
        &run2.id,
        "run_background",
        command_of(&bg_args),
        &ok_result(),
    );
    assert_eq!(
        gate(&db, &s2.id, &run2.id, "done"),
        Ok(()),
        "run_background 也是真的执行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `blocked` 是逃生口：真的做不动时如实交付阻塞，不该被拦成「必须假装跑过」。
///
/// 反向对照：把开头那句 `requested_status == "blocked"` 删掉 → 本用例红。
#[test]
fn blocked交付放行而partial不放行() {
    let (db, dir) = fresh("blocked");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "缺依赖的任务", None).unwrap();
    edits(&db, &run.id, &s.id, "src/a.rs");
    assert_eq!(
        gate(&db, &s.id, &run.id, "blocked"),
        Ok(()),
        "如实报告阻塞是正确行为"
    );
    assert!(
        gate(&db, &s.id, &run.id, "partial").is_err(),
        "partial 是「有遗留」，同样必须有跑过的证据"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 编排模式：成员在另一条会话里跑过，队长的交付同样算数。
///
/// 反向对照：把 `exec_count_for_delivery` 的子查询去掉（只认 `run_id = ?2`）→ 本用例红。
#[test]
fn 成员的执行计入队长交付() {
    let (db, dir) = fresh("member-exec");
    let lead = db.create_session("D:/ws").unwrap();
    let member = db.create_session("D:/ws").unwrap();
    db.set_session_team(&member.id, Some(&lead.id), Some("orchestrator"))
        .unwrap();
    let lead_run = db.create_run(&lead.id, "修 bug", None).unwrap();
    // 队长自己没跑，改动与执行都在成员那边。
    edits(&db, "run-member", &member.id, "src/a.rs");
    let args = serde_json::json!({"command": "cargo test"});
    record(
        &db,
        &member.id,
        "run-member",
        "run_command",
        command_of(&args),
        &ok_result(),
    );
    assert_eq!(
        gate(&db, &lead.id, &lead_run.id, "done"),
        Ok(()),
        "成员本次任务期间跑过的命令必须算进队长的交付"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 非执行类工具不构成验证：读文件 / 写文件都不是「跑过」。
#[test]
fn 只有执行类工具才算验证() {
    assert!(is_exec("run_command"));
    assert!(is_exec("run_background"));
    assert!(!is_exec("read_file"), "读文件证明读过，不证明跑过");
    assert!(!is_exec("write_file"), "写文件证明写过，不证明跑过");
    assert!(!is_exec("team_delegate_task"));
}

/// 记执行事实时命令明细被提取（给回模型认人的依据），取不到也不丢记录。
#[test]
fn 命令明细被提取且缺字段时不丢记录() {
    let (db, dir) = fresh("detail");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    let args = serde_json::json!({"command": "cargo clippy --workspace"});
    record(
        &db,
        &s.id,
        &run.id,
        "run_command",
        command_of(&args),
        &ok_result(),
    );
    assert_eq!(details(&db)[0], "cargo clippy --workspace");
    // 缺 `command` 时落空串而不是丢整条：这条记录的回答是「跑过」，不是「跑的什么」。
    record(&db, &s.id, &run.id, "run_background", None, &ok_result());
    assert_eq!(
        db.exec_count_for_delivery(&s.id, &run.id).unwrap(),
        2,
        "缺字段不得丢掉整条执行事实"
    );
    assert_eq!(details(&db).len(), 2, "两条记录都必须落库");
    let _ = std::fs::remove_dir_all(&dir);
}
