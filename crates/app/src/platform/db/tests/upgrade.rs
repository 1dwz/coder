//! db 测试分片：结构判据（索引必须建出来、关键查询必须走索引、封闭集合必须拒写非法值）。
//!
//! **版本闸门与迁移的用例不在这里**：它们住在 `db/migrations/tests.rs`（迁移链、
//! 保数据、旧世代合流、快照保留），那里是闸门的唯一实现所在，判据跟着实现走。
//! 本文件只管「建出来的结构对不对」。判据全部经 `crate::test_support::db` 造库，
//! 不借用父模块的私有绑定，因此不需要 `use super::super::*`。

fn plan_text(conn: &rusqlite::Connection, sql: &str) -> String {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    // `EXPLAIN` 不执行查询，但 rusqlite 仍会校验参数个数；绑一组 NULL 让带 `?1` 的
    // 生产 SQL 能原样拿来做计划断言（计划在 prepare 时就定了，绑定值不影响它）。
    let nulls: Vec<Option<i64>> = vec![None; stmt.parameter_count()];
    let params: Vec<&dyn rusqlite::ToSql> =
        nulls.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let rows: Vec<String> = stmt
        .query_map(params.as_slice(), |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows.join(" | ")
}

/// 六条访问路径索引必须真的建出来（而不是写了一条没人执行的 DDL）。
///
/// 守的失败模式：`create_indexes` 里一条 `CREATE INDEX IF NOT EXISTS` 被写错表名/列名、
/// 或名字与已有索引撞车时，SQLite 对 `IF NOT EXISTS` 是**静默跳过**；于是
/// 「以为加了索引」与「实际全表扫」在库里不可区分——而性能退化永不报错。
///
/// 这六条各自服务一条真实查询，删掉任何一条都会让某条路径退回全表扫。
///
/// 反向对照：删掉 `idx_messages_tool_image` 那一行 → 本用例红并点名它。
#[test]
fn 六条访问路径索引必须真的建出来() {
    let (db, dir) = crate::test_support::db("schema-indexes");
    let conn = db.lock().unwrap();
    let names: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='index' AND sql IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for want in [
        "idx_sessions_updated",
        "idx_sessions_cwd",
        "idx_messages_kind",
        "idx_messages_session_id",
        "idx_messages_tool_image",
        "idx_runs_status",
    ] {
        assert!(
            names.iter().any(|n| n == want),
            "缺索引 {want}：索引清单 {names:?}"
        );
    }
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 索引不仅要建出来，还要**被规划器选中**。
///
/// 这条专治一种看起来「已经修好了」的失败：索引建了但规划器不用它（条件不匹配、或被
/// 另一条更便宜的索引抢走），于是查询仍是全表扫，而库里一切正常、不报错。实测取证
/// （2026-12，`node:sqlite` 上对同一批 DDL 跑 `EXPLAIN QUERY PLAN`）：
///
/// - `tool_touched_paths`（每次 system 装配）→ `idx_messages_session_id`；
/// - 会话内图片回收 → `idx_messages_kind`（等值列全覆盖，比部分索引更优）；
/// - **全局**图片回收（`prune_tool_images_on`）→ `idx_messages_tool_image`；
///   去掉这个部分索引就变成 `SCAN messages`（全表）。
///
/// 三条查询恰好覆盖三个不同的索引，因此每条断言都有独立的反向对象。
/// 反向对照：删 `idx_messages_session_id` → 第一条红；删 `idx_messages_tool_image` →
/// 第三条红（计划变 `SCAN messages`）。
#[test]
fn 关键查询必须走索引而不是全表扫() {
    let (db, dir) = crate::test_support::db("schema-plans");
    let conn = db.lock().unwrap();
    let plan = plan_text(
        &conn,
        "SELECT tool_args FROM messages\n             WHERE session_id=?1 AND role='tool' AND tool_args IS NOT NULL\n               AND tool_name IN ('read_file','write_file','edit_file')\n             ORDER BY id DESC LIMIT 50",
    );
    assert!(
        plan.contains("idx_messages_session_id"),
        "取最近 N 条工具消息必须走 (session_id,id) 索引，实际计划：{plan}"
    );
    let plan = plan_text(
        &conn,
        "UPDATE messages SET images=NULL\n              WHERE session_id=?1 AND kind='tool_image'\n                AND images IS NOT NULL AND images <> ''",
    );
    assert!(
        plan.contains("idx_messages_kind"),
        "会话内图片回收必须走 (session_id,kind) 索引，实际计划：{plan}"
    );
    // 全局回收：没有 session_id 条件，而 `idx_messages_kind` 的前缀是 session_id，
    // 服务不了它——这条只有部分索引能救，否则就是 `SCAN messages`。
    let plan = plan_text(
        &conn,
        "UPDATE messages SET images=NULL, content='x'\n              WHERE kind='tool_image' AND images IS NOT NULL AND images <> ''\n                AND id NOT IN (SELECT id FROM (\n                        SELECT id, row_number() OVER (PARTITION BY session_id ORDER BY id DESC) AS rn\n                          FROM messages\n                         WHERE kind = 'tool_image' AND images IS NOT NULL AND images <> ''\n                    ) WHERE rn <= 3)",
    );
    assert!(
        plan.contains("idx_messages_tool_image"),
        "全局图片回收必须走部分索引（否则每次扫整张 messages，而图片是最大的行），实际计划：{plan}"
    );
    let plan = plan_text(
        &conn,
        "SELECT id, cwd, title FROM sessions ORDER BY updated_at DESC LIMIT 50",
    );
    assert!(
        plan.contains("idx_sessions_updated"),
        "侧栏列表必须走 updated_at 索引而不是全表排序，实际计划：{plan}"
    );
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `runs.status` 只认六个值：写错一个必须被 SQLite 拒写。
///
/// 守的失败模式：这些字面量同时被 `idx_runs_one_active` 的部分索引与十余条 SQL 引用。
/// 拼错一个值（例如把终态写成 `blocked`）时，旧 schema 会**静默接受**：该 run 既不进活跃集
/// （不阻提交）也不是任何终态（不会被回收 / 重试），而 `session_has_active_run` 永远报 false——
/// 症状是「一个会话可以同时跑两个任务」，无从排查。
///
/// 反向对照：把 `status` 的 CHECK 去掉（只留 `TEXT NOT NULL`）→ 本用例红（插入成功）。
#[test]
fn 非法任务状态必须被拒写() {
    let (db, dir) = crate::test_support::db("schema-run-status-check");
    let s = db.create_session(r"D:\tmp\status-check").unwrap();
    let err = db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO runs(id, session_id, user_content, status, created_at, updated_at)
             VALUES('r-bad', ?1, 't', 'blocked', 't', 't')",
            [&s.id],
        )
        .expect_err("非法状态必须被 CHECK 拒写（否则它既不活跃也非终态，会话可同时跑两个任务）");
    let msg = format!("{err}");
    assert!(
        msg.contains("CHECK") || msg.to_lowercase().contains("constraint"),
        "拒写原因必须是 CHECK 约束，而不是别的错误: {msg}"
    );
    // 合法的活跃状态仍必须能写（否则本用例只证明了「什么都写不进去」）。
    db.create_run(&s.id, "正常任务", None)
        .expect("pending 是合法状态，必须能写入");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 五个封闭集合必须各自拒写非法值。
///
/// 一条用例覆盖多处，因为它们的失败形态**同一个**：值写错了不报错，功能静默失效。
/// 理由分别写在各列的 CHECK 上方（`schema.rs`）：
/// - `messages.role`：多一个值 ⇒ 发一份上游不认的请求；
/// - `scheduled_tasks.kind`：拼错 ⇒ 那条任务永不触发；
/// - `run_inputs.consumed`：写成 `'false'` ⇒ 该输入被读成「已消费」，待补注入的输入消失；
/// - `run_execs.ok`：同上 ⇒ 交付门禁的两条判据都不认这一行。
///
/// 反向对照（逐个实测）：删掉任一处 CHECK → 对应的 `expect_err` 变成 Ok，用例立刻红。
#[test]
fn 封闭集合必须拒写非法值() {
    let (db, dir) = crate::test_support::db("schema-closed-sets");
    let s = db.create_session(r"D:\tmp\closed-sets").unwrap();
    let r = db.create_run(&s.id, "任务", None).unwrap();
    let conn = db.lock().unwrap();

    // messages.role
    let err = conn
        .execute(
            "INSERT INTO messages(session_id, role, content, created_at)
             VALUES(?1, 'human', 'x', 't')",
            [&s.id],
        )
        .expect_err("role 只认 user/assistant/tool/summary");
    assert!(
        format!("{err}").to_lowercase().contains("check")
            || format!("{err}").to_lowercase().contains("constraint"),
        "拒写原因必须是 CHECK: {err}"
    );

    // scheduled_tasks.kind
    let err = conn
        .execute(
            "INSERT INTO scheduled_tasks(id,title,cwd,prompt,kind,spec,created_at,updated_at)
             VALUES('t-bad','t','D:/x','p','every','60','t','t')",
            [],
        )
        .expect_err("kind 只认 cron/interval");
    assert!(
        format!("{err}").to_lowercase().contains("constraint"),
        "拒写原因必须是 CHECK: {err}"
    );

    // run_inputs.consumed：'false' 是字符串，旧 schema 照收，读侧按 `!= 0` 判成已消费。
    let err = conn
        .execute(
            "INSERT INTO run_inputs(run_id,content,consumed,created_at)
             VALUES(?1,'x','false','t')",
            [&r.id],
        )
        .expect_err("consumed 只认 0/1（字符串 'false' 会被静默读成 1）");
    assert!(
        format!("{err}").to_lowercase().contains("constraint"),
        "拒写原因必须是 CHECK: {err}"
    );

    // run_execs.ok：同上。
    let err = conn
        .execute(
            "INSERT INTO run_execs(run_id,session_id,tool,detail,created_at,ok)
             VALUES(?1,?2,'exec','cargo test','t','false')",
            [&r.id, &s.id],
        )
        .expect_err("ok 只认 0/1");
    assert!(
        format!("{err}").to_lowercase().contains("constraint"),
        "拒写原因必须是 CHECK: {err}"
    );

    // 合法值仍必须能写：否则本用例只证明了「什么都写不进去」。
    conn.execute(
        "INSERT INTO messages(session_id, role, content, created_at)
         VALUES(?1, 'summary', 'x', 't')",
        [&s.id],
    )
    .expect("summary 是合法 role");
    conn.execute(
        "INSERT INTO run_inputs(run_id,content,consumed,created_at) VALUES(?1,'x',0,'t')",
        [&r.id],
    )
    .expect("consumed=0 合法");
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// v3 → v4：Goal 存储从 Qoder 单行表换成 qwen transcript journal，`messages` 追加 goal 上下文三列。
///
/// 守的失败模式：迁移链走到 v4 却漏了建 `goal_state_records` / 漏了给 `messages` 追加三列 /
/// 没删旧 `session_goals` 或废弃设置键 `goal_max_token_budget`——全新安装一切正常，只有
/// 老用户升级后缺表缺列（目标一写就 `no such table` / 读消息 `no such column`），或旧 Qoder
/// 表与废弃设置一直留在库里。
///
/// 夹具是「全新库抹掉 v4 增量 + 造回旧 Qoder 目标表与旧设置行」再 `Db::open`：走的是生产迁移
/// 路径（`migrations::prepare` → `run_chain`），无测试专用后门。
///
/// 反向对照：删掉 `step_v3_to_v4` 里任一条 ALTER（或建表 / DROP / DELETE）→ 对应断言红。
#[test]
fn v3升级到v4建目标日志表并加消息目标列() {
    let dir = std::env::temp_dir().join("coder-test-upgrade-v3-v4");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 先按当前代码建一个全新库并写入真数据，再把它降回 v3 形状。
    let (sid, msg_id) = {
        let db = crate::platform::db::Db::open(&dir).unwrap();
        let s = db.create_session("D:/upgrade-v3-v4").unwrap();
        let m = db
            .insert_message(
                &s.id,
                crate::platform::db::NewMessage::user("v3 形状里的用户消息"),
            )
            .unwrap();
        db.set_setting("goal_max_token_budget", "5000000").unwrap();
        db.set_setting("goal_token_budget", "12345").unwrap();
        (s.id.clone(), m.id)
    };
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        // ① 抹掉 v4 的新表（索引随 DROP TABLE 一起消失）
        c.execute_batch("DROP TABLE IF EXISTS goal_state_records")
            .unwrap();
        // ② messages 降回 v3 的 21 列形状（列序与 v2 补 CHECK 后的 DDL 一致，无 goal 三列）
        c.execute_batch(
            "CREATE TABLE messages_v3(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL CHECK (role IN ('user','assistant','tool','summary')),
                content TEXT,
                tool_calls TEXT,
                tool_call_id TEXT,
                tool_name TEXT,
                tool_args TEXT,
                tool_result TEXT,
                prompt_tokens INTEGER,
                completion_tokens INTEGER,
                total_tokens INTEGER,
                cache_read_tokens INTEGER,
                cache_write_tokens INTEGER,
                superseded_by INTEGER,
                compacted_at TEXT,
                surface_seq REAL,
                images TEXT,
                kind TEXT,
                reasoning TEXT,
                created_at TEXT NOT NULL
            );
            INSERT INTO messages_v3(id, session_id, role, content, created_at)
              SELECT id, session_id, role, content, created_at FROM messages;
            DROP TABLE messages;
            ALTER TABLE messages_v3 RENAME TO messages;",
        )
        .unwrap();
        // ③ 造回 v3 的旧 Qoder 目标表（v4 迁移要把它 DROP 掉）
        c.execute_batch(
            "CREATE TABLE session_goals(
                session_id TEXT PRIMARY KEY,
                goal_id TEXT NOT NULL,
                objective TEXT NOT NULL,
                status TEXT NOT NULL,
                token_budget INTEGER,
                tokens_used INTEGER NOT NULL DEFAULT 0,
                time_used_seconds INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                max_turns INTEGER NOT NULL DEFAULT 20,
                turns_used INTEGER NOT NULL DEFAULT 0,
                credits_budget REAL,
                credits_used REAL NOT NULL DEFAULT 0,
                run_seconds INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO session_goals(session_id, goal_id, objective, status, created_at, updated_at)
              SELECT id, 'goal-old', '旧 Qoder 目标', 'active', 't', 't' FROM sessions LIMIT 1;",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 3).unwrap();
    }

    // 生产路径打开：preflight → 快照 → 逐级迁移 v3→v4 → 建表建索引兜底。
    let db = crate::platform::db::Db::open(&dir).unwrap();
    assert_eq!(
        db.file_stats().schema_version,
        Some(crate::platform::db::migrations::LATEST),
        "v3 库必须升到 LATEST（v4）"
    );

    {
        let conn = db.lock().unwrap();
        // ① 新表与索引建出来了
        let table: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='goal_state_records'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(table, 1, "v4 必须建出 goal_state_records 表");
        let index: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_goal_state_records_session'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index, 1, "v4 必须建出 idx_goal_state_records_session");
        // ② messages 追加的三列存在，且追加在列尾（列序即 row_to_message 取值下标）
        let cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(messages)").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert!(
            cols.len() >= 3
                && cols[cols.len() - 3..] == ["goal_id", "goal_revision", "goal_turn_id"],
            "messages 三列必须追加在列尾，实际列序：{cols:?}"
        );
        // ③ 旧 Qoder 目标表消失
        let old: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='session_goals'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old, 0, "v4 迁移必须 DROP 掉旧 Qoder 的 session_goals 表");
    }

    // ④ 废弃设置键的行被删，其它设置不动
    assert!(
        db.get_setting("goal_max_token_budget").unwrap().is_none(),
        "废弃的 goal_max_token_budget 设置行必须被删"
    );
    assert_eq!(
        db.get_setting("goal_token_budget").unwrap().as_deref(),
        Some("12345"),
        "不相关设置行不得被误删"
    );

    // ⑤ 旧消息一行不少，goal 三列为 NULL（非目标轮）
    let hist = db.list_messages(&sid).unwrap();
    assert_eq!(hist.len(), 1, "迁移不得丢消息");
    assert_eq!(hist[0].id, msg_id);
    assert_eq!(hist[0].content.as_deref(), Some("v3 形状里的用户消息"));
    assert!(
        hist[0].goal_id.is_none()
            && hist[0].goal_revision.is_none()
            && hist[0].goal_turn_id.is_none(),
        "v4 之前的历史消息三列必须是 NULL（非目标轮），实际 {:?}/{:?}/{:?}",
        hist[0].goal_id,
        hist[0].goal_revision,
        hist[0].goal_turn_id
    );

    // 迁移前必须落了快照（回滚点）
    let snapshots = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".premigrate-"))
        .count();
    assert_eq!(snapshots, 1, "v3→v4 迁移前必须落一份 premigrate 快照");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
