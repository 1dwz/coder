//! 会话级角色绑定：默认 Worker、各会话独立、锁定、首条消息快照与清理。

use super::*;
use crate::test_support::{fresh_temp_dir, open_db};

#[test]
fn 未绑定会话回落到全局默认worker() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-default"));
    let db = open_db(&fresh_temp_dir("sp-default-db"));
    assert!(!is_bound(&db, "s1"));
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some(crate::roles::DEFAULT_ID)
    );
}

#[test]
fn 绑定后各会话互不影响() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-independent"));
    let db = open_db(&fresh_temp_dir("sp-independent-db"));
    set(&db, "s1", Some(crate::roles::ORCHESTRATOR_ID)).unwrap();
    crate::roles::select(&db, crate::roles::DEFAULT_ID).unwrap();
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
    assert_eq!(
        effective(&db, "s2").as_deref(),
        Some(crate::roles::DEFAULT_ID)
    );
}

#[test]
fn 未绑定与显式绑定默认给出的实际角色相同但原始值不同() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-bound-raw"));
    let db = open_db(&fresh_temp_dir("sp-bound-raw-db"));
    assert!(!is_bound(&db, "s1"));
    assert_eq!(get(&db, "s1"), None, "没有绑定行时没有「当初选的名字」");
    set(&db, "s1", None).unwrap();
    assert!(is_bound(&db, "s1"));
    assert_eq!(
        get(&db, "s1"),
        None,
        "空串表示明确使用内置默认，不是某个具体 id"
    );
    set(&db, "s2", Some(crate::roles::ORCHESTRATOR_ID)).unwrap();
    assert_eq!(
        get(&db, "s2").as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
    set(&db, "s3", Some("  ")).unwrap();
    assert_eq!(get(&db, "s3"), None);
}

#[test]
fn 显式绑定默认与尚未绑定可区分() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-bound-empty"));
    let db = open_db(&fresh_temp_dir("sp-bound-empty-db"));
    set(&db, "s1", None).unwrap();
    crate::roles::select(&db, crate::roles::ORCHESTRATOR_ID).unwrap();
    assert!(is_bound(&db, "s1"));
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some(crate::roles::DEFAULT_ID),
        "显式默认不跟后来的全局值"
    );
    assert_eq!(
        effective(&db, "s2").as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
}

#[test]
fn 绑定不可用角色时回落全局() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-vanished"));
    let db = open_db(&fresh_temp_dir("sp-vanished-db"));
    crate::roles::select(&db, crate::roles::ORCHESTRATOR_ID).unwrap();
    set(&db, "s1", Some("removed-agent")).unwrap();
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
}

#[test]
fn 有用户消息即锁定() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-lock"));
    let db = open_db(&fresh_temp_dir("sp-lock-db"));
    let s = db.create_session("D:/tmp/ws").unwrap();
    assert!(!is_locked(&db, &s.id).unwrap());
    db.insert_message(&s.id, crate::db::NewMessage::user("开始吧"))
        .unwrap();
    assert!(is_locked(&db, &s.id).unwrap());
    let s2 = db.create_session("D:/tmp/ws2").unwrap();
    db.insert_message(&s2.id, crate::db::NewMessage::assistant("你好"))
        .unwrap();
    assert!(!is_locked(&db, &s2.id).unwrap());
}

#[test]
fn 首条消息快照只写一次() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-bind-once"));
    let db = open_db(&fresh_temp_dir("sp-bind-once-db"));
    crate::roles::select(&db, crate::roles::ORCHESTRATOR_ID).unwrap();
    bind_on_first_message(&db, "s1");
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
    crate::roles::select(&db, crate::roles::DEFAULT_ID).unwrap();
    bind_on_first_message(&db, "s1");
    assert_eq!(
        effective(&db, "s1").as_deref(),
        Some(crate::roles::ORCHESTRATOR_ID)
    );
    bind_on_first_message(&db, "s2");
    assert_eq!(
        effective(&db, "s2").as_deref(),
        Some(crate::roles::DEFAULT_ID)
    );
}

#[test]
fn 删除会话清理绑定() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-remove"));
    let db = open_db(&fresh_temp_dir("sp-remove-db"));
    set(&db, "s1", Some(crate::roles::ORCHESTRATOR_ID)).unwrap();
    set(&db, "s2", Some(crate::roles::ORCHESTRATOR_ID)).unwrap();
    remove(&db, "s1").unwrap();
    assert!(!is_bound(&db, "s1"));
    assert!(is_bound(&db, "s2"));
}

#[test]
fn 脏配置回落空表() {
    let _pin = crate::test_support::pin_data_dir_at(&fresh_temp_dir("sp-dirty"));
    let db = open_db(&fresh_temp_dir("sp-dirty-db"));
    db.set_setting("session_presets", "这不是 JSON").unwrap();
    assert!(load(&db).is_empty());
    set(&db, "s1", Some(crate::roles::DEFAULT_ID)).unwrap();
    assert_eq!(get(&db, "s1").as_deref(), Some(crate::roles::DEFAULT_ID));
}
