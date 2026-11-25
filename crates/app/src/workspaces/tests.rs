use super::*;

fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
    crate::test_support::db(name)
}

#[test]
fn set_and_persist() {
    let (db, dir) = tmp_db("coder-test-ws-alias");
    assert!(load(&db).unwrap().is_empty());
    let list = set_name(&db, r"D:\ws\a", "前端项目").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "前端项目");
    // 重新读取（模拟重启）保持
    let again = load(&db).unwrap();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].name, "前端项目");
    assert_eq!(again[0].cwd, r"D:\ws\a");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 同一工作区的另一种写法（尾斜杠/大小写）应**覆盖**原别名，而不是留下两条。
#[test]
fn rename_is_path_normalized() {
    let (db, dir) = tmp_db("coder-test-ws-alias-norm");
    set_name(&db, r"D:\Ws\A", "旧名").unwrap();
    let list = set_name(&db, "d:/ws/a/", "新名").unwrap();
    assert_eq!(list.len(), 1, "同一工作区不得留下两条别名: {list:?}");
    assert_eq!(list[0].name, "新名");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 空/空白名字 = 清除别名（回落目录名），不会写入空名字条目。
#[test]
fn empty_name_clears_alias() {
    let (db, dir) = tmp_db("coder-test-ws-alias-clear");
    set_name(&db, r"D:\ws\a", "临时").unwrap();
    let list = set_name(&db, r"D:\ws\a", "   ").unwrap();
    assert!(list.is_empty(), "空白名字应清除别名: {list:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 解析失败（脏数据）时回落空列表，不 panic。
#[test]
fn bad_json_falls_back_to_empty() {
    let (db, dir) = tmp_db("coder-test-ws-alias-bad");
    db.set_setting(ALIASES_KEY, "not-json").unwrap();
    assert!(load(&db).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// **读库失败必须让 `set_name` 失败，而不是把库里的别名覆盖成只剩一条。**
///
/// 与 `pins` 的同名护栏同一理由：`set_name` 是「读整份 → 改 → 写回整份」，
/// 读失败压成空列表就是一次瞬时故障抹掉全部别名。
///
/// 反向对照：把 `load` 改回旧的 `.ok().flatten().unwrap_or_default()` 口径，
/// 本用例立刻变红。
#[test]
fn 读库失败不得把已有别名覆盖掉() {
    let (db, dir) = tmp_db("coder-test-ws-alias-poison");
    set_name(&db, r"D:\ws\keep", "保留").unwrap();

    let conn = db.conn.clone();
    let _ = std::thread::spawn(move || {
        let _g = conn.lock().unwrap();
        panic!("毒化数据库连接锁（测试注入，用于制造读库失败）");
    })
    .join();
    assert!(load(&db).is_err(), "故障注入未生效：读库仍成功");

    assert!(
        set_name(&db, r"D:\ws\new", "新名").is_err(),
        "读不到现状时不得继续写回：那会把已有别名抹掉"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
