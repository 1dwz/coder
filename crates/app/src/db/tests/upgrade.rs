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
