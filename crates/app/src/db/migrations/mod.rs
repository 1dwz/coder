//! 数据库逐链迁移：`v(n) → v(n+1)` 一步一事务，版本号与结构同生共死。
//!
//! 完整契约、实测开销与落地依据在 `docs/DESIGN-db-upgrade.md`（**以代码与实测为准**），
//! 可执行动作在 `.coder/rules/数据库升级.md`。本文件只放四样东西：
//!
//! 1. [`Migration`]：一步迁移的形状（`from` + `why` + `apply`）；
//! 2. [`MIGRATIONS`]：**只追加**的静态链，`from` 从 [`MIN_MIGRATABLE_VERSION`] 连续到
//!    `SCHEMA_VERSION - 1`（门禁 `schemaVersion.test.mjs::chainContinuity` 守）；
//! 3. [`migrate_to`]：驱动——逐步 `BEGIN IMMEDIATE → apply → 写 user_version → COMMIT`；
//! 4. [`add_column_if_missing`]：幂等加列（C5）。
//!
//! # 四条判据（都是可判定的）
//!
//! - **`apply` 只收 `&Transaction`**：让「在迁移体里偷偷提交」在类型层面不可能，而不是靠评审。
//!   版本号由驱动统一写（C2），迁移体里不出现 `user_version`
//!   （门禁 `versionWriteOnlyInDriver`）。
//! - **只增不删**：迁移体里只许 `CREATE TABLE` / `CREATE INDEX` / `ALTER TABLE … ADD COLUMN`。
//!   删列 / 改类型 / 改主键 / 表重建走「重设基线」（`MIN_MIGRATABLE_VERSION` 抬到新版本），
//!   不走迁移——门禁 `noDestructiveMigration` 把守。
//! - **`CREATE INDEX` 只许在链的最后一步**：建索引是唯一的行数量级开销（20 万行 ≈ 675 ms，
//!   而加列只有 1～4 ms 且不随行数增长），放最后能让中途失败的代价最小（门禁 `indexLast`）。
//! - **幂等到「可重放」级别**（C5）：加列前查 `PRAGMA table_info`。备份副本被人工修过、
//!   `user_version` 被手改过的库在自托管环境下真实存在；幂等能把「版本号落后于结构」
//!   这种形态救回来，而不是让它撞 `duplicate column name`。
//!
//! # 失败语义
//!
//! 任一步失败 ⇒ 该步事务回滚（`Transaction` drop 即回滚）、全链中止、错误上抛——
//! **不自动降级成重建**。调用方（`Db::open`）据此拒绝启动并保留原库与迁移前副本。

use anyhow::Context;
use rusqlite::{Connection, Transaction, TransactionBehavior};

/// 低于此版本的库一律归档重建，不走迁移链。
///
/// 取 8：`8 → 9` 这一步只做「加列 + 建表 + 建索引」，在允许集内；更老的库形状已不可考
/// （当年没有迁移层，版本号 1～7 的库都是「归档重建」语义下的产物），就地迁移只会让
/// `row_to_*` 读到形状不明的行。**只有出现首个前向不兼容变更时才把它抬到那一版的下一版。**
pub const MIN_MIGRATABLE_VERSION: i64 = 8;

/// 一次迁移最多允许的步数；超过即归档重建。
///
/// 由实测定（`docs/DESIGN-db-upgrade.md` §2.3）：纯加列一步约 3.7 ms 且**不随行数增长**，
/// 10 步 ≈ 40 ms；真正的量级开销只有「建索引」与「迁移前的 `VACUUM INTO` 副本」，
/// 两者都与步数无关。所以按 10 步放宽是安全的，它只是防「跨几十版的远古库」的兜底。
pub const MAX_MIGRATION_STEPS: i64 = 10;

/// 迁移前副本所需的最小磁盘余量倍数（相对主库 + WAL 大小）。
///
/// 副本是 `VACUUM INTO` 出来的一份完整库，体积 ≈ 主库；留 0.2 倍余量给 WAL 与新建索引。
/// 不足就**拒绝迁移并报错**，不赌一次写满盘（写满盘的后果是迁移中途失败且副本残缺）。
pub const PREMIGRATE_FREE_SPACE_RATIO: f64 = 1.2;

/// 一步迁移。
#[derive(Debug)]
pub(crate) struct Migration {
    /// 本步的**起点**版本（= 上一步的终点）。
    pub from: i64,
    /// 只为人读的原因，与 `sessions.rs` 的版本历史一一对应。
    pub why: &'static str,
    /// 单步迁移体。**不得**写 `user_version`（驱动统一写），**不得**提交事务（驱动持有）。
    pub apply: fn(&Transaction<'_>) -> anyhow::Result<()>,
}

/// 幂等加列：列已存在就不动（C5）。
///
/// 为什么不是裸 `ADD COLUMN`：现场存在「结构已到位、`user_version` 落后」的库
/// （人工修过副本、版本号被手改）。裸加列会让它撞 `duplicate column name`，
/// 于是整个升级被一次本来无害的重放卡死。
pub(crate) fn add_column_if_missing(
    tx: &Transaction<'_>,
    table: &str,
    column: &str,
    decl: &str,
) -> anyhow::Result<()> {
    let mut stmt = tx.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|c| c == column);
    drop(stmt);
    if !exists {
        tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl};"))?;
    }
    Ok(())
}

/// v8 → v9：多角色团队。
///
/// - `sessions` 追加 `parent_session_id`（成员子会话回指队长会话；`NULL` = 普通会话）
///   与 `team_id`（本会话绑定的团队；`NULL` = 单 agent）。**追加到表末尾**，取值下标见
///   `stats.rs::SESSION_COLUMNS`。
/// - 新表 `team_tasks`：队长委派给成员的任务，状态持久化（重启可恢复、可查询）。
///
/// 加列与建表是元数据操作（1～4 ms，不随行数增长）。
///
/// **v12 起本步不再建索引**：`CREATE INDEX` 只许出现在链的最后一步（门禁 `indexLast`），
/// 那两个索引已挪到链尾的 [`v12_exec_gate_and_claim`]。v9 库升到 v12 时会补建
/// （`IF NOT EXISTS`），因此不存在「v9 现场漏了索引」的形态。
fn v9_multi_agent(tx: &Transaction<'_>) -> anyhow::Result<()> {
    add_column_if_missing(tx, "sessions", "parent_session_id", "TEXT")?;
    add_column_if_missing(tx, "sessions", "team_id", "TEXT")?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS team_tasks(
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
             updated_at TEXT NOT NULL
         );",
    )?;
    Ok(())
}

/// v9 → v10：编排可见性。
///
/// - `team_tasks` 追加三列（可空、常量默认 → 不随行数增长）：
///   - `delivered_at`：队长已消费这条结论的时刻。`NULL` = 还没被任何一轮读到。
///     「队长本轮结束时到达的成员结论永久丢失」的修法就落在这列上：
///     `team_wait_tasks` 与轮首注入都以「未投递」为判据，而不是靠「相对调用时刻变了」。
///     （`team_wait_tasks` 已在 v13 并入 `team_delegate_task` 的阻塞等待；判据不变。）
///   - `progress` / `progress_at`：成员最近一条进度摘要与写入时刻。
///     名册条据此显示「在干什么、多久没动静」，而不是只有 `running` 三个字。
///
/// **v12 起本步不再建索引**：`CREATE INDEX` 只许出现在链的最后一步（门禁 `indexLast`），
/// 那两个索引现在住在链尾 [`v15_scheduled_tasks`]（`IF NOT EXISTS`，任何旧库升上来时补齐）。
/// 链尾换过一次名字就跟着换这里——上一轮接 v14 时漏了，注释指着早已不建索引的 `v12`。
fn v10_orchestration_visibility(tx: &Transaction<'_>) -> anyhow::Result<()> {
    add_column_if_missing(tx, "team_tasks", "delivered_at", "TEXT")?;
    add_column_if_missing(tx, "team_tasks", "progress", "TEXT")?;
    add_column_if_missing(tx, "team_tasks", "progress_at", "TEXT")?;
    Ok(())
}

/// v10 → v11：交付里「改动」块的记账表。
///
/// - 新表 `run_file_edits`：`write_file` / `edit_file` 每次落盘带来的增删行数，
///   主键 `(run_id, path)`（同一 run 内同一文件累加）。模型在 `finish_task` 里自报的
///   数字是估算，改动量由宿主在工具执行处测量——表是这份读数唯一的持久化载体
///   （内存账本会被本仓每次部署的重启清空，而任务会续跑）。
///
/// **v12 起本步不再建索引**：`CREATE INDEX` 只许出现在链的最后一步（门禁 `indexLast`），
/// 这一步曾经是链尾所以建过；之后每接一次新链尾，索引都由**当时的链尾**以 `IF NOT EXISTS`
/// 补建（现住在 [`v15_scheduled_tasks`]；v10 / v11 库升上来时都会补齐，不存在漏建形态）。
fn v11_file_edit_stats(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_file_edits(
             run_id TEXT NOT NULL,
             session_id TEXT NOT NULL,
             path TEXT NOT NULL,
             add_lines INTEGER NOT NULL DEFAULT 0,
             del_lines INTEGER NOT NULL DEFAULT 0,
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL,
             PRIMARY KEY(run_id, path)
         );",
    )?;
    Ok(())
}

/// v11 → v12：交付验证的机械判据 + 任务显式认领 + 返工按 scope 计数。
///
/// - `team_tasks` 追加两列（可空、常量默认 → 不随行数增长）：
///   - `claimed_at`：这条任务被哪个执行认领的时刻。`NULL` = 还在队列里。认领与
///     `queued → running` 在同一个条件 `UPDATE` 里完成，两个调度者并发时只有一个拿到 1 行。
///   - `scope_id`：返工计数的作用域键（`<队长会话>:<目标>`）。一个目标一份预算。
/// - 新表 `run_execs`：本 run 里**成功执行过**的执行类工具调用。`finish_task` 的验证门禁
///   据此判「改了代码到底跑没跑过」——在此之前那句话只写在提示词里。
/// - 新表 `acceptance_rounds`：按 scope 的返工轮次，只增不减（非重置预算）。
///
/// **索引不在这里**：它们随链尾前移到了 [`v15_scheduled_tasks`]（`indexLast` 门禁要求
/// `CREATE INDEX` 只出现在链的最后一步，接新链尾时必须把旧链尾的索引整段搬过去）。
fn v12_exec_gate_and_claim(tx: &Transaction<'_>) -> anyhow::Result<()> {
    add_column_if_missing(tx, "team_tasks", "claimed_at", "TEXT")?;
    add_column_if_missing(tx, "team_tasks", "scope_id", "TEXT")?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_execs(
             run_id TEXT NOT NULL,
             session_id TEXT NOT NULL,
             tool TEXT NOT NULL,
             detail TEXT NOT NULL,
             created_at TEXT NOT NULL,
             PRIMARY KEY(run_id, tool, detail)
         );
         CREATE TABLE IF NOT EXISTS acceptance_rounds(
             scope_id TEXT PRIMARY KEY,
             team_session_id TEXT NOT NULL,
             rounds INTEGER NOT NULL DEFAULT 0,
             updated_at TEXT NOT NULL
         );",
    )?;
    Ok(())
}

/// v12 → v13：成员执行的工具流水。
///
/// - `team_tasks` 追加 `tools_json`（可空、常量默认 → 不随行数增长）：成员 run 收尾时把
///   「这次执行调用过哪些工具」写一次。它必须落在这个时刻，因为紧接着 `finish_run` 会把
///   该 run 的 `run_events`（含工具块事件）收敛成一条摘要——之后再没有任何地方能重建
///   「成员到底动了什么」。委派卡片与刷新后的回看都读这一列。
/// - **索引不在这里**：它们随链尾前移到了 [`v15_scheduled_tasks`]（`indexLast` 门禁要求
///   `CREATE INDEX` 只出现在链的最后一步）。
fn v13_member_tool_calls(tx: &Transaction<'_>) -> anyhow::Result<()> {
    add_column_if_missing(tx, "team_tasks", "tools_json", "TEXT")?;
    Ok(())
}

/// v13 → v14：验证门禁的逃生口不再是自报。
///
/// - `run_execs` 追加 `ok`（常量默认 1 → 不随行数增长，老库里那些行本来就是「成功执行过」
///   才写的，默认 1 与史实一致）：`done` / `partial` 取「至少一条 `ok=1`」，`blocked` 取
///   「至少一条尝试（含 `ok=0`）」。没有这一列，「被环境挡住」与「一次都没试」在库里
///   长得一模一样——`blocked` 就退化成「模型自报即放行」。
/// - **索引不在这里**：它们随链尾前移到了 [`v15_scheduled_tasks`]（`indexLast` 门禁要求
///   `CREATE INDEX` 只出现在链的最后一步）。
fn v14_exec_attempts(tx: &Transaction<'_>) -> anyhow::Result<()> {
    add_column_if_missing(tx, "run_execs", "ok", "INTEGER NOT NULL DEFAULT 1")?;
    Ok(())
}

/// v14 → v15：定时任务（**当前链尾，索引都在这里**）。
///
/// - 新表 `scheduled_tasks`：一条「路径 + 指令 + 排期」，到点建一条普通会话 + 一轮普通任务。
///   run 的状态**不抄进本表**（只有 `runs` 一个作者），列表查询用 `LEFT JOIN` 现取。
/// - 索引从 v14 整段搬来（全部 `IF NOT EXISTS`），另加 `idx_scheduled_tasks_due`：
///   到点查询每 `crate::schedule::TICK_SECS` 秒跑一次，按 `enabled + next_run_at` 过滤排序。
fn v15_scheduled_tasks(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS scheduled_tasks(
             id TEXT PRIMARY KEY,
             title TEXT NOT NULL,
             cwd TEXT NOT NULL,
             prompt TEXT NOT NULL,
             kind TEXT NOT NULL,
             spec TEXT NOT NULL,
             enabled INTEGER NOT NULL DEFAULT 1,
             next_run_at INTEGER NOT NULL DEFAULT 0,
             session_id TEXT,
             last_run_at INTEGER,
             last_run_id TEXT,
             last_error TEXT,
             last_skip_at INTEGER,
             last_skip_reason TEXT,
             run_count INTEGER NOT NULL DEFAULT 0,
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_run_execs_session ON run_execs(session_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_acceptance_team ON acceptance_rounds(team_session_id, updated_at);
         CREATE INDEX IF NOT EXISTS idx_file_edits_session ON run_file_edits(session_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_sessions_parent ON sessions(parent_session_id);
         CREATE INDEX IF NOT EXISTS idx_team_tasks_team ON team_tasks(team_session_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_due ON scheduled_tasks(enabled, next_run_at);",
    )?;
    Ok(())
}

/// 迁移链（**只追加**，不改既有条目）。`from` 必须从 [`MIN_MIGRATABLE_VERSION`] 连续到
/// `SCHEMA_VERSION - 1`：无重复、无断层、无跨级（门禁 `chainContinuity`）。
pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        from: 8,
        why: "sessions 加 parent_session_id / team_id；新增 team_tasks 表",
        apply: v9_multi_agent,
    },
    Migration {
        from: 9,
        why: "team_tasks 加 delivered_at / progress / progress_at；补建两个索引",
        apply: v10_orchestration_visibility,
    },
    Migration {
        from: 10,
        why: "新增 run_file_edits 表与索引（交付里 files 块的宿主记账）",
        apply: v11_file_edit_stats,
    },
    Migration {
        from: 11,
        why: "team_tasks 加 claimed_at / scope_id；新增 run_execs（验证门禁）与 acceptance_rounds（返工预算）",
        apply: v12_exec_gate_and_claim,
    },
    Migration {
        from: 12,
        why: "team_tasks 加 tools_json（成员执行的工具流水）",
        apply: v13_member_tool_calls,
    },
    Migration {
        from: 13,
        why: "run_execs 加 ok（blocked 逃生口的第二判据）",
        apply: v14_exec_attempts,
    },
    Migration {
        from: 14,
        why: "新增 scheduled_tasks 表与到点索引（定时任务）；索引随链尾前移",
        apply: v15_scheduled_tasks,
    },
];

/// 返回从 `from`（含）走到 `to`（不含）要执行的步骤；链断层时 `Err`。
///
/// 断层 = 代码缺陷（发布事故），文案点名缺的是哪个 `from`，**不吞成「归档重建」**。
pub(crate) fn chain(from: i64, to: i64) -> anyhow::Result<&'static [Migration]> {
    let start = MIGRATIONS
        .iter()
        .position(|m| m.from == from)
        .with_context(|| format!("迁移链断层：没有 from = v{from} 的迁移单元（代码缺陷）"))?;
    let steps = (to - from) as usize;
    let slice = MIGRATIONS.get(start..start + steps).with_context(|| {
        format!(
            "迁移链断层：从 v{from} 走 {steps} 步会越出链尾（链尾 from = v{}）",
            MIGRATIONS.last().map(|m| m.from).unwrap_or(0)
        )
    })?;
    // 逐个核对连续性：`position` 只找到了起点，中间若有断层必须在这里点名，
    // 否则 `migrate_to` 会对一个错的 `from` 调用迁移体。
    for (i, m) in slice.iter().enumerate() {
        anyhow::ensure!(
            m.from == from + i as i64,
            "迁移链断层：期望 from = v{}，实际是 v{}（代码缺陷）",
            from + i as i64,
            m.from
        );
    }
    Ok(slice)
}

/// 逐步把 `conn` 从 `from` 迁到 `to`。不落副本、不管报错文案（调用方 `Db::open` 负责）。
///
/// 每步一个 `BEGIN IMMEDIATE` 事务：迁移是写事务，用 deferred 会在升级途中才拿写锁，
/// 冲突时表现为「读到旧结构再写」。版本号在事务内写——`PRAGMA user_version` 是事务性写入，
/// 进程中途被杀则整体回滚，不存在「结构变了但版本没变」的半成品。
pub(crate) fn migrate_to(conn: &mut Connection, from: i64, to: i64) -> anyhow::Result<i64> {
    let steps = chain(from, to)?;
    for step in steps {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        (step.apply)(&tx).with_context(|| {
            format!(
                "迁移 v{} → v{}（{}）失败",
                step.from,
                step.from + 1,
                step.why
            )
        })?;
        tx.pragma_update(None, "user_version", step.from + 1)?;
        tx.commit()?;
        tracing::info!(
            from = step.from,
            to = step.from + 1,
            why = step.why,
            "数据库已迁移一步"
        );
    }
    Ok(to)
}

#[cfg(test)]
mod tests;
