//! `snapshots` 的单元测试。
//!
//! 每个用例都把快照目录指向自己的临时目录（`data_dir` 是注入的，不读环境变量），
//! 因此不会碰线上 `%APPDATA%\coder\snapshots`。

use super::*;
use crate::test_support;

/// 建 `(Db, 数据目录, 工作目录)`。工作目录单独一个子目录，模拟会话 cwd。
fn setup(tag: &str) -> (Db, PathBuf, PathBuf) {
    let dir = test_support::fresh_temp_dir(tag);
    let db = test_support::open_db(&dir);
    let cwd = dir.join("workspace");
    std::fs::create_dir_all(&cwd).unwrap();
    (db, dir, cwd)
}

fn kinds(db: &Db, run: &str) -> Vec<(String, String)> {
    db.list_file_snapshots(run)
        .unwrap()
        .into_iter()
        .map(|s| (s.path, s.kind))
        .collect()
}

/// 覆盖已有文件：撤销要回到**任务开始前**的内容。
#[test]
fn 撤销把被覆盖的文件恢复成任务开始前的内容() {
    let (db, data, cwd) = setup("snap-undo-overwrite");
    let file = cwd.join("a.txt");
    std::fs::write(&file, "原始内容").unwrap();

    before_write(
        &db,
        &data,
        "run-1",
        "s-1",
        &cwd,
        "write_file",
        &serde_json::json!({"path": "a.txt", "content": "改后内容"}),
    );
    let rows = db.list_file_snapshots("run-1").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, KIND_OVERWRITE);
    let backup = rows[0].backup.clone().expect("必须留下镜像路径");
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "原始内容");

    // 任务真的写了新内容
    std::fs::write(&file, "改后内容").unwrap();

    let out = undo(&db, "run-1");
    assert!(
        matches!(out.first(), Some(UndoOutcome::Restored { .. })),
        "应报告恢复成功: {out:?}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "原始内容");
    assert!(
        !Path::new(&backup).exists(),
        "恢复完的镜像该一起删掉，否则快照目录只增不减"
    );
    assert!(
        db.list_file_snapshots("run-1").unwrap().is_empty(),
        "撤销后登记即清空，重复点撤销是幂等空操作"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// 任务新建的文件：撤销是**删除**它，而不是留下一个空文件。
#[test]
fn 撤销删除任务新建的文件() {
    let (db, data, cwd) = setup("snap-undo-create");
    let file = cwd.join("new.txt");
    before_write(
        &db,
        &data,
        "run-c",
        "s-c",
        &cwd,
        "write_file",
        &serde_json::json!({"path": "new.txt", "content": "hello"}),
    );
    let rows = db.list_file_snapshots("run-c").unwrap();
    assert_eq!(rows[0].kind, KIND_CREATE);
    assert!(rows[0].backup.is_none(), "原本不存在就没有镜像可言");

    std::fs::write(&file, "hello").unwrap();
    let out = undo(&db, "run-c");
    assert!(
        matches!(out.first(), Some(UndoOutcome::Deleted { .. })),
        "{out:?}"
    );
    assert!(!file.exists(), "新建的文件必须被删掉");
    let _ = std::fs::remove_dir_all(&data);
}

/// 同一任务改同一个文件三次：只留**最初**那份镜像。
///
/// 这是撤销语义的核心：回到「任务开始前」，不是「上一轮之间」。
#[test]
fn 同任务同一路径只保留最初那份镜像() {
    let (db, data, cwd) = setup("snap-first-wins");
    let file = cwd.join("a.txt");
    std::fs::write(&file, "v1").unwrap();
    let args = |c: &str| serde_json::json!({"path": "a.txt", "content": c});
    before_write(&db, &data, "run-x", "s-x", &cwd, "write_file", &args("v2"));
    std::fs::write(&file, "v2").unwrap();
    before_write(&db, &data, "run-x", "s-x", &cwd, "write_file", &args("v3"));
    std::fs::write(&file, "v3").unwrap();
    before_write(&db, &data, "run-x", "s-x", &cwd, "edit_file", &args("v4"));

    let rows = db.list_file_snapshots("run-x").unwrap();
    assert_eq!(rows.len(), 1, "同一任务同一路径只能有一条登记: {rows:?}");
    undo(&db, "run-x");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "v1",
        "撤销必须回到任务开始前的内容"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// `edit_file` 的批量形式（`files[]`）也要逐个镜像。
///
/// 只测 `path` 单文件形式的话，批量形式就会静默漏镜像——撤销时报「已恢复」
/// 而文件其实没动，那种错比没有撤销功能更糟。
#[test]
fn 批量edit_file的每个文件都被镜像() {
    let (db, data, cwd) = setup("snap-batch-edit");
    std::fs::write(cwd.join("a.txt"), "AAA").unwrap();
    std::fs::write(cwd.join("sub").join("b.txt"), "BBB").unwrap_or_else(|_| {
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        std::fs::write(cwd.join("sub").join("b.txt"), "BBB").unwrap()
    });
    before_write(
        &db,
        &data,
        "run-b",
        "s-b",
        &cwd,
        crate::tools::edit::TOOL_NAME,
        &serde_json::json!({
            "files": [
                {"path": "a.txt", "edits": [{"oldText": "AAA", "newText": "X"}]},
                {"path": "sub/b.txt", "edits": [{"oldText": "BBB", "newText": "Y"}]}
            ]
        }),
    );
    let got = kinds(&db, "run-b");
    assert_eq!(got.len(), 2, "两个文件都该有登记: {got:?}");
    assert!(got.iter().all(|(_, k)| k == KIND_OVERWRITE), "{got:?}");
    let _ = std::fs::remove_dir_all(&data);
}

/// `dryRun` 不写盘，因此也不该镜像（否则每次预览都留一份废文件）。
#[test]
fn 预览模式的编辑不产生镜像() {
    let (db, data, cwd) = setup("snap-dryrun");
    std::fs::write(cwd.join("a.txt"), "AAA").unwrap();
    before_write(
        &db,
        &data,
        "run-d",
        "s-d",
        &cwd,
        crate::tools::edit::TOOL_NAME,
        &serde_json::json!({
            "path": "a.txt", "old_string": "AAA", "new_string": "X",
            "options": {"dryRun": true}
        }),
    );
    assert!(
        db.list_file_snapshots("run-d").unwrap().is_empty(),
        "预览不写盘就不该镜像"
    );
    assert!(
        !root(&data).join("run-d").exists(),
        "更不该建出空的快照目录"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// 当初没镜像成的文件（超限 / 失败），撤销必须**如实报未处理**。
///
/// 反例是把它们统计成成功：用户看到「已撤销 3 处改动」，实际只恢复了 1 个文件。
#[test]
fn 未镜像的登记在撤销里报未处理而不是成功() {
    let (db, data, cwd) = setup("snap-untouched");
    let big = cwd.join("big.bin");
    std::fs::write(&big, "x").unwrap();
    db.record_file_snapshot(
        "run-u",
        "s-u",
        &big.to_string_lossy(),
        KIND_SKIPPED_LARGE,
        None,
        Some((MAX_SNAPSHOT_BYTES + 1) as i64),
    )
    .unwrap();
    let out = undo(&db, "run-u");
    match out.as_slice() {
        [UndoOutcome::Untouched { reason, .. }] => {
            assert!(reason.contains("上限"), "原因要说清为什么撤不回: {reason}")
        }
        other => panic!("应报告未处理: {other:?}"),
    }
    assert!(big.exists(), "未处理就是真的没动过文件");
    let _ = std::fs::remove_dir_all(&data);
}

/// 总量预算：超了就按登记顺序淘汰最旧的镜像，并把文件一起删掉。
///
/// 没有这一条，快照目录就是一个只增不减的磁盘口子（7x24 标准明令禁止）。
#[test]
fn 超出预算时淘汰最旧的镜像并删除文件() {
    let (db, data, cwd) = setup("snap-budget");
    let mut backups = Vec::new();
    for i in 0..4 {
        let f = cwd.join(format!("f{i}.txt"));
        std::fs::write(&f, "内容内容内容").unwrap();
        before_write(
            &db,
            &data,
            &format!("run-{i}"),
            "s-bg",
            &cwd,
            "write_file",
            &serde_json::json!({"path": f.file_name().unwrap().to_str().unwrap(), "content": "新"}),
        );
        let rows = db.list_file_snapshots(&format!("run-{i}")).unwrap();
        backups.push(rows[0].backup.clone().unwrap());
    }
    let total = db.snapshot_total_bytes().unwrap();
    assert!(total > 0);
    // 预算压到「只剩一半」，最旧的镜像就该被淘汰
    enforce_budget(&db, total / 2);

    let left = db.oldest_snapshots(50).unwrap();
    assert!(
        (left.len() as i64) < 4,
        "淘汰必须真的减少登记条数，剩下 {}",
        left.len()
    );
    for p in &backups[..backups.len() - left.len()] {
        assert!(!Path::new(p).exists(), "被淘汰的镜像文件必须一起删掉: {p}");
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// **回归**：只读源文件的镜像必须能被回收（`std::fs::copy` 会把只读位带到镜像）。
///
/// 实测（本机两次独立探针一致）：Windows 下 `remove_file(只读文件)` 与
/// `remove_dir_all(含只读文件的目录)` 均返回 `拒绝访问 (os error 5)`。
/// 而 `mirror()` 用 `std::fs::copy`——它**会把源文件的只读属性带到镜像上**。
/// 于是「镜像一份只读文件」（只读源文件很常见：签出版本、CI 产物、刻意设只读的配置）
/// 之后，三条回收路径（撤销 / 孤儿目录巡检 / 预算淘汰）全部删不掉它，
/// 快照目录只增不减（违反 7x24 的磁盘有界）。
///
/// 反向对照：把 `remove_file_force` / `remove_dir_all_force` 换回裸 `std::fs::remove_*`
/// → 本用例变红。
#[test]
fn 只读源文件的镜像也能被回收() {
    let (db, data, cwd) = setup("snap-readonly-mirror");
    let file = cwd.join("ro.txt");
    std::fs::write(&file, "只读内容").unwrap();
    // 设为只读（用 std 的 API 而不是 attrib，语义跨平台一致）
    let mut perm = std::fs::metadata(&file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(true);
    std::fs::set_permissions(&file, perm).unwrap();

    before_write(
        &db,
        &data,
        "run-ro",
        "s-ro",
        &cwd,
        "write_file",
        &serde_json::json!({"path": "ro.txt", "content": "新"}),
    );
    let rows = db.list_file_snapshots("run-ro").unwrap();
    let backup = rows[0].backup.clone().expect("应镜像成功");
    assert!(Path::new(&backup).exists());

    // 前置条件：镜像确实继承了只读位（否则本用例测不到那条路径）。
    // 这条断言是可失效的——若 `std::fs::copy` 将来不再带只读位，它会红，提醒改用例而不是静默失效。
    assert!(
        std::fs::metadata(&backup).unwrap().permissions().readonly(),
        "前置条件失效：镜像未继承只读位（copy 行为变了？），本用例已测不到目标路径"
    );

    // ① 撤销路径：恢复并回收只读镜像
    let out = undo(&db, "run-ro");
    assert!(
        matches!(out.first(), Some(UndoOutcome::Restored { .. })),
        "只读镜像的撤销应成功: {out:?}"
    );
    assert!(
        !Path::new(&backup).exists(),
        "只读镜像必须被删掉（裸 remove_file 在 Windows 上会 os error 5）"
    );

    // ② 孤儿目录巡检：目录里全是只读镜像时也要能整目录收掉
    let dir = run_dir(&data, "run-ro-orphan");
    std::fs::create_dir_all(&dir).unwrap();
    let m = dir.join("m.txt");
    std::fs::write(&m, "x").unwrap();
    let mut p2 = std::fs::metadata(&m).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    p2.set_readonly(true);
    std::fs::set_permissions(&m, p2).unwrap();
    assert_eq!(
        prune_orphan_dirs(&db, &data).unwrap(),
        1,
        "含只读镜像的孤儿目录必须被回收"
    );
    assert!(!dir.exists());

    // ③ 预算淘汰：`remove_mirror` 同样要能删只读镜像
    let f2 = cwd.join("ro2.txt");
    std::fs::write(&f2, "只读内容2").unwrap();
    let mut p3 = std::fs::metadata(&f2).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    p3.set_readonly(true);
    std::fs::set_permissions(&f2, p3).unwrap();
    before_write(
        &db,
        &data,
        "run-ro2",
        "s-ro",
        &cwd,
        "write_file",
        &serde_json::json!({"path": "ro2.txt", "content": "新"}),
    );
    let b2 = db.list_file_snapshots("run-ro2").unwrap()[0]
        .backup
        .clone()
        .unwrap();
    enforce_budget(&db, 0); // 预算清零 → 全部淘汰
    assert!(!Path::new(&b2).exists(), "预算淘汰必须能删掉只读镜像: {b2}");

    let _ = std::fs::remove_dir_all(&data);
}

/// 删除会话时，登记与镜像文件一起回收（含子代理子会话）。
#[test]
fn 删除会话连带回收快照登记与镜像文件() {
    let (db, data, cwd) = setup("snap-purge");
    let f = cwd.join("a.txt");
    std::fs::write(&f, "旧").unwrap();
    before_write(
        &db,
        &data,
        "run-p",
        "s-p",
        &cwd,
        "write_file",
        &serde_json::json!({"path": "a.txt", "content": "新"}),
    );
    let backup = db.list_file_snapshots("run-p").unwrap()[0]
        .backup
        .clone()
        .unwrap();
    assert!(Path::new(&backup).exists());

    db.delete_session("s-p").unwrap();
    assert!(
        db.list_file_snapshots("run-p").unwrap().is_empty(),
        "会话没了，登记也不能留"
    );
    assert!(
        !Path::new(&backup).exists(),
        "登记删了而镜像还在 = 磁盘上的孤儿，必须一起删"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// 镜像失败不能挡住任务：登记要留下（`failed`），并让撤销如实报告无效。
#[test]
fn 目录无法创建时仍登记失败而不是丢改动或panic() {
    let (db, data, cwd) = setup("snap-fail");
    // 把快照根目录做成一个**文件**，create_dir_all 必然失败
    std::fs::write(root(&data), "占位").unwrap();
    let f = cwd.join("a.txt");
    std::fs::write(&f, "原").unwrap();
    before_write(
        &db,
        &data,
        "run-f",
        "s-f",
        &cwd,
        "write_file",
        &serde_json::json!({"path": "a.txt", "content": "新"}),
    );
    let got = kinds(&db, "run-f");
    assert_eq!(
        got.len(),
        1,
        "镜像失败也要留一条登记，否则界面会谎报「没有改动」"
    );
    assert_eq!(got[0].1, KIND_FAILED, "{got:?}");
    assert_eq!(
        std::fs::read_to_string(&f).unwrap(),
        "原",
        "镜像失败不得改动源文件"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// 登记行没了但镜像还在（崩溃在复制与登记之间、或库被回滚）→ 目录必须被回收。
///
/// 这条测的是 `enforce_budget` **够不到**的那一类：预算只按登记行的字节数算账，
/// 没有登记的目录在预算看来是 0 字节，于是永远不淘汰——不留这条就会无声泄漏磁盘。
#[test]
fn 无人认领的快照目录被周期回收() {
    let (db, data, cwd) = setup("snap-orphan");
    let file = cwd.join("a.txt");
    std::fs::write(&file, "原").unwrap();
    let s = db.create_session(cwd.to_str().unwrap()).unwrap();
    let run = db.create_run(&s.id, "t", None, None).unwrap();
    before_write(
        &db,
        &data,
        &run.id,
        &s.id,
        &cwd,
        "write_file",
        &serde_json::json!({"path": "a.txt", "content": "新"}),
    );
    let dir = run_dir(&data, &run.id);
    assert!(dir.is_dir());
    let rows = db.list_file_snapshots(&run.id).unwrap();
    assert_eq!(rows.len(), 1);

    // 有登记行的目录不动：那是「还能撤销」的正当占用。
    db.update_run_status(&run.id, "done").unwrap();
    assert_eq!(
        prune_orphan_dirs(&db, &data).unwrap(),
        0,
        "仍有登记行的目录不得被删"
    );
    assert!(dir.is_dir());

    // 登记行消失（模拟库回滚）后，同一个目录就成了纯残留。
    db.delete_file_snapshot(rows[0].id).unwrap();
    assert_eq!(prune_orphan_dirs(&db, &data).unwrap(), 1);
    assert!(!dir.exists(), "孤儿目录必须连镜像一起收掉");
    // 根目录本身留着（下次写文件还要用），只收 run 子目录。
    assert!(root(&data).is_dir());
    let _ = std::fs::remove_dir_all(&data);
}

/// 在跑的任务**不得**被回收：它的镜像与登记之间有一个空窗，误删等于撤销时「恢复失败」。
#[test]
fn 运行中任务的快照目录即使没有登记也保留() {
    let (db, data, cwd) = setup("snap-orphan-running");
    let s = db.create_session(cwd.to_str().unwrap()).unwrap();
    let run = db.create_run(&s.id, "t", None, None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();
    // 手工造一个「目录已建、登记未落」的中间态（进程在两步之间被杀的那个瞬间）
    let dir = run_dir(&data, &run.id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("mirror"), "x").unwrap();
    assert!(db.list_file_snapshots(&run.id).unwrap().is_empty());

    assert_eq!(
        prune_orphan_dirs(&db, &data).unwrap(),
        0,
        "run 还是 running 时删它的镜像，等于把这条任务的撤销能力打掉"
    );
    assert!(dir.is_dir());

    // 崩溃遗留的 running 行在开机时被翻成终态 → 同一下一轮维护就能收掉。
    db.update_run_status(&run.id, "interrupted").unwrap();
    assert_eq!(prune_orphan_dirs(&db, &data).unwrap(), 1);
    assert!(!dir.exists());
    let _ = std::fs::remove_dir_all(&data);
}

/// 任务列表的批量改动统计：一次查询算清「改过几个文件 / 能不能撤销」，且**没登记的任务
/// 不出现在结果里**（调用方据此区分「没动过手」与「还没查」）。
///
/// `undoable` 必须是 `is_recoverable` 的口径而不是「有没有登记」：一条只留下
/// `skipped_large` / `failed` 占位登记的任务，按下去什么都不会发生，角标却亮着就是骗人。
#[test]
fn 批量统计按可撤销判据给出每条任务的改动数() {
    let (db, _data, _cwd) = setup("snap-change-counts");
    let record = |run: &str, path: &str, kind: &str| {
        db.record_file_snapshot(run, "s-1", path, kind, Some("/tmp/backup"), Some(3))
            .unwrap();
    };
    record("r-full", "a.txt", KIND_OVERWRITE);
    record("r-full", "b.txt", KIND_CREATE);
    record("r-full", "c.txt", KIND_SKIPPED_LARGE);
    record("r-placeholder", "d.txt", KIND_FAILED);
    record("r-placeholder", "e.txt", KIND_SKIPPED_LARGE);

    let ids: Vec<String> = ["r-full", "r-placeholder", "r-clean"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let m = db.file_change_counts(&ids).unwrap();

    // 三条都要过一遍：登记数 3（含占位），可撤销 = 有 overwrite/create
    assert_eq!(m.get("r-full"), Some(&(3, true)), "{:?}", m);
    assert_eq!(
        m.get("r-placeholder"),
        Some(&(2, false)),
        "只有占位登记：有改动数，但不可撤销"
    );
    assert!(
        !m.contains_key("r-clean"),
        "没动过手的任务不得混进结果里假装成 0 条登记"
    );
    // 空输入不查库（列表页常见：一条任务都还没有）
    assert!(db.file_change_counts(&[]).unwrap().is_empty());
}

/// 「撤销这条会不会真的改动磁盘」的三态，必须与 `undo_one` 实际做的事一致。
///
/// 这是按下撤销前唯一有用的警示：内容与镜像一致时撤销是空操作（不必吓用户），
/// 已经偏离时撤销会**吃掉其后的手工编辑**（必须说清楚）。
#[test]
fn 判定撤销是否会改动磁盘() {
    let dir = test_support::fresh_temp_dir("snap-will-change");
    let file = dir.join("a.txt");
    let backup = dir.join("a.bak");
    std::fs::write(&file, "原始内容").unwrap();
    std::fs::write(&backup, "原始内容").unwrap();

    let row = |kind: &str, path: &str, bak: Option<&str>| FileSnapshot {
        id: 1,
        run_id: "r".into(),
        session_id: "s".into(),
        path: path.into(),
        kind: kind.into(),
        backup: bak.map(|s| s.into()),
        bytes: Some(12),
        created_at: "now".into(),
    };
    let p = file.to_string_lossy().to_string();
    let b = backup.to_string_lossy().to_string();

    // overwrite + 内容一致 → 撤销是空操作
    assert_eq!(will_change(&row(KIND_OVERWRITE, &p, Some(&b))), Some(false));
    // 文件后来被改过 → 撤销会覆盖掉新内容
    std::fs::write(&file, "任务之后手工改的更长内容").unwrap();
    assert_eq!(will_change(&row(KIND_OVERWRITE, &p, Some(&b))), Some(true));
    // 文件被删了 → 撤销会把它写回来，同样是「有改动」
    std::fs::remove_file(&file).unwrap();
    assert_eq!(will_change(&row(KIND_OVERWRITE, &p, Some(&b))), Some(true));
    // 登记里没有镜像路径 → 判不了（undo_one 这里会给 Untouched）
    assert_eq!(will_change(&row(KIND_OVERWRITE, &p, None)), None);
    // 没镜像成的两种占位 → 撤销对它无能为力，不是「会改动」
    assert_eq!(will_change(&row(KIND_SKIPPED_LARGE, &p, None)), None);
    assert_eq!(will_change(&row(KIND_FAILED, &p, None)), None);

    // create：文件还在 → 撤销会删掉它；已经不在了 → 什么都不会发生
    std::fs::write(&file, "whatever").unwrap();
    assert_eq!(will_change(&row(KIND_CREATE, &p, None)), Some(true));
    std::fs::remove_file(&file).unwrap();
    assert_eq!(will_change(&row(KIND_CREATE, &p, None)), Some(false));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 超过比较上限时如实报「判不了」，而不是把一次列表请求变成几百 MB 的读取；
/// 也**不许**把「判不了」写成 `false`（那等于断言「没变化，放心撤」）。
#[test]
fn 超大文件不比较而是报判不了() {
    let dir = test_support::fresh_temp_dir("snap-will-change-big");
    let file = dir.join("big.bin");
    let backup = dir.join("big.bak");
    let big = vec![7u8; (DRIFT_COMPARE_LIMIT + 1) as usize];
    std::fs::write(&file, &big).unwrap();
    std::fs::write(&backup, &big).unwrap();
    let row = FileSnapshot {
        id: 1,
        run_id: "r".into(),
        session_id: "s".into(),
        path: file.to_string_lossy().to_string(),
        kind: KIND_OVERWRITE.into(),
        backup: Some(backup.to_string_lossy().to_string()),
        bytes: None,
        created_at: "now".into(),
    };
    assert_eq!(will_change(&row), None, "超限必须是 null");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子集撤销：**只**动点选的那些，其余登记必须原样留着（之后还能再撤）。
///
/// 这是界面上「其中 N 个此后又被改过」那句话的落地手段：不加子集入口，
/// 用户就只能在「全撤（连带吃掉手工编辑）」与「不撤」之间二选一。
#[test]
fn 子集撤销只动点选的文件而其余登记留着() {
    let (db, data, cwd) = setup("snap-undo-subset");
    let a = cwd.join("a.txt");
    let b = cwd.join("b.txt");
    std::fs::write(&a, "A 原始").unwrap();

    for (tool, args) in [
        (
            "write_file",
            serde_json::json!({"path": "a.txt", "content": "A 改后"}),
        ),
        (
            "write_file",
            serde_json::json!({"path": "b.txt", "content": "B 新建"}),
        ),
    ] {
        before_write(&db, &data, "run-sub", "s-sub", &cwd, tool, &args);
    }
    std::fs::write(&a, "A 改后").unwrap();
    std::fs::write(&b, "B 改后").unwrap();
    let rows = db.list_file_snapshots("run-sub").unwrap();
    assert_eq!(rows.len(), 2);
    // 路径键取自登记本身：登记的键是绝对路径且可能是「cwd 正斜杠 + Windows 反斜杠」的混合形态，
    // 自己拼一份字符串来筛就等于在测一个界面上根本传不出来的东西。
    let a_path = rows
        .iter()
        .find(|r| r.path.ends_with("a.txt"))
        .unwrap()
        .path
        .clone();

    let out = undo_subset(&db, "run-sub", Some(std::slice::from_ref(&a_path)));
    assert_eq!(out.len(), 1, "点选一个就只该报一条: {out:?}");
    assert!(
        matches!(out[0], UndoOutcome::Restored { .. }),
        "a.txt 应被恢复: {:?}",
        out[0]
    );
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "A 原始");
    assert_eq!(
        std::fs::read_to_string(&b).unwrap(),
        "B 改后",
        "没点选的 b.txt 一律不许碰"
    );

    let left = db.list_file_snapshots("run-sub").unwrap();
    assert_eq!(left.len(), 1, "未撤销的登记必须留着，否则第二次就没法撤了");
    assert!(left[0].path.ends_with("b.txt"));

    // 剩下的那条照旧可撤（走全量入口），撤销后登记清空
    let out2 = undo(&db, "run-sub");
    assert_eq!(out2.len(), 1);
    assert!(!Path::new(&b).exists(), "create 的撤销是删除该文件");
    assert!(db.list_file_snapshots("run-sub").unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&data);
}

/// `None` = 全部，与加了子集参数之前的行为**逐字一致**（旧客户端不发 body，必须原样工作）。
#[test]
fn 子集为空时等价于全量撤销() {
    let (db, data, cwd) = setup("snap-undo-subset-none");
    std::fs::write(cwd.join("a.txt"), "原始").unwrap();
    before_write(
        &db,
        &data,
        "run-none",
        "s-none",
        &cwd,
        "write_file",
        &serde_json::json!({"path": "a.txt", "content": "改后"}),
    );
    let out = undo_subset(&db, "run-none", None);
    assert!(
        matches!(out.first(), Some(UndoOutcome::Restored { .. })),
        "{out:?}"
    );
    assert_eq!(std::fs::read_to_string(cwd.join("a.txt")).unwrap(), "原始");
    let _ = std::fs::remove_dir_all(&data);
}
