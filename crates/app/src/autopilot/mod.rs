//! 无人值守（Autopilot）：参考 pi 的 print 模式，实现「任务进入 → agent 全自动执行 → 结果输出 → 退出码」
//! 的单次执行闭环，并提供异常自动恢复（重试 + 退避）。
//!
//! agent 循环经 [`AgentRunner`] 解耦：本模块不直接依赖 `agent::run_chat`，
//! 由集成者把「无 SSE 通道也能跑」的 agent 入口包装成 runner 注册进来。
//!
//! # 无人值守使用说明
//!
//! ## HTTP API（由集成者把本模块 router() merge 进主路由）
//!
//! ```text
//! POST /api/autopilot            body: {"cwd": "D:/path/to/project", "input": "修复所有编译警告"}
//!                                → 校验 cwd 存在后创建 pending 任务并立即后台执行，返回任务 JSON
//! GET  /api/autopilot            → 最近 100 条任务列表（created_at 倒序）
//! GET  /api/autopilot/:id        → 单任务详情（status: pending/running/done/failed/cancelled）
//! POST /api/autopilot/:id/cancel → 协作式取消：置 cancelled，执行循环在尝试间隙轮询到后立即终止
//! ```
//!
//! ## CLI（headless，单次执行闭环，同步等待结果并返回退出码）
//!
//! ```text
//! coder --unattended --cwd D:/path/to/project --input "跑一遍 cargo test 并总结失败原因"
//! ```
//!
//! 集成者在 main.rs 解析 `--unattended` 后调用 [`run_headless`]：
//! 成功把最终结果 println! 到 stdout 并返回退出码 0；失败把错误输出到 stderr 并返回 1。
//!
//! ## 集成者接入清单（main.rs）
//!
//! 1. 启动时调用 [`ensure_schema`] 建表；
//! 2. 调用 [`recover_stale`] 把进程重启遗留的 running 任务标记为 failed；
//! 3. 注册 runner：`autopilot::set_runner(Arc::new(|state, session_id, input| Box::pin(async move { ... })))`，
//!    内部可复用 `agent::run_chat`（传入一个被丢弃的 mpsc 通道即可，无人值守不消费事件）；
//! 4. `routes::router(...).merge(autopilot::router().with_state(state))` 挂载 API。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Context;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::state::SharedState;

// ---------------------------------------------------------------------------
// Agent runner 解耦
// ---------------------------------------------------------------------------

/// agent 执行器签名：入参 (state, session_id, input)，返回最终文本或错误。
/// 由集成者包装 agent 循环（如 `agent::run_chat` + 丢弃型 SSE 通道）后注册。
pub type AgentRunner = Arc<
    dyn Fn(SharedState, String, String) -> BoxFuture<'static, Result<String, anyhow::Error>>
        + Send
        + Sync,
>;

static RUNNER: OnceLock<AgentRunner> = OnceLock::new();

/// 注册 agent 执行器（进程生命周期内只生效一次，重复注册仅打日志忽略）。
/// 集成者应在启动早期（首个任务提交前）完成注册。
pub fn set_runner(r: AgentRunner) {
    if RUNNER.set(r).is_err() {
        tracing::warn!("autopilot runner 重复注册，已忽略（进程内仅允许注册一次）");
    }
}

/// runner 是否已注册。未注册时提交的任务会直接 failed 并记录明确错误。
pub fn has_runner() -> bool {
    RUNNER.get().is_some()
}

// ---------------------------------------------------------------------------
// 数据模型
// ---------------------------------------------------------------------------

/// 任务状态机：pending → running → done / failed；pending|running 可 → cancelled。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        }
    }

    fn from_db(s: &str) -> Self {
        match s {
            "running" => TaskStatus::Running,
            "done" => TaskStatus::Done,
            "failed" => TaskStatus::Failed,
            "cancelled" => TaskStatus::Cancelled,
            _ => TaskStatus::Pending,
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskStatus::Done | TaskStatus::Failed | TaskStatus::Cancelled
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub cwd: String,
    pub input: String,
    pub status: TaskStatus,
    pub result: Option<String>,
    pub error: Option<String>,
    pub session_id: Option<String>,
    pub attempts: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl Task {
    /// 一条刚创建、尚未执行的任务（`pending`）。
    ///
    /// 两个入口（HTTP `POST /tasks` 与 CLI 单任务模式）都要建这条记录，
    /// 两份字面量必须一致——否则两条路径产生的行会在字段默认值上分叉。
    fn pending(cwd: String, input: String) -> Self {
        let ts = crate::clock::now_rfc3339();
        Self {
            id: new_task_id(),
            cwd,
            input,
            status: TaskStatus::Pending,
            result: None,
            error: None,
            session_id: None,
            attempts: 0,
            created_at: ts.clone(),
            updated_at: ts,
        }
    }
}

static TASK_SEQ: AtomicU64 = AtomicU64::new(0);

/// 任务 id：时间戳（含毫秒）+ 进程内单调序号，保证唯一且可读。
fn new_task_id() -> String {
    let seq = TASK_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("ap-{}-{seq:04}", crate::clock::stamp_millis())
}

// ---------------------------------------------------------------------------
// 持久层（自建 autopilot_tasks 表，不改动 db.rs）
// ---------------------------------------------------------------------------

/// 创建 autopilot_tasks 表（幂等）。集成者应在启动时调用一次；
/// HTTP/CLI 入口也会防御性调用（CREATE TABLE IF NOT EXISTS 开销可忽略）。
pub fn ensure_schema(db: &Db) -> anyhow::Result<()> {
    let conn = db.lock()?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS autopilot_tasks(
            id TEXT PRIMARY KEY,
            cwd TEXT NOT NULL,
            input TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            result TEXT,
            error TEXT,
            session_id TEXT,
            attempts INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

fn db_insert_task(db: &Db, t: &Task) -> anyhow::Result<()> {
    db.lock()?.execute(
        "INSERT INTO autopilot_tasks(id, cwd, input, status, result, error, session_id, attempts, created_at, updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        rusqlite::params![
            t.id,
            t.cwd,
            t.input,
            t.status.as_str(),
            t.result,
            t.error,
            t.session_id,
            t.attempts,
            t.created_at,
            t.updated_at
        ],
    )?;
    Ok(())
}

/// 全量回写任务的可变字段（status/result/error/session_id/attempts/updated_at）。
fn db_save_task(db: &Db, t: &Task) -> anyhow::Result<()> {
    db.lock()?.execute(
        "UPDATE autopilot_tasks SET status=?2, result=?3, error=?4, session_id=?5, attempts=?6, updated_at=?7 WHERE id=?1",
        rusqlite::params![
            t.id,
            t.status.as_str(),
            t.result,
            t.error,
            t.session_id,
            t.attempts,
            t.updated_at
        ],
    )?;
    Ok(())
}

fn row_to_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get(0)?,
        cwd: r.get(1)?,
        input: r.get(2)?,
        status: TaskStatus::from_db(&r.get::<_, String>(3)?),
        result: r.get(4)?,
        error: r.get(5)?,
        session_id: r.get(6)?,
        attempts: r.get::<_, i64>(7)? as u32,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

const TASK_COLS: &str =
    "id, cwd, input, status, result, error, session_id, attempts, created_at, updated_at";

pub fn db_get_task(db: &Db, id: &str) -> anyhow::Result<Option<Task>> {
    let conn = db.lock()?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLS} FROM autopilot_tasks WHERE id=?1"
    ))?;
    let mut rows = stmt.query_map([id], row_to_task)?;
    Ok(rows.next().transpose()?)
}

/// 任务列表，created_at 倒序，限 100 条。
pub fn db_list_tasks(db: &Db) -> anyhow::Result<Vec<Task>> {
    let conn = db.lock()?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLS} FROM autopilot_tasks ORDER BY created_at DESC LIMIT 100"
    ))?;
    let rows = stmt.query_map([], row_to_task)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// 终态任务与结果文件的**保留上限**：超过此数的旧记录会被周期维护回收。
///
/// 为何必须有：`autopilot_tasks` 只在任务建立时 INSERT，`<data>/autopilot/*.json`
/// 只在终态时写入 —— 二者**都没有任何删除路径**，长期运行会无界增长
/// （违反 `.coder/rules/7x24服务器标准.md` 的「磁盘有界」要求）。
/// 100 与 [`db_list_tasks`] 的展示上限一致：列表只看最近 100 条，更旧的记录
/// 除了占空间外没有任何消费者。
const TERMINAL_TASKS_KEEP: i64 = 100;

/// [`retain_terminal`] 的可测核心：删终态任务行并回收对应结果文件，返回被删数量。
///
/// 与 [`retain_terminal`] 只差「从哪里拿 `Db`」——抽成独立函数便于单测（不需要
/// 构造完整 [`SharedState`] / 不起 HTTP 服务）。
///
/// 除按 DB 行回收外，另做一次**目录 mtime 兜底扫描**：若 `write_result_file` 成功而
/// 对应 DB 行因任何原因不存在（写入后进程被杀、库回滚等），仅按行驱动的回收永远
/// 扫不到该文件——目录大小会无界增长。兜底窗口与落盘文件同口径（24h）。
pub fn retain_terminal_db(db: &Db) -> usize {
    // **顺序：先取将被删的 id、再删行、最后删文件。**
    //
    // 反向操作（先删文件再删行）看似更安全，但 `prune_terminal_tasks` 本来就是「取 id + 删行」
    // 两件事，任一块都可能失败；而这里真正的保障是下面那个**目录 mtime 兜底扫描**：
    // 无论哪一步先、哪一步失败，只要文件还在目录里，下一轮维护就会按 mtime 回收它。
    // 旧注释声称「先删文件再删行」，与代码相反——注释错了就要改注释，不能留一条
    // 描述不存在行为的说明（接手者会照它去改成真正危险的那个顺序）。
    let ids = match db.lock().and_then(|conn| prune_terminal_tasks(&conn)) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("autopilot 维护：回收过期任务失败: {e:#}");
            return 0;
        }
    };
    let dir = data_dir().join("autopilot");
    let mut files = 0usize;
    for id in &ids {
        if std::fs::remove_file(dir.join(format!("{id}.json"))).is_ok() {
            files += 1;
        }
    }
    let orphans = prune_orphan_result_files(&dir, ORPHAN_RESULT_KEEP_SECS);
    if !ids.is_empty() || orphans > 0 {
        // 读数必须是真的：`rows` 是删掉的任务行，`files` 是**确实删掉**的结果文件。
        // 旧实现把 `files = ids.len()` 写进去，一个文件都没删掉时日志仍报「删了 N 个文件」——
        // 那是一条编造的读数，与 7x24「故障可观测」相反。
        tracing::info!(
            rows = ids.len(),
            files,
            orphans,
            "周期维护：回收过期 autopilot 任务"
        );
    }
    ids.len()
}

/// 结果文件孤儿的保留窗口（秒）：与落盘文件同口径（24h）。
///
/// 为何不更短：外部脚本可能在一段时间后才来取结果；删得太快会让一次正常轮询落空。
const ORPHAN_RESULT_KEEP_SECS: u64 = 24 * 3600;

/// 按 mtime 回收 `dir` 下超期的 `.json` 结果文件（**与 DB 行无关**的兜底）。
///
/// 只删 `.json`：目录下其余内容不属于本模块，不碰。权限/IO 错误逐个跳过，不影响其余文件。
/// 返回删除数量。
fn prune_orphan_result_files(dir: &std::path::Path, keep_secs: u64) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = now
            .duration_since(modified)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if age > keep_secs && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 周期维护：回收**终态**任务行与其结果文件，保留最近 [`TERMINAL_TASKS_KEEP`] 条。
///
/// 只删终态（done/failed/cancelled）：running 任务的行与文件是外部脚本正在轮询的活口，
/// 删掉会让轮询方永久阻塞（见 [`write_result_file`] 的说明）。
///
/// 幂等：行数不超上限时是空集删除的廉价 no-op。
pub fn retain_terminal(state: &SharedState) -> usize {
    retain_terminal_db(&state.db)
}

/// [`retain_terminal`] 的纯 DB 部分：删除除最近 [`TERMINAL_TASKS_KEEP`] 条以外的终态任务，
/// 返回被删任务 id（供调用方同步清理结果文件）。抽成纯函数便于测试（不依赖 `SharedState`）。
fn prune_terminal_tasks(conn: &rusqlite::Connection) -> anyhow::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM autopilot_tasks
          WHERE status IN ('done','failed','cancelled')
          ORDER BY created_at DESC
          LIMIT -1 OFFSET ?1",
    )?;
    let ids = stmt
        .query_map([TERMINAL_TASKS_KEEP], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if ids.is_empty() {
        return Ok(ids);
    }
    // 按 id 精确删除（而非再跑一次 OFFSET 子查询）：避免两次查询之间新插入的任务
    // 改变 OFFSET 窗口，导致删到不该删的行。
    let mut del = conn.prepare("DELETE FROM autopilot_tasks WHERE id=?1")?;
    for id in &ids {
        del.execute([id])?;
    }
    Ok(ids)
}

/// 终态任务行数（观测用）。
///
/// 为何要暴露：7x24 标准要求「磁盘/数据有界」且失败可观测。`autopilot_tasks` 若因
/// 保留逻辑失效而单调增长，仅看磁盘难以及时发现；行数是直接的早期信号。
/// 失败时返回 0（健康检查不应因观测读数出错而整体失败）。
/// 健康端点用的终态任务读数：DB 可用时返回 `Some(count)`；查询失败返回 `None`。
///
/// 旧实现把「读不到」伪装成 `0`：健康端点据此判「回收未生效」的唯一信号被静默抹平，
/// 「查询失败」与「真的 0 条」不可区分，违反 7x24「故障可观测」。改用 `Option` 让
/// health 序列化为 `null`（与 `integrity_ok` 的「未知≠坏」同一口径）。
pub fn terminal_task_count(db: &Db) -> Option<i64> {
    db.lock()
        .and_then(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM autopilot_tasks WHERE status IN ('done','failed','cancelled')",
                [],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .ok()
}

/// 启动恢复：把上次进程中断遗留的 `running` 与 `pending` 任务标记为 failed，避免僵尸任务。
///
/// **必须同时收 `pending`**：`pending → running` 之间有一个窗口（insert 提交 → 写 running），
/// 进程在这个窗口被杀就会留下一行 `pending`。而 `pending` 没有任何其他路径能推走它：
/// `execute_task` 只在 `create_task` 里 spawn 一次（重启后无人重派），`prune_terminal_tasks`
/// 只删终态。于是它永久停在非终态：列表里与「排队中」不可区分，而 `finalize_task` 未执行
/// → 结果文件永不出现（违反 [`write_result_file`] 的「所有终态必写」契约）。
/// 同仓的 `subagent::recover_stale` 已踩过同一个坑并修成 `IN ('pending','running')`。
///
/// 恢复后**必须补写结果文件**：轮询方按 `<数据目录>/autopilot/<id>.json` 消费，只改 DB 不写
/// 文件时它依旧永久阻塞——这正是本函数要避免的那种「看起来收尾了、其实没有」。
pub async fn recover_stale(state: SharedState) {
    // 先取「将被恢复」的 id：结果文件要按行完整写（只写 id 不够，payload 含 status/error）。
    // 读 id 而不手拼整行：表字段与 [`Task`] 的对应关系只在 `db_get_task` 一处维护，
    // 在这里再拼一遍就是第二份口径（改字段时必有一处漏改）。
    let ids: Vec<String> = match state.db.lock().and_then(|conn| {
        let mut stmt =
            conn.prepare("SELECT id FROM autopilot_tasks WHERE status IN ('pending','running')")?;
        let v = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok::<_, anyhow::Error>(v)
    }) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("autopilot 启动恢复失败（读取）: {e:#}");
            return;
        }
    };
    if ids.is_empty() {
        return;
    }
    let n = state.db.lock().and_then(|conn| {
        conn.execute(
            "UPDATE autopilot_tasks SET status='failed', error='进程重启中断', updated_at=?1 \
             WHERE status IN ('pending','running')",
            rusqlite::params![crate::clock::now_rfc3339()],
        )
        .map_err(anyhow::Error::from)
    });
    match n {
        Ok(n) => {
            tracing::warn!(
                "autopilot 启动恢复：{n} 个 pending/running 任务标记为 failed（进程重启中断）"
            );
            // 补写结果文件（先回读刚改过的行，拿到权威的 status/error）：
            // 轮询方靠它离开阻塞。失败只 warn——不能因此让启动失败。
            let mut written = 0usize;
            for id in &ids {
                if let Ok(Some(task)) = db_get_task(&state.db, id) {
                    if write_result_file(&task).is_ok() {
                        written += 1;
                    }
                }
            }
            tracing::warn!(
                "autopilot 启动恢复：已为 {written}/{} 个任务补写结果文件",
                ids.len()
            );
        }
        Err(e) => tracing::error!("autopilot 启动恢复失败: {e:#}"),
    }
}

// ---------------------------------------------------------------------------
// 结果落盘
// ---------------------------------------------------------------------------

/// 数据目录：复用全局 paths::data_dir（env CODER_DATA_DIR 优先，默认 %APPDATA%\coder）。
fn data_dir() -> std::path::PathBuf {
    crate::paths::data_dir()
}

/// 终态时把结果写到 <data>/autopilot/<task_id>.json，便于外部脚本轮询消费。
///
/// **必须在所有终态调用**（done / failed / cancelled）：早先只在 done 时写，
/// 外部脚本按文档轮询该文件消费结果时，遇到失败/取消任务会**永久阻塞**。
/// payload 含 `status` 与 `error`，轮询方可据此区分成功与失败。
fn write_result_file(task: &Task) -> anyhow::Result<std::path::PathBuf> {
    let dir = data_dir().join("autopilot");
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建 autopilot 结果目录失败: {}", dir.display()))?;
    let path = dir.join(format!("{}.json", task.id));
    let payload = serde_json::json!({
        "task_id": task.id,
        "session_id": task.session_id,
        "status": task.status.as_str(),
        "result": task.result,
        "error": task.error,
        "attempts": task.attempts,
        "finished_at": task.updated_at,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&payload)?)
        .with_context(|| format!("写 autopilot 结果文件失败: {}", path.display()))?;
    Ok(path)
}

/// 终态落盘辅助：更新状态字段 → 保存 DB → 写结果文件（失败仅告警，不影响终态）。
/// 所有终态路径统一走这里，保证「DB 状态」与「结果文件」一致齐备。
fn finalize_task(
    state: &SharedState,
    mut task: Task,
    status: TaskStatus,
    error: Option<String>,
) -> Task {
    task.status = status;
    task.error = error;
    task.updated_at = crate::clock::now_rfc3339();
    if let Err(e) = db_save_task(&state.db, &task) {
        tracing::error!("任务 {} 终态保存失败: {e:#}", task.id);
    }
    if let Err(e) = write_result_file(&task) {
        tracing::warn!("任务 {} 结果落盘失败: {e:#}", task.id);
    }
    task
}

// ---------------------------------------------------------------------------
// 执行闭环（重试 + 退避 + 协作式取消）
// ---------------------------------------------------------------------------

/// 最大尝试次数（含首次）。因此**只会产生 MAX_ATTEMPTS-1 = 2 次重试**，
/// 退避表只能用到前两个元素（见 [`backoff_secs`]）。
const MAX_ATTEMPTS: u32 = 3;
/// 退避表：第 attempt 次失败后、下次重试前的等待秒数（下标 attempt-1），等比 3 倍。
///
/// 长度为 `MAX_ATTEMPTS` 而实际只用得到前 `MAX_ATTEMPTS-1` 项：最后一项是**未来调大
/// MAX_ATTEMPTS 时**的下一档，不写它就得同时改两处。旧注释（「取 5s/15s/45s」）与实际
/// 行为不符，45s 那一档在当前常量下永远用不到。
const BACKOFF_SECS: [u64; 3] = [5, 15, 45];

/// 第 `attempt` 次失败后的退避秒数（`attempt` 从 1 起）。
///
/// 单独一个函数是为了**让越界不可能**：直接 `BACKOFF_SECS[attempt-1]` 在调大
/// `MAX_ATTEMPTS` 而不扩表时就是 panic（后台任务 panic 会被 `execute_task` 兜住记成 failed，
/// 但本进程不该靠那个兜底）。超出表长时取最后一档。
fn backoff_secs(attempt: u32) -> u64 {
    let idx = (attempt.saturating_sub(1) as usize).min(BACKOFF_SECS.len() - 1);
    BACKOFF_SECS[idx]
}

/// 任务是否已被请求取消（协作式：执行循环在尝试间隙轮询）。
fn is_cancelled(db: &Db, task_id: &str) -> bool {
    db_get_task(db, task_id)
        .ok()
        .flatten()
        .is_some_and(|t| t.status == TaskStatus::Cancelled)
}

/// 退避等待，期间每 500ms 轮询一次取消状态；返回 true 表示等待期间被取消。
async fn backoff_with_cancel(db: &Db, task_id: &str, secs: u64) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        if is_cancelled(db, task_id) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    is_cancelled(db, task_id)
}

/// 单任务执行闭环：running → 尝试（最多 3 次，退避重试）→ done / failed / cancelled。
/// 全程持久化状态与 updated_at，供 HTTP 查询与外部脚本观察进度。
async fn run_with_retry(state: SharedState, mut task: Task) -> Task {
    task.status = TaskStatus::Running;
    task.updated_at = crate::clock::now_rfc3339();
    if let Err(e) = db_save_task(&state.db, &task) {
        tracing::error!("任务 {} 状态更新失败: {e:#}", task.id);
    }

    // 创建专属会话，agent 循环的会话历史/消息入库照常工作，前端可回看全过程
    match state.db.create_session(&task.cwd) {
        Ok(s) => {
            task.session_id = Some(s.id);
            task.updated_at = crate::clock::now_rfc3339();
            if let Err(e) = db_save_task(&state.db, &task) {
                tracing::error!("任务 {} 会话关联落库失败: {e:#}", task.id);
            }
        }
        Err(e) => {
            return finalize_task(
                &state,
                task,
                TaskStatus::Failed,
                Some(format!("创建会话失败: {e}")),
            );
        }
    }
    let session_id = task.session_id.clone().unwrap_or_default();

    let runner = match RUNNER.get() {
        Some(r) => Arc::clone(r),
        None => {
            let msg = "autopilot runner 未注册：请由集成者在启动时调用 autopilot::set_runner(...) 注册 agent 执行器";
            return finalize_task(&state, task, TaskStatus::Failed, Some(msg.to_string()));
        }
    };

    let mut last_err = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        // 协作式取消：每次尝试前检查
        if is_cancelled(&state.db, &task.id) {
            tracing::info!("任务 {} 已取消（第 {attempt} 次尝试前）", task.id);
            return finalize_task(&state, task, TaskStatus::Cancelled, None);
        }

        // 重试时给 agent 输入追加一行失败原因，帮助其调整策略
        let input = if attempt == 1 {
            task.input.clone()
        } else {
            format!(
                "{}\n\n(自动重试 第{attempt}次/共{MAX_ATTEMPTS}次，上次失败原因：{last_err})",
                task.input
            )
        };

        task.attempts = attempt;
        task.updated_at = crate::clock::now_rfc3339();
        if let Err(e) = db_save_task(&state.db, &task) {
            tracing::error!("任务 {} 尝试次数落库失败: {e:#}", task.id);
        }
        tracing::info!(
            "任务 {} 开始第 {attempt}/{MAX_ATTEMPTS} 次尝试（会话 {session_id}）",
            task.id
        );

        let started = std::time::Instant::now();
        let outcome = (runner)(state.clone(), session_id.clone(), input).await;
        match outcome {
            Ok(text) if !text.trim().is_empty() => {
                // 尝试执行期间被取消（cancel_task 已把 DB 标 cancelled）：不得以 Done
                // 覆盖终态，否则用户取消被静默吞掉、任务照常完成并写 done 结果文件。
                if is_cancelled(&state.db, &task.id) {
                    tracing::info!("任务 {} 在尝试执行期间被取消，按 cancelled 收尾", task.id);
                    return finalize_task(
                        &state,
                        task,
                        TaskStatus::Cancelled,
                        Some("任务在执行期间被取消".to_string()),
                    );
                }
                // done：结果一并落盘（finalize_task 负责 DB + 结果文件）
                task.result = Some(text);
                tracing::info!(
                    "任务 {} 完成（{attempt} 次尝试，耗时 {}ms）",
                    task.id,
                    started.elapsed().as_millis()
                );
                return finalize_task(&state, task, TaskStatus::Done, None);
            }
            Ok(_) => {
                last_err = "runner 返回了空结果".to_string();
                tracing::warn!(
                    "任务 {} 第 {attempt}/{MAX_ATTEMPTS} 次尝试失败: {last_err}",
                    task.id
                );
            }
            Err(e) => {
                last_err = format!("{e:#}");
                tracing::warn!(
                    "任务 {} 第 {attempt}/{MAX_ATTEMPTS} 次尝试失败: {last_err}",
                    task.id
                );
            }
        }

        // 还有重试机会 → 退避等待（期间可被取消）
        if attempt < MAX_ATTEMPTS {
            let secs = backoff_secs(attempt);
            tracing::info!("任务 {} 将在 {secs}s 后重试", task.id);
            if backoff_with_cancel(&state.db, &task.id, secs).await {
                tracing::info!("任务 {} 已取消（重试等待期间）", task.id);
                return finalize_task(&state, task, TaskStatus::Cancelled, None);
            }
        }
    }

    // 全部尝试失败。但若尝试执行期间已收到取消（DB 已标 cancelled），终态必须是 Cancelled——
    // 与 done 分支同一护栏：取消不得被 failed 覆盖（否则用户取消被静默吞掉、任务被记成失败）。
    if is_cancelled(&state.db, &task.id) {
        tracing::info!("任务 {} 在尝试执行期间被取消，按 cancelled 收尾", task.id);
        return finalize_task(
            &state,
            task,
            TaskStatus::Cancelled,
            Some("任务在执行期间被取消".to_string()),
        );
    }
    let msg = format!("全部 {MAX_ATTEMPTS} 次尝试均失败，最后错误: {last_err}");
    tracing::info!("任务 {} {}", task.id, msg);
    finalize_task(&state, task, TaskStatus::Failed, Some(last_err))
}

/// 后台执行入口：HTTP 提交任务后由 tokio::spawn 调用。
///
/// 整体兜 panic：后台任务若 panic，任务行会永久停在 `running`（外部脚本按
/// `<数据目录>/autopilot/<id>.json` 轮询时会**永久阻塞**），且 `/api/autopilot` 永远
/// 显示「执行中」。捕获后按 `failed` 收尾并写结果文件，让轮询方拿到明确失败。
pub async fn execute_task(state: SharedState, task_id: String) {
    let st = state.clone();
    let tid = task_id.clone();
    use futures_util::FutureExt as _;
    if let Err(panic) = std::panic::AssertUnwindSafe(execute_task_inner(st, tid))
        .catch_unwind()
        .await
    {
        let reason = crate::agent::panic_message(&panic);
        tracing::error!(task = %task_id, "autopilot 任务执行 panic，已按 failed 收尾: {reason}");
        // 尽力把任务与结果文件推进到终态；读不到任务（异常早期）则只告警。
        match db_get_task(&state.db, &task_id) {
            Ok(Some(task)) if !task.status.is_terminal() => {
                finalize_task(
                    &state,
                    task,
                    TaskStatus::Failed,
                    Some(format!("任务执行内部错误（panic）: {reason}")),
                );
            }
            Ok(_) => {}
            Err(e) => tracing::error!(task = %task_id, "panic 收尾时读取任务失败: {e:#}"),
        }
    }
}

async fn execute_task_inner(state: SharedState, task_id: String) {
    let task = match db_get_task(&state.db, &task_id) {
        Ok(Some(t)) => t,
        Ok(None) => {
            tracing::error!("autopilot 任务不存在: {task_id}");
            return;
        }
        Err(e) => {
            tracing::error!("autopilot 任务读取失败: {e:#}");
            return;
        }
    };
    // 防重复执行：仅 pending 任务可进入执行闭环。
    //
    // 这里**不能直接 return**：`create_task` 先 spawn 再返回 JSON，客户端可在那之后立刻取消，
    // 此时任务已是 `cancelled`。直接 return 会绕过 [`finalize_task`]，于是 DB 是终态而
    // 结果文件永不出现（轮询方永久阻塞）——与 [`write_result_file`] 的「所有终态必写」相反。
    // 取消的那一份交给 `finalize_task` 走一遍：它会幂等地重写终态并补文件。
    if task.status != TaskStatus::Pending {
        if task.status == TaskStatus::Cancelled {
            tracing::info!("autopilot 任务 {task_id} 在执行前已被取消，补写终态与结果文件");
            finalize_task(
                &state,
                task,
                TaskStatus::Cancelled,
                Some("任务在执行前被取消".to_string()),
            );
            return;
        }
        tracing::warn!(
            "autopilot 任务 {task_id} 状态为 {}，跳过执行",
            task.status.as_str()
        );
        return;
    }
    run_with_retry(state, task).await;
}

// ---------------------------------------------------------------------------
// HTTP API
// ---------------------------------------------------------------------------

/// axum 0.7 路由（State = SharedState），由集成者 merge 进主路由后 with_state。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/api/autopilot", post(create_task).get(list_tasks_handler))
        .route("/api/autopilot/:id", get(get_task_handler))
        .route("/api/autopilot/:id/cancel", post(cancel_task))
}

#[derive(Deserialize)]
struct CreateTaskReq {
    cwd: String,
    input: String,
}

/// 内部错误统一响应：**不回显内部错误原文**（如 DB 绝对路径 / 锁状态 / SQL 片段），
/// 只给固定文案；详情连同 err_id 落日志，便于关联定位。与 `routes::server_err` 同一策略
/// ——autopilot router 被 merge 进同一个监听 0.0.0.0 的主服务，同网段设备都能看到响应体。
fn internal_error(scope: &str, e: &anyhow::Error) -> Response {
    let err_id = format!(
        "err-{}-{}",
        crate::clock::stamp_millis(),
        TASK_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    tracing::error!(err_id = %err_id, scope = %scope, "autopilot 内部错误: {e:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error": "服务端内部错误", "id": err_id})),
    )
        .into_response()
}

async fn create_task(State(state): State<SharedState>, Json(req): Json<CreateTaskReq>) -> Response {
    let cwd = req.cwd.trim().to_string();
    let input = req.input.trim().to_string();
    if cwd.is_empty() || input.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "cwd 与 input 均不能为空"})),
        )
            .into_response();
    }
    if !std::path::Path::new(&cwd).is_dir() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": format!("工作目录不存在: {cwd}")})),
        )
            .into_response();
    }
    let task = Task::pending(cwd, input);
    if let Err(e) = ensure_schema(&state.db).and_then(|_| db_insert_task(&state.db, &task)) {
        return internal_error("create_task", &e);
    }
    if !has_runner() {
        tracing::warn!(
            "已接受 autopilot 任务 {}，但 runner 尚未注册，执行时将直接失败",
            task.id
        );
    }
    // 立即后台执行，接口同步返回任务 JSON 供轮询
    let state2 = state.clone();
    let task_id = task.id.clone();
    tokio::spawn(async move { execute_task(state2, task_id).await });
    tracing::info!("autopilot 任务已入队: {} (cwd={})", task.id, task.cwd);
    Json(task).into_response()
}

async fn list_tasks_handler(State(state): State<SharedState>) -> Response {
    match db_list_tasks(&state.db) {
        Ok(tasks) => Json(tasks).into_response(),
        Err(e) => internal_error("list_tasks", &e),
    }
}

async fn get_task_handler(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match db_get_task(&state.db, &id) {
        Ok(Some(t)) => Json(t).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": format!("任务不存在: {id}")})),
        )
            .into_response(),
        Err(e) => internal_error("get_task", &e),
    }
}

/// 协作式取消：仅 pending/running 任务可标记 cancelled；
/// 执行循环在尝试间隙（含退避等待期）轮询到后立即终止并落库。
async fn cancel_task(State(state): State<SharedState>, AxumPath(id): AxumPath<String>) -> Response {
    let mut task = match db_get_task(&state.db, &id) {
        Ok(Some(t)) => t,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"error": format!("任务不存在: {id}")})),
            )
                .into_response()
        }
        Err(e) => return internal_error("cancel_task_read", &e),
    };
    if task.status.is_terminal() {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!("任务已处于终态 {}，无法取消", task.status.as_str())
            })),
        )
            .into_response();
    }
    task.status = TaskStatus::Cancelled;
    task.updated_at = crate::clock::now_rfc3339();
    if let Err(e) = db_save_task(&state.db, &task) {
        return internal_error("cancel_task_save", &e);
    }
    // 把取消**透传给真正的 agent run**：只改任务状态时，端点已回「已取消」而 agent 仍在
    // 改工作区，且它最终写回的结果会在 cancelled 之后——用户看到「取消了但文件还是被改了」。
    // 与 subagent 的取消端点同一手法（`runs.request_cancel`）：先置 DB（协作式检查靠它）
    // 再请求取消，不依赖两者顺序——取消信号是幂等的。
    let mut run_cancelled = false;
    if let Some(sid) = task.session_id.as_deref() {
        if let Some(active) = state.runs.active_run_for_session(sid) {
            run_cancelled = state.runs.request_cancel(&active);
        }
    }
    tracing::info!(
        run_cancelled,
        "autopilot 任务 {id} 已标记为 cancelled（等待执行循环响应）"
    );
    Json(serde_json::json!({
        "ok": true,
        "task": task,
        // 是否真的找到并打断了底层 run：为 false 时执行循环只能在**尝试间隙**响应，
        // 当前这次尝试会跑完。如实回显，不让调用方以为「立即停了」。
        "run_cancelled": run_cancelled,
    }))
    .into_response()
}

// ---------------------------------------------------------------------------
// Headless CLI（print 模式：单次执行闭环，同步等待结果，返回退出码）
// ---------------------------------------------------------------------------

/// headless 单任务全流程：不走队列、不 spawn，直接执行 + 重试直到终态。
/// 成功：最终结果 println! 到 stdout，返回 0；失败：错误 println! 到 stderr，返回 1。
///
/// panic 隔离与 [`execute_task`] 同理由：CLI 是「跑一次就退出」的形态，若执行 panic，
/// `run_with_retry` 的终态收尾会被跳过，任务行停在 running 且不写结果文件——外部脚本
/// 按结果文件轮询时会永久阻塞。这里兜住后统一按失败返回退出码 1。
///
/// 兜住 panic 必须**同时**把任务推到终态并写结果文件（与 `execute_task` 同一口径）：
/// 只 eprintln + 返回 1 时，任务行仍是 running、结果文件仍不存在，而这个进程马上就要退出——
/// 下一次启动才会由 [`recover_stale`] 收尾，中间那段时间轮询方一直阻塞。
pub async fn run_headless(state: SharedState, cwd: String, input: String) -> i32 {
    // 任务 id 在 inner 里生成，panic 时拿不到它；改在外部持有，兜底分支才能定位到那一行。
    let task_id = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let tid = task_id.clone();
    let st = state.clone();
    use futures_util::FutureExt as _;
    let res = std::panic::AssertUnwindSafe(run_headless_inner(st, cwd, input, task_id.clone()))
        .catch_unwind()
        .await;
    match res {
        Ok(code) => code,
        Err(panic) => {
            let reason = crate::agent::panic_message(&panic);
            tracing::error!("headless 执行 panic: {reason}");
            eprintln!("错误: 执行过程中发生内部错误（panic）: {reason}");
            let id = tid.lock().ok().and_then(|g| g.clone());
            if let Some(id) = id {
                match db_get_task(&state.db, &id) {
                    Ok(Some(task)) if !task.status.is_terminal() => {
                        finalize_task(
                            &state,
                            task,
                            TaskStatus::Failed,
                            Some(format!("任务执行内部错误（panic）: {reason}")),
                        );
                    }
                    Ok(_) => {}
                    Err(e) => tracing::error!("headless panic 收尾时读取任务失败: {e:#}"),
                }
            }
            1
        }
    }
}

async fn run_headless_inner(
    state: SharedState,
    cwd: String,
    input: String,
    task_id: std::sync::Arc<std::sync::Mutex<Option<String>>>,
) -> i32 {
    let cwd = cwd.trim().to_string();
    let input = input.trim().to_string();
    if cwd.is_empty() || input.is_empty() {
        eprintln!("错误: --cwd 与 --input 均不能为空");
        return 1;
    }
    if !std::path::Path::new(&cwd).is_dir() {
        eprintln!("错误: 工作目录不存在: {cwd}");
        return 1;
    }
    if !has_runner() {
        eprintln!("错误: autopilot runner 未注册，无法执行任务");
        return 1;
    }

    let task = Task::pending(cwd, input);
    if let Err(e) = ensure_schema(&state.db).and_then(|_| db_insert_task(&state.db, &task)) {
        eprintln!("错误: 任务创建失败: {e:#}");
        return 1;
    }
    // 落库成功后才登记 id：panic 兜底分支据此定位任务行。
    if let Ok(mut g) = task_id.lock() {
        *g = Some(task.id.clone());
    }

    let finished = run_with_retry(state, task).await;
    match finished.status {
        TaskStatus::Done => {
            println!("{}", finished.result.as_deref().unwrap_or_default());
            0
        }
        TaskStatus::Cancelled => {
            eprintln!("错误: 任务已取消");
            1
        }
        _ => {
            eprintln!(
                "错误: 任务执行失败（{} 次尝试）: {}",
                finished.attempts,
                finished.error.as_deref().unwrap_or("未知错误")
            );
            1
        }
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
