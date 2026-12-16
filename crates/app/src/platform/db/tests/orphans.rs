//! db 测试分片：畸形与孤儿：畸形事件容错、压缩区间回退、孤儿行有界回收。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
/// **畸形 `run_events.payload` 不得让 `Db::open` 失败。**
///
/// 守的真缺陷（2026-11-17）：`prune_stale_run_events` 曾用裸 `json_extract(payload,'$.outcome')`
/// 做判据，而它在 `Db::open` 里带 `?` 调用。SQLite 对非法 JSON 会报 `malformed JSON`，
/// 于是整条 DELETE 失败 → `Db::open` 返回 Err → 进程起不来 → 看门狗重启 → 撞上同一行，
/// **永久 crash-loop**。脏行不会自愈（没有任何代码路径删它），服务因此彻底不可用。
///
/// 畸形 payload 的来源不必是攻击：旧版本写过的事件、手工改库、终态事务中途被强杀留下
/// 的残留都算。写入路径本身都走 serde 序列化，所以这里防的是**历史与环境**。
///
/// 反向对照：把 `payload_json("$.outcome")` 换回裸 `json_extract(payload,'$.outcome')`，
/// 本用例立刻红（`Db::open` 返回 Err）。
#[test]
fn 畸形事件不得让数据库打不开() {
    let dir = std::env::temp_dir().join("coder-test-open-malformed-event");
    let _ = std::fs::remove_dir_all(&dir);
    // 第一次打开：造一条终态 run + 一条畸形事件
    {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\malformed-open").unwrap();
        let run = db.create_run(&s.id, "t", None).unwrap();
        db.finish_run(&run.id, "done", None).unwrap();
        db.lock()
            .unwrap()
            .execute(
                "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
                rusqlite::params![
                    run.id,
                    "{这不是 JSON",
                    crate::platform::clock::now_rfc3339()
                ],
            )
            .unwrap();
    }
    // 第二次打开：启动维护必须吃掉坏行而不是让整个库打不开
    let db = Db::open(&dir).expect("一条畸形事件不得让 Db::open 失败（否则进程永久起不来）");
    let left: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM run_events WHERE payload NOT LIKE '%\"outcome\":%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "终态 run 的畸形行必须被回收，否则下一轮仍会撞上它");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 畸形事件也不得让**周期维护**失败：`finish_run` 之外的兜底路径同源。
///
/// 与上一条的差别是触发路径：那条走 `Db::open`，这条走 `maintain_storage`。
/// 两条都必须吃下坏行——只修一处会让另一条继续每轮报错，而重型事件永不回收
/// （磁盘有界的判据失效，且只有日志里一行 warn）。
#[test]
fn 畸形事件不得让周期维护失败() {
    let dir = std::env::temp_dir().join("coder-test-maintain-malformed-event");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\malformed-maintain").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    db.finish_run(&run.id, "done", None).unwrap();
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![
                run.id,
                "not json at all",
                crate::platform::clock::now_rfc3339()
            ],
        )
        .unwrap();

    db.maintain_storage(24 * 3600)
        .expect("畸形事件不得让周期维护失败（失败会让重型事件永不回收）");
    let left: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM run_events WHERE json_valid(payload)=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "维护必须把畸形行一并回收");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 畸形事件不得让**活跃 run 的流式帧裁剪**失败。
///
/// 裁剪跑在 `append_run_event` 的热路径上（每 `STREAM_PRUNE_STRIDE` 条一次），而
/// 调用方 `RunSink::emit` 把 append 失败当作 DB 故障并**终止任务**。一条半截 payload
/// 因此会废掉整条任务，而不是只让裁剪少跑一轮。
///
/// 半截行的来源是旧版 `emit` 的 seq 回写（`update_run_event_payload`，已删除）；本用例
/// 手工构造这种行，守的是「已装机库里的历史脏行不得废掉当前任务」——回写没了不等于
/// 库里干净了。
///
/// 反向对照：把 `payload_json("$.type")` 换回裸 `json_extract`，第 `STREAM_PRUNE_STRIDE`
/// 次 append 即返回 Err（本用例红）。
#[test]
fn 畸形事件不得让流式帧裁剪失败() {
    let dir = std::env::temp_dir().join("coder-test-cap-malformed-event");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\malformed-cap").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    // 手工塞一条畸形事件（模拟回写中途被强杀留下的半截）
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run.id, "{\"type\":", crate::platform::clock::now_rfc3339()],
        )
        .unwrap();
    // 灌到超过节流步长，让 cap_active_run_events 真正跑一次
    for i in 0..(STREAM_PRUNE_STRIDE + 2) {
        db.append_run_event(
            &run.id,
            &format!(r#"{{"type":"block_delta","block_id":"b1","data":{{"text":"{i}"}}}}"#),
        )
        .expect("畸形行不得让后续事件追加失败（那会终止整条任务）");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 回退与压缩的交叉

/// 回退点落在**已被压缩的区间里**时，被取代的历史必须**回到可见**，压缩审计也不得指向已删消息。
///
/// 缺陷形态（2026-12 审计，静态可演示）：`load_history` 会过滤 `superseded_by` 非空的行（它们由
/// 摘要行代表）；回退直接 `DELETE ... id >= ?`，连摘要行一起删。于是比回退点早、但曾被摘要
/// 取代的那些行既不可见、也没有替代品——**那段对话对用户永久消失，且不报任何错**。
/// 正常用户流碰不到（前端只能对可见消息点编辑，其 id 必然大于摘要行），但接口是开放的。
///
/// 反向对照（两条，分别对应两段修复）：
/// - 去掉 `truncate_from_message` 里那条 `UPDATE messages SET superseded_by = NULL` → 第一条断言红；
/// - 去掉那条 `DELETE FROM compactions …` → 第二条断言红。
#[test]
fn 回退到压缩区间不吞掉历史() {
    let (db, dir) = crate::test_support::db("rewind-into-compacted");
    let s = db.create_session(r"D:\tmp\rewind-compacted").unwrap();
    let m1 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("第一句：要做三件事"),
                ..Default::default()
            },
        )
        .unwrap();
    let m2 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("第一答"),
                ..Default::default()
            },
        )
        .unwrap();
    // 压缩前两条：它们被标为 `superseded_by = 摘要行`
    let summary = db
        .apply_compaction(
            &s.id,
            r#"{"summary":"早先聊过","checkpoint":""}"#,
            &[m1.id, m2.id],
            2,
            100,
            10,
            None,
        )
        .expect("压缩落库失败");
    assert!(
        db.load_history(&s.id)
            .unwrap()
            .iter()
            .all(|m| m.id == summary),
        "前置：压缩后历史里只剩摘要行"
    );
    assert_eq!(
        db.list_compactions(&s.id).unwrap().len(),
        1,
        "前置：有一条审计记录"
    );

    // 从**被压缩区间里**的第二条起回退：删掉 m2 与摘要行，只剩 m1（它仍指着已删的摘要）。
    let deleted = db.truncate_from_message(&s.id, m2.id).expect("回退失败");
    assert!(deleted >= 2, "应删掉 m2 与摘要行，实际 {deleted}");

    let visible = db.load_history(&s.id).unwrap();
    assert!(
        visible.iter().any(|m| m.id == m1.id),
        "被取代且摘要已删的历史必须回到可见，否则那段对话永久消失: {visible:?}"
    );
    assert!(
        db.list_compactions(&s.id).unwrap().is_empty(),
        "审计记录不得指向已删的消息"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 孤儿行回收

/// 造一条「会话已删、但执行器还在写」的残局：先建会话与 run，删会话（级联清空），
/// 再往已不存在的 session / run 里补写——那正是线上真实发生过的那 100 ms窗口。
fn seed_orphans(db: &Db, tag: &str) -> (String, String) {
    let s = db.create_session(&format!(r"D:\tmp\{tag}")).unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.delete_session(&s.id).expect("删会话失败");
    // 未开 `PRAGMA foreign_keys`：这两句写会成功（就是孤儿行的来源）。
    db.insert_message(
        &s.id,
        NewMessage {
            role: "tool",
            content: Some("迟到的工具结果"),
            ..Default::default()
        },
    )
    .expect("孤儿消息（模拟删除后仍在写）");
    db.append_run_event(&run.id, r#"{"type":"block_done"}"#)
        .expect("孤儿事件（模拟删除后仍在写）");
    (s.id, run.id)
}

fn count_where(db: &Db, sql: &str, id: &str) -> i64 {
    db.lock()
        .unwrap()
        .query_row(sql, [id], |r| r.get(0))
        .unwrap()
}

/// 孤儿行（run 已不存在的事件 / 会话已不存在的消息）必须由维护轮回收，且**不得误删正常行**。
///
/// 真实现象（2026-12-04 实测）：删会话时执行器要到下一个协作点才因取消信号停下，中间仍会
/// `insert_message` + `append_run_event`；本仓没开 `foreign_keys`，这些写**不报错**。
/// 当轮留下 2 条消息 + 8 条事件，且 `prune_stale_run_events` 盖不到它们（它的判据要求
/// run 仍在 `runs` 里）——于是一直躺着，库只涨不缩且无任何报错。
///
/// 反向对照：把 `maintain_storage` 里 `prune_orphan_rows_on` 那一段整段删掉 → 本用例红
/// （两个孤儿计数停在 1）。
#[test]
fn 维护轮回收孤儿消息与事件() {
    let (db, dir) = crate::test_support::db("orphan-sweep");
    let (orphan_session, orphan_run) = seed_orphans(&db, "orphan-a");

    // 正常行：会话与**活跃** run 都在——不得被这一项误删。
    let alive = db.create_session(r"D:\tmp\orphan-alive").unwrap();
    let live_run = db.create_run(&alive.id, "还在跑", None).unwrap();
    db.insert_message(
        &alive.id,
        NewMessage {
            role: "user",
            content: Some("正常消息"),
            ..Default::default()
        },
    )
    .unwrap();
    db.append_run_event(&live_run.id, r#"{"type":"block_delta"}"#)
        .unwrap();

    db.maintain_storage(24 * 3600).expect("维护轮应完成");

    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM messages WHERE session_id=?1",
            &orphan_session
        ),
        0,
        "会话已不存在的消息必须被回收（否则库只涨不缩且无报错）"
    );
    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM run_events WHERE run_id=?1",
            &orphan_run
        ),
        0,
        "run 已不存在的事件必须被回收"
    );
    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM messages WHERE session_id=?1",
            &alive.id
        ),
        1,
        "正常消息不得被误删"
    );
    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM run_events WHERE run_id=?1",
            &live_run.id
        ),
        1,
        "活跃 run 的事件不得被误删（删掉会丢流式帧）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 孤儿行回收**单轮有界**：`limit=1` 时一次只删一条，剩下的下一轮继续。
///
/// 为什么要有界：一次意外残留是个位数，但真出现大批量时不得让一轮维护扫全表——
/// 心跳取「最近一次成功完成」，扫爆了先报 `resident_stalled`（外部看门狗会重启进程）。
///
/// 反向对照：把 `prune_orphan_rows_on` 的 `LIMIT ?1` 去掉 → 第一轮就删光 3 条，第一条断言红。
#[test]
fn 孤儿行回收单轮有界() {
    let (db, dir) = crate::test_support::db("orphan-sweep-limit");
    for i in 0..3 {
        seed_orphans(&db, &format!("orphan-limit-{i}"));
    }
    let conn = db.lock().unwrap();
    assert_eq!(
        crate::platform::db::prune_orphan_rows_on(&conn, 1).unwrap(),
        (1, 1),
        "一轮只允许删 limit 条"
    );
    assert_eq!(
        crate::platform::db::prune_orphan_rows_on(&conn, 1).unwrap(),
        (1, 1),
        "下一轮再删一条"
    );
    assert_eq!(
        crate::platform::db::prune_orphan_rows_on(&conn, 1).unwrap(),
        (1, 1),
        "第三轮清完最后一条"
    );
    assert_eq!(
        crate::platform::db::prune_orphan_rows_on(&conn, 1).unwrap(),
        (0, 0),
        "清完之后是幂等的 0"
    );
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **父会话已不存在时，子会话连同消息一起被维护轮回收**；父会话仍在的子会话不受影响。
///
/// 守的真缺陷（2026-12 实测）：旧版本/异常路径留下的子会话父行已删、自己还在，
/// 它们不进侧栏也没有入口，库只涨不缩。
///
/// 反向对照：去掉 `prune_orphan_sessions_on` 里的 `NOT EXISTS` 条件（无差别删所有子会话）
/// → 「父会话仍在的子会话必须保留」那条红。
#[test]
fn 孤儿子会话随维护轮回收() {
    let (db, dir) = crate::test_support::db("orphan-subagent-sweep");
    let p = db.create_session(r"D:\tmp\orphan-parent").unwrap();
    let child = db
        .create_subagent_session(&p.id, r"D:\tmp\orphan-parent", "孤儿")
        .unwrap();
    db.insert_message(
        &child.id,
        NewMessage {
            role: "user",
            content: Some("子会话里的消息"),
            ..Default::default()
        },
    )
    .unwrap();
    // 模拟旧版本/异常路径：只删父行（正常 `delete_session` 会级联子会话）。
    db.lock()
        .unwrap()
        .execute("DELETE FROM sessions WHERE id=?1", [&p.id])
        .unwrap();

    // 对照组：父会话仍在的子会话不得被误删。
    let p2 = db.create_session(r"D:\tmp\live-parent").unwrap();
    let keep = db
        .create_subagent_session(&p2.id, r"D:\tmp\live-parent", "正常")
        .unwrap();

    let conn = db.lock().unwrap();
    assert_eq!(
        crate::platform::db::prune_orphan_sessions_on(&conn, 50).unwrap(),
        1,
        "只回收父会话已不存在的那一条"
    );
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id=?1",
            [&child.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "子会话的消息必须一并回收");
    drop(conn);

    assert!(
        db.get_session(&child.id).unwrap().is_none(),
        "孤儿子会话应被删"
    );
    assert!(
        db.get_session(&keep.id).unwrap().is_some(),
        "父会话仍在的子会话必须保留"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **写待办清单到已删会话不得留下孤儿行**（删会话与执行器停下的那个窗口）。
///
/// 本仓**未开** `PRAGMA foreign_keys`，这类写既不报错也不会被回收，而 `session_todos`
/// 没有任何回收项——旧实现是裸 `INSERT … VALUES`，于是会话删了、清单行留着，
/// 随「删会话时任务仍在跑」的次数无界残留（2026-12 审查 P3）。
/// 判据与 `run_inputs` 同口径：`WHERE EXISTS(sessions)` 自保。
///
/// 反向对照：把 `save_session_todos` 换回裸 `INSERT … VALUES`（无 ISNULL/EXISTS 子句）
/// → 第二条断言红。
#[test]
fn 待办清单不得写到已删会话() {
    let dir = std::env::temp_dir().join("coder-test-todos-orphan");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\todos-orphan").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    db.save_session_todos(&s.id, &run.id, r#"{"todos":[]}"#)
        .expect("会话存在时保存应成功");
    let before: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM session_todos", [], |r| r.get(0))
        .unwrap();
    assert_eq!(before, 1, "会话存在时必须真的落库（否则本用例没测到东西）");

    db.delete_session(&s.id).expect("删会话应成功");
    // 执行器在下一个协作点之前仍会写一次——这正是孤儿行的来源
    db.save_session_todos(&s.id, &run.id, r#"{"todos":[]}"#)
        .expect("写已删会话不该报错（静默丢弃即可）");

    let left: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM session_todos", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        left, 0,
        "会话已删时不得留下清单行（无外键约束，孤儿行没有任何回收项）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **`next_run_at = 0` 的定时任务不得永远不触发**。
///
/// 正常创建路径一定带排期值（`create_scheduled_task` 的 INSERT 里就有它），所以 0 只代表
/// 「旧版本 / 手工改库留下的损坏行」。而 `due_scheduled_tasks` 以前带 `next_run_at>0`，
/// 那种行**永不触发、永不重算、也永不报错**——界面上任务好好在那儿，就是不跑
/// （2026-12 审查 P3）。把 0 当成「立即到期」后，触发一次就会重算并推进排期，损坏行自愈。
///
/// 反向对照：把 `next_run_at>0 AND` 加回 SQL → 本用例红。
#[test]
fn 排期为0的定时任务也必须被捞出来() {
    let dir = std::env::temp_dir().join("coder-test-schedule-zero");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO scheduled_tasks(id,title,cwd,prompt,kind,spec,enabled,next_run_at,
                                        run_count,created_at,updated_at)
             VALUES('s0','t',?1,'p','cron','0 9 * * *',1,0,0,?2,?2)",
            rusqlite::params![r"D:\tmp", crate::platform::clock::now_rfc3339()],
        )
        .expect("插入损坏行应成功（本用例的前提）");

    let due = db
        .due_scheduled_tasks(u64::MAX / 2, 10)
        .expect("查询到点任务应成功");
    assert_eq!(
        due.len(),
        1,
        "排期为 0 的损坏行必须被当成「立即到期」捞出来，否则它永不触发也永不自愈"
    );
    assert_eq!(due[0].next_run_at, 0, "读回的排期值应如实是 0");

    let _ = std::fs::remove_dir_all(&dir);
}
