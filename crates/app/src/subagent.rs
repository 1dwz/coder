//! 子代理（Subagent）：主 agent 通过内置工具 `spawn_subagent` 把可并行的独立子任务
//! 派发给独立子代理执行——每个子代理拥有独立子会话与完整工具集，执行结果回填主会话，
//! 全程无人值守。
//!
//! agent 循环经 [`SubagentRunner`] 解耦：本模块不直接依赖 `agent::run_chat`，
//! 由集成者把「无 SSE 通道也能跑」的 agent 入口包装成 runner 注册进来（模式与 autopilot 一致）。
//!
//! # 主 agent 怎么调（工具视角）
//!
//! 主 agent 的 LLM 决策到需要并行/独立子任务时（探索目录、调研代码、批量处理等），
//! 调用内置工具 `spawn_subagent`，参数形如：
//!
//! ```json
//! {
//!   "tasks": [
//!     {
//!       "name": "代码调研员",
//!       "description": "梳理 crates/app/src 下各模块职责与依赖关系",
//!       "task": "完整任务描述：目标 / 验收标准 / 工作目录相对路径说明……"
//!     }
//!   ]
//! }
//! ```
//!
//! 工具返回 JSON 总览：`{"ok": bool, "results": [{run_id, name, status, session_id, result|error}]}`，
//! 该文本会作为 tool result 回填主会话，主 agent 据此继续决策与汇总。
//!
//! # 无人值守联动（全自动闭环）
//!
//! autopilot 主任务 → autopilot runner 调用 agent 循环 → 主 agent 派发 `spawn_subagent`
//! → 子代理在独立子会话中执行（并发上限 5，失败自动重试 3 次，退避 3s/9s）
//! → 结果回填主会话 → 主 agent 汇总 → autopilot 落盘退出。全链路无需人工介入。
//!
//! # 查看记录（由集成者把本模块 router() merge 进主路由）
//!
//! ```text
//! curl "http://127.0.0.1:3000/api/subagents"                    # 最近 100 条
//! curl "http://127.0.0.1:3000/api/subagents?parent_session_id=<会话id>"  # 按主会话过滤
//! curl "http://127.0.0.1:3000/api/subagents/<run_id>"           # 单条详情
//! ```
//!
//! # 集成者接入清单
//!
//! 1. 启动时调用 [`ensure_schema`] 建表；
//! 2. 调用 [`recover_stale`] 把进程重启遗留的 running 记录标记为 failed；
//! 3. 注册 runner：`subagent::set_runner(Arc::new(|state, session_id, task| Box::pin(async move { ... })))`，
//!    内部可复用 `agent::run_chat`（传入被丢弃的 SSE 通道）；
//! 4. `routes::router(...).merge(subagent::router().with_state(state))` 挂载 API；
//! 5. agent.rs 工具分发处接入：`tool_name == subagent::TOOL_NAME` 时调用
//!    `subagent::parse_args(&args)` → `subagent::execute(...)`，把返回 JSON 序列化为 tool result；
//!    若需实时进度，可把 `mpsc::Sender<SubagentEvent>` 经 `on_event` 传入并在集成层转成 SSE 事件。

use crate::text::truncate_bytes_with_note;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Context;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::Local;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::db::Db;
use crate::llm::ToolSchema;
use crate::state::SharedState;

// ---------------------------------------------------------------------------
// Agent runner 解耦
// ---------------------------------------------------------------------------

/// 子代理执行器签名：入参 (state, 子会话id, task 任务全文)，返回最终文本（None 视为失败）。
/// 由集成者包装 agent 循环（如 `agent::run_chat` + 丢弃型 SSE 通道）后注册。
pub type SubagentRunner = Arc<
    dyn Fn(SharedState, String, String, Option<String>) -> BoxFuture<'static, Option<String>>
        + Send
        + Sync,
>;

static RUNNER: OnceLock<SubagentRunner> = OnceLock::new();

/// 注册子代理执行器（进程生命周期内只生效一次，重复注册仅打日志忽略）。
pub fn set_runner(r: SubagentRunner) {
    if RUNNER.set(r).is_err() {
        tracing::warn!("subagent runner 重复注册，已忽略（进程内仅允许注册一次）");
    }
}

/// 覆盖已注册的 runner（测试专用）。
///
/// 存在的理由：`set_runner` 是 `OnceLock` 一次性的（这是生产语义，防止集成者重复注册
/// 互相覆盖），但同一进程内的多个测试都需要各自控制 runner 行为——有的要失败以验证
/// 重试退避，有的要成功以验证 Start 事件。若测试也用 `set_runner`，先跑的那个会独占
/// 注册位，其余测试的行为就被前一个用例的 runner 决定了（测试间隐式耦合、结果取决于
/// 执行顺序）。故在测试态开放覆盖入口，与 `set_backoff` 同一手法。
#[cfg(test)]
fn set_runner_override(r: SubagentRunner) {
    match TEST_RUNNER.get() {
        Some(slot) => *slot.lock().unwrap() = Some(r),
        None => {
            let _ = TEST_RUNNER.set(std::sync::Mutex::new(Some(r)));
        }
    }
}

#[cfg(test)]
static TEST_RUNNER: OnceLock<std::sync::Mutex<Option<SubagentRunner>>> = OnceLock::new();

/// 串行化「需要自定义 runner 行为」的测试。
///
/// 存在的理由：`TEST_RUNNER` 是进程级单例（runner 签名决定了无法按调用点注入），
/// 而 Rust 测试默认并行跑。若两个用例各自覆盖 runner，后覆盖的那个会在前者的执行
/// 中途把 runner 换掉——前者的断言（如「A 首次失败后进入退避」）就变成看运气。
/// 这不是理论问题：`重试退避不占用并发槽` 与 `start事件携带职责与参数问题` 曾因此
/// 出现「单跑通过、全量失败」。故凡设置 runner 的用例都必须持此锁。
///
/// 用 `tokio::sync::Mutex` 而非 `std::sync::Mutex`：测试体是 async，守卫必然跨
/// `await` 持有，std 版会触发 `await_holding_lock` lint（本项目要求零警告）。
#[cfg(test)]
async fn runner_test_guard() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

/// 取当前生效的 runner：测试态优先取可覆盖的 TEST_RUNNER，否则用进程级注册的 RUNNER。
fn current_runner() -> Option<SubagentRunner> {
    #[cfg(test)]
    if let Some(Some(r)) = TEST_RUNNER.get().and_then(|s| s.lock().ok().map(|g| g.clone())) {
        return Some(r);
    }
    RUNNER.get().map(Arc::clone)
}

/// runner 是否已注册。未注册时派发的任务会直接 failed 并记录明确错误。
pub fn has_runner() -> bool {
    current_runner().is_some()
}

// ---------------------------------------------------------------------------
// 数据模型
// ---------------------------------------------------------------------------

/// 运行状态机：pending → running → done / failed。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunStatus::Pending => "pending",
            RunStatus::Running => "running",
            RunStatus::Done => "done",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
        }
    }

    fn from_db(s: &str) -> Self {
        match s {
            "running" => RunStatus::Running,
            "done" => RunStatus::Done,
            "failed" => RunStatus::Failed,
            "cancelled" => RunStatus::Cancelled,
            _ => RunStatus::Pending,
        }
    }
}

/// 一条子代理运行记录（对应 subagent_runs 表一行）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentRun {
    pub id: String,
    pub parent_session_id: String,
    /// 主任务 run，用于跨进程恢复时精确归属子任务批次。
    pub parent_run_id: Option<String>,
    /// 发起本批子任务的父 tool call id。
    pub parent_tool_call_id: Option<String>,
    /// tasks 数组中的稳定位置。
    pub task_index: Option<usize>,
    pub name: String,
    pub task: String,
    pub status: RunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub attempts: u32,
    /// 前几次尝试的失败原因（第 n 次失败追加一条；成功/终态后保留）。
    /// 用于事后判断「瞬时失败后恢复」还是「反复失败勉强成功」——仅凭 attempts>1 无法区分。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retry_history: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// 单个子任务（工具入参 tasks 数组的一项）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubTask {
    /// 子代理名称（用于子会话标题与结果标识）
    pub name: String,
    /// 一句话职责
    pub description: String,
    /// 完整任务描述（目标 / 验收标准 / 工作目录相对路径说明）
    pub task: String,
    /// 可选：子代理**类型**（子代理定义 registry 中的类型名，如 `general`/`research`/自定义）。
    /// 指定后子代理会带上该类型的系统指令运行；留空默认 `general`（通用子代理）。
    pub agent: Option<String>,
    /// 解析该子任务时发现的问题（字段缺失/类型不符被忽略）。空表示参数齐备。
    ///
    /// 存在的理由：模型常漏传或漏写字段，而**缺失是静默的**——`agent` 缺失会回落默认
    /// 类型、多余字段被 serde 忽略，用户从结果上完全看不出「模型少写了东西」。
    /// 因此把问题随任务一起带下去，由前端在卡片上如实展示。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl SubTask {
    /// 生效的子代理类型名（未指定时回落内置 `general`）。
    pub fn effective_agent(&self) -> &str {
        self.agent
            .as_deref()
            .filter(|a| !a.trim().is_empty())
            .unwrap_or(crate::agents::BUILTIN_GENERAL)
    }

    /// 模型是否显式传了 `agent`（区分「遗漏」与「明确选 general」）。
    pub fn agent_explicit(&self) -> bool {
        self.agent
            .as_deref()
            .is_some_and(|a| !a.trim().is_empty())
    }
}

/// 执行进度事件（集成者可转成 SSE 事件推给前端）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SubagentEvent {
    /// 子代理开始执行（session_id 为该子代理的子会话，前端据此订阅其工具调用事件流）
    Start {
        run_id: String,
        name: String,
        /// 一句话职责（`tasks[].description`）。前端卡片据此展示「这个子任务要做什么」，
        /// 而不是只显示英文 slug 形式的 `name`。
        description: String,
        /// 实际生效的子代理类型名（未指定时为内置 `general`）。
        agent: String,
        /// 模型是否**显式**传了 `agent`。false 表示参数遗漏、回落到默认类型——
        /// 前端据此把「模型没写」与「模型明确选了 general」区分开，不得混为一种显示。
        agent_explicit: bool,
        /// 该子任务解析时发现的问题（缺字段/类型不符被忽略等），空表示参数齐备。
        warnings: Vec<String>,
        task: String,
        session_id: String,
    },
    /// 子代理到达终态（done / failed）
    Done {
        run_id: String,
        name: String,
        status: String,
        summary: String,
    },
}

/// 事件通道类型：执行器在每个任务 Start/Done 时非阻塞 try_send。
pub type SubagentEventTx = tokio::sync::mpsc::Sender<SubagentEvent>;

static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

fn now() -> String {
    Local::now().to_rfc3339()
}

/// 运行 id：时间戳（含毫秒）+ 进程内单调序号，保证唯一且可读。
fn new_run_id() -> String {
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("sa-{}-{seq:04}", Local::now().format("%Y%m%d-%H%M%S%3f"))
}

// ---------------------------------------------------------------------------
// 持久层（自建 subagent_runs 表，不改动 db.rs）
// ---------------------------------------------------------------------------

/// PoisonError 持有非 Send 的 MutexGuard，不能直接 `?` 进 anyhow（参考 db.rs 的写法转成纯错误）。
fn db_lock(db: &Db) -> anyhow::Result<std::sync::MutexGuard<'_, rusqlite::Connection>> {
    db.0.lock()
        .map_err(|_| anyhow::anyhow!("数据库连接锁已中毒"))
}

/// 创建 subagent_runs 表（幂等）。集成者应在启动时调用一次；
/// execute 入口也会防御性调用（CREATE TABLE IF NOT EXISTS 开销可忽略）。
pub fn ensure_schema(db: &Db) -> anyhow::Result<()> {
    let conn = db_lock(db)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS subagent_runs(
            id TEXT PRIMARY KEY,
            parent_session_id TEXT NOT NULL,
            parent_run_id TEXT,
            parent_tool_call_id TEXT,
            task_index INTEGER,
            name TEXT NOT NULL,
            task TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            result TEXT,
            error TEXT,
            session_id TEXT,
            attempts INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_subagent_runs_parent
            ON subagent_runs(parent_session_id);",
    )?;
    for column in [
        "parent_run_id TEXT",
        "parent_tool_call_id TEXT",
        "task_index INTEGER",
    ] {
        if let Err(e) =
            conn.execute_batch(&format!("ALTER TABLE subagent_runs ADD COLUMN {column};"))
        {
            if !e.to_string().contains("duplicate column name") {
                return Err(e.into());
            }
        }
    }
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_subagent_runs_parent_task
         ON subagent_runs(parent_run_id, parent_tool_call_id, task_index)
         WHERE parent_run_id IS NOT NULL AND parent_tool_call_id IS NOT NULL AND task_index IS NOT NULL;"
    )?;
    Ok(())
}

fn db_insert_run(db: &Db, r: &SubagentRun) -> anyhow::Result<()> {
    db_lock(db)?.execute(
        "INSERT INTO subagent_runs(id, parent_session_id, parent_run_id, parent_tool_call_id, task_index, name, task, status, result, error, session_id, attempts, created_at, updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        rusqlite::params![
            r.id,
            r.parent_session_id,
            r.parent_run_id,
            r.parent_tool_call_id,
            r.task_index.map(|v| v as i64),
            r.name,
            r.task,
            r.status.as_str(),
            r.result,
            r.error,
            r.session_id,
            r.attempts,
            r.created_at,
            r.updated_at
        ],
    )?;
    Ok(())
}

/// 全量回写运行记录的可变字段（status/result/error/session_id/attempts/updated_at）。
fn db_save_run(db: &Db, r: &SubagentRun) -> anyhow::Result<()> {
    db_lock(db)?.execute(
        "UPDATE subagent_runs SET status=?2, result=?3, error=?4, session_id=?5, attempts=?6, updated_at=?7 WHERE id=?1",
        rusqlite::params![
            r.id,
            r.status.as_str(),
            r.result,
            r.error,
            r.session_id,
            r.attempts,
            r.updated_at
        ],
    )?;
    Ok(())
}

const RUN_COLS: &str = "id, parent_session_id, parent_run_id, parent_tool_call_id, task_index, name, task, status, result, error, session_id, attempts, created_at, updated_at";

fn row_to_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<SubagentRun> {
    Ok(SubagentRun {
        id: r.get(0)?,
        parent_session_id: r.get(1)?,
        parent_run_id: r.get::<_, Option<String>>(2)?,
        parent_tool_call_id: r.get::<_, Option<String>>(3)?,
        task_index: r.get::<_, Option<i64>>(4)?.map(|v| v as usize),
        name: r.get(5)?,
        task: r.get(6)?,
        status: RunStatus::from_db(&r.get::<_, String>(7)?),
        result: r.get::<_, Option<String>>(8)?,
        error: r.get::<_, Option<String>>(9)?,
        session_id: r.get::<_, Option<String>>(10)?,
        attempts: r.get::<_, i64>(11)? as u32,
        // retry_history 仅为进程内诊断信息，不落库（避免改 schema）；重启后为空
        retry_history: Vec::new(),
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
    })
}

pub fn db_get_run(db: &Db, id: &str) -> anyhow::Result<Option<SubagentRun>> {
    let conn = db_lock(db)?;
    let mut stmt = conn.prepare(&format!("SELECT {RUN_COLS} FROM subagent_runs WHERE id=?1"))?;
    let mut rows = stmt.query_map([id], row_to_run)?;
    Ok(rows.next().transpose()?)
}

/// 运行记录列表，created_at 倒序，限 100 条；可按 parent_session_id 过滤。
/// 在父任务恢复时重建已经完成的 spawn_subagent 工具结果。
/// 只有整批子任务都到达终态时才返回，避免把半成品误当成完整结果。
pub fn recover_tool_result(
    db: &Db,
    parent_run_id: &str,
    parent_tool_call_id: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    let runs = {
        let conn = db_lock(db)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLS} FROM subagent_runs
             WHERE parent_run_id=?1 AND parent_tool_call_id=?2
             ORDER BY task_index, created_at, id"
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![parent_run_id, parent_tool_call_id],
            row_to_run,
        )?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if runs.is_empty()
        || runs
            .iter()
            .any(|r| matches!(r.status, RunStatus::Pending | RunStatus::Running))
    {
        return Ok(None);
    }
    let mut ok = true;
    let results: Vec<serde_json::Value> = runs
        .into_iter()
        .map(|r| {
            let mut item = serde_json::json!({
                "run_id": r.id, "name": r.name, "status": r.status.as_str(),
                "session_id": r.session_id, "attempts": r.attempts,
                "task_index": r.task_index,
            });
            if r.status == RunStatus::Done {
                item["result"] = serde_json::json!(r.result.unwrap_or_default());
            } else {
                ok = false;
                item["error"] =
                    serde_json::json!(r.error.unwrap_or_else(|| "子任务未成功完成".into()));
            }
            item
        })
        .collect();
    Ok(Some(
        serde_json::json!({"ok": ok, "results": results, "recovered": true}),
    ))
}

/// 运行记录列表，created_at 倒序，限 100 条；可按 parent_session_id 过滤。
/// 仅用于 HTTP 查询展示：`retry_history` 是进程内诊断信息不落库，故此处的记录
/// 恒为空列表（与 `execute` 工具结果里的同名字段语义不同，前端勿混用）。
pub fn db_list_runs(db: &Db, parent_session_id: Option<&str>) -> anyhow::Result<Vec<SubagentRun>> {
    let conn = db_lock(db)?;
    let (sql, key): (String, Option<String>) = match parent_session_id {
        Some(p) => (
            format!(
                "SELECT {RUN_COLS} FROM subagent_runs WHERE parent_session_id=?1 ORDER BY created_at DESC LIMIT 100"
            ),
            Some(p.to_string()),
        ),
        None => (
            format!("SELECT {RUN_COLS} FROM subagent_runs ORDER BY created_at DESC LIMIT 100"),
            None,
        ),
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(key.iter()), row_to_run)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// 把子会话标题改为「[子代理] {name}」，便于在会话列表中一眼区分。
fn set_session_title(db: &Db, session_id: &str, title: &str) -> anyhow::Result<()> {
    db_lock(db)?.execute(
        "UPDATE sessions SET title=?2, updated_at=?3 WHERE id=?1",
        rusqlite::params![session_id, title, now()],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 结果截断（UTF-8 边界安全，参考 agent.rs read_file_ref 的手法）
// ---------------------------------------------------------------------------

/// 结果入库与回填的截断上限：20KB。
pub const RESULT_TRUNCATE_BYTES: usize = 20 * 1024;

// ---------------------------------------------------------------------------
// 工具定义（内置工具 spawn_subagent，供主 agent 的 LLM 调用）
// ---------------------------------------------------------------------------

/// 内置工具名：主 agent 用它派发子任务。
pub const TOOL_NAME: &str = "spawn_subagent";

/// `spawn_subagent` 的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
///
/// 存在的理由：项目级工具开关按统一的 `ToolDef` 列表过滤，若只有 `ToolSchema` 形态
/// 就需要在此处绕一圈反解析。同一份定义只写一次（DRY）——本函数委托 [`tool_def`]，
/// 不复制 schema 字面量。
pub fn tool_def_def() -> common::ToolDef {
    let s = tool_def();
    common::ToolDef {
        name: TOOL_NAME.into(),
        description: s.function["description"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        parameters: s.function["parameters"].clone(),
    }
}

/// `spawn_subagent` 工具的 JSON Schema 定义（ToolSchema.function）。
pub fn tool_def() -> ToolSchema {
    ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": TOOL_NAME,
            "description": "把可并行的独立子任务派发给子代理执行；每个子代理拥有独立会话与工具，返回最终执行结果；用于探索/调研/批量处理等场景。所有子任务并发执行（上限 5），单任务失败自动重试（最多 3 次），一次调用最多 25 个子任务，全部结束后一次性返回各任务结果总览。可用 `agent` 字段选择子代理类型（见系统提示中的子代理类型清单，如 general/research 或自定义类型）。子代理对你的对话历史一无所知，它需要的全部背景都要写进 task；其返回结论是自述而非已核实的事实，涉及外部副作用（写远端/发布/上传）时须要求可验证句柄并由你自行核实。",
            "parameters": {
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "description": "子任务列表，至少 1 项",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {
                                    "type": "string",
                                    "description": "子任务名称（简短标识），将作为其子会话标题"
                                },
                                "description": {
                                    "type": "string",
                                    "description": "一句话职责"
                                },
                                "task": {
                                    "type": "string",
                                    "description": "完整任务描述：必须包含目标、验收标准、以及工作目录相对路径说明（子代理与主会话共享同一工作目录，引用文件请用相对路径）"
                                },
                                "agent": {
                                    "type": "string",
                                    "description": "可选：子代理类型名（见系统提示中的「可用子代理类型」清单，如 general 通用子代理、research 研究分析子代理，或 `.coder/agents/` 中自定义的类型）。留空默认 general。"
                                }
                            },
                            "required": ["name", "description", "task"]
                        }
                    }
                },
                "required": ["tasks"]
            }
        }),
    }
}

/// 解析并校验 `spawn_subagent` 工具参数：tasks 数组（空/非法报错）。
///
/// 必填字段缺失仍是硬错误（返回 Err，不派发半个批次）；**可选字段缺失只记 warning**——
/// 目的正是让「模型漏写参数」这件事在前端可见，而不是静默回落到默认值。
pub fn parse_args(args: &serde_json::Value) -> anyhow::Result<Vec<SubTask>> {
    let Some(tasks) = args.get("tasks") else {
        anyhow::bail!("缺少必填参数 tasks（子任务数组）");
    };
    let arr = tasks.as_array().with_context(|| "参数 tasks 必须是数组")?;
    if arr.is_empty() {
        anyhow::bail!("参数 tasks 不能为空数组，至少提供 1 个子任务");
    }
    if arr.len() > MAX_TASKS {
        anyhow::bail!(
            "参数 tasks 一次最多 {MAX_TASKS} 个子任务（收到 {}）；请拆分批次派发，\
             避免一次性创建过多子会话与子代理运行，耗尽资源",
            arr.len()
        );
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let obj = item
            .as_object()
            .with_context(|| format!("tasks[{i}] 必须是对象"))?;
        let get_str = |key: &str| -> anyhow::Result<String> {
            let v = obj
                .get(key)
                .with_context(|| format!("tasks[{i}] 缺少必填字段 {key}"))?;
            let s = v
                .as_str()
                .with_context(|| format!("tasks[{i}].{key} 必须是字符串"))?
                .trim()
                .to_string();
            Ok(s)
        };
        let get_opt = |key: &str| -> Option<String> {
            obj.get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let name = get_str("name")?;
        let description = get_str("description")?;
        let task = get_str("task")?;
        // 可选子代理类型：留空/缺失 = 默认 general
        let agent = get_opt("agent");
        if name.is_empty() {
            anyhow::bail!("tasks[{i}].name 不能为空");
        }
        if task.is_empty() {
            anyhow::bail!("tasks[{i}].task 不能为空");
        }
        if description.is_empty() {
            anyhow::bail!("tasks[{i}].description 不能为空");
        }
        let mut warnings = Vec::new();
        // 可选字段被显式传了非字符串（如 `agent: 1`）：如实报告，否则会被静默当成「未传」。
        for key in ["agent"] {
            if let Some(v) = obj.get(key) {
                if !v.is_null() && !v.is_string() {
                    warnings.push(format!("字段 {key} 类型不符（应为字符串），已忽略"));
                }
            }
        }
        if agent.is_none() {
            warnings.push(format!(
                "未指定 agent，已回落默认类型 {}",
                crate::agents::BUILTIN_GENERAL
            ));
        }
        for key in obj.keys() {
            if !matches!(key.as_str(), "name" | "description" | "task" | "agent") {
                warnings.push(format!("未知字段 {key} 已忽略"));
            }
        }
        out.push(SubTask {
            name,
            description,
            task,
            agent,
            warnings,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 执行器（并发派发 + 重试退避）
// ---------------------------------------------------------------------------

/// 子任务并发上限。
pub const MAX_CONCURRENCY: usize = 5;
/// 一次 `spawn_subagent` 调用允许派发的子任务数上限。
///
/// `execute` 会为**每个**子任务立即创建子会话、运行记录与 future（并发闸门只限制同时执行数，
/// 不限制入队数）。若模型一次传入成百上千个子任务，会瞬间创建等量会话/DB 行/任务，
/// 耗尽句柄与内存。上限取 25（远大于常规范畴，又防止失控），超出时明确报错并提示分批。
pub const MAX_TASKS: usize = 25;
/// 单个子任务最大尝试次数（含首次）。
pub const MAX_ATTEMPTS: usize = 3;
/// 退避表：第 attempt 次失败后、下次重试前的等待秒数（下标 attempt-1）。
const BACKOFF_SECS: [u64; 2] = [3, 9];

/// 重试退避的等待实现。默认 [`tokio::time::sleep`]；测试可临时替换为立即返回，
/// 以便在不实际等待 3s/9s 的前提下验证并发闸门语义（见模块内测试）。
pub type BackoffFn = fn(Duration) -> BoxFuture<'static, ()>;

fn default_backoff(d: Duration) -> BoxFuture<'static, ()> {
    Box::pin(tokio::time::sleep(d))
}

static BACKOFF: OnceLock<BackoffFn> = OnceLock::new();

/// 覆盖退避实现（进程内仅一次；测试专用）。
#[cfg(test)]
fn set_backoff(f: BackoffFn) {
    let _ = BACKOFF.set(f);
}

fn backoff(d: Duration) -> BoxFuture<'static, ()> {
    match BACKOFF.get() {
        Some(f) => f(d),
        None => default_backoff(d),
    }
}

/// 中间态回写：落库失败不静默（记 error）。中间态本身可丢（终态总会再写一次），
/// 但「DB 已不可写」这个事实必须可观测，否则故障被静默吞到终态才暴露。
fn save_run_or_log(state: &SharedState, run: &SubagentRun, stage: &str) {
    if let Err(e) = db_save_run(&state.db, run) {
        tracing::error!("子代理任务 {} 中间态（{stage}）落库失败: {e:#}", run.id);
    }
}

/// 单个子任务的执行闭环：建子会话 → 调 runner → 成功 done / 失败重试（退避 3s/9s）→ 终态落库。
/// 返回该 run 落库后的最终记录。
///
/// `sem` 为并发闸门：**只在真正调用 runner 期间持槽**，重试退避（3s/9s）期间释放，
/// 否则一个失败重试的子代理会空占并发槽十几秒，饿死排队中的其他子任务。
// 参数是「一个子任务执行闭环所需的全部上下文」（含批次归属与并发闸门）；
// 抽成结构体只会把同一批借用再包一层，调用点更冗长，故保留扁平签名。
#[allow(clippy::too_many_arguments)]
async fn run_single(
    state: SharedState,
    parent_session_id: &str,
    cwd: &str,
    sub: SubTask,
    on_event: Option<SubagentEventTx>,
    parent_sink: Option<crate::runs::RunSink>,
    sem: Arc<Semaphore>,
    parent_run_id: Option<String>,
    parent_tool_call_id: Option<String>,
    task_index: usize,
) -> SubagentRun {
    let ts = now();
    let mut run = SubagentRun {
        id: new_run_id(),
        parent_session_id: parent_session_id.to_string(),
        parent_run_id,
        parent_tool_call_id,
        task_index: Some(task_index),
        name: sub.name.clone(),
        task: sub.task.clone(),
        status: RunStatus::Pending,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        retry_history: Vec::new(),
        created_at: ts.clone(),
        updated_at: ts,
    };
    if let Err(e) = ensure_schema(&state.db).and_then(|_| db_insert_run(&state.db, &run)) {
        tracing::error!("子代理 {} 运行记录创建失败: {e:#}", run.name);
        run.status = RunStatus::Failed;
        run.error = Some(format!("运行记录创建失败: {e}"));
        run.updated_at = now();
        send_event(
            &on_event,
            SubagentEvent::Done {
                run_id: run.id.clone(),
                name: run.name.clone(),
                status: run.status.as_str().into(),
                summary: run.error.clone().unwrap_or_default(),
            },
        )
        .await;
        return run;
    }
    tracing::info!(
        "子代理任务已入队: {} (name={}, parent={})",
        run.id,
        run.name,
        parent_session_id
    );

    // pending → running，attempts 从 1 计
    run.status = RunStatus::Running;
    run.attempts = 1;
    run.updated_at = now();
    save_run_or_log(&state, &run, "running");

    // runner 未注册 → 直接失败
    let runner = match current_runner() {
        Some(r) => r,
        None => {
            let msg = "subagent runner 未注册：请由集成者在启动时调用 subagent::set_runner(...) 注册子代理执行器";
            return finish_failed(&state, &mut run, msg, &on_event).await;
        }
    };

    // 创建独立子会话，标题标明子代理角色
    match state.db.create_session(cwd) {
        Ok(s) => {
            run.session_id = Some(s.id.clone());
            run.updated_at = now();
            save_run_or_log(&state, &run, "session_id");
            if let Err(e) = set_session_title(&state.db, &s.id, &format!("[子代理] {}", run.name))
            {
                tracing::warn!("子代理任务 {} 子会话标题设置失败: {e:#}", run.id);
            }
        }
        Err(e) => {
            let msg = format!("创建子会话失败: {e}");
            return finish_failed(&state, &mut run, &msg, &on_event).await;
        }
    }
    let session_id = run.session_id.clone().unwrap_or_default();
    if parent_sink.as_ref().is_some_and(|sink| sink.cancelled()) {
        return finish_cancelled(&state, &mut run, &on_event).await;
    }
    // 子会话就绪后才广播 Start（带 session_id，前端据此订阅其工具调用事件流）。
    // 同时带上 description / 生效类型 / 是否显式指定 / 参数问题：前端卡片据此如实展示
    // 「这个子任务要做什么、用了哪种类型、模型漏写了什么」——缺了它们，卡片只能拿
    // 英文 slug 当标题，且参数遗漏完全不可见。
    send_event(
        &on_event,
        SubagentEvent::Start {
            run_id: run.id.clone(),
            name: run.name.clone(),
            description: sub.description.clone(),
            agent: sub.effective_agent().to_string(),
            agent_explicit: sub.agent_explicit(),
            warnings: sub.warnings.clone(),
            task: run.task.clone(),
            session_id: session_id.clone(),
        },
    )
    .await;

    let sub_mode: Option<String> = None;
    // 子代理类型：解析 `.coder/agents/` 与内置定义，把该类型的系统指令置于任务前。
    // 类型不存在时回落内置 general，并告警（不阻断执行）。
    let agent_type = sub.effective_agent().to_string();
    let agent_def = crate::agents::find(cwd, &agent_type).or_else(|| {
        tracing::warn!(
            "子代理类型不存在: {}（回落内置 general），已忽略: {}",
            agent_type,
            sub.name
        );
        crate::agents::find(cwd, crate::agents::BUILTIN_GENERAL)
    });
    // 组合子代理系统指令：类型指令 + （可选）工具白名单声明 + 模式专属指令由 runner 注入
    let agent_prefix = agent_def
        .as_ref()
        .map(|a| {
            let mut s = format!("# 子代理类型：{}\n\n{}", a.name, a.instructions.trim());
            if !a.tools.is_empty() {
                s.push_str(&format!(
                    "\n\n（本类型建议优先使用工具：{}；未列出的工具仍可用，按需选择。）",
                    a.tools.join(", ")
                ));
            }
            s
        })
        .unwrap_or_default();
    let mut last_err = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        // 重试时给子代理的任务追加失败原因，帮助其调整策略
        let task_body = if attempt == 1 {
            run.task.clone()
        } else {
            format!(
                "{}\n\n(自动重试 第{attempt}次/共{MAX_ATTEMPTS}次，上次失败原因：{last_err})",
                run.task
            )
        };
        // 最终 task = 子代理类型指令 + 分隔 + 任务正文
        let task_text = if agent_prefix.is_empty() {
            task_body
        } else {
            format!("{agent_prefix}\n\n---\n\n# 任务\n\n{task_body}")
        };

        run.attempts = attempt as u32;
        run.updated_at = now();
        save_run_or_log(&state, &run, "attempts");
        tracing::info!(
            "子代理任务 {} 开始第 {attempt}/{MAX_ATTEMPTS} 次尝试（子会话 {session_id}）",
            run.id
        );

        let started = std::time::Instant::now();
        // 只在调用 runner 期间持有并发槽；permit 在本作用域结束时释放，
        // 之后的退避 sleep 不再占用（见函数文档）。
        let outcome = {
            let _permit = sem.acquire().await;
            let child = (runner)(
                state.clone(),
                session_id.clone(),
                task_text,
                sub_mode.clone(),
            );
            if let Some(parent_sink) = &parent_sink {
                tokio::select! {
                    result = child => result,
                    _ = parent_sink.cancelled_changed() => {
                        // 先唤醒子 agent 的取消协作点，再立即收拢其活跃 run；
                        // 当前 future 随后会被丢弃，因此不能依赖子 agent 自己执行 finalize。
                        state.runs.cancel_and_finish_session_runs(&session_id);
                        return finish_cancelled(&state, &mut run, &on_event).await;
                    }
                }
            } else {
                child.await
            }
        };
        match outcome {
            Some(text) if !text.trim().is_empty() => {
                run.status = RunStatus::Done;
                run.result = Some(truncate_bytes_with_note(
                    &text,
                    RESULT_TRUNCATE_BYTES,
                    &format!("…（结果过大，已截断前 {RESULT_TRUNCATE_BYTES} 字节）"),
                ));
                run.error = None;
                run.updated_at = now();
                // 成功态落库失败不可静默：否则 DB 行永远停在 running（`recover_stale` 只在
                // 重启时收），而结果已经回填给父任务——「活着但不可用」的假活口。
                if let Err(e) = db_save_run(&state.db, &run) {
                    tracing::error!(
                        "子代理任务 {} 成功状态落库失败（结果已回填父任务，DB 行停留 running，重启后由 recover_stale 收）: {e:#}",
                        run.id
                    );
                }
                tracing::info!(
                    "子代理任务 {} 完成（{} 次尝试，耗时 {}ms）",
                    run.id,
                    attempt,
                    started.elapsed().as_millis()
                );
                send_event(
                    &on_event,
                    SubagentEvent::Done {
                        run_id: run.id.clone(),
                        name: run.name.clone(),
                        status: run.status.as_str().into(),
                        summary: run.result.clone().unwrap_or_default(),
                    },
                )
                .await;
                return run;
            }
            Some(_) => {
                last_err = "runner 返回了空结果".to_string();
                tracing::warn!(
                    "子代理任务 {} 第 {attempt}/{MAX_ATTEMPTS} 次尝试失败: {last_err}",
                    run.id
                );
            }
            None => {
                last_err = "runner 返回 None（子代理执行失败）".to_string();
                tracing::warn!(
                    "子代理任务 {} 第 {attempt}/{MAX_ATTEMPTS} 次尝试失败: {last_err}",
                    run.id
                );
            }
        }
        // 记录本次失败原因（仅当还有重试机会时才真的是「重试历史」；
        // 末次失败会由 finish_failed 写入 error，这里也留档使历史完整）
        run.retry_history
            .push(format!("第{attempt}次失败: {last_err}"));

        // 还有重试机会 → 退避等待（不持有并发槽）
        if attempt < MAX_ATTEMPTS {
            let secs = BACKOFF_SECS[attempt - 1];
            tracing::info!("子代理任务 {} 将在 {secs}s 后重试", run.id);
            backoff(Duration::from_secs(secs)).await;
        }
    }

    let msg = format!("全部 {MAX_ATTEMPTS} 次尝试均失败，最后错误: {last_err}");
    finish_failed(&state, &mut run, &msg, &on_event).await
}

/// 终态收尾的**统一实现**：写状态/错误 → 落库 → 日志 → 发 Done 事件。
///
/// `finish_cancelled` / `finish_failed` 曾是两份逐行重复的实现，且错误处理不一致
/// （前者 `let _ =` 静默吞掉落库失败，后者有 error 日志）。统一到此处：终态落库失败
/// 必须留下 error 日志——否则 DB 行停在 running，成为永不推进的假活口。
async fn finish_terminal(
    state: &SharedState,
    run: &mut SubagentRun,
    status: RunStatus,
    error: &str,
    on_event: &Option<SubagentEventTx>,
) -> SubagentRun {
    run.status = status;
    run.error = Some(error.to_string());
    run.updated_at = now();
    if let Err(e) = db_save_run(&state.db, run) {
        tracing::error!("子代理任务 {} 终态 {status:?} 落库失败: {e:#}", run.id);
    }
    match status {
        RunStatus::Failed => {
            tracing::warn!("子代理任务 {} 最终失败: {error}", run.id)
        }
        RunStatus::Cancelled => {
            tracing::info!("子代理任务 {} 已随主任务取消", run.id)
        }
        _ => {}
    }
    send_event(
        on_event,
        SubagentEvent::Done {
            run_id: run.id.clone(),
            name: run.name.clone(),
            status: run.status.as_str().into(),
            summary: error.to_string(),
        },
    )
    .await;
    run.clone()
}

/// 终态：主任务已取消。
async fn finish_cancelled(
    state: &SharedState,
    run: &mut SubagentRun,
    on_event: &Option<SubagentEventTx>,
) -> SubagentRun {
    finish_terminal(state, run, RunStatus::Cancelled, "主任务已取消", on_event).await
}

/// 终态失败：落库 + 事件 + 日志，返回最终记录。
async fn finish_failed(
    state: &SharedState,
    run: &mut SubagentRun,
    msg: &str,
    on_event: &Option<SubagentEventTx>,
) -> SubagentRun {
    finish_terminal(state, run, RunStatus::Failed, msg, on_event).await
}

/// 非阻塞发送事件：通道满/关闭则忽略（进度事件是尽力而为，不阻塞主流程）。
async fn send_event(tx: &Option<SubagentEventTx>, ev: SubagentEvent) {
    if let Some(tx) = tx {
        // try_send 不等待容量；满/关闭都静默丢弃，仅留 debug 级日志
        if let Err(e) = tx.try_send(ev) {
            tracing::debug!("subagent 事件发送被忽略（通道满或已关闭）: {e}");
        }
    }
}

/// 执行器入口：并发派发多个子任务（JoinSet + Semaphore，上限 [`MAX_CONCURRENCY`]），
/// 全部到达终态后返回回填 JSON：
/// `{"ok": bool总览, "results": [{run_id, name, status, session_id, result|error}]}`，
/// results 顺序与 tasks 输入一致；result 截断至 20KB。
/// 见 [`run_single`]：批次归属与事件通道同样是「一次派发的最小上下文」。
#[allow(clippy::too_many_arguments)]
pub async fn execute(
    state: SharedState,
    parent_session_id: &str,
    cwd: &str,
    tasks: Vec<SubTask>,
    parent_run_id: Option<String>,
    parent_tool_call_id: Option<String>,
    on_event: Option<SubagentEventTx>,
    parent_sink: Option<crate::runs::RunSink>,
) -> serde_json::Value {
    if tasks.is_empty() {
        return serde_json::json!({"ok": true, "results": []});
    }
    tracing::info!(
        "派发 {} 个子代理任务（parent={}, cwd={}，并发上限 {MAX_CONCURRENCY}）",
        tasks.len(),
        parent_session_id,
        cwd
    );

    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENCY));
    // 结果条目需要的「参数字段」快照：`tasks` 会被 move 进各子任务，而 `SubagentRun`
    // 为避免改 DB schema 不落 `description`/`agent`/`warnings`。因此在这里按输入下标
    // 留一份元数据，供结果 JSON 与前端卡片使用（顺序与 tasks 严格一致）。
    let meta: Vec<serde_json::Value> = tasks
        .iter()
        .map(|t| {
            serde_json::json!({
                "description": t.description,
                "agent": t.effective_agent(),
                "agent_explicit": t.agent_explicit(),
                "warnings": t.warnings,
            })
        })
        .collect();
    let mut join_set: JoinSet<(usize, SubagentRun)> = JoinSet::new();
    for (idx, sub) in tasks.into_iter().enumerate() {
        let state = state.clone();
        let parent = parent_session_id.to_string();
        let cwd = cwd.to_string();
        let on_event = on_event.clone();
        let parent_sink = parent_sink.clone();
        let sem = Arc::clone(&semaphore);
        let parent_run_id = parent_run_id.clone();
        let parent_tool_call_id = parent_tool_call_id.clone();
        join_set.spawn(async move {
            // 并发闸门由 run_single 内部在「调用 runner」期间持有，退避 sleep 不占槽
            let run = run_single(
                state,
                &parent,
                &cwd,
                sub,
                on_event,
                parent_sink,
                sem,
                parent_run_id,
                parent_tool_call_id,
                idx,
            )
            .await;
            (idx, run)
        });
    }

    // 按输入顺序回填
    let mut done: Vec<Option<SubagentRun>> = vec![None; join_set.len()];
    while let Some(res) = join_set.join_next().await {
        match res {
            Ok((idx, run)) => done[idx] = Some(run),
            Err(e) => tracing::error!("子代理任务 panic 或被取消: {e}"),
        }
    }

    let mut ok_all = true;
    let mut results = Vec::with_capacity(done.len());
    for (idx, slot) in done.into_iter().enumerate() {
        // 本子任务的参数字段（description / 生效类型 / 是否显式指定 / 参数问题）
        let task_meta = meta.get(idx).cloned().unwrap_or_else(|| serde_json::json!({}));
        let Some(run) = slot else {
            ok_all = false;
            let mut entry = serde_json::json!({
                "name": "", "status": "failed", "error": "子代理任务异常终止（panic/取消）"
            });
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("task_index".into(), serde_json::json!(idx));
                if let Some(m) = task_meta.as_object() {
                    for (k, v) in m {
                        obj.insert(k.clone(), v.clone());
                    }
                }
            }
            results.push(entry);
            continue;
        };
        if run.status != RunStatus::Done {
            ok_all = false;
        }
        let mut entry = serde_json::json!({
            "run_id": run.id,
            "name": run.name,
            "status": run.status.as_str(),
            "session_id": run.session_id,
            "attempts": run.attempts,
            "task_index": idx,
        });
        let Some(obj) = entry.as_object_mut() else {
            // 结构不符预期时仍然把结果交出去，而不是 panic 掉派发线程。
            tracing::warn!("子任务结果不是 object，跳过结果改写: {}", run.id);
            results.push(entry);
            continue;
        };
        // 参数字段随结果回填：前端历史路径据此渲染标题/职责/参数遗漏提示，
        // 主 agent 也能据此看出模型自己漏写了哪些字段。
        if let Some(m) = task_meta.as_object() {
            for (k, v) in m {
                obj.insert(k.clone(), v.clone());
            }
        }
        // 发生过重试（attempts>1）时附上失败历史：主 agent 据此判断该子任务是否可靠
        // （「瞬时失败后恢复」vs「反复失败勉强成功」），决定是否重派或换方案。
        if run.attempts > 1 && !run.retry_history.is_empty() {
            obj.insert("retry_history".into(), serde_json::json!(run.retry_history));
        }
        match run.status {
            RunStatus::Done => {
                obj.insert(
                    "result".into(),
                    serde_json::json!(run.result.unwrap_or_default()),
                );
            }
            _ => {
                obj.insert(
                    "error".into(),
                    serde_json::json!(run.error.unwrap_or_default()),
                );
            }
        }
        results.push(entry);
    }
    serde_json::json!({"ok": ok_all, "results": results})
}

// ---------------------------------------------------------------------------
// 启动恢复
// ---------------------------------------------------------------------------

/// 启动恢复：把上次进程中断遗留的 `running` **与 `pending`** 记录标记为 failed，避免僵尸记录。
///
/// 为何 `pending` 也必须收：`run_single` 会先 `db_insert_run`（status=pending）再
/// `db_save_run`（status=running、attempts=1）。这两步之间的窗口**恰好**是进程被强杀
/// （看门狗重启、断电）的高发点——本例的自我迭代构建正以「杀掉旧进程换来新二进制」运行，
/// 因此该窗口是常态而非理论边界。遗留的 `pending` 行没有任何恢复路径：`subagent_runs`
/// 只能由 `run_single` 推进，而重启后不会再有人拿它去执行，于是它永久占位——既不推进状态，
/// 又不满足 `prune_orphan_subagent_runs` 的「终态」判据（那会误删仍在排队的活口）。
/// 只收 `running` 会让这种行随运行时长单调累积（违反 7x24 标准的数据有界）。
pub async fn recover_stale(state: SharedState) {
    let n = db_lock(&state.db).and_then(|conn| {
        let n = conn.execute(
            "UPDATE subagent_runs SET status='failed', error='进程重启中断', updated_at=?1 WHERE status IN ('pending','running')",
            rusqlite::params![now()],
        )?;
        // 同步终态化子代理子会话里遗留的活跃 run：它们与主任务 run 同表，但不会被
        // recover_runs 恢复（list_recoverable_runs 已排除子代理子会话）。若不在此收尾，
        // 会永久停留在 running，成为「僵尸任务」（占着 idx_runs_one_active 的活跃位）。
        let orphan_runs = conn.execute(
            "UPDATE runs SET status='interrupted', error='进程重启中断（子代理任务）', updated_at=?1, finished_at=?1
             WHERE status IN ('pending','running')
               AND session_id IN (SELECT session_id FROM subagent_runs WHERE session_id IS NOT NULL)",
            rusqlite::params![now()],
        )?;
        Ok::<_, anyhow::Error>((n, orphan_runs))
    });
    match n {
        Ok((0, 0)) => {}
        Ok((s, r)) => {
            tracing::warn!(
                "subagent 启动恢复：{s} 个 running 记录标记为 failed；{r} 个遗留子代理任务标记为 interrupted"
            )
        }
        Err(e) => tracing::error!("subagent 启动恢复失败: {e:#}"),
    }
}

// ---------------------------------------------------------------------------
// HTTP 查询 API
// ---------------------------------------------------------------------------

/// axum 0.7 路由（State = SharedState），由集成者 merge 进主路由后 with_state。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/api/subagents", get(list_runs_handler))
        .route("/api/subagents/:id", get(get_run_handler))
}

#[derive(Deserialize)]
struct ListRunsQuery {
    parent_session_id: Option<String>,
}

async fn list_runs_handler(
    State(state): State<SharedState>,
    Query(q): Query<ListRunsQuery>,
) -> Response {
    match db_list_runs(&state.db, q.parent_session_id.as_deref()) {
        Ok(runs) => Json(runs).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

async fn get_run_handler(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match db_get_run(&state.db, &id) {
        Ok(Some(run)) => Json(run).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": format!("子代理运行记录不存在: {id}")})),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个指向独立临时库的 `SharedState`（各子代理测试共用，避免逐处复制同一段装配）。
    ///
    /// 返回 `(state, 数据目录)`：调用方负责在用完后删除该目录。
    fn test_state(tag: &str) -> (SharedState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("coder-test-subagent-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        ensure_schema(&db).unwrap();
        let state = Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: Arc::new(crate::runs::RunManager::new(db)),
            tools: Arc::new(crate::tools::BuiltinTools::new()),
            mcp: Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: Arc::new(crate::plugins::PluginManager::load(
                &dir,
                reqwest::Client::new(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: reqwest::Client::new(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        (state, dir)
    }

    /// `recover_stale` 必须同时收掉 `running` **与 `pending`** 记录。
    ///
    /// 反例（曾存在的 bug）：只收 `running`。而 `run_single` 的
    /// 「`db_insert_run`(pending) → `db_save_run`(running)」之间的窗口正是进程被强杀的
    /// 高发点（自我迭代构建本身就靠看门狗杀进程换二进制）。遗留的 `pending` 行无人恢复
    /// （`subagent_runs` 只能由 `run_single` 推进），又因**不是终态**而不满足
    /// `prune_orphan_subagent_runs` 的回收判据，于是永久占位、随运行时长累积。
    #[tokio::test]
    async fn 启动恢复收掉pending与running记录() {
        let (state, dir) = test_state("recover-pending");
        let parent = state.db.create_session(r"D:\tmp\sa-rec").unwrap();

        // 三种状态各一条：pending（插入后即被杀）、running（执行中被杀）、done（已完成的活口）
        let mk = |id: &str, status: RunStatus| SubagentRun {
            id: id.into(),
            parent_session_id: parent.id.clone(),
            parent_run_id: None,
            parent_tool_call_id: None,
            task_index: None,
            name: id.into(),
            task: "t".into(),
            status,
            result: None,
            error: None,
            session_id: None,
            attempts: 0,
            retry_history: Vec::new(),
            created_at: "2020-01-01".into(),
            updated_at: "2020-01-01".into(),
        };
        db_insert_run(&state.db, &mk("sa-p", RunStatus::Pending)).unwrap();
        db_insert_run(&state.db, &mk("sa-r", RunStatus::Running)).unwrap();
        db_insert_run(&state.db, &mk("sa-d", RunStatus::Done)).unwrap();

        recover_stale(state.clone()).await;

        let get = |id: &str| db_get_run(&state.db, id).unwrap().unwrap();
        assert_eq!(
            get("sa-p").status,
            RunStatus::Failed,
            "pending 行无人恢复，必须被收成 failed（否则永久占位）"
        );
        assert!(
            get("sa-p").error.as_deref().unwrap_or("").contains("中断"),
            "应带明确的中断原因: {:?}",
            get("sa-p").error
        );
        assert_eq!(
            get("sa-r").status,
            RunStatus::Failed,
            "running 行同样必须收成 failed"
        );
        assert_eq!(
            get("sa-d").status,
            RunStatus::Done,
            "已完成的终态记录不得被改动"
        );

        // 幂等：再跑一次不改变结论
        recover_stale(state.clone()).await;
        assert_eq!(get("sa-p").status, RunStatus::Failed);
        assert_eq!(get("sa-d").status, RunStatus::Done);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 参数遗漏必须**可见**：`agent` 未传时记一条 warning 并回落内置 `general`，
    /// 而不是静默当成「模型选了 general」。
    ///
    /// 反例（旧实现）：`agent` 缺失直接变成 `None`，前端只能显示一个凭空捏造的
    /// 类型名，用户完全看不出模型漏写了字段。
    #[test]
    fn 参数遗漏agent时记warning并回落默认类型() {
        let tasks = parse_args(&serde_json::json!({
            "tasks": [{"name": "调研员", "description": "梳理结构", "task": "读代码"}]
        }))
        .unwrap();
        assert_eq!(tasks[0].effective_agent(), crate::agents::BUILTIN_GENERAL);
        assert!(!tasks[0].agent_explicit(), "未传 agent 不算显式指定");
        assert_eq!(tasks[0].warnings.len(), 1, "{:?}", tasks[0].warnings);
        assert!(
            tasks[0].warnings[0].contains("agent"),
            "warning 应指明缺的是哪个字段: {:?}",
            tasks[0].warnings
        );

        // 显式传了 → 无 warning，且生效类型就是它本身
        let tasks = parse_args(&serde_json::json!({
            "tasks": [{"name": "r", "description": "d", "task": "t", "agent": "research"}]
        }))
        .unwrap();
        assert_eq!(tasks[0].effective_agent(), "research");
        assert!(tasks[0].agent_explicit());
        assert!(tasks[0].warnings.is_empty(), "{:?}", tasks[0].warnings);

        // 显式传了空串/纯空白 → 等同未传，仍记 warning（否则「写了但没写内容」会静默通过）
        let tasks = parse_args(&serde_json::json!({
            "tasks": [{"name": "r", "description": "d", "task": "t", "agent": "  "}]
        }))
        .unwrap();
        assert!(!tasks[0].agent_explicit());
        assert_eq!(tasks[0].warnings.len(), 1);
    }

    /// 参数字段类型不符 / 出现未知字段：如实记 warning，不得静默吞掉。
    #[test]
    fn 参数类型不符与未知字段均记warning() {
        let tasks = parse_args(&serde_json::json!({
            "tasks": [{
                "name": "r", "description": "d", "task": "t",
                "agent": 3, "mode": "fast", "tools": ["read_file"]
            }]
        }))
        .unwrap();
        let w = &tasks[0].warnings;
        assert!(
            w.iter().any(|x| x.contains("agent") && x.contains("类型")),
            "类型不符应记 warning: {w:?}"
        );
        assert!(
            w.iter().any(|x| x.contains("mode")) && w.iter().any(|x| x.contains("tools")),
            "未知字段应逐条记 warning: {w:?}"
        );
    }

    /// 结果 JSON 必须携带参数字段（description / 生效类型 / 是否显式 / warnings）：
    /// 前端的历史渲染路径只用 args + result，缺了这些字段就只能拿英文 slug 当标题，
    /// 且参数遗漏在历史里完全不可见。
    #[tokio::test]
    async fn 结果json携带参数字段供前端渲染() {
        let _guard = runner_test_guard().await;
        let (state, dir) = test_state("meta-result");
        let parent = state
            .db
            .create_session(dir.to_string_lossy().as_ref())
            .unwrap();
        let tasks = parse_args(&serde_json::json!({
            "tasks": [
                {"name": "slug-a", "description": "职责甲", "task": "做甲"},
                {"name": "slug-b", "description": "职责乙", "task": "做乙", "agent": "research"}
            ]
        }))
        .unwrap();

        // runner 未注册 → 两个子任务都会 failed，但结果条目仍须带全部参数字段
        let v = execute(
            state.clone(),
            &parent.id,
            &dir.to_string_lossy(),
            tasks,
            Some("parent-run".into()),
            Some("call-1".into()),
            None,
            None,
        )
        .await;

        let results = v["results"].as_array().expect("应有 results 数组");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["name"], "slug-a");
        assert_eq!(results[0]["description"], "职责甲");
        assert_eq!(results[0]["agent"], crate::agents::BUILTIN_GENERAL);
        assert_eq!(results[0]["agent_explicit"], false);
        assert_eq!(results[0]["task_index"], 0);
        assert!(
            results[0]["warnings"].as_array().is_some_and(|a| !a.is_empty()),
            "缺 agent 的子任务必须带 warnings: {}",
            results[0]
        );
        // 显式指定 research 的那条：类型与显式标记都要如实反映，且无 warning
        assert_eq!(results[1]["agent"], "research");
        assert_eq!(results[1]["agent_explicit"], true);
        assert_eq!(results[1]["task_index"], 1);
        assert!(
            results[1].get("warnings").is_none()
                || results[1]["warnings"].as_array().is_some_and(|a| a.is_empty()),
            "参数齐备不应有 warnings: {}",
            results[1]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `SubagentEvent::Start` 必须带 description / agent / agent_explicit / warnings，
    /// 否则实时卡片与历史卡片会出现两套不同信息（实时路径看不到职责与参数问题）。
    #[tokio::test]
    async fn start事件携带职责与参数问题() {
        let _guard = runner_test_guard().await;
        // Start 只在 runner 已注册时才发出（未注册会直接 failed 返回），因此这里先注册一个
        // 立即成功的 runner。注册是进程级一次性的，与其他用例共用互不影响——
        // 本用例只断言 Start 的字段，不依赖 runner 的具体行为。
        set_runner_override(Arc::new(|_state, _sid, _task, _mode| {
            Box::pin(async move { Some("ok".to_string()) })
        }));

        let (state, dir) = test_state("start-event");
        let parent = state
            .db
            .create_session(dir.to_string_lossy().as_ref())
            .unwrap();
        let tasks = parse_args(&serde_json::json!({
            "tasks": [{"name": "slug", "description": "一句话职责", "task": "干活"}]
        }))
        .unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::channel::<SubagentEvent>(16);
        let st = state.clone();
        let pid = parent.id.clone();
        let cwd = dir.to_string_lossy().to_string();
        // 让 Start 有足够时间发出：execute 未注册 runner 时也会先建子会话并发 Start
        let handle = tokio::spawn(async move {
            execute(st, &pid, &cwd, tasks, None, None, Some(tx), None).await
        });

        let mut started = None;
        for _ in 0..8 {
            if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                if let SubagentEvent::Start { .. } = &ev {
                    started = Some(ev);
                    break;
                }
            } else {
                break;
            }
        }
        let _ = handle.await;
        let SubagentEvent::Start {
            description,
            agent,
            agent_explicit,
            warnings,
            ..
        } = started.expect("应收到 Start 事件")
        else {
            unreachable!()
        };
        assert_eq!(description, "一句话职责");
        assert_eq!(agent, crate::agents::BUILTIN_GENERAL);
        assert!(!agent_explicit);
        assert_eq!(warnings.len(), 1, "{warnings:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_status_serde_roundtrip() {
        for st in [
            RunStatus::Pending,
            RunStatus::Running,
            RunStatus::Done,
            RunStatus::Failed,
        ] {
            let json = serde_json::to_string(&st).unwrap();
            // serde rename_all = "snake_case" → 小写形式
            assert_eq!(json, format!("\"{}\"", st.as_str()));
            let back: RunStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(back, st);
        }
        // 未知字符串回落 pending（from_db 行为）
        assert_eq!(RunStatus::from_db("bogus"), RunStatus::Pending);
    }

    #[test]
    fn parse_args_valid_and_invalid() {
        // 合法：单个任务
        let args = serde_json::json!({
            "tasks": [
                {"name": "调研员", "description": "梳理模块结构", "task": "读 crates/app/src 并总结"}
            ]
        });
        let tasks = parse_args(&args).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "调研员");
        assert_eq!(tasks[0].description, "梳理模块结构");
        assert_eq!(tasks[0].task, "读 crates/app/src 并总结");

        // 合法：多个任务（name/task 前后空白应被 trim）
        let args = serde_json::json!({
            "tasks": [
                {"name": " A ", "description": "d1", "task": "t1"},
                {"name": "B", "description": "d2", "task": " t2 "}
            ]
        });
        let tasks = parse_args(&args).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].name, "A");
        assert_eq!(tasks[1].task, "t2");

        // 非法：缺少 tasks
        assert!(parse_args(&serde_json::json!({})).is_err());
        // 非法：tasks 不是数组
        assert!(parse_args(&serde_json::json!({"tasks": "x"})).is_err());
        // 非法：空数组
        assert!(parse_args(&serde_json::json!({"tasks": []})).is_err());
        // 非法：元素不是对象
        assert!(parse_args(&serde_json::json!({"tasks": ["x"]})).is_err());
        // 非法：缺少字段
        assert!(parse_args(&serde_json::json!({"tasks": [{"name": "a"}]})).is_err());
        // 非法：字段类型错误
        assert!(parse_args(
            &serde_json::json!({"tasks": [{"name": 1, "description": "d", "task": "t"}]})
        )
        .is_err());
        // 非法：name 为空
        assert!(parse_args(
            &serde_json::json!({"tasks": [{"name": "  ", "description": "d", "task": "t"}]})
        )
        .is_err());
        // 非法：task 为空
        assert!(parse_args(
            &serde_json::json!({"tasks": [{"name": "n", "description": "d", "task": ""}]})
        )
        .is_err());

        // 子任务数量上限：恰好 MAX_TASKS 通过，超过则报错（防止一次性建过多子会话/运行）
        let mk = |n: usize| {
            let arr: Vec<_> = (0..n)
                .map(|i| serde_json::json!({"name": format!("n{i}"), "description": "d", "task": "t"}))
                .collect();
            serde_json::json!({ "tasks": arr })
        };
        assert_eq!(parse_args(&mk(MAX_TASKS)).unwrap().len(), MAX_TASKS);
        let err = parse_args(&mk(MAX_TASKS + 1)).unwrap_err().to_string();
        assert!(
            err.contains("最多") && err.contains(&MAX_TASKS.to_string()),
            "超限错误应说明上限: {err}"
        );
    }

    #[test]
    fn run_crud_flow() {
        let (state, dir) = test_state("crud");
        let db = state.db.clone();
        // 幂等：重复建表不报错
        ensure_schema(&db).unwrap();

        // insert → get
        let ts = now();
        let run = SubagentRun {
            id: "sa-test-0001".into(),
            parent_session_id: "parent-1".into(),
            parent_run_id: None,
            parent_tool_call_id: None,
            task_index: None,
            name: "调研员".into(),
            task: "梳理模块结构".into(),
            status: RunStatus::Pending,
            result: None,
            error: None,
            session_id: None,
            attempts: 0,
            retry_history: Vec::new(),
            created_at: ts.clone(),
            updated_at: ts,
        };
        db_insert_run(&db, &run).unwrap();
        let got = db_get_run(&db, &run.id).unwrap().unwrap();
        assert_eq!(got.id, run.id);
        assert_eq!(got.parent_session_id, "parent-1");
        assert_eq!(got.name, "调研员");
        assert_eq!(got.status, RunStatus::Pending);
        assert_eq!(got.attempts, 0);

        // 子会话标题修改（依赖 sessions 表）
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        set_session_title(&db, &s.id, "[子代理] 调研员").unwrap();
        assert_eq!(
            db.get_session(&s.id).unwrap().unwrap().title,
            "[子代理] 调研员"
        );

        // save → 状态流转 pending → running → done（含 result / attempts / session_id）
        let mut r = got;
        r.status = RunStatus::Running;
        r.session_id = Some(s.id.clone());
        r.attempts = 1;
        r.updated_at = now();
        db_save_run(&db, &r).unwrap();
        let mut r = db_get_run(&db, &run.id).unwrap().unwrap();
        assert_eq!(r.status, RunStatus::Running);
        assert_eq!(r.session_id.as_deref(), Some(s.id.as_str()));
        assert_eq!(r.attempts, 1);

        r.status = RunStatus::Done;
        r.result = Some("全部完成".into());
        r.updated_at = now();
        db_save_run(&db, &r).unwrap();
        let r = db_get_run(&db, &run.id).unwrap().unwrap();
        assert_eq!(r.status, RunStatus::Done);
        assert_eq!(r.result.as_deref(), Some("全部完成"));

        // list：无过滤（新记录 created_at 相同或更晚，至少包含 1 条）
        let list = db_list_runs(&db, None).unwrap();
        assert!(list.iter().any(|x| x.id == "sa-test-0001"));
        // list：按 parent_session_id 过滤命中 / 不命中
        let list = db_list_runs(&db, Some("parent-1")).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "sa-test-0001");
        assert!(db_list_runs(&db, Some("no-such-parent"))
            .unwrap()
            .is_empty());

        // 不存在的记录返回 None
        assert!(db_get_run(&db, "no-such-run").unwrap().is_none());

        // 失败态回写
        let mut r = r;
        r.status = RunStatus::Failed;
        r.error = Some("全部 3 次尝试均失败".into());
        r.updated_at = now();
        db_save_run(&db, &r).unwrap();
        let r = db_get_run(&db, &run.id).unwrap().unwrap();
        assert_eq!(r.status, RunStatus::Failed);
        assert_eq!(r.error.as_deref(), Some("全部 3 次尝试均失败"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 并发闸门语义：重试退避期间**不占用**并发槽。
    ///
    /// 判据（必须能区分新旧实现）：
    /// - 子代理 A 首次失败 → 进入退避。退避实现会在「已进入退避」时置一个标志，
    ///   然后**等待**一个「B 已完成」的信号再返回（即 A 的退避横跨 B 的整个执行）。
    /// - 并发闸门 = 1。若 A 在退避期间仍持槽（旧实现），B 永远拿不到槽 → B 不会完成 →
    ///   互等死锁 → 用例超时失败。
    /// - 修复后 A 在退避前已释放槽，B 立即执行并完成 → 信号解除 → A 重试成功。
    #[tokio::test]
    async fn 重试退避不占用并发槽() {
        let _guard = runner_test_guard().await;
        use std::sync::atomic::{AtomicBool, Ordering};
        // A 的退避：标记「进入退避」→ 阻塞等待 B 完成 → 返回
        static IN_BACKOFF: AtomicBool = AtomicBool::new(false);
        static B_DONE: AtomicBool = AtomicBool::new(false);
        set_backoff(|_d| {
            Box::pin(async {
                IN_BACKOFF.store(true, Ordering::SeqCst);
                // 自旋等待 B 完成（上限 5s，避免真死锁时永久挂起）
                for _ in 0..5000 {
                    if B_DONE.load(Ordering::SeqCst) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
        });
        static FIRST_FAILED: AtomicBool = AtomicBool::new(false);
        set_runner_override(Arc::new(|_state, _sid, _task, _mode| {
            Box::pin(async move {
                if !FIRST_FAILED.swap(true, Ordering::SeqCst) {
                    None // A 首次失败 → 进入退避
                } else {
                    B_DONE.store(true, Ordering::SeqCst); // B 已完成
                    Some("ok".to_string())
                }
            })
        }));

        let (state, dir) = test_state("sem");
        let parent = state
            .db
            .create_session(std::env::temp_dir().to_string_lossy().as_ref())
            .unwrap();

        let sem = Arc::new(Semaphore::new(1));
        let mk = |name: &str| {
            parse_args(&serde_json::json!({"tasks":[{"name":name,"description":"d","task":"t"}]}))
                .unwrap()
                .pop()
                .unwrap()
        };
        let t1 = {
            let (state, sem, parent, sub) =
                (state.clone(), sem.clone(), parent.id.clone(), mk("A"));
            tokio::spawn(async move {
                run_single(
                    state, &parent, "D:/tmp", sub, None, None, sem, None, None, 0,
                )
                .await
            })
        };
        let t2 = {
            let (state, sem, parent, sub) =
                (state.clone(), sem.clone(), parent.id.clone(), mk("B"));
            tokio::spawn(async move {
                run_single(
                    state, &parent, "D:/tmp", sub, None, None, sem, None, None, 1,
                )
                .await
            })
        };
        let (r1, r2) = tokio::time::timeout(Duration::from_secs(20), async {
            (t1.await.unwrap(), t2.await.unwrap())
        })
        .await
        .expect("A 应在退避期间释放并发槽，使 B 得以完成（否则互等超时）");
        assert!(IN_BACKOFF.load(Ordering::SeqCst), "A 应确实进入过退避");
        assert_eq!(r1.status, RunStatus::Done, "A 重试后应成功");
        assert_eq!(r2.status, RunStatus::Done, "B 应成功");
        // A 首次失败一次后成功 → attempts=2 且保留失败历史（旧实现成功时 error=None，历史全丢）
        assert_eq!(r1.attempts, 2, "A 应记录了 2 次尝试");
        assert_eq!(
            r1.retry_history.len(),
            1,
            "A 应保留 1 条失败历史: {:?}",
            r1.retry_history
        );
        assert!(
            r1.retry_history[0].contains("第1次失败"),
            "历史应标注第几次失败: {:?}",
            r1.retry_history
        );
        // B 一次成功 → 无重试历史
        assert_eq!(r2.attempts, 1, "B 应只尝试 1 次");
        assert!(r2.retry_history.is_empty(), "B 不应有失败历史");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 结果截断的**落库形态**：拼接后的完整文案（截断点 + 提示语）语义保持。
    /// 截断本身的 UTF-8 边界契约由 `text::tests` 覆盖，这里只验调用侧的组装。
    #[test]
    fn 结果截断文案含提示语且保留合法前缀() {
        let s = "汉".repeat(10); // 30 字节
        let out = crate::text::truncate_bytes_with_note(&s, 10, "…（结果过大，已截断）");
        assert!(!out.starts_with("汉汉汉汉"), "不得切进第 4 个字");
        assert!(out.contains("已截断"));

        // 未超限时前缀原样，提示语仍由调用方负责拼接
        let small = "你好，世界";
        assert_eq!(crate::text::truncate_bytes(small, 1024), small);
    }
}
