use super::*;
use std::path::PathBuf;

fn fresh(tag: &str) -> (Db, crate::paths::EnvGuard, PathBuf) {
    let dir = crate::test_support::fresh_temp_dir(tag);
    let guard = crate::test_support::pin_data_dir_at(&dir);
    let (db, _db_dir) = crate::test_support::db(&format!("{tag}-db"));
    (db, guard, dir)
}

/// 三种状态各自的效果：无绑定跟随全局、空串钉住内置默认、id 用它。
///
/// 反向对照：把 `Some("")` 分支改成也走 `selected_id`，第二条断言即红——
/// 「我明明选了默认」会在全局变了之后跟着变。
#[test]
fn 三种绑定状态互不混同() {
    let (db, _guard, data) = fresh("sroles-three");
    std::fs::create_dir_all(data.join("Agents")).unwrap();
    std::fs::write(data.join("Agents/alpha.md"), "Alpha 正文\n").unwrap();

    assert_eq!(
        effective(&db, "s1"),
        crate::roles::DEFAULT_ID,
        "无绑定跟随全局"
    );

    crate::roles::select(&db, "alpha").unwrap();
    assert_eq!(effective(&db, "s1"), "alpha", "无绑定跟随全局新值");

    set(&db, "s1", Some("")).unwrap();
    crate::roles::select(&db, "worker").unwrap();
    assert_eq!(
        effective(&db, "s1"),
        crate::roles::DEFAULT_ID,
        "空串钉住内置默认"
    );

    set(&db, "s1", Some("alpha")).unwrap();
    assert_eq!(effective(&db, "s1"), "alpha");

    // 绑定的文件被删：回落全局默认，而不是报错或产出空角色
    std::fs::remove_file(data.join("Agents/alpha.md")).unwrap();
    assert_eq!(effective(&db, "s1"), crate::roles::DEFAULT_ID);
}

/// 新建会话立刻钉住当时的选择；之后改全局不影响它。
#[test]
fn 新会话钉住当时的角色() {
    let (db, _guard, data) = fresh("sroles-pin");
    std::fs::create_dir_all(data.join("Agents")).unwrap();
    std::fs::write(data.join("Agents/alpha.md"), "Alpha\n").unwrap();
    crate::roles::select(&db, "alpha").unwrap();
    bind_new_session(&db, "s").unwrap();
    crate::roles::select(&db, "worker").unwrap();
    assert_eq!(effective(&db, "s"), "alpha", "全局改了，已建会话不变");
}

/// 锁定判据是库里的 user 消息：没有消息可切，有了就锁；删除绑定不影响其它会话。
#[test]
fn 锁定看user消息且清理只删本会话() {
    let (db, _guard, _data) = fresh("sroles-lock");
    let a = db.create_session("C:/w").unwrap();
    let b = db.create_session("C:/w").unwrap();
    set(&db, &a.id, Some("")).unwrap();
    set(&db, &b.id, Some("")).unwrap();
    assert!(!is_locked(&db, &a.id).unwrap());

    db.insert_message(&a.id, crate::db::NewMessage::user("你好"))
        .unwrap();
    assert!(is_locked(&db, &a.id).unwrap());
    assert!(!is_locked(&db, &b.id).unwrap());

    remove(&db, &a.id).unwrap();
    assert!(!load_checked(&db).unwrap().contains_key(&a.id));
    assert!(
        load_checked(&db).unwrap().contains_key(&b.id),
        "别的会话绑定不得被删"
    );
}
