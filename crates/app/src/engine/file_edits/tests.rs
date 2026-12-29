//! 改动统计的判定口径：行级差异、前后快照、展示路径、交付块装配。

use super::*;
// `FileEdit` 是 `db` 侧的类型（本模块只消费它的读数），测试里要按结构断言。
use crate::platform::db::FileEdit;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("coder-test-file-edits-core-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 行级差异：新增 / 追加 / 就地改 / 删除 / 分散改。
///
/// 反向对照：把 `line_diff` 换成「中段整段算替换」（去掉 LCS 与前后缀剥离）→
/// 「整篇重写只改两行」那条从 `(2,2)` 变成 `(5,5)`，红。
#[test]
fn 行级差异按增删计数() {
    // 新文件：全部是新增
    assert_eq!(line_diff("", "a\nb\n"), (2, 0));
    // 没变
    assert_eq!(line_diff("a\nb\n", "a\nb\n"), (0, 0));
    // 末尾追加一行
    assert_eq!(line_diff("a\nb\n", "a\nb\nc\n"), (1, 0));
    // 删掉中间一行
    assert_eq!(line_diff("a\nb\nc\n", "a\nc\n"), (0, 1));
    // 就地改一行
    assert_eq!(line_diff("a\nb\nc\n", "a\nB\nc\n"), (1, 1));
    // 分散改两行（前后缀都剥掉之后只剩原位替换，不得算成整篇重写）
    assert_eq!(
        line_diff("a\nb\nc\nd\ne\n", "a\nB\nc\nd\nE\n"),
        (2, 2),
        "只改两行就该只报两行——整段替换会把它报成 5/5，比模型的估算还离谱"
    );
    // 行数很大时（超过 LCS 格子上限）退化为整段替换：至少不 panic、不卡住
    let big: String = (0..3000).map(|i| format!("l{i}\n")).collect();
    let big2: String = (0..3000).map(|i| format!("L{i}\n")).collect();
    assert_eq!(line_diff(&big, &big2), (3000, 3000));
}

/// 快照 + 补记：只有**内容真的变了**才产生记录；新文件按全新增计。
///
/// 反向对照：把 `record` 里的 `if add == 0 && del == 0 { continue }` 删掉 →
/// 「内容没变不得产生记录」红（交付里会凭空多出一条 0/0 的条目）。
#[test]
fn 快照与补记只记真实变化() {
    let dir = temp_dir("record");
    let db = Db::open(&dir.join("data")).unwrap();
    let s = db.create_session(&dir.to_string_lossy()).unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    std::fs::write(dir.join("a.txt"), "一\n二\n").unwrap();

    // ① 就地追加一行
    let snap = snapshot(&dir, &serde_json::json!({"path": "a.txt"}));
    std::fs::write(dir.join("a.txt"), "一\n二\n三\n").unwrap();
    record(&db, &s.id, &run.id, &snap);

    // ② 内容没变（编辑未命中 / dryRun）
    let snap = snapshot(&dir, &serde_json::json!({"path": "a.txt"}));
    std::fs::write(dir.join("a.txt"), "一\n二\n三\n").unwrap();
    record(&db, &s.id, &run.id, &snap);

    // ③ 新文件：不存在 → 全部算新增
    let snap = snapshot(
        &dir,
        &serde_json::json!({"path": "sub/b.txt", "content": "ignored"}),
    );
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/b.txt"), "x\ny\n").unwrap();
    record(&db, &s.id, &run.id, &snap);

    let got = db.file_edits_for_delivery(&s.id, &run.id).unwrap();
    assert_eq!(
        got,
        vec![
            // 排序是「改动量降序、路径升序」：b.txt 2 行改动，a.txt 1 行
            FileEdit {
                path: "sub/b.txt".into(),
                add: 2,
                del: 0
            },
            FileEdit {
                path: "a.txt".into(),
                add: 1,
                del: 0
            },
        ],
        "只记真实变化，且同一次调用里没变的文件不得入账：{got:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `edit_file` 的批量形态（`files[].path`）也要被快照覆盖，且同一文件重复提到只算一次。
///
/// 反向对照：删掉 `snapshot` 里读 `files[].path` 的那一段 → 「批量文件被记账」红。
#[test]
fn 批量编辑的多文件都被记账() {
    let dir = temp_dir("batch");
    let db = Db::open(&dir.join("data")).unwrap();
    let s = db.create_session(&dir.to_string_lossy()).unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    std::fs::write(dir.join("a.rs"), "old\n").unwrap();
    std::fs::write(dir.join("b.rs"), "old\n").unwrap();

    let snap = snapshot(
        &dir,
        &serde_json::json!({
            "path": "a.rs",
            "files": [{"path": "a.rs", "edits": []}, {"path": "b.rs", "edits": []}]
        }),
    );
    std::fs::write(dir.join("a.rs"), "old\nnew\n").unwrap();
    std::fs::write(dir.join("b.rs"), "newer\n").unwrap();
    record(&db, &s.id, &run.id, &snap);

    let got = db.file_edits_for_delivery(&s.id, &run.id).unwrap();
    let paths: Vec<&str> = got.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths.len(), 2, "两个文件都要记账（a.rs 只算一次）：{got:?}");
    assert_eq!(
        got.iter()
            .find(|e| e.path == "b.rs")
            .map(|e| (e.add, e.del)),
        Some((1, 1)),
        "b.rs 是替换一行：{got:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 展示路径：cwd 下给相对路径（正斜杠），cwd 外给绝对路径。
#[test]
fn 展示路径是相对工作区的正斜杠形式() {
    let cwd = std::path::Path::new(r"D:\ws\proj");
    assert_eq!(display_path(cwd, &cwd.join("src").join("a.rs")), "src/a.rs");
    // 大小写 / 分隔符差异不参与（同一个文件只有一种展示形态，否则报告里会出现三行）
    assert_eq!(
        display_path(cwd, &cwd.join("src").join("a.rs")),
        display_path(cwd, &cwd.join("src").join("a.rs"))
    );
    assert_eq!(display_path(cwd, &cwd.join("a.rs")), "a.rs");
    let outside = std::path::Path::new(r"E:\other\b.rs");
    assert_eq!(display_path(cwd, outside), "E:/other/b.rs");
}

/// 临时产物（`.tmp/` 等）不计入改动统计——**探针脚本不是交付内容**。
///
/// 反向对照：删掉 `snapshot` 里的 `if is_scratch_path(&display) { continue }` →
/// 下面「.tmp 下的写不产生记录」红（交付里会多出一条 `.tmp/probe.ps1`）。
///
/// 同时守反方向：`src/tmp/` 与 `.coder/rules/` 是**要进版本库**的，必须照常记账。
/// 只守「排除」不守「不误排除」的门禁，改成一个 `contains(".tmp")` 或
/// `starts_with('.')` 也照样绿。
#[test]
fn 临时产物不计入改动统计() {
    // 判据本身
    for scratch in [".tmp/a.ps1", "tmp/x.txt", ".tmp-iso/out.bin", ".tmp"] {
        assert!(is_scratch_path(scratch), "{scratch} 应判为临时产物");
    }
    for real in [
        "src/a.rs",
        "src/tmp/a.rs", // 源码树里的 tmp 目录是合法的
        ".coder/rules/x.md",
        ".github/workflows/ci.yml",
        "docs/.tmpx/a.md",
        "a.tmp", // 文件名带 .tmp 不算目录
    ] {
        assert!(!is_scratch_path(real), "{real} 是真实交付物，不得排除");
    }

    // 端到端：`.tmp/` 下的写不入账，同一次调用里根下的写照常入账。
    let dir = temp_dir("scratch");
    let db = Db::open(&dir.join("data")).unwrap();
    let s = db.create_session(&dir.to_string_lossy()).unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    std::fs::create_dir_all(dir.join(".tmp")).unwrap();
    std::fs::write(dir.join(".tmp/probe.ps1"), "旧\n").unwrap();
    std::fs::write(dir.join("real.rs"), "旧\n").unwrap();

    let snap = snapshot(
        &dir,
        &serde_json::json!({
            "files": [{"path": ".tmp/probe.ps1"}, {"path": "real.rs"}]
        }),
    );
    std::fs::write(dir.join(".tmp/probe.ps1"), "旧\n新\n").unwrap();
    std::fs::write(dir.join("real.rs"), "旧\n新\n").unwrap();
    record(&db, &s.id, &run.id, &snap);

    let got = db.file_edits_for_delivery(&s.id, &run.id).unwrap();
    let paths: Vec<&str> = got.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["real.rs"],
        "只有真实交付物入账，.tmp 下的探针脚本不得出现：{got:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 只有 `write_file` / `edit_file` 计入改动（其余工具一律零开销）。
#[test]
fn 只统计两个写类工具() {
    assert!(is_tracked("write_file"));
    assert!(is_tracked("edit_file"));
    for other in ["read_file", "run_command", "search_code", "mcp__x__y"] {
        assert!(!is_tracked(other), "{other} 不该计入改动");
    }
}

/// 交付块装配：模型写的 `files` 块被宿主的权威读数**原位替换**。
///
/// 反向对照：把 `attach_files_block` 改成「只在没有 files 块时追加」→
/// 「模型自报的数字必须消失」红（用户看到的仍是估算）。
#[test]
fn 交付块以宿主读数为准() {
    let dir = temp_dir("attach");
    let db = Db::open(&dir.join("data")).unwrap();
    let s = db.create_session(&dir.to_string_lossy()).unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.record_file_edits(&run.id, &s.id, &[("src/a.rs".to_string(), 8, 2)])
        .unwrap();

    let mut result = serde_json::json!({
        "ok": true,
        "finished": true,
        "v": 4,
        "status": "done",
        "blocks": [
            {"t": "text", "v": "改好了"},
            {"t": "files", "title": "改动", "items": [{"path": "src/a.rs", "add": 99, "del": 99}]},
            {"t": "note", "tone": "info", "v": "尾块"}
        ]
    });
    attach_files_block(&db, &s.id, &run.id, &mut result);
    let blocks = result["blocks"].as_array().unwrap();
    assert_eq!(
        blocks
            .iter()
            .map(|b| b["t"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["text", "files", "note"],
        "块顺序不变（原位替换），且只有一个 files 块"
    );
    assert_eq!(
        blocks[1]["items"],
        serde_json::json!([{"path": "src/a.rs", "add": 8, "del": 2}]),
        "数字必须是宿主的读数，不是模型的估算"
    );

    // 模型没写 files 块 → 追加到末尾。
    let mut result = serde_json::json!({
        "ok": true, "blocks": [{"t": "text", "v": "改好了"}]
    });
    attach_files_block(&db, &s.id, &run.id, &mut result);
    assert_eq!(result["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(result["blocks"][1]["t"], "files");

    // 本次任务没有任何改动 → 不补块；模型写的那一块也照样被摘掉。
    let mut result = serde_json::json!({
        "ok": true,
        "blocks": [{"t": "files", "items": [{"path": "ghost.rs", "add": 1}]}]
    });
    attach_files_block(&db, &s.id, "run-unknown", &mut result);
    assert_eq!(
        result["blocks"].as_array().unwrap().len(),
        0,
        "没有权威读数时只删不补——把估算当事实展示正是要消灭的形态"
    );

    // 失败的收尾（参数不合法）不动结果。
    let mut result = serde_json::json!({"ok": false, "error": "缺 status"});
    attach_files_block(&db, &s.id, &run.id, &mut result);
    assert_eq!(
        result,
        serde_json::json!({"ok": false, "error": "缺 status"})
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区之外、系统临时目录里的脚本不进「改动」块。
///
/// 守的失败模式（2026-12 复盘 P2-2）：交付卡「改动」列的都是
/// `C:/Users/…/AppData/Local/Temp/duck_sum2.py` 这类临时脚，真实改动反被淹掉。
///
/// 反向对照：删掉 `is_outside_temp` 的判据（`snapshot` 里只留 `is_scratch_path`）→
/// 第一条 `got.is_empty()` 红。
#[test]
fn 系统临时目录里工作区外的文件不计入改动() {
    let dir = temp_dir("temp-excluded");
    let db = Db::open(&dir.join("data")).unwrap();
    let s = db.create_session(&dir.to_string_lossy()).unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    // 工作区**之外**、系统临时目录里的一个脚本（文件名带 pid 防并行用例撞名）
    let outside = std::env::temp_dir().join(format!("coder-test-probe-{}.py", std::process::id()));
    std::fs::write(&outside, "print(1)\n").unwrap();

    let snap = snapshot(
        &dir,
        &serde_json::json!({"files": [{"path": outside.to_string_lossy()}]}),
    );
    std::fs::write(&outside, "print(1)\nprint(2)\n").unwrap();
    record(&db, &s.id, &run.id, &snap);
    let got = db.file_edits_for_delivery(&s.id, &run.id).unwrap();
    assert!(got.is_empty(), "临时目录里的文件不该进改动块: {got:?}");
    let _ = std::fs::remove_file(&outside);

    // 工作区里（哪怕工作区本身也建在临时目录下）的改动照常记账。
    std::fs::write(dir.join("real.rs"), "旧\n").unwrap();
    let snap = snapshot(&dir, &serde_json::json!({"path": "real.rs"}));
    std::fs::write(dir.join("real.rs"), "旧\n新\n").unwrap();
    record(&db, &s.id, &run.id, &snap);
    let got = db.file_edits_for_delivery(&s.id, &run.id).unwrap();
    assert_eq!(got.len(), 1, "工作区内的改动必须照常记账: {got:?}");
    assert_eq!(got[0].path, "real.rs");
    let _ = std::fs::remove_dir_all(&dir);
}
