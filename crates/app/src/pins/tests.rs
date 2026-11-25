use super::*;

fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
    crate::test_support::db(name)
}

#[test]
fn toggle_and_persist() {
    let (db, dir) = tmp_db("coder-test-pins");
    assert!(load(&db).unwrap().is_empty());
    let (on, ids) = toggle(&db, r"D:\ws\a").unwrap();
    assert!(on);
    assert_eq!(ids, vec![r"D:\ws\a"]);
    let (on2, ids2) = toggle(&db, r"D:\ws\b").unwrap();
    assert!(on2);
    assert_eq!(ids2, vec![r"D:\ws\a", r"D:\ws\b"]);
    // 重新读取（模拟重启）保持顺序
    assert_eq!(load(&db).unwrap(), vec![r"D:\ws\a", r"D:\ws\b"]);
    // 取消置顶
    let (off, ids3) = toggle(&db, r"D:\ws\a").unwrap();
    assert!(!off);
    assert_eq!(ids3, vec![r"D:\ws\b"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 尾斜杠与大小写差异视为同一工作区：不会重复置顶，也能正确取消。
#[test]
fn toggle_is_path_normalized() {
    let (db, dir) = tmp_db("coder-test-pins-norm");
    let (on, _) = toggle(&db, r"D:\Ws\A").unwrap();
    assert!(on);
    // 同一个工作区的另一种写法：应判为「已置顶」并取消，而不是再置顶一遍
    let (off, ids) = toggle(&db, "d:/ws/a/").unwrap();
    assert!(!off, "尾斜杠/大小写不同应视为同一工作区");
    assert!(ids.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 解析失败（脏数据）时回落空列表，不 panic。
#[test]
fn bad_json_falls_back_to_empty() {
    let (db, dir) = tmp_db("coder-test-pins-bad");
    db.set_setting(PINS_KEY, "not-json").unwrap();
    assert!(load(&db).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// **读库失败必须让 `toggle` 失败，而不是把库里的置顶覆盖成只剩一条。**
///
/// 这条是「静默数据丢失」的护栏：旧实现把读失败压成空列表，`toggle` 随后把
/// 「只含新条目的列表」写回整份 —— 用户点一个置顶，其余全部凭空消失，且零报错。
///
/// 反向对照：把 `load` 里的 `kv_load(...)` 改成 `.unwrap_or_default()`（即旧的压平口径），
/// 本用例的「失败」断言立刻变红，且第二次读出的置顶只剩一条。
#[test]
fn 读库失败不得把已有置顶覆盖掉() {
    let (db, dir) = tmp_db("coder-test-pins-poison");
    toggle(&db, r"D:\ws\keep").unwrap();
    toggle(&db, r"D:\ws\keep2").unwrap();

    // 毒化连接锁（用生产的 lock() 路径，无测试后门）
    let conn = db.conn.clone();
    let _ = std::thread::spawn(move || {
        let _g = conn.lock().unwrap();
        panic!("毒化数据库连接锁（测试注入，用于制造读库失败）");
    })
    .join();
    assert!(load(&db).is_err(), "故障注入未生效：读库仍成功");

    assert!(
        toggle(&db, r"D:\ws\new").is_err(),
        "读不到现状时不得继续写回：那会把已有置顶抹掉"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
