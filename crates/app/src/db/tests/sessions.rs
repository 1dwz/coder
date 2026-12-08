//! db 测试分片：会话与历史：CRUD、token 汇总、回退截断、控制键前缀。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
#[test]
fn session_id_format() {
    let id = make_session_id(r"D:\tmp\demo");
    // 8 位十六进制哈希 + '-' + 毫秒时间戳（含 '-'，共 18 字符）+ '-' + 4 位序号，总长 32
    assert_eq!(id.len(), 32);
    // 按 '-' 拆分：hash、日期(YYYYMMDD)、时间(HHMMSSmmm)、序号
    let parts: Vec<&str> = id.split('-').collect();
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[0].len(), 8);
    assert!(parts[0].chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(parts[1].len(), 8); // %Y%m%d
    assert_eq!(parts[2].len(), 9); // %H%M%S%3f
    assert!(parts[2].chars().next().unwrap().is_ascii_digit());
    assert_eq!(parts[3].len(), 4);
    assert!(parts[3].chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn session_crud_roundtrip() {
    let dir = std::env::temp_dir().join("coder-test-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    assert_eq!(s.title, "demo");
    assert!(db.get_session(&s.id).unwrap().is_some());
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("hello"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let msgs = db.list_messages(&s.id).unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].content.as_deref(), Some("hello"));
    db.delete_session(&s.id).unwrap();
    assert!(db.get_session(&s.id).unwrap().is_none());
    assert!(db.list_messages(&s.id).unwrap().is_empty());
    assert_eq!(m.role, "user");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn token_totals_sum_only_usage_rows() {
    let dir = std::env::temp_dir().join("coder-test-usage");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    // 无 usage 的记录（历史旧数据）不计入
    db.insert_message(
        &s.id,
        NewMessage {
            role: "user",
            content: Some("u"),
            ..NewMessage::default()
        },
    )
    .unwrap();
    // 有 usage 的记录累加
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("a"),
                prompt_tokens: Some(100),
                completion_tokens: Some(20),
                total_tokens: Some(120),
                ..NewMessage::default()
            },
        )
        .unwrap();
    db.insert_message(
        &s.id,
        NewMessage {
            role: "assistant",
            content: Some("b"),
            prompt_tokens: Some(300),
            completion_tokens: Some(50),
            total_tokens: Some(350),
            ..NewMessage::default()
        },
    )
    .unwrap();
    assert_eq!(
        db.message_token_totals(&s.id).unwrap(),
        (400, 70, 400, 0, 0)
    );
    // 覆盖写 usage 不影响汇总一致性
    db.set_message_usage(m.id, 50, 10, 60, 0, 0).unwrap();
    assert_eq!(
        db.message_token_totals(&s.id).unwrap(),
        (350, 60, 350, 0, 0)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 编辑并重发：从某条用户消息起截断，之前的保留、之后的（含派生状态）清掉。
///
/// 反向对照：把 `truncate_from_message` 的 `id>=?2` 改成 `id>?2`，
/// 第一条断言立刻红（本该被改写的那条消息还在）。
#[test]
fn 回退到某条用户消息时截断其后全部历史() {
    let dir = std::env::temp_dir().join("coder-test-rewind");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Db::open(&dir).unwrap();
    let s = db.create_session("D:/ws").unwrap();
    let m1 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("第一句"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let m2 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("答一"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let m3 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("第二句（要改写）"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let _m4 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("答二"),
                ..NewMessage::default()
            },
        )
        .unwrap();

    // 回退到 m3：m3 与它之后的全删，m1/m2 保留。
    let deleted = db.truncate_from_message(&s.id, m3.id).unwrap();
    assert_eq!(deleted, 2, "从 m3 起有两条（m3 + 答二）");
    let left = db.load_history(&s.id).unwrap();
    assert_eq!(
        left.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m1.id, m2.id],
        "回退点之前的消息必须保留，回退点本身必须被删"
    );

    // 别的会话的消息不得被这条路径删掉。
    let other = db.create_session("D:/other").unwrap();
    let om = db
        .insert_message(
            &other.id,
            NewMessage {
                role: "user",
                content: Some("别的会话"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let err = db.truncate_from_message(&s.id, om.id).unwrap_err();
    assert!(format!("{err:#}").contains("不属于会话"));
    assert_eq!(
        db.load_history(&other.id).unwrap().len(),
        1,
        "越权截断不得生效"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回退历史时必须把**会话目标**一并清掉（与 `delete_session_rows` 同口径）。
///
/// 为什么：回退后那些轮次已不在历史里，而目标若仍 `active`，`turns_used` 记的是已被删的
/// 轮次；`goal::stop::resume_active_goals` 是空实现（重启不续跑），它会一直停在 active 直到
/// 用户手动 `/goal resume`——那次续跑只能对着半截上下文往前走。
///
/// 反向对照：删掉 `truncate_from_message` 事务里那句
/// `DELETE FROM session_goals WHERE session_id=?1` → 本用例红。
#[test]
fn 回退历史同时清掉会话目标() {
    let dir = std::env::temp_dir().join("coder-test-rewind-goals");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session("D:/ws").unwrap();
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("开个目标"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    db.replace_session_goal(&s.id, "把仓库推到商业级", None, 20, None)
        .unwrap();
    assert!(
        db.session_goal(&s.id)
            .unwrap()
            .is_some_and(|g| g.is_active()),
        "前置条件：目标处于 active"
    );

    db.truncate_from_message(&s.id, m.id).unwrap();
    assert!(
        db.session_goal(&s.id).unwrap().is_none(),
        "回退后目标必须随之消失；留着 active 目标 = 用户没请求的自动执行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 控制键前缀匹配不得把 `_` 当成通配符。
///
/// `recover_attempt:` / `cancel_requested:` / `blocked_ask:` 都含 `_`，而 `_` 在 SQL `LIKE`
/// 里是「任意单字符」：用 `key LIKE ?1 || '%'` 时，任何形如 `recoverXattempt:<id>` 的键
/// 都会被当成同一个前缀而被删掉。判据现已改成 `substr(...) = ?`（无通配语义）。
///
/// 反向对照：把 `prune_run_control_keys` 的判据改回 `key LIKE ?1 || '%'` 那三条 → 本用例红。
#[test]
fn 控制键前缀不得把下划线当通配() {
    let dir = std::env::temp_dir().join("coder-test-prune-prefix-wildcard");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    // 不是三个真实前缀的键：`_` 位置换成了别的字符，且 run 早已不存在（= 本该被删的窗口）
    let lookalike = "recoverXattempt:run-gone";
    db.set_setting(lookalike, "1").unwrap();
    // 真实前缀 + 不存在的 run：必须被清（判据没被改成「什么都不删」）
    let real = format!("{}run-gone", crate::db::runs::RECOVERY_KEY_PREFIX);
    db.set_setting(&real, "1").unwrap();

    let n = db.prune_run_control_keys().unwrap();
    assert_eq!(
        db.get_setting(lookalike).unwrap().as_deref(),
        Some("1"),
        "形近键不是控制键，不得被前缀匹配误删（n={n}）"
    );
    assert!(
        db.get_setting(&real).unwrap().is_none(),
        "真正的控制键仍须被清掉"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
