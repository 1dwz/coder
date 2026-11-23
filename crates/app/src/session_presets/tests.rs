//! `session_presets` 的判定口径测试：绑定 / 回落 / 锁定 / 快照幂等 / 删除清理。
//!
//! 全部走临时数据目录（`pin_data_dir_at`），不碰用户机器上的 `Models/`。
//!
//! 每个用例都带**反向对照**说明：把那处实现改坏，本用例的哪条断言会红。

use super::*;
use crate::test_support::{fresh_temp_dir, open_db};

/// 在临时数据目录下写一个可用预设 `Models/<id>/system.md`。
fn write_preset(id: &str) {
    let dir = crate::models::preset_dir(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(crate::models::SYSTEM_FILE),
        format!("# {id}\n\n正文\n"),
    )
    .unwrap();
}

/// 未绑定过的会话回落到**全局**选中项。
///
/// 反向对照：把 `effective` 的 `None => crate::models::selected(db)` 改成 `None => None`，
/// 本条的后半段断言即红。
#[test]
fn 未绑定的会话回落到全局默认() {
    let data = fresh_temp_dir("sp-fallback");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-fallback-db"));

    assert_eq!(effective(&db, "s1"), None, "全局也没选 = 内置默认");
    write_preset("甲");
    crate::models::select(&db, "甲").unwrap();

    assert!(!is_bound(&db, "s1"), "没有绑定行");
    assert_eq!(effective(&db, "s1").as_deref(), Some("甲"), "回落到全局");
}

/// 绑定后**各会话独立**：改全局不影响已绑定的会话。
///
/// 这是「角色是会话级」的核心断言。反向对照：把 `effective` 改成恒读
/// `crate::models::selected(db)`，第二条断言即红（s1 会跟着变乙）。
#[test]
fn 绑定后各会话互不影响() {
    let data = fresh_temp_dir("sp-independent");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-independent-db"));
    write_preset("甲");
    write_preset("乙");

    set(&db, "s1", Some("甲")).unwrap();
    crate::models::select(&db, "乙").unwrap();

    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some("甲"),
        "s1 保持自己的绑定"
    );
    assert_eq!(
        effective(&db, "s2").as_deref(),
        Some("乙"),
        "s2 未绑定，跟全局"
    );
}

/// 明确绑定到「内置默认」与「尚未绑定」是两件事。
///
/// 反向对照：把 `set` 里的空串分支改成 `map.remove(...)`，
/// 「绑定到默认不再跟全局变」那条断言即红。
#[test]
fn 绑定到内置默认与尚未绑定可区分() {
    let data = fresh_temp_dir("sp-empty-bound");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-empty-bound-db"));
    write_preset("甲");

    set(&db, "s1", None).unwrap();
    crate::models::select(&db, "甲").unwrap();

    assert!(is_bound(&db, "s1"), "显式绑定过默认");
    assert_eq!(effective(&db, "s1"), None, "绑到默认就不跟全局走了");
    assert_eq!(get(&db, "s1"), None, "告诉用户「绑定的是内置默认」");
    assert_eq!(
        effective(&db, "s2").as_deref(),
        Some("甲"),
        "别的会话仍然跟全局"
    );
}

/// 绑定到一个已被删除的目录：回落全局，不让装配失败。
///
/// 反向对照：删掉 `existing_or_global` 里的 `is_file()` 判断，
/// 本用例会拿到一个不存在的 id 而断言红。
#[test]
fn 绑定的预设被删后回落全局() {
    let data = fresh_temp_dir("sp-vanished");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-vanished-db"));
    write_preset("甲");
    write_preset("临时");
    crate::models::select(&db, "甲").unwrap();
    set(&db, "s1", Some("临时")).unwrap();

    std::fs::remove_dir_all(crate::models::preset_dir("临时")).unwrap();

    assert_eq!(get(&db, "s1").as_deref(), Some("临时"), "绑定值本身还在");
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some("甲"),
        "回落到当前默认"
    );
}

/// **锁定判据是库里的 user 消息**，不是内存标志。
///
/// 反向对照：把 `is_locked` 改成恒 `false`，第三条断言即红；
/// 改成恒 `true`，第二条断言即红。
#[test]
fn 有用户消息即锁定() {
    let data = fresh_temp_dir("sp-lock");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-lock-db"));
    let s = db.create_session("D:/tmp/ws").unwrap();

    assert!(!is_locked(&db, &s.id).unwrap(), "刚建的会话未锁定");

    db.insert_message(&s.id, crate::db::NewMessage::user("开始吧"))
        .unwrap();
    assert!(is_locked(&db, &s.id).unwrap(), "有 user 消息即锁定");

    // assistant 消息不算「开始」——否则注入一条系统提示也会把会话锁死。
    let s2 = db.create_session("D:/tmp/ws2").unwrap();
    db.insert_message(&s2.id, crate::db::NewMessage::assistant("你好"))
        .unwrap();
    assert!(!is_locked(&db, &s2.id).unwrap(), "只有 assistant 不算开始");
}

/// 首条消息快照**幂等**：重复调用不会把已绑定的值改掉。
///
/// 反向对照：把 `bind_on_first_message` 里的 `if is_bound { return }` 删掉，
/// 第二条断言即红（s1 会被改成全局的乙）。
#[test]
fn 首条消息快照只写一次() {
    let data = fresh_temp_dir("sp-bind-once");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-bind-once-db"));
    write_preset("甲");
    write_preset("乙");

    crate::models::select(&db, "甲").unwrap();
    bind_on_first_message(&db, "s1");
    assert_eq!(effective(&db, "s1").as_deref(), Some("甲"));

    crate::models::select(&db, "乙").unwrap();
    bind_on_first_message(&db, "s1");
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some("甲"),
        "已绑定的会话不得被重复快照改掉"
    );
    bind_on_first_message(&db, "s2");
    assert_eq!(
        effective(&db, "s2").as_deref(),
        Some("乙"),
        "新会话取当前全局"
    );
}

/// 删除会话时清理绑定（无则 no-op，不写库）。
#[test]
fn 删除会话清理绑定() {
    let data = fresh_temp_dir("sp-remove");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-remove-db"));
    write_preset("甲");

    set(&db, "s1", Some("甲")).unwrap();
    set(&db, "s2", Some("甲")).unwrap();
    remove(&db, "s1").unwrap();

    assert!(!is_bound(&db, "s1"));
    assert!(is_bound(&db, "s2"), "别的会话不受影响");
}

/// 脏配置（非 JSON）回落空表，而不是让整条读路径挂掉。
#[test]
fn 脏配置回落空表() {
    let data = fresh_temp_dir("sp-dirty");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("sp-dirty-db"));
    db.set_setting("session_presets", "这不是 JSON").unwrap();

    assert!(load(&db).is_empty());
    // 读路径能用；写路径把脏数据整份换成合法 JSON。
    set(&db, "s1", Some("甲")).unwrap();
    assert_eq!(get(&db, "s1").as_deref(), Some("甲"));
}
