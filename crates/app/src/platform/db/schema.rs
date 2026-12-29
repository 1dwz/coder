//! 建表 / 建索引 / 会话删除 / 表存在性探测。
//!
//! # 版本不符时怎么办：逐级迁移，不重建
//!
//! 权威 schema 只有下面这一份。库在 [`Db::open`](super::sessions::Db::open) 里按
//! `SCHEMA_VERSION` 判定：相同直接用；全新安装建表；版本较低由
//! `db::migrations::prepare` 落 `data.db.premigrate-<stamp>` 快照后逐级迁移；
//! 比程序新则拒绝启动。
//!
//! **v1 是重设后的基线**（2026-12-09）：它的形状等于重设前最后一版（13 张表，
//! 其中 `runs.status` 已有六态 CHECK）。此前的旧编号世代不再识别。这条线之后
//! 加列 / 加索引即 +1，并在 `db/migrations.rs` 的 `MIGRATIONS` 补一步。
//!
//! `messages` 的列序即 [`row_to_message`] 的取值下标，新增列一律追加到末尾
//! （`sessions` 同理，见 `SESSION_COLUMNS`）。
//!
//! # 结构审查的四条刻意决定（v1 基线逐条复核过，别逆着改）
//!
//! 1. **不开 `PRAGMA foreign_keys`**。删会话后执行器要到下一个协作点才停，中间仍会往已删
//!    会话写 `messages` / `run_events`（`storage.rs::prune_orphan_rows_on` 就是给这些行收尸的）。
//!    开了外键，这些写会**报错**，而 `RunSink::emit` 把 append 失败当 DB 故障并终止任务——
//!    一次「用户删了正在跑的会话」就会变成任务崩溃。孤儿行由周期维护按「会话/任务已不存在」
//!    回收，比外键更贴合这套生命周期。
//! 2. **小表不用 `WITHOUT ROWID`**。收益只有省掉一个隐式主键索引，代价是主键列被内联进
//!    **每一条**二级索引：`run_execs` / `run_file_edits` 会把 `detail` / `path` 塞进各自的
//!    会话索引。行数少（上限 = 会话数 / 任务数）时省下的那一个 B 树远小于索引膨胀。
//! 3. **`messages.kind` 不加 CHECK**。它是**开放式**标记（`context` / `input` / `tool_image` /
//!    `background_task` / `subagent_result` / `workspace_files` …），新增一种注入段不该要求
//!    一次「旧库归档重建」。`runs.status` 相反：那六个值是部分索引与十余条 SQL 硬编码引用的
//!    封闭集合，写错不报错却会让会话永久锁死或永久不锁，因此必须由 CHECK 兜住。
//! 4. **每条封闭集合都由 CHECK 兜住**（v1 基线补齐）：`messages.role` / `runs.status` /
//!    `scheduled_tasks.kind` 三个字符串枚举，`run_inputs.consumed` / `run_execs.ok` /
//!    `scheduled_tasks.enabled` 三个布尔列。判据是「拼错的值会不会让功能静默失效」，
//!    会，就必须让 SQLite 当场拒写。**开放集合一律不加**（见上一条的 `kind`）。

use super::*;

/// 权威 schema（**唯一**事实源）。
///
/// 这里描述的是 **`SCHEMA_VERSION` 对应的最新形状**。全新安装直接按它建库；老库由
/// 迁移链逐级补齐形状。所有语句仍带 `IF NOT EXISTS`（对已存在的表是空操作的兜底，
/// 测试里重复 open 也不该炸）。
///
/// 设计要点：
/// - `messages` 的列序即 [`row_to_message`] 的取值下标，新增列一律追加到末尾；
/// - 索引只建真正被查询用到的：`idx_messages_visible` 覆盖 `load_history` 的
///   `session_id + superseded_by IS NULL + surface_seq` 过滤与排序，其前缀已能服务
///   「按会话取消息」，因此不再单建 `idx_messages_session`（那是纯冗余写入负担）；
/// - `idx_runs_one_active` 是部分唯一索引，兜底「同一会话至多一个活跃 run」的并发竞态。
pub(in crate::platform::db) fn create_schema(conn: &Connection) -> anyhow::Result<()> {
    // 建表与建索引分两步（[`create_indexes`]）：索引依赖的列必须先全部存在，
    // 分成两个函数也便于测试单独验证索引集合。
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions(
            id TEXT PRIMARY KEY,
            cwd TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            -- 子代理会话回指派发者；NULL = 顶层会话（子代理就是普通会话，见 `db/subagent.rs`）。
            parent_session_id TEXT
        );
        CREATE TABLE IF NOT EXISTS messages(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            -- 四态封闭集合：`user` / `assistant` / `tool` / `summary`（压缩摘要行）。
            --
            -- 与 `kind` 相反，`role` 是**封闭**的：它同时是 LLM 协议字段（上游要按它组装
            -- 请求体），多一个值就等于发一份上游不认的请求。拼错的形态是静默的——
            -- 行照写、历史照读，只是那一轮上下文被上游忽略或被判成非法请求。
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
            -- goal 上下文（v4）：NULL = 非目标轮（`goal_id` / `goal_revision` / `goal_turn_id`
            -- 三列同生同灭；`turn_id` = 产生这条消息的 `runs.id`）。
            --
            -- 这三行故意写成「逗号顶格」的形态：列必须追加在表**列尾**，而 v3→v4 的
            -- `ALTER TABLE ADD COLUMN` 由 SQLite 把新列插在收尾 `)` 之前（列定义前面留一个
            -- 空格），`迁移后的结构与全新安装完全一致` 拿 `sqlite_master` 原文归一化后逐字
            -- 比较两侧——写整齐了反而会红。
            , goal_id TEXT, goal_revision INTEGER, goal_turn_id TEXT);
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
            -- 六态封闭集合：`pending` / `running` 为活跃，其余四个为终态。
            --
            -- 为什么必须由 CHECK 兜住（而不是靠调用方自觉）：这些字面量同时被
            -- `idx_runs_one_active` 的部分索引、`recover_runs`、孤儿回收与十余条 SQL 引用。
            -- 拼错一个值不会报任何错，只会让该会话**永远不认为自己有活跃任务**
            -- （部分索引不覆盖那一行）或永久锁死（拼成另一个活跃值），症状是「点发送没反应、
            -- 也不报错」。写入非法值时 SQLite 直接拒写，`finish_run` 于是返回 Err 进重试队列并记
            -- error 日志——故障变成可观测的，而不是一条悄悄躺在库里的错行。
            status TEXT NOT NULL CHECK (status IN ('pending','running','done','error','cancelled','interrupted')),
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
            -- 布尔列由 CHECK 收成 0/1：写入侧恒传 bool，但 SQL 里任何一处写成字符串
            -- （'false' / 'true'）SQLite 都会**照收**，而读侧按 `!= 0` 判定 ⇒ 'false'
            -- 被读成「已消费」，待补注入的输入从此静默消失。
            consumed INTEGER NOT NULL DEFAULT 0 CHECK (consumed IN (0,1)),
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
        -- 目标状态记录（qwen-code Goal 的 **transcript journal**）：**只追加**的状态记录流。
        --
        -- 为什么不是「一行一个会话的当前状态」：qwen 的 Goal 状态由 `GoalStateRecordPayloadV2`
        -- 记录流按序归约得到，恢复 = 从后往前找**最新可解析**的一条 `goal_state` 记录
        -- （新记录解析失败回退更旧并 warn，全不可解析 → 持久化不可用）。覆盖式单行表会把
        -- 「状态怎么走到这里」的轨迹抹掉，历史卡片与证据窗也失去锚点。
        --
        -- 列语义：`uuid` 由写方预生成（= 记录 id，同时是证据游标 `recordId` 的锚点）；
        -- `run_id` = 触发这条记录的 run（可空）；`payload` = GoalStateRecordPayloadV2 JSON；
        -- `after_message_id` = 写这条时该会话 messages 的最大 id（证据窗 = `id > after_message_id`）。
        --
        -- 规模随会话内目标转换次数增长，但随 `delete_session_rows` 与历史回退
        -- （`truncate_from_message`）按会话一并清掉，不存在只增不删的路径；
        -- 索引见 [`create_indexes`] 的 `idx_goal_state_records_session`。
        CREATE TABLE IF NOT EXISTS goal_state_records(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            uuid TEXT NOT NULL UNIQUE,
            session_id TEXT NOT NULL,
            run_id TEXT,
            payload TEXT NOT NULL,
            after_message_id INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );
        -- 写类工具（`write_file` / `edit_file`）每次落盘带来的增删行数（v11）：
        -- 交付里 `files` 块的**唯一来源**，不再由模型估算（见 `crate::engine::file_edits`）。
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
        -- `detail` 只存命令的**前缀**（上限 `crate::engine::verification::MAX_DETAIL_CHARS`）：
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
            -- 同 `run_inputs.consumed`：交付门禁按 `ok=1` / `ok=0` 两侧判定，
            -- 而 SQLite 会把 'false' 存成字符串——那一行在两条判据里**都不存在**，
            -- 于是「跑过且失败」退化成「一次都没试」或反之，且没有任何报错。
            ok INTEGER NOT NULL DEFAULT 1 CHECK (ok IN (0,1)),
            PRIMARY KEY(run_id, tool, detail)
        );
        -- 定时任务：一条「路径 + 指令 + 排期」，到点建一条普通会话 + 一轮普通任务。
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
            --
            -- 封闭集合：这两个字面量被 `schedule::parse` 与 `next_run_at` 的计算共同引用，
            -- 拼错一个值不报错，只会让那条任务**永不触发**（每轮 tick 解析失败后被跳过，
            -- 而 `last_error` 只在触发时才有机会写），症状是「定时任务配好了但从不运行」。
            kind TEXT NOT NULL CHECK (kind IN ('cron','interval')),
            spec TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
            -- 下一次触发的 Unix 秒；0 = 尚未计算
            next_run_at INTEGER NOT NULL DEFAULT 0,
            -- 最近一次触发新建的会话：每次触发都新建一条（旧会话保留为历史、不再被续写）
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
pub(in crate::platform::db) fn create_indexes(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_messages_visible
            ON messages(session_id, superseded_by, surface_seq);
        CREATE INDEX IF NOT EXISTS idx_compactions_session ON compactions(session_id, id);
        CREATE INDEX IF NOT EXISTS idx_runs_session ON runs(session_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_run_events_run ON run_events(run_id, id);
        CREATE INDEX IF NOT EXISTS idx_run_inputs_run ON run_inputs(run_id, consumed, id);
        CREATE INDEX IF NOT EXISTS idx_run_queue_session ON run_queue(session_id, id);
        -- 目标状态记录：按会话顺序读 / 取最新一条（`ORDER BY seq`）与级联删除。
        CREATE INDEX IF NOT EXISTS idx_goal_state_records_session
            ON goal_state_records(session_id, seq);
        -- 子代理会话按派发者回指（列出子会话 / 并发计数）。
        CREATE INDEX IF NOT EXISTS idx_sessions_parent ON sessions(parent_session_id);
        -- 按会话回收 / 历史查询改动行（交付本身只认 run_id）。
        CREATE INDEX IF NOT EXISTS idx_file_edits_session ON run_file_edits(session_id, created_at);
        -- 按会话回收 / 历史查询成功执行行（门禁本身只认 run_id）。
        CREATE INDEX IF NOT EXISTS idx_run_execs_session ON run_execs(session_id, created_at);
        -- 到点触发每 `schedule::TICK_SECS` 跑一次的过滤与排序（`enabled` + `next_run_at`）。
        CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_due
            ON scheduled_tasks(enabled, next_run_at);
        -- 侧栏首屏：`list_sessions_with_runs` 的 `ORDER BY s.updated_at DESC LIMIT n`。
        -- 没有它时 SQLite 要把整张 sessions 拉出来排序——会话数随时间只增不减。
        CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(updated_at);
        -- 工作区维度去重与分组（`distinct_session_cwds` / `distinct_active_session_cwds`，
        -- 后者每 5 秒跑一次给 MCP 项目层保活用）。
        CREATE INDEX IF NOT EXISTS idx_sessions_cwd ON sessions(cwd);
        -- 注入段的幂等判据：`has_kind_message` / `has_context_message` 在**每次 system 装配**
        -- 时都查一次（每个 run、每次重建上下文）。`idx_messages_visible` 只能用到
        -- `session_id` 前缀，`kind` 不在索引里，长会话每次都要回表逐行过滤。
        CREATE INDEX IF NOT EXISTS idx_messages_kind ON messages(session_id, kind);
        -- 按 id 序取「最近 N 条」的四条查询（`max_message_id` / `tool_touched_paths` 的
        -- `ORDER BY id DESC LIMIT 50` / `last_prompt_tokens` 的 `LIMIT 1` /
        -- `find_tool_result_id`）。`idx_messages_visible` 的行序是
        -- `(session_id, superseded_by, surface_seq)`，倒扫给不出 id 降序，于是旧实现
        -- 必须扫完该会话的**全部**索引项再排序。
        CREATE INDEX IF NOT EXISTS idx_messages_session_id ON messages(session_id, id);
        -- 工具图片回收的**部分索引**：主要服务 `prune_tool_images_on`（维护轮兜底，全局不分会话）——
        -- 它要遍历**所有**会话的 `kind='tool_image'` 行，而 `idx_messages_kind` 的前缀是
        -- `session_id`，无法服务无会话条件的查询（实测计划：保留本索引 = `SCAN messages USING
        -- INDEX idx_messages_tool_image`；删掉它 = `SCAN messages` 全表扫）。
        -- 图片是库里最大的行（单张全屏截图 base64 约 4.98 MB），「扫表」与「扫几百个索引项」相差很大。
        --
        -- 会话内的两条（`Db::prune_tool_images` / `tool_image_states`）带 `session_id`，
        -- 规划器选 `idx_messages_kind`（等值列全覆盖）——两者不重叠，各司一个查询面。
        --
        -- 注意：部分索引只在「查询的 WHERE 蕴含 index 的 WHERE」时使用，因此那条全局 SQL 的
        -- `kind = 'tool_image'` 必须逐字保留（含子查询里的那一份）。
        CREATE INDEX IF NOT EXISTS idx_messages_tool_image
            ON messages(session_id, id) WHERE kind = 'tool_image';
        -- 按状态扫 runs：启动恢复（`recover_runs`）、终态事件回收的子查询、健康读数的活跃计数。
        -- 活跃态那半边已由 `idx_runs_one_active` 覆盖；本索引主要服务四个**终态**值。
        CREATE INDEX IF NOT EXISTS idx_runs_status ON runs(status);",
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
    // 每次到点本来就会新建会话，清成 NULL 只是不留悬空指针（`scheduled_tasks.session_id`
    // 只记录最近一次触发的会话，不参与选择）。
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
    // 目标状态记录（`goal_state_records`）：追加式 journal，按会话列删。
    // 漏删的形态同样是「库只涨不缩、没有报错」；判据由 `db::goals::tests` 钉住。
    conn.execute("DELETE FROM goal_state_records WHERE session_id=?1", [id])?;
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
