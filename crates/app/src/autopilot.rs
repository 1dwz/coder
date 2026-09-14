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
use chrono::Local;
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

static TASK_SEQ: AtomicU64 = AtomicU64::new(0);

fn now() -> String {
    Local::now().to_rfc3339()
}

/// 任务 id：时间戳（含毫秒）+ 进程内单调序号，保证唯一且可读。
fn new_task_id() -> String {
    let seq = TASK_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("ap-{}-{seq:04}", Local::now().format("%Y%m%d-%H%M%S%3f"))
}

// ---------------------------------------------------------------------------
// 持久层（自建 autopilot_tasks 表，不改动 db.rs）
// ---------------------------------------------------------------------------

/// PoisonError 持有非 Send 的 MutexGuard，不能直接 `?` 进 anyhow（参考 db.rs 的写法转成纯错误）。
fn db_lock(db: &Db) -> anyhow::Result<std::sync::MutexGuard<'_, rusqlite::Connection>> {
    db.0.lock()
        .map_err(|_| anyhow::anyhow!("数据库连接锁已中毒"))
}

/// 创建 autopilot_tasks 表（幂等）。集成者应在启动时调用一次；
/// HTTP/CLI 入口也会防御性调用（CREATE TABLE IF NOT EXISTS 开销可忽略）。
pub fn ensure_schema(db: &Db) -> anyhow::Result<()> {
    let conn = db_lock(db)?;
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
    db_lock(db)?.execute(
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
    db_lock(db)?.execute(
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
    let conn = db_lock(db)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLS} FROM autopilot_tasks WHERE id=?1"
    ))?;
    let mut rows = stmt.query_map([id], row_to_task)?;
    Ok(rows.next().transpose()?)
}

/// 任务列表，created_at 倒序，限 100 条。
pub fn db_list_tasks(db: &Db) -> anyhow::Result<Vec<Task>> {
    let conn = db_lock(db)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLS} FROM autopilot_tasks ORDER BY created_at DESC LIMIT 100"
    ))?;
    let rows = stmt.query_map([], row_to_task)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// 启动恢复：把上次进程中断遗留的 running 任务标记为 failed，避免僵尸任务。
pub async fn recover_stale(state: SharedState) {
    let n = db_lock(&state.db).and_then(|conn| {
        conn.execute(
            "UPDATE autopilot_tasks SET status='failed', error='进程重启中断', updated_at=?1 WHERE status='running'",
            rusqlite::params![now()],
        )
        .map_err(anyhow::Error::from)
    });
    match n {
        Ok(0) => {}
        Ok(n) => {
            tracing::warn!("autopilot 启动恢复：{n} 个 running 任务标记为 failed（进程重启中断）")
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
    task.updated_at = now();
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

/// 最大尝试次数（含首次）。重试退避取 5s/15s/45s：固定表驱动，等比 3 倍指数增长。
const MAX_ATTEMPTS: u32 = 3;
/// 退避表：第 attempt 次失败后、下次重试前的等待秒数（下标 attempt-1）。
const BACKOFF_SECS: [u64; 3] = [5, 15, 45];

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
    task.updated_at = now();
    if let Err(e) = db_save_task(&state.db, &task) {
        tracing::error!("任务 {} 状态更新失败: {e:#}", task.id);
    }

    // 创建专属会话，agent 循环的会话历史/消息入库照常工作，前端可回看全过程
    match state.db.create_session(&task.cwd) {
        Ok(s) => {
            task.session_id = Some(s.id);
            task.updated_at = now();
            let _ = db_save_task(&state.db, &task);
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
        task.updated_at = now();
        let _ = db_save_task(&state.db, &task);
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
            let secs = BACKOFF_SECS[(attempt - 1) as usize];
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
pub async fn execute_task(state: SharedState, task_id: String) {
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
    // 防重复执行：仅 pending 任务可进入执行闭环
    if task.status != TaskStatus::Pending {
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
        Local::now().format("%Y%m%d%H%M%S%3f"),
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
    let ts = now();
    let task = Task {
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
    };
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
    task.updated_at = now();
    if let Err(e) = db_save_task(&state.db, &task) {
        return internal_error("cancel_task_save", &e);
    }
    tracing::info!("autopilot 任务 {id} 已标记为 cancelled（等待执行循环响应）");
    Json(task).into_response()
}

// ---------------------------------------------------------------------------
// Headless CLI（print 模式：单次执行闭环，同步等待结果，返回退出码）
// ---------------------------------------------------------------------------

/// headless 单任务全流程：不走队列、不 spawn，直接执行 + 重试直到终态。
/// 成功：最终结果 println! 到 stdout，返回 0；失败：错误 println! 到 stderr，返回 1。
pub async fn run_headless(state: SharedState, cwd: String, input: String) -> i32 {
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

    let ts = now();
    let task = Task {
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
    };
    if let Err(e) = ensure_schema(&state.db).and_then(|_| db_insert_task(&state.db, &task)) {
        eprintln!("错误: 任务创建失败: {e:#}");
        return 1;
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
mod tests {
    use super::*;

    #[test]
    fn task_status_serde_roundtrip() {
        for st in [
            TaskStatus::Pending,
            TaskStatus::Running,
            TaskStatus::Done,
            TaskStatus::Failed,
            TaskStatus::Cancelled,
        ] {
            let json = serde_json::to_string(&st).unwrap();
            // serde rename_all = "snake_case" → 小写形式
            assert_eq!(json, format!("\"{}\"", st.as_str()));
            let back: TaskStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(back, st);
        }
        // 未知字符串回落 pending（from_db 行为）
        assert_eq!(TaskStatus::from_db("bogus"), TaskStatus::Pending);
        // 终态判定
        assert!(TaskStatus::Done.is_terminal());
        assert!(TaskStatus::Failed.is_terminal());
        assert!(TaskStatus::Cancelled.is_terminal());
        assert!(!TaskStatus::Running.is_terminal());
    }

    #[test]
    fn task_crud_roundtrip() {
        let dir = std::env::temp_dir().join("coder-test-autopilot");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        ensure_schema(&db).unwrap();
        // 幂等：重复建表不报错
        ensure_schema(&db).unwrap();

        // insert → get
        let ts = now();
        let task = Task {
            id: "ap-test-0001".into(),
            cwd: r"D:\tmp\demo".into(),
            input: "整理文档".into(),
            status: TaskStatus::Pending,
            result: None,
            error: None,
            session_id: None,
            attempts: 0,
            created_at: ts.clone(),
            updated_at: ts,
        };
        db_insert_task(&db, &task).unwrap();
        let got = db_get_task(&db, &task.id).unwrap().unwrap();
        assert_eq!(got.id, task.id);
        assert_eq!(got.cwd, task.cwd);
        assert_eq!(got.input, task.input);
        assert_eq!(got.status, TaskStatus::Pending);
        assert_eq!(got.attempts, 0);

        // save → 状态流转 pending → running → done（含 result / attempts / session_id）
        let mut t = got;
        t.status = TaskStatus::Running;
        t.session_id = Some("sess-1".into());
        t.attempts = 1;
        t.updated_at = now();
        db_save_task(&db, &t).unwrap();
        let mut t = db_get_task(&db, &task.id).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Running);
        assert_eq!(t.session_id.as_deref(), Some("sess-1"));
        assert_eq!(t.attempts, 1);

        t.status = TaskStatus::Done;
        t.result = Some("全部完成".into());
        t.updated_at = now();
        db_save_task(&db, &t).unwrap();
        let t = db_get_task(&db, &task.id).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Done);
        assert_eq!(t.result.as_deref(), Some("全部完成"));

        // list：新任务 created_at 更晚，应排在前面
        let ts2 = now();
        let t2 = Task {
            id: "ap-test-0002".into(),
            cwd: r"D:\tmp\demo2".into(),
            input: "第二个任务".into(),
            status: TaskStatus::Pending,
            result: None,
            error: None,
            session_id: None,
            attempts: 0,
            created_at: ts2.clone(),
            updated_at: ts2,
        };
        db_insert_task(&db, &t2).unwrap();
        let list = db_list_tasks(&db).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "ap-test-0002");

        // 不存在的任务返回 None
        assert!(db_get_task(&db, "no-such-task").unwrap().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 终态（含 failed/cancelled）都必须产出结果文件——外部脚本靠轮询该文件消费结果，
    /// 旧实现只在 done 时写，失败/取消会让轮询方永久阻塞。
    /// payload 含 status / error / attempts，轮询方可区分成功与失败。
    #[test]
    fn 失败与取消任务也写结果文件() {
        // 用 CODER_DATA_DIR 把数据目录指向临时目录（write_result_file 走 paths::data_dir）。
        // env 是进程级全局：与其他改动 CODER_DATA_DIR 的测试（identity/agents，
        // 均持 paths::ENV_LOCK）并行时会互相踩踏（set/remove 竞态导致读到别人的目录），
        // 必须持 ENV_LOCK 串行化。旧注释声称串行但未加锁——全量并行跑时偶发 FAIL。
        // 测试专用：故意跨 await 持锁，串行化整个用例（含异步执行段）。
        // 生产代码不持此锁，故不影响 runtime。
        let _guard = crate::paths::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_DATA_DIR").ok();
        let data =
            std::env::temp_dir().join(format!("coder-autopilot-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::env::set_var("CODER_DATA_DIR", &data);
        let ts = now();
        let mk = |id: &str, status: TaskStatus, result: Option<&str>, error: Option<&str>| Task {
            id: id.into(),
            cwd: r"D:\tmp\demo".into(),
            input: "x".into(),
            status,
            result: result.map(String::from),
            error: error.map(String::from),
            session_id: None,
            attempts: 2,
            created_at: ts.clone(),
            updated_at: ts.clone(),
        };

        // failed：必须写文件且 error 存在
        let failed = mk(
            "t-failed",
            TaskStatus::Failed,
            None,
            Some("全部 3 次尝试均失败"),
        );
        let p = write_result_file(&failed).expect("failed 也应写结果文件");
        let f: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(f["status"], "failed", "结果文件应含 status=failed: {f}");
        assert_eq!(f["error"], "全部 3 次尝试均失败", "应含 error: {f}");
        assert_eq!(f["attempts"], 2);

        // cancelled：同样写文件
        let cancelled = mk("t-cancel", TaskStatus::Cancelled, None, None);
        let p2 = write_result_file(&cancelled).expect("cancelled 也应写结果文件");
        let f2: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p2).unwrap()).unwrap();
        assert_eq!(f2["status"], "cancelled");

        // done：result 落盘 + status 并存
        let done = mk("t-done", TaskStatus::Done, Some("完成啦"), None);
        let p3 = write_result_file(&done).expect("done 写结果文件");
        let f3: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p3).unwrap()).unwrap();
        assert_eq!(f3["status"], "done");
        assert_eq!(f3["result"], "完成啦");

        match prev {
            Some(v) => std::env::set_var("CODER_DATA_DIR", v),
            None => std::env::remove_var("CODER_DATA_DIR"),
        }
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 内部错误响应不得回显内部错误原文（DB 路径 / 锁状态 / SQL 片段）。
    ///
    /// 与 `routes::server_err` 同一策略：autopilot 路由被 merge 进监听 0.0.0.0 的主服务，
    /// 同网段设备都能看到响应体；泄露内部细节既是信息泄露，也让错误文案随实现漂移。
    #[tokio::test]
    async fn 内部错误响应不回显原文() {
        use axum::body::to_bytes;
        let e = anyhow::anyhow!("数据库连接锁已中毒");
        let resp = internal_error("test_scope", &e);
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"], "服务端内部错误");
        let dumped = v.to_string();
        assert!(!dumped.contains("中毒"), "不得回显内部错误原文: {dumped}");
        // 带可关联的 id（便于在日志里定位同一次错误）
        assert!(
            v["id"].as_str().is_some_and(|s| s.starts_with("err-")),
            "应带 err_id: {dumped}"
        );
    }

    /// 回归护栏（§94）：尝试执行期间取消到达（DB 已标 cancelled、runner 仍返回成功
    /// 文本）时，终态必须是 Cancelled——不得被 Done 覆盖（旧实现静默吞掉用户取消，
    /// 任务照常完成并写 done 结果文件）。
    // 见上方说明：测试串行化需要跨 await 持 std Mutex。
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn 取消竞态_执行中取消不被done覆盖() {
        // 测试专用：故意跨 await 持锁，串行化整个用例（含异步执行段）。
        // 生产代码不持此锁，故不影响 runtime。
        let _guard = crate::paths::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_DATA_DIR").ok();
        let data =
            std::env::temp_dir().join(format!("coder-auto-cancelrace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::env::set_var("CODER_DATA_DIR", &data);

        let db = Db::open(&data).unwrap();
        ensure_schema(&db).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&data)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &data,
                crate::llm::build_client(),
            )),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let ts = now();
        let task = Task {
            id: "ap-cancelrace".into(),
            cwd: r"D:\tmp\demo".into(),
            input: "x".into(),
            status: TaskStatus::Pending,
            result: None,
            error: None,
            session_id: None,
            attempts: 0,
            created_at: ts.clone(),
            updated_at: ts,
        };
        db_insert_task(&db, &task).unwrap();

        let runner_db = db.clone();
        set_runner(std::sync::Arc::new(move |_state, _session_id, input| {
            let db = runner_db.clone();
            Box::pin(async move {
                // 模拟 cancel_task 在尝试执行期间把 DB 标 cancelled，然后 runner 返回。
                // 按 input 区分：FAIL-ME 走失败路径（验证 failed 不得覆盖 cancelled），
                // 其余走成功路径（验证 done 不得覆盖 cancelled）。复用同一 runner，
                // 因为 RUNNER 是 OnceLock、进程内只生效一次，不能注册两次。
                let cancel_one = |id: &str| {
                    if let Some(mut t) = db_get_task(&db, id).unwrap() {
                        t.status = TaskStatus::Cancelled;
                        t.updated_at = now();
                        let _ = db_save_task(&db, &t);
                    }
                };
                if input.contains("FAIL-ME") {
                    cancel_one("ap-cancelrace-fail");
                    return Err::<String, anyhow::Error>(anyhow::anyhow!("模拟执行失败"));
                }
                cancel_one("ap-cancelrace");
                Ok::<_, anyhow::Error>("runner 返回的成功文本".into())
            })
        }));

        let finished = run_with_retry(state.clone(), task).await;
        assert_eq!(
            finished.status,
            TaskStatus::Cancelled,
            "执行中取消不得被 Done 覆盖: {:?}",
            finished.status
        );

        // 失败路径同样不得覆盖取消（旧实现：失败路径以 failed 覆盖 cancelled）
        let ts2 = now();
        let task2 = Task {
            id: "ap-cancelrace-fail".into(),
            cwd: r"D:\tmp\demo".into(),
            input: "FAIL-ME".into(),
            status: TaskStatus::Pending,
            result: None,
            error: None,
            session_id: None,
            attempts: 0,
            created_at: ts2.clone(),
            updated_at: ts2,
        };
        db_insert_task(&db, &task2).unwrap();
        let finished2 = run_with_retry(state, task2).await;
        assert_eq!(
            finished2.status,
            TaskStatus::Cancelled,
            "执行中取消不得被 failed 覆盖: {:?}",
            finished2.status
        );

        match prev {
            Some(v) => std::env::set_var("CODER_DATA_DIR", v),
            None => std::env::remove_var("CODER_DATA_DIR"),
        }
        let _ = std::fs::remove_dir_all(&data);
    }
}
