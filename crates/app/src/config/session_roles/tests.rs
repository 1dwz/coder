use super::*;
use std::path::PathBuf;

fn fresh(tag: &str) -> (Db, crate::platform::paths::EnvGuard, PathBuf) {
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
        crate::prompt::roles::DEFAULT_ID,
        "无绑定跟随全局"
    );

    crate::prompt::roles::select(&db, "alpha").unwrap();
    assert_eq!(effective(&db, "s1"), "alpha", "无绑定跟随全局新值");

    set(&db, "s1", Some("")).unwrap();
    crate::prompt::roles::select(&db, "coder").unwrap();
    assert_eq!(
        effective(&db, "s1"),
        crate::prompt::roles::DEFAULT_ID,
        "空串钉住内置默认"
    );

    set(&db, "s1", Some("alpha")).unwrap();
    assert_eq!(effective(&db, "s1"), "alpha");

    // 绑定的文件被删：回落全局默认，而不是报错或产出空角色
    std::fs::remove_file(data.join("Agents/alpha.md")).unwrap();
    assert_eq!(effective(&db, "s1"), crate::prompt::roles::DEFAULT_ID);
}

/// 新建会话立刻钉住当时的选择；之后改全局不影响它。
#[test]
fn 新会话钉住当时的角色() {
    let (db, _guard, data) = fresh("sroles-pin");
    std::fs::create_dir_all(data.join("Agents")).unwrap();
    std::fs::write(data.join("Agents/alpha.md"), "Alpha\n").unwrap();
    crate::prompt::roles::select(&db, "alpha").unwrap();
    bind_new_session(&db, "s").unwrap();
    crate::prompt::roles::select(&db, "coder").unwrap();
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

    db.insert_message(&a.id, crate::platform::db::NewMessage::user("你好"))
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

/// 兜底回收：指向已删会话的绑定必须被剔掉，有效条目必须保留。
///
/// 为何需要它（2026-12 实测）：删除责任在调用方，而删除路径不止一条——
/// HTTP 删会话会清，`schedule::drop_fresh_session`（定时任务收回空会话）不会。
/// 实测因此攒下 2 条指向已删会话的 `session_presets` 条目，永远不回收：
/// 会话已经没了，没有任何 UI 会再引用它们。
///
/// 两条断言各守一件事：
/// 1. 孤儿被剔（只剔孤儿，不动别的会话）；
/// 2. 没有孤儿时不写库（`Ok(0)` 且原值原样）——减少与 `set` 整份写回相互覆盖的窗口。
///
/// 反向对照：把 `prune_orphans` 的过滤条件改成 `alive.contains(*k)` → 第 1 条红
/// （有效条目被剔掉）；去掉 early-return → 第 2 条仍绿，但每次维护都会无谓地写一次整份 map。
#[test]
fn 兜底回收只剔掉指向已删会话的绑定() {
    let (db, _guard, _data) = fresh("sroles-prune");
    let s1 = db.create_session("D:/ws").unwrap();
    let s2 = db.create_session("D:/ws").unwrap();
    set(&db, &s1.id, Some("coder")).unwrap();
    set(&db, &s2.id, Some("general-purpose")).unwrap();

    // s2 被删（模拟另一条删除路径没清绑定）
    db.delete_session(&s2.id).unwrap();
    let alive = db.all_session_ids().unwrap();

    assert_eq!(prune_orphans(&db, &alive).unwrap(), 1, "只剔一条孤儿");
    let map =
        crate::config::settings::kv::map_load(&db, crate::prompt::roles::BINDINGS_KEY).unwrap();
    assert_eq!(
        map.get(&s1.id).map(String::as_str),
        Some("coder"),
        "有效条目必须保留"
    );
    assert!(
        !map.contains_key(&s2.id),
        "指向已删会话的绑定必须被剔掉，实际仍在: {map:?}"
    );

    // 幂等：再跑一次没有可剔的
    let alive2 = db.all_session_ids().unwrap();
    assert_eq!(
        prune_orphans(&db, &alive2).unwrap(),
        0,
        "没有孤儿时不再写库"
    );
}
