//! 建表 / 建索引 / 会话删除 / 表存在性探测 / 迁移前磁盘余量闸门。
//!
//! # 版本不符时怎么办（2026-11-26 起：逐链迁移，超出范围才重建）
//!
//! 权威 schema 只有下面这一份。库在 [`Db::open`](super::sessions::Db::open) 里按
//! `SCHEMA_VERSION` 判定：旧了且在可迁移范围内就**逐链就地迁移**（`migrations.rs`，
//! 数据保留）；太旧 / 相距超过上限才 `VACUUM INTO` 归档成 `data.db.rebuild-<stamp>`
//! 再重建空库；比程序新则拒绝启动。完整契约见 `docs/DESIGN-db-upgrade.md`。
//!
//! 迁移只负责「老库缺什么」；本文件的 DDL 带 `IF NOT EXISTS`，在迁移过的库上是空操作——
//! **新装与迁移两条路径最终得到同一份结构**（`db::tests::迁移后的结构与全新安装一致` 守着）。
//!
//! 设计要点：
//! - `messages` 的列序即 [`row_to_message`] 的取值下标，新增列一律追加到末尾
//!   （`sessions` 同理，见 `SESSION_COLUMNS`）；
//! - 索引只建真正被查询用到的：`idx_messages_visible` 覆盖 `load_history` 的
//!   `session_id + superseded_by IS NULL + surface_seq` 过滤与排序，其前缀已能服务
//!   「按会话取消息」，因此不再单建 `idx_messages_session`（那是纯冗余写入负担）；
//! - `idx_runs_one_active` 是部分唯一索引，兜底「同一会话至多一个活跃 run」的并发竞态。

use super::*;

/// 权威 schema（**唯一**事实源）。
///
/// 库在 [`Db::open`](super::sessions::Db::open) 里按 `SCHEMA_VERSION` 判定：
/// 版本不符即归档后整库重建，因此这里建的永远是全新库。所有语句仍带 `IF NOT EXISTS`
/// （重建后首次 open 之外的路径、以及测试里重复 open 都不该炸）。
///
/// 设计要点：
/// - `messages` 的列序即 [`row_to_message`] 的取值下标，新增列一律追加到末尾；
/// - 索引只建真正被查询用到的：`idx_messages_visible` 覆盖 `load_history` 的
///   `session_id + superseded_by IS NULL + surface_seq` 过滤与排序，其前缀已能服务
///   「按会话取消息」，因此不再单建 `idx_messages_session`（那是纯冗余写入负担）；
/// - `idx_runs_one_active` 是部分唯一索引，兜底「同一会话至多一个活跃 run」的并发竞态。
pub(in crate::db) fn create_schema(conn: &Connection) -> anyhow::Result<()> {
    // 建表与建索引分两步（[`create_indexes`]）：索引依赖的列必须先全部存在，
    // 分成两个函数也便于测试单独验证索引集合。
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions(
            id TEXT PRIMARY KEY,
            cwd TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            -- v9 历史列（已移除的编排功能）：旧成员子会话回指；NULL = 普通会话。
            parent_session_id TEXT,
            -- v9 历史列（已移除的编排功能）：旧编排标记；当前代码不再写入。
            team_id TEXT
        );
        CREATE TABLE IF NOT EXISTS messages(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            role TEXT NOT NULL,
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
        CREATE TABLE IF NOT EXISTS compactions(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            summary_message_id INTEGER,
            start_id INTEGER,
            end_id INTEGER,
            dropped_count INTEGER NOT NULL DEFAULT 0,
            tokens_before INTEGER,
            tokens_after INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS settings(
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS runs(
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            user_content TEXT NOT NULL,
            images TEXT,
            user_message_id INTEGER,
            status TEXT NOT NULL,
            phase TEXT,
            error TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            finished_at TEXT
        );
        CREATE TABLE IF NOT EXISTS run_events(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL,
            payload TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS run_inputs(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            kind TEXT,
            consumed INTEGER NOT NULL DEFAULT 0,
            message_id INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS run_queue(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            created_at TEXT NOT NULL
        );
        -- 会话的**当前待办清单**（`todo_write` 的最新一份，右栏「待办」块的数据源）。
        --
        -- 为何独立成表而不从 `messages` 捞最近一条 `todo_write` 结果：
        -- ① 压缩会把较早的工具行标 `superseded_by`，可见行里就再也找不到那份清单，
        --    右栏会显示「还没建清单」而模型手上明明有一份；
        -- ② `messages` 没有 run_id 列，「这份清单属于哪次任务」反查最新 run 只能靠猜。
        -- 一行一个会话（主键就是 session_id）⇒ 规模上限 = 会话数，且有级联删除路径
        -- （`delete_session_rows`），不存在只增不删。
        CREATE TABLE IF NOT EXISTS session_todos(
            session_id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL,
            payload TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        -- 会话**当前目标**（`/goal`）：一行一个会话，覆盖式语义。
        --
        -- 为什么独立成表而不是从目标工具的历史结果里捞：目标状态会被**系统**改写
        -- （预算耗尽 → budget_limited、轮次出错 → blocked、用户暂停），那些改写没有
        -- 对应的模型工具调用；从工具结果反推会把「系统事实」说成「模型决定」。
        --
        -- 规模上限 = 会话数（主键 `session_id`），随 `delete_session_rows` 级联删除；
        -- 不存在只增不删的路径。
        CREATE TABLE IF NOT EXISTS session_goals(
            session_id TEXT PRIMARY KEY,
            goal_id TEXT NOT NULL,
            objective TEXT NOT NULL,
            status TEXT NOT NULL,
            token_budget INTEGER,
            tokens_used INTEGER NOT NULL DEFAULT 0,
            time_used_seconds INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            -- Qoder Goal 协议层（见 `docs/DESIGN-goal-qoder.md` §3）：轮次预算（-1 = 不限）、
            -- 已用轮次、credits 预算/用量、本段 active 会话已走过但尚未结算的秒数。
            max_turns INTEGER NOT NULL DEFAULT 20,
            turns_used INTEGER NOT NULL DEFAULT 0,
            credits_budget REAL,
            credits_used REAL NOT NULL DEFAULT 0,
            run_seconds INTEGER NOT NULL DEFAULT 0
        );
        -- team_tasks：已移除的多角色编排功能留下的历史表（v9–v13）。
        -- 当前代码不写入、不读取；保留建表语句只为旧库迁移兼容与级联删除。
        -- 列序只能追加到末尾（旧版本回滚时仍要按原顺序读取）。
        CREATE TABLE IF NOT EXISTS team_tasks(
            id TEXT PRIMARY KEY,
            team_session_id TEXT NOT NULL,
            member_id TEXT NOT NULL,
            member_session_id TEXT,
            task TEXT NOT NULL,
            status TEXT NOT NULL,
            result TEXT,
            error TEXT,
            run_id TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            delivered_at TEXT,
            progress TEXT,
            progress_at TEXT,
            claimed_at TEXT,
            scope_id TEXT,
            -- tools_json：历史列（v13，旧成员工具流水）。当前代码不再写入。
            tools_json TEXT
        );
        -- 写类工具（`write_file` / `edit_file`）每次落盘带来的增删行数（v11）：
        -- 交付里 `files` 块的**唯一来源**，不再由模型估算（见 `crate::file_edits`）。
        --
        -- 主键 `(run_id, path)`：同一 run 里同一文件的多次编辑**累加**——用户要看的是
        -- 「这次任务动了这个文件多少行」，而不是最后一次调用的 diff。
        -- `session_id` 冗余存一份是为了按会话回收与历史查询；
        -- 交付只认 `run_id`（判据见 `Db::file_edits_for_delivery`）。
        --
        -- 规模 = 每个 run 改过的文件数；回收走 `prune_file_edits`（保留窗口 + 孤儿行），
        -- 挂周期维护，不依赖启动期。
        CREATE TABLE IF NOT EXISTS run_file_edits(
            run_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            path TEXT NOT NULL,
            add_lines INTEGER NOT NULL DEFAULT 0,
            del_lines INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY(run_id, path)
        );
        -- 本 run 里**执行过**的执行类工具调用（v12；v14 加 `ok`）。
        --
        -- 为什么需要它：`finish_task` 的交付要求「改了代码就实际跑过验证」，而在此之前
        -- 那句话只写在提示词里——模型完全可以改完文件直接交付，卡片上一切正常。
        -- 「跑过没有」是可查的事实（工具真的执行了、结果 `ok`），所以由宿主记账，
        -- 交付时据此判一次，而不是信任模型的叙述。
        --
        -- `ok`（v14）：门禁的**两条**判据各取一侧——`done` / `partial` 要求至少一条 `ok=1`；
        -- `blocked` 要求至少一条**尝试**（`ok=0` 也算）。没有它，「被环境挡住」与「一次都
        -- 没试」在库里长得一模一样，`blocked` 自然就退化成「自报即放行」。
        --
        -- 主键 `(run_id, tool, detail)`：同一条命令在一次 run 里只留一行（失败后重跑成功
        -- 会把 `ok` 抬到 1，而不会多出一行）。去重即天然有界，行数 ≤ 一次 run 里不同命令的条数。
        -- `detail` 只存命令的**前缀**（上限 `crate::verification::MAX_DETAIL_CHARS`）：
        -- 它的作用是人读「跑的是什么」，不是复现命令。
        --
        -- 回收：孤儿行（run 已不存在）+ 超过保留窗口的行，挂周期维护
        -- （`Db::maintain_storage`），不只挂启动期。
        CREATE TABLE IF NOT EXISTS run_execs(
            run_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            tool TEXT NOT NULL,
            detail TEXT NOT NULL,
            created_at TEXT NOT NULL,
            ok INTEGER NOT NULL DEFAULT 1,
            PRIMARY KEY(run_id, tool, detail)
        );
        -- acceptance_rounds：已移除的编排功能留下的历史表（v12）。
        -- 当前代码不写入、不读取；保留建表语句只为旧库迁移兼容与级联删除。
        CREATE TABLE IF NOT EXISTS acceptance_rounds(
            scope_id TEXT PRIMARY KEY,
            team_session_id TEXT NOT NULL,
            rounds INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL
        );
        -- 定时任务（v15）：一条「路径 + 指令 + 排期」，到点建一条普通会话 + 一轮普通任务。
        --
        -- 为什么不把「这次跑成没成功」抄一列进来：run 的状态只有 `runs` 一个作者，
        -- 抄一份的结果是两边都不报错而界面说错（`服务器权威.md`）。列表查询现取。
        --
        -- 时间列的口径：`next_run_at` / `last_run_at` / `last_skip_at` 是**整数纪元秒**
        -- （cron 运算是整数运算，不需要时区解释，也不参与字符串比较）；
        -- `created_at` / `updated_at` 仍按全仓口径存本地偏移 RFC3339。
        --
        -- 规模上限 = 用户手工创建的条数（插入语句里同一 SQL 把关），随
        -- `delete_scheduled_task` 精确删除，不存在只增不删的路径。
        CREATE TABLE IF NOT EXISTS scheduled_tasks(
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            -- 任务的工作目录（会话 cwd）：规则 / 记忆 / 技能 / MCP 项目层都按它解析
            cwd TEXT NOT NULL,
            prompt TEXT NOT NULL,
            -- 'cron'（spec = 5 字段表达式）或 'interval'（spec = 秒数）
            kind TEXT NOT NULL,
            spec TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            -- 下一次触发的 Unix 秒；0 = 尚未计算
            next_run_at INTEGER NOT NULL DEFAULT 0,
            -- 该任务专属会话：首次触发时创建，之后每次触发都复用它（用户点得进去）
            session_id TEXT,
            last_run_at INTEGER,
            last_run_id TEXT,
            -- 最近一次**触发**失败的原因（建会话/建 run 失败、排期解析失败）
            last_error TEXT,
            last_skip_at INTEGER,
            last_skip_reason TEXT,
            run_count INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
",
    )?;
    Ok(())
}

/// 建索引（必须在 [`create_schema`] 之后调用：索引引用的列此刻才保证存在）。
///
/// `idx_messages_visible` 覆盖 `load_history` 的 `session_id + superseded_by IS NULL +
/// surface_seq` 过滤与排序；其前缀已能服务「按会话取消息」，故不再单建
/// `idx_messages_session`（纯冗余写入负担）。
pub(in crate::db) fn create_indexes(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_messages_visible
            ON messages(session_id, superseded_by, surface_seq);
        CREATE INDEX IF NOT EXISTS idx_compactions_session ON compactions(session_id, id);
        CREATE INDEX IF NOT EXISTS idx_runs_session ON runs(session_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_run_events_run ON run_events(run_id, id);
        CREATE INDEX IF NOT EXISTS idx_run_inputs_run ON run_inputs(run_id, consumed, id);
        CREATE INDEX IF NOT EXISTS idx_run_queue_session ON run_queue(session_id, id);
        -- 启动恢复：只按状态查「还在跑的目标」，一个会话最多一行。
        CREATE INDEX IF NOT EXISTS idx_session_goals_status
            ON session_goals(status);
        -- v9 历史索引：旧成员子会话与编排任务（当前代码只用于隐藏历史会话与级联删）。
        CREATE INDEX IF NOT EXISTS idx_sessions_parent ON sessions(parent_session_id);
        CREATE INDEX IF NOT EXISTS idx_team_tasks_team ON team_tasks(team_session_id, created_at);
        -- v11：按会话回收 / 历史查询改动行（交付本身只认 run_id）。
        CREATE INDEX IF NOT EXISTS idx_file_edits_session ON run_file_edits(session_id, created_at);
        -- v12：按会话回收 / 历史查询成功执行行（门禁本身只认 run_id）。
        CREATE INDEX IF NOT EXISTS idx_run_execs_session ON run_execs(session_id, created_at);
        -- v12 历史索引：旧返工计数按会话筛（当前只用于级联删与过期清理）。
        CREATE INDEX IF NOT EXISTS idx_acceptance_team ON acceptance_rounds(team_session_id, updated_at);
        -- v15：到点触发每 `schedule::TICK_SECS` 跑一次的过滤与排序（`enabled` + `next_run_at`）。
        CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_due
            ON scheduled_tasks(enabled, next_run_at);",
    )?;
    // 同一会话至多一个活跃 run：部分唯一索引兜底并发提交竞态
    // （应用层 check-then-insert 非原子，两个并发 /api/chat 可双双通过检查）。
    // 索引只覆盖 pending/running，终态行不受约束；建索引前先清理历史脏数据（若已有重复活跃 run）。
    cleanup_duplicate_active_runs(conn)?;
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_one_active
            ON runs(session_id) WHERE status IN ('pending','running');",
    )?;
    Ok(())
}

/// 删除一个会话自身的全部行。
///
/// 清表顺序只有这一份实现——各模块自己拼 DELETE 时漏一张表，症状是孤儿行长期滞留
/// （`messages` 漏了尤其隐蔽：它不带外键，库只涨不缩却没有任何报错）。
pub(crate) fn delete_session_rows(conn: &Connection, id: &str) -> anyhow::Result<()> {
    // 定时任务指向该会话 / 该会话某次 run 的引用：会话被删后那两个 id 就是悬空指针
    // （本库没开 `PRAGMA foreign_keys`，不会自动清）。
    //
    // **必须排在 `DELETE FROM runs` 之前**：`last_run_id` 那条要按 run 子查询反查，
    // 排到后面时子查询已空、一条也清不到，库里就永远留着指向不存在 run 的 id
    // （`list_scheduled_tasks` 的 LEFT JOIN 只会静默给 NULL，不报错）。
    // 清成 NULL 后下次到点会新建一条会话；`schedule::resolve_session` 本就容得下 NULL。
    conn.execute(
        "UPDATE scheduled_tasks SET session_id=NULL WHERE session_id=?1",
        [id],
    )?;
    conn.execute(
        "UPDATE scheduled_tasks SET last_run_id=NULL
          WHERE last_run_id IN (SELECT id FROM runs WHERE session_id=?1)",
        [id],
    )?;
    conn.execute(
        "DELETE FROM run_events WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
        [id],
    )?;
    conn.execute(
        "DELETE FROM run_inputs WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
        [id],
    )?;
    conn.execute("DELETE FROM run_queue WHERE session_id=?1", [id])?;
    // 写类工具的改动读数（`run_file_edits`）：按会话列删，而不是按 run 子查询——
    // 成员子会话的 run 属于成员会话，删成员会话时它们要在同一条路径上一起走。
    conn.execute("DELETE FROM run_file_edits WHERE session_id=?1", [id])?;
    // 成功执行记录（`run_execs`）：与上面同一条口径（按会话列删）。
    conn.execute("DELETE FROM run_execs WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM runs WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM messages WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM compactions WHERE session_id=?1", [id])?;
    // 待办清单（`session_todos`）：与其它表同一条口径——漏删就是孤儿行，
    // 而它**有主键约束**，同一个 session id 理论上不会再出现……但「理论上不会」
    // 不足以当理由：孤儿行的代价是库只涨不缩，且没有任何报错会提示。
    // 判据由 `db::todos::tests::删除会话时清单一并回收` 钉住。
    conn.execute("DELETE FROM session_todos WHERE session_id=?1", [id])?;
    // 目标：一行一个会话，随会话一起走。漏删的形态同样是「库只涨不缩、没有报错」。
    conn.execute("DELETE FROM session_goals WHERE session_id=?1", [id])?;
    // 已移除编排功能的两个历史表：仍按旧归属列级联删，避免旧库留下孤儿行。
    conn.execute("DELETE FROM team_tasks WHERE team_session_id=?1", [id])?;
    // 返工计数：同样以队长会话为归属。漏删的后果是「同一个 scope 名在新会话里继续吃
    // 上一个会话的预算」，而且没有任何报错——只能靠这条。
    conn.execute(
        "DELETE FROM acceptance_rounds WHERE team_session_id=?1",
        [id],
    )?;
    conn.execute("DELETE FROM sessions WHERE id=?1", [id])?;
    Ok(())
}

/// 判断表是否存在（`sqlite_master`）。用于「可选表尚未建」的分支。
pub(crate) fn table_exists(conn: &Connection, table: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// 迁移前副本的磁盘余量闸门：不足 [`super::migrations::PREMIGRATE_FREE_SPACE_RATIO`] ×
/// 库大小即拒绝迁移。
///
/// 为什么要有：副本是 `VACUUM INTO` 出来的整库快照（体积 ≈ 主库），磁盘写满的后果是
/// **迁移中途失败且副本残缺**——那时既没有可用的回滚点，也可能连原库的 WAL 都写不进去。
/// 拒绝并报错比赌一次安全：用户把几份 `rebuild-*` 归档**移到别的盘**再启动即可
/// （移不是删——它们是唯一的回滚点，见 `.coder/rules/数据库升级.md`）。
///
/// 取不到余量（非 Windows / API 失败）时**放行并告警**：这是尽力而为的保护闸，
/// 不是正确性判据——真正的安全网是「副本写不出来就不改原库」（`VACUUM INTO` 自己会失败）。
pub(crate) fn ensure_free_space_for_snapshot(db_path: &Path) -> anyhow::Result<()> {
    let Some(dir) = db_path.parent() else {
        return Ok(());
    };
    let Some(free) = dir_free_bytes(dir) else {
        tracing::warn!(
            dir = %dir.display(),
            "取不到磁盘余量，跳过迁移前余量检查（副本写失败仍会拒绝改动原库）"
        );
        return Ok(());
    };
    let size_of = |suffix: &str| -> u64 {
        let mut p = db_path.as_os_str().to_owned();
        p.push(suffix);
        std::fs::metadata(std::path::PathBuf::from(p))
            .map(|m| m.len())
            .unwrap_or(0)
    };
    let (main, wal) = (size_of(""), size_of("-wal"));
    let need = ((main + wal) as f64 * super::migrations::PREMIGRATE_FREE_SPACE_RATIO) as u64;
    if free < need {
        anyhow::bail!("{}", insufficient_space_message(dir, free, need, main, wal));
    }
    Ok(())
}

/// 余量不足时的报错文案。
///
/// **为什么单独成一个函数**：这段文案出现在用户最慌的时刻（启动被拒、迁移没做成），
/// 而它同时压在两条互相拉扯的约束上——「磁盘不够」需要腾地方，「归档副本」是唯一的
/// 回滚点不许删。修前它写的是「请清理数据目录下的 `data.db.rebuild-*` 归档后重试」，
/// 即**在唯一会看到这句话的时刻指导用户删掉安全网**，与 `AGENTS.md` /
/// `.coder/rules/数据库升级.md` 的硬要求（绝不删除 / 移动这些副本）直接冲突。
/// 拆成函数才能让用例直接断言文案内容（`余量不足的文案不劝删除回滚副本`），
/// 否则只能靠人在磁盘写满时踩一次。
pub(in crate::db) fn insufficient_space_message(
    dir: &Path,
    free: u64,
    need: u64,
    main: u64,
    wal: u64,
) -> String {
    format!(
        "磁盘余量不足，拒绝迁移：{} 所在卷剩余 {} 字节，迁移前副本需要约 {} 字节\
         （主库 {} + WAL {} 的 1.2 倍）。请把数据目录下的 data.db.rebuild-* / \
         data.db.premigrate-* 归档移到别的盘或外部目录（它们是唯一的回滚点，**不要删除**），\
         或扩大该卷容量后重试；原库未改动",
        dir.display(),
        free,
        need,
        main,
        wal
    )
}

/// 目录所在卷的可用字节数；取不到返回 `None`（非 Windows 或 API 失败）。
fn dir_free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = dir
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut free: u64 = 0;
        // SAFETY: 出参是有效的 `u64` 指针；路径以 NUL 结尾。失败时返回 0，不读出参。
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}
