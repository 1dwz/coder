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

/// 回退历史时必须把**会话目标状态记录**一并清掉（与 `delete_session_rows` 同口径）。
///
/// 为什么：`goal_state_records` 是 qwen Goal 的 transcript journal，恢复时从后往前找最新
/// 可解析的一条重建目标。回退删掉了那段轮次却留着记录，恢复出的目标就带着指向已删消息的
/// `after_message_id` 游标（证据窗 `messages.id > after_message_id` 整个是空的）。
///
/// 反向对照：删掉 `truncate_from_message` 事务里那句
/// `DELETE FROM goal_state_records WHERE session_id=?1` → 本用例红。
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
    db.append_goal_state_record(&s.id, "rec-1", None, r#"{"state":"active"}"#, m.id)
        .unwrap();
    assert_eq!(
        db.goal_state_records(&s.id).unwrap().len(),
        1,
        "前置条件：目标状态记录已落库"
    );

    db.truncate_from_message(&s.id, m.id).unwrap();
    assert!(
        db.goal_state_records(&s.id).unwrap().is_empty(),
        "回退后目标状态记录必须随之消失；留着记录 = 恢复出指向已删轮次的目标"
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
    let real = format!("{}run-gone", crate::platform::db::runs::RECOVERY_KEY_PREFIX);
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

/// 回退历史要收掉**会话级的 run 派生读数**，与 `delete_session_rows` 同一条口径。
///
/// `run_file_edits`（本轮改动行数）与 `run_execs`（成功执行证据）都按 `session_id` 列归属，
/// 而 `truncate_from_message` 会把本会话的 `runs` 整批删掉。留着它们，界面上那两份读数
/// 就会把已经不存在的轮次算进来——本库没有外键，这些行不会报错，只会让库只涨不缩。
///
/// 反向对照：删掉 `truncate_from_message` 事务里 `DELETE FROM run_file_edits` 与
/// `DELETE FROM run_execs` 那两行 → 两条断言分别变红。
#[test]
fn 回退历史同时清掉改动读数与执行证据() {
    let dir = std::env::temp_dir().join("coder-test-rewind-run-readings");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session("D:/ws").unwrap();
    let m = db
        .insert_message(&s.id, NewMessage::user("改一处"))
        .unwrap();
    let run = db.create_run_if_idle(&s.id, "改一处", None).unwrap();
    db.record_file_edits(&run.id, &s.id, &[("a.rs".to_string(), 3, 1)])
        .unwrap();
    db.record_exec(&run.id, &s.id, "cargo", "cargo test", true)
        .unwrap();

    let count = |t: &str| -> i64 {
        db.lock()
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count("run_file_edits"), 1, "前置条件：改动读数已记下");
    assert_eq!(count("run_execs"), 1, "前置条件：执行证据已记下");

    db.truncate_from_message(&s.id, m.id).unwrap();
    assert_eq!(count("run_file_edits"), 0, "回退后改动读数必须归零");
    assert_eq!(count("run_execs"), 0, "回退后执行证据必须清掉");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删会话 / 回退历史都要清掉定时任务上的**悬空 run 引用**，而且必须在删 `runs` **之前**清。
///
/// `scheduled_tasks.last_run_id` 指向 `runs`。排到 `DELETE FROM runs` 之后清理时子查询已空，
/// 一条也清不到；而 `list_scheduled_tasks` 的 `LEFT JOIN` 只会静默给出 NULL——
/// 界面上读起来像「这个任务还没跑过」，实际是「跑过，但那条记录已经不在了」。
///
/// 反向对照：把 `delete_session_rows` 里那条
/// `UPDATE scheduled_tasks SET last_run_id=NULL …` 移到 `DELETE FROM runs` 之后 → 本用例红。
#[test]
fn 删会话清掉定时任务的悬空run引用() {
    let dir = std::env::temp_dir().join("coder-test-schedule-dangling-run");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session("D:/ws").unwrap();
    let run = db.create_run_if_idle(&s.id, "到点巡检", None).unwrap();
    let task = db
        .insert_scheduled_task(
            &NewScheduledTask {
                title: "巡检".into(),
                cwd: "D:/ws".into(),
                prompt: "列出当前目录".into(),
                kind: KIND_INTERVAL.into(),
                spec: "3600".into(),
                enabled: true,
                next_run_at: 0,
            },
            i64::MAX,
        )
        .unwrap();
    // 生产侧由调度器在跑完之后把 run id 写回；这里直接写库，模拟「跑过一次」。
    db.lock()
        .unwrap()
        .execute(
            "UPDATE scheduled_tasks SET session_id=?1, last_run_id=?2 WHERE id=?3",
            rusqlite::params![s.id, run.id, task.id],
        )
        .unwrap();

    db.delete_session(&s.id).unwrap();
    let t = db
        .get_scheduled_task(&task.id)
        .unwrap()
        .expect("定时任务本身不随会话删除");
    assert!(
        t.last_run_id.is_none(),
        "指向已删 run 的引用必须清成 NULL，否则「上次跑在哪」永远指向一条打不开的记录"
    );
    assert!(t.session_id.is_none(), "指向已删会话的引用同样要清");
    let _ = std::fs::remove_dir_all(&dir);
}
