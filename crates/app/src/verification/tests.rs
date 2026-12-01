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

/// 失败的执行不构成验证：`done` / `partial` 只认 `ok=1` 的行。
///
/// 反向对照：把 `exec_count_for_delivery` 里的 `AND ok = 1` 删掉
/// （= 失败的行也算「跑通过」）→ 本用例从「拒绝」变成「放行」，红。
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

/// `blocked` 是逃生口，但**不是自报即放行**：必须有「试过但没成功」的可查痕迹。
///
/// 为什么：「blocked 由模型自己填」= 把整条门禁的判据交回给被约束方（改完文件、
/// 一条命令都不跑，写个 `blocked` 就绕过）。而「试过一次然后失败」是模型不做就会
/// 不存在的真实行。
///
/// 反向对照：把 `if blocked { … }` 整段删掉（回到自报即放行）→ 第一条断言红；
/// 把 `attempts > 0` 改成 `attempts >= 0`（恒真）→ 同样红。
#[test]
fn blocked必须有尝试痕迹才放行() {
    let (db, dir) = fresh("blocked");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "缺依赖的任务", None).unwrap();
    edits(&db, &run.id, &s.id, "src/a.rs");
    // ① 零次尝试：不是阻塞，是没做
    let err = gate(&db, &s.id, &run.id, "blocked").expect_err("一次都没试过就声称阻塞，必须拒绝");
    assert!(err.contains("run_command"), "文案必须给出可执行指引: {err}");
    // ② 真的试过并失败 → 放行（如实报告阻塞是正确行为）
    let args = serde_json::json!({"command": "cargo test"});
    record(
        &db,
        &s.id,
        &run.id,
        "run_command",
        command_of(&args),
        &serde_json::json!({"ok": false, "error": "not found"}),
    );
    assert_eq!(
        gate(&db, &s.id, &run.id, "blocked"),
        Ok(()),
        "试过并失败 → 阻塞有痕迹，应放行"
    );
    // ③ 失败的尝试仍不构成 `done` / `partial` 的证据（两条判据取两向，不得合并）
    assert!(
        gate(&db, &s.id, &run.id, "done").is_err(),
        "失败的行不是「跑通过」的证据"
    );
    assert!(
        gate(&db, &s.id, &run.id, "partial").is_err(),
        "partial 是「有遗留」，同样必须有成功跑过的证据"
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
    assert!(!is_exec("mcp__ci__run"));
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

/// 拒绝文案必须**按现场**分岔：零次尝试与「试过但失败」的下一步动作不同，而旧文案
/// 对两者都写「用 `status=blocked` 交付……不会被这条门禁拦下」——在零次尝试下那是
/// **假承诺**：同一份门禁的第二判据会当场拒绝，模型白丢一轮。
///
/// 反向对照：把零次尝试那段里的「`blocked` 同样要求本 run 里至少有过一次执行尝试」
/// 删掉 → 第一条断言红。
#[test]
fn 拒绝文案按有没有尝试痕迹分岔() {
    let (db, dir) = fresh("hint-branches");
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run(&s.id, "改了代码没跑", None).unwrap();
    edits(&db, &run.id, &s.id, "src/a.rs");

    // ① 零次尝试：必须如实说明 `blocked` 也要求尝试痕迹（否则模型照着做会被拒第二次）。
    let err = gate(&db, &s.id, &run.id, "done").expect_err("零次执行必须拒绝");
    assert!(
        err.contains("零次尝试会被这条门禁拒绝"),
        "零次尝试的文案必须点明 blocked 同样会被拒: {err}"
    );
    assert!(
        !err.contains("这条门禁不会拦它"),
        "零次尝试时不得承诺 blocked 一定放行: {err}"
    );

    // ② 试过并失败：文案换成「修好后重跑」，且不再提「一次都没跑」。
    let args = serde_json::json!({"command": "cargo test"});
    record(
        &db,
        &s.id,
        &run.id,
        "run_command",
        command_of(&args),
        &serde_json::json!({"ok": false, "error": "not found"}),
    );
    let err = gate(&db, &s.id, &run.id, "done").expect_err("只有失败执行仍不构成 done 的证据");
    assert!(
        err.contains("你已经执行过命令"),
        "试过失败时文案要说「修好后重跑」: {err}"
    );
    assert!(
        !err.contains("零次尝试会被这条门禁拒绝"),
        "试过失败时不该再说「零次尝试」: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
