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
use futures_util::future::BoxFuture;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::db::Db;
use crate::llm::ToolSchema;
use crate::state::SharedState;

// ---------------------------------------------------------------------------
// Agent runner 解耦
// ---------------------------------------------------------------------------

/// 子代理执行器签名：入参 (state, 子会话id, task 任务全文, 工具白名单, 模型覆盖)，
/// 返回最终文本（None 视为失败）。
/// 由集成者包装 agent 循环（如 `agent::run_chat` + 丢弃型 SSE 通道）后注册。
///
/// `tools` 是**该子代理类型自己的工具白名单**（`None` = 不限制）——它现在是**真门禁**，
/// 由子代理的 `run_exec` 按它裁剪下发集合与执行期判定。
///
/// 历史（2026-10-09 前）：这个位置传的是「子代理该用哪个**运行模式**」，默认继承父任务模式，
/// 由父模式的 `subagent_mode` 声明改派。那条链路导致同一个效果有两个来源（父模式的 roster
/// 与类型自己的 tools），而**只有其中一个真的生效**。现在收敛为一条：**子代理的能力边界
/// 完全由它的类型决定**，模式只约束主任务。
///
/// `model_override` 是子代理的**模型覆盖**（类型专属 / 子代理默认 / 父会话级指定三层之一，
/// 见 `settings::subagent_model_override`）；`None` = 用默认链条。
/// 它是执行期参数而非落库状态：子会话是保留的历史会话，把内部决定写成它的会话级模型
/// 会让用户看到「子会话有自己的模型设置」，也让那份 JSON 随子代理数单调增长。
///
/// `system_override` 是**子代理类型自己的指令模板**（类型指令 = 子代理的 system 全文，
/// 经 `prompt_render::fill` 替换占位符并把缺失段补在正文之后；不再前置拼进任务正文）。
/// `None` 时回落主 agent 的 system（按运行模式）。
pub type SubagentRunner = Arc<
    dyn Fn(
            SharedState,
            String,
            String,
            Option<Vec<String>>,
            Option<String>,
            Option<String>,
        ) -> BoxFuture<'static, Option<String>>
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
    if let Some(Some(r)) = TEST_RUNNER
        .get()
        .and_then(|s| s.lock().ok().map(|g| g.clone()))
    {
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

/// 解析参数并校验（兼容入口：只要任务列表，忽略 background）。
#[cfg(test)]
pub fn parse_args(args: &serde_json::Value) -> anyhow::Result<Vec<SubTask>> {
    Ok(parse_args_full(args)?.tasks)
}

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

/// 旧库没有 depth 列时的默认层级。
fn default_depth() -> u32 {
    1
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
    /// 本次 `spawn_subagent` 派发的批次 id（同一批所有子任务共享；前台按它分组）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    /// 层级：主 agent 派出的子代理 = 1，孙代理 = 2。默认 1 兼容旧库。
    #[serde(default = "default_depth")]
    pub depth: u32,
    /// 直接父 **子代理运行** 的 id（主 agent 派出时为 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_subagent_run_id: Option<String>,
    /// 整棵委派树的根 run id（深度 1 的子代理自己就是根）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_run_id: Option<String>,
    /// `shared`（默认）或 `worktree`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    /// worktree 隔离结束时产出的补丁文件绝对路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_path: Option<String>,
    /// `git diff --stat` 摘要（worktree 隔离时有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_stat: Option<String>,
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
    /// 可选：`shared`（默认，与主会话同一工作目录）或 `worktree`（独立 git worktree）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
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
        self.agent.as_deref().is_some_and(|a| !a.trim().is_empty())
    }
}

/// 执行进度事件（集成者可转成 SSE 事件推给前端）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SubagentEvent {
    /// 子代理开始执行（session_id 为该子代理的子会话，前端据此订阅其工具调用事件流）
    Start {
        run_id: String,
        /// 该子任务在 `tasks[]` 入参里的稳定下标。
        ///
        /// 前端据此把进度块与入参/结果**按下标**配对，而不是按 `name` 猜——`name`
        /// 可能重复（模型常给两个子任务起同名），按名字配对会把两张卡串成一张。
        task_index: usize,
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
        /// 所属批次（后台派发/同一批任务的稳定标识；旧记录缺省为 None）。
        batch_id: Option<String>,
        /// 本子代理的递归深度（主 agent 派出的为 1）。
        depth: u32,
    },
    /// 子代理到达终态（done / failed）
    Done {
        run_id: String,
        /// 该子任务在 `tasks[]` 入参里的稳定下标（与 Start 同一取值）。
        task_index: usize,
        name: String,
        status: String,
        summary: String,
        /// 从 Start 到本终态的墙钟耗时（毫秒）。前端卡片据此展示「这个子任务跑了多久」——
        /// 只靠整批返回时算时间差会把「先完成的短任务」记成最久的那个。
        elapsed_ms: u64,
        batch_id: Option<String>,
        depth: u32,
    },
}

/// 事件通道类型：执行器在每个任务 Start/Done 时非阻塞 try_send。
pub type SubagentEventTx = tokio::sync::mpsc::Sender<SubagentEvent>;

static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

/// 运行 id：时间戳（含毫秒）+ 进程内单调序号，保证唯一且可读。
fn new_run_id() -> String {
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("sa-{}-{seq:04}", crate::clock::stamp_millis())
}

// ---------------------------------------------------------------------------
// 持久层（自建 subagent_runs 表，不改动 db.rs）
// ---------------------------------------------------------------------------

/// 创建 subagent_runs 表（幂等）。集成者应在启动时调用一次；
/// execute 入口也会防御性调用（CREATE TABLE IF NOT EXISTS 开销可忽略）。
pub fn ensure_schema(db: &Db) -> anyhow::Result<()> {
    let conn = db.lock()?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS subagent_runs(
            id TEXT PRIMARY KEY,
            parent_session_id TEXT NOT NULL,
            parent_run_id TEXT,
            parent_tool_call_id TEXT,
            task_index INTEGER,
            batch_id TEXT,
            depth INTEGER NOT NULL DEFAULT 1,
            parent_subagent_run_id TEXT,
            root_run_id TEXT,
            isolation TEXT,
            patch_path TEXT,
            diff_stat TEXT,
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
        "batch_id TEXT",
        "depth INTEGER NOT NULL DEFAULT 1",
        "parent_subagent_run_id TEXT",
        "root_run_id TEXT",
        "isolation TEXT",
        "patch_path TEXT",
        "diff_stat TEXT",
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

/// 子代理最大嵌套深度（主 agent 派出的为 1）。默认 2：主 → 组长 → 工人，工人不能再派。
pub fn max_depth(db: &Db) -> u32 {
    db.get_setting("subagent_max_depth")
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(2)
        .clamp(1, 3)
}

/// 某个**子会话**对应的子代理深度；不是子代理（主会话）→ `None`。
pub fn depth_for_session(db: &Db, session_id: &str) -> Option<u32> {
    ensure_schema(db).ok()?;
    let conn = db.lock().ok()?;
    conn.query_row(
        "SELECT depth FROM subagent_runs WHERE session_id=?1 ORDER BY created_at DESC LIMIT 1",
        [session_id],
        |r| r.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .map(|v| v.max(1) as u32)
}

/// 父会话的委派层级：`(depth, parent_subagent_run_id, root_run_id)`。
/// 主会话 → `(1, None, None)`；子代理会话 → 父记录 depth+1 与其 root。
pub fn parent_lineage(db: &Db, parent_session_id: &str) -> (u32, Option<String>, Option<String>) {
    if let Ok(Some(parent)) = db_get_run_by_session(db, parent_session_id) {
        return (
            parent.depth.saturating_add(1),
            Some(parent.id.clone()),
            parent.root_run_id.clone().or(Some(parent.id)),
        );
    }
    (1, None, None)
}

/// 按子会话 id 取最近一条子代理运行记录。
fn db_get_run_by_session(db: &Db, session_id: &str) -> anyhow::Result<Option<SubagentRun>> {
    ensure_schema(db)?;
    let conn = db.lock()?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLS} FROM subagent_runs WHERE session_id=?1 ORDER BY created_at DESC LIMIT 1"
    ))?;
    let mut rows = stmt.query_map([session_id], row_to_run)?;
    Ok(rows.next().transpose()?)
}

pub(crate) fn db_insert_run(db: &Db, r: &SubagentRun) -> anyhow::Result<()> {
    db.lock()?.execute(
        "INSERT INTO subagent_runs(id, parent_session_id, parent_run_id, parent_tool_call_id, task_index, batch_id, depth, parent_subagent_run_id, root_run_id, isolation, patch_path, diff_stat, name, task, status, result, error, session_id, attempts, created_at, updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)",
        rusqlite::params![
            r.id,
            r.parent_session_id,
            r.parent_run_id,
            r.parent_tool_call_id,
            r.task_index.map(|v| v as i64),
            r.batch_id,
            r.depth as i64,
            r.parent_subagent_run_id,
            r.root_run_id,
            r.isolation,
            r.patch_path,
            r.diff_stat,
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
    db.lock()?.execute(
        "UPDATE subagent_runs SET status=?2, result=?3, error=?4, session_id=?5, attempts=?6, updated_at=?7, isolation=?8, patch_path=?9, diff_stat=?10 WHERE id=?1",
        rusqlite::params![
            r.id,
            r.status.as_str(),
            r.result,
            r.error,
            r.session_id,
            r.attempts,
            r.updated_at,
            r.isolation,
            r.patch_path,
            r.diff_stat
        ],
    )?;
    Ok(())
}

const RUN_COLS: &str = "id, parent_session_id, parent_run_id, parent_tool_call_id, task_index, batch_id, depth, parent_subagent_run_id, root_run_id, isolation, patch_path, diff_stat, name, task, status, result, error, session_id, attempts, created_at, updated_at";

fn row_to_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<SubagentRun> {
    Ok(SubagentRun {
        id: r.get(0)?,
        parent_session_id: r.get(1)?,
        parent_run_id: r.get::<_, Option<String>>(2)?,
        parent_tool_call_id: r.get::<_, Option<String>>(3)?,
        task_index: r.get::<_, Option<i64>>(4)?.map(|v| v as usize),
        batch_id: r.get(5)?,
        depth: r.get::<_, Option<i64>>(6)?.unwrap_or(1) as u32,
        parent_subagent_run_id: r.get(7)?,
        root_run_id: r.get(8)?,
        isolation: r.get(9)?,
        patch_path: r.get(10)?,
        diff_stat: r.get(11)?,
        name: r.get(12)?,
        task: r.get(13)?,
        status: RunStatus::from_db(&r.get::<_, String>(14)?),
        result: r.get::<_, Option<String>>(15)?,
        error: r.get::<_, Option<String>>(16)?,
        session_id: r.get(17)?,
        attempts: r.get::<_, i64>(18)? as u32,
        // retry_history 仅为进程内诊断信息，不落库（避免改 schema）；重启后为空
        retry_history: Vec::new(),
        created_at: r.get(19)?,
        updated_at: r.get(20)?,
    })
}

pub fn db_get_run(db: &Db, id: &str) -> anyhow::Result<Option<SubagentRun>> {
    let conn = db.lock()?;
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
        let conn = db.lock()?;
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
                "batch_id": r.batch_id,
                "depth": r.depth,
                "parent_subagent_run_id": r.parent_subagent_run_id,
                "root_run_id": r.root_run_id,
                "isolation": r.isolation,
                "patch_path": r.patch_path,
                "diff_stat": r.diff_stat,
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
    let conn = db.lock()?;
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

/// 单根委派预算：同一 `root_run_id` 最多允许多少条子代理 run。默认 50，范围 1–200。
pub fn max_runs_per_root(db: &Db) -> usize {
    db.get_setting("subagent_max_runs_per_root")
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200)
}

fn db_count_by_root(db: &Db, root: &str) -> anyhow::Result<usize> {
    ensure_schema(db)?;
    let conn = db.lock()?;
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM subagent_runs WHERE root_run_id=?1",
        [root],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as usize)
}

/// 按批次 / 单条 run 查询状态（工具 `subagents_status` 的 HTTP 无关实现）。
pub fn status_json(db: &Db, batch_id: Option<&str>, run_id: Option<&str>) -> serde_json::Value {
    let runs = match (batch_id, run_id) {
        (_, Some(id)) => db_get_run(db, id).ok().flatten().into_iter().collect(),
        (Some(bid), None) => db_runs_by_batch(db, bid).unwrap_or_default(),
        (None, None) => Vec::new(),
    };
    let items: Vec<serde_json::Value> = runs.iter().map(run_json).collect();
    let all_terminal = items.iter().all(|v| {
        matches!(
            v["status"].as_str(),
            Some("done") | Some("failed") | Some("cancelled")
        )
    });
    serde_json::json!({
        "ok": true,
        "batch_id": batch_id,
        "runs": items,
        "all_terminal": all_terminal,
    })
}

fn run_json(r: &SubagentRun) -> serde_json::Value {
    serde_json::json!({
        "run_id": r.id,
        "name": r.name,
        "status": r.status.as_str(),
        "session_id": r.session_id,
        "attempts": r.attempts,
        "depth": r.depth,
        "batch_id": r.batch_id,
        "parent_subagent_run_id": r.parent_subagent_run_id,
        "root_run_id": r.root_run_id,
        "isolation": r.isolation,
        "patch_path": r.patch_path,
        "diff_stat": r.diff_stat,
        "result": r.result,
        "error": r.error,
    })
}

fn db_runs_by_batch(db: &Db, batch_id: &str) -> anyhow::Result<Vec<SubagentRun>> {
    ensure_schema(db)?;
    let conn = db.lock()?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLS} FROM subagent_runs WHERE batch_id=?1 ORDER BY task_index, created_at, id"
    ))?;
    let rows = stmt.query_map([batch_id], row_to_run)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// 等待一个批次（或单条 run）到达终态；超时只返回当前状态，不伪造 failed。
pub async fn wait_json(
    db: &Db,
    batch_id: Option<&str>,
    run_id: Option<&str>,
    timeout_secs: u64,
) -> serde_json::Value {
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs.min(1800));
    loop {
        let v = status_json(db, batch_id, run_id);
        let terminal = v["all_terminal"].as_bool().unwrap_or(false)
            || v["runs"].as_array().is_some_and(|a| a.is_empty());
        if terminal || std::time::Instant::now() >= deadline {
            let mut out = v;
            if !terminal {
                out["timed_out"] = serde_json::json!(true);
            }
            return out;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// 取消一个批次（或单条 run）里仍在执行的子任务。返回实际发出取消信号的 run 数。
pub fn cancel_batch(
    state: &SharedState,
    batch_id: Option<&str>,
    run_id: Option<&str>,
) -> serde_json::Value {
    let runs = match (batch_id, run_id) {
        (_, Some(id)) => db_get_run(&state.db, id)
            .ok()
            .flatten()
            .into_iter()
            .collect(),
        (Some(bid), None) => db_runs_by_batch(&state.db, bid).unwrap_or_default(),
        (None, None) => Vec::new(),
    };
    let mut cancelled = Vec::new();
    for r in runs {
        if matches!(
            r.status,
            RunStatus::Done | RunStatus::Failed | RunStatus::Cancelled
        ) {
            continue;
        }
        if let Some(sid) = r.session_id.as_deref() {
            if let Some(active) = state.runs.active_run_for_session(sid) {
                if state.runs.request_cancel(&active) {
                    cancelled.push(active);
                }
            }
        }
    }
    serde_json::json!({"ok": true, "cancelled": cancelled})
}

/// 执行一条 git 命令，返回 stdout（失败时带 stderr）。
fn git(args: &[&str], cwd: &str) -> Result<String, String> {
    let out = std::process::Command::new("git")
        .args(["-C", cwd])
        .args(args)
        .output()
        .map_err(|e| format!("启动 git 失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// 为一次子代理运行创建独立 worktree。要求主工作区干净（否则子代理看不到未提交改动）。
fn create_worktree(main_cwd: &str, run_id: &str) -> Result<std::path::PathBuf, String> {
    let status = git(&["status", "--porcelain"], main_cwd)?;
    if !status.trim().is_empty() {
        return Err(
            "isolation=worktree 要求主工作区干净（git status --porcelain 为空）；             有未提交改动时子代理看不到它们，请先提交或改用 isolation=shared"
                .into(),
        );
    }
    let wt = crate::paths::data_dir().join("worktrees").join(run_id);
    if wt.exists() {
        let _ = std::fs::remove_dir_all(&wt);
    }
    std::fs::create_dir_all(wt.parent().unwrap_or(&wt))
        .map_err(|e| format!("创建 worktree 父目录失败: {e}"))?;
    let wt_s = wt.to_string_lossy().to_string();
    git(&["worktree", "add", "--detach", &wt_s, "HEAD"], main_cwd)?;
    Ok(wt)
}

/// 把 worktree 的改动收成补丁并移除工作树。返回 `(patch_path, diff_stat)`。
fn finalize_worktree(
    main_cwd: &str,
    worktree: &str,
    run_id: &str,
) -> Result<(String, String), String> {
    git(&["add", "-A"], worktree)?;
    let patch = git(&["diff", "--cached"], worktree)?;
    let stat = git(&["diff", "--cached", "--stat"], worktree)?;
    let dir = crate::paths::data_dir().join("subagent-patches");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建补丁目录失败: {e}"))?;
    let patch_path = dir.join(format!("{run_id}.patch"));
    std::fs::write(&patch_path, patch).map_err(|e| format!("写补丁失败: {e}"))?;
    let _ = git(&["worktree", "remove", "--force", worktree], main_cwd);
    Ok((
        patch_path.to_string_lossy().to_string(),
        stat.trim().to_string(),
    ))
}

/// 把子会话标题改为「[子代理] {name}」，便于在会话列表中一眼区分。
fn set_session_title(db: &Db, session_id: &str, title: &str) -> anyhow::Result<()> {
    db.lock()?.execute(
        "UPDATE sessions SET title=?2, updated_at=?3 WHERE id=?1",
        rusqlite::params![session_id, title, crate::clock::now_rfc3339()],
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

/// 后台批次生命周期工具名。
pub const STATUS_TOOL: &str = "subagents_status";
pub const WAIT_TOOL: &str = "subagents_wait";
pub const CANCEL_TOOL: &str = "subagents_cancel";

/// 后台批次的三个生命周期工具定义。
pub fn lifecycle_tool_defs() -> Vec<common::ToolDef> {
    let status = serde_json::json!({
        "name": STATUS_TOOL,
        "description": "查询子代理批次/单条 run 的状态、结果与层级。参数给 batch_id（spawn_subagent 返回）或 run_id。",
        "parameters": {
            "type": "object",
            "properties": {
                "batch_id": {"type": "string", "description": "spawn_subagent 返回的批次 id"},
                "run_id": {"type": "string", "description": "单条子代理 run id"}
            }
        }
    });
    let wait = serde_json::json!({
        "name": WAIT_TOOL,
        "description": "等待子代理批次/单条 run 到达终态。超时只返回当前状态（timed_out=true），不伪造失败。",
        "parameters": {
            "type": "object",
            "properties": {
                "batch_id": {"type": "string"},
                "run_id": {"type": "string"},
                "timeout_secs": {"type": "integer", "description": "最长等待秒数，默认 300，最大 1800"}
            }
        }
    });
    let cancel = serde_json::json!({
        "name": CANCEL_TOOL,
        "description": "取消子代理批次/单条 run 中仍在执行的子任务。",
        "parameters": {
            "type": "object",
            "properties": {
                "batch_id": {"type": "string"},
                "run_id": {"type": "string"}
            }
        }
    });
    [status, wait, cancel]
        .into_iter()
        .map(|v| common::ToolDef::from_json(&v))
        .collect()
}

/// `spawn_subagent` 的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
///
/// 存在的理由：工具装配以统一的 `ToolDef` 列表为准，若只有 `ToolSchema` 形态
/// 就需要在此处绕一圈反解析。同一份定义只写一次（DRY）——本函数委托 [`tool_def`]，
/// 不复制 schema 字面量。
pub fn tool_def_def() -> common::ToolDef {
    common::ToolDef::from_json(&tool_def().function)
}

/// `spawn_subagent` 工具的 JSON Schema 定义（ToolSchema.function）。
pub fn tool_def() -> ToolSchema {
    ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": TOOL_NAME,
            "description": "把可并行的独立子任务派发给子代理执行；每个子代理拥有独立会话与工具，返回最终执行结果；用于探索/调研/批量处理等场景。所有子任务并发执行（上限 5），单任务失败自动重试（最多 3 次），一次调用最多 25 个子任务，全部结束后一次性返回各任务结果总览。用 `agent` 字段选类型：内置 `general` 能读写与跑命令（默认）；`explore` 为只读，用于快速定位「东西在哪」；也可填 `.coder/agents/` 中的自定义类型名。子代理对你的对话历史一无所知，它需要的全部背景（文件路径、错误信息、约束、输出语言与风格要求）都要写进 task；其返回结论是自述而非已核实的事实，涉及外部副作用（写远端/发布/上传）时须要求可验证句柄（URL / ID / 绝对路径）并由你自行核实。派发判据：需要 2 个及以上可并行的独立子任务时才派发；一次命令/一条链路能解决的并行直接用多条 run_command，不要派子代理；命中任一即应派发——需要读/检索多个无依赖的文件或目录、需要并行的多路调研或方案对比、可拆成多个独立单元的批量处理、预计输出很长而只关心结论；不要派发——步骤之间有严格先后依赖、小到一次工具调用即可完成、需要与你后续决策紧密交织的单点操作、把你该做的整个目标原样转派（纯转发无增益）。",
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
                                    "description": "可选：子代理类型名。内置两类：general 通用（能读写与跑命令）、explore 只读快速定位；也可用 `.coder/agents/` 中的自定义类型。留空默认 general。"
                                },
                                "isolation": {
                                    "type": "string",
                                    "enum": ["shared", "worktree"],
                                    "description": "可选：shared（默认，与主会话共享工作目录）或 worktree（独立 git worktree，结束后产出补丁）。worktree 要求主工作区干净。"
                                }
                            },
                            "required": ["name", "description", "task"]
                        }
                    },
                    "background": {
                        "type": "boolean",
                        "description": "可选：true 立即返回 batch_id，子任务在后台继续；用 subagents_status / subagents_wait / subagents_cancel 查询或取消。默认 false（等全部结束一次性返回）。"
                    }
                },
                "required": ["tasks"]
            }
        }),
    }
}

/// 一次派发的解析结果：子任务 + 是否后台执行。
pub struct ParsedBatch {
    pub tasks: Vec<SubTask>,
    pub background: bool,
}

/// 解析 `spawn_subagent` 参数（含批次级 `background`）。
pub fn parse_args_full(args: &serde_json::Value) -> anyhow::Result<ParsedBatch> {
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
    let background = match args.get("background") {
        None => false,
        Some(v) => v.as_bool().context("参数 background 必须是布尔值")?,
    };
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
        for key in ["agent", "isolation"] {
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
        let isolation = obj
            .get("isolation")
            .and_then(|v| v.as_str())
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(v) = &isolation {
            if v != "shared" && v != "worktree" {
                warnings.push(format!(
                    "isolation={v:?} 不合法（只支持 shared / worktree），已按 shared 处理"
                ));
            }
        }
        let isolation = isolation.filter(|v| v == "shared" || v == "worktree");
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "name" | "description" | "task" | "agent" | "isolation"
            ) {
                warnings.push(format!("未知字段 {key} 已忽略"));
            }
        }
        out.push(SubTask {
            name,
            description,
            task,
            isolation,
            agent,
            warnings,
        });
    }
    Ok(ParsedBatch {
        tasks: out,
        background,
    })
}

// ---------------------------------------------------------------------------
// 执行器（并发派发 + 重试退避）
// ---------------------------------------------------------------------------

/// 单批次内子任务并发上限（**每批次一份闸门**）。
///
/// 它只回答「这一次 `spawn_subagent` 里同时跑几个」。全进程同时跑多少由
/// [`GLOBAL_CONCURRENCY`] 与 [`GlobalGate`] 决定——两者是**两道闸门**，不可互相替代：
/// 只有每批次的闸门时，N 个任务各派一批即 N×5 个并发，无任何全局上界。
pub const MAX_CONCURRENCY: usize = 5;

/// 全进程同时执行的子任务上限（**全局闸门**的默认值，7x24 有界性要求）。
///
/// 为什么必须有：`MAX_CONCURRENCY` 是 `execute()` 内的 `Semaphore`，作用域是**一次派发**。
/// 有 N 个任务各自派 25 个子代理时，实际并发是 `5 × N`——没有任何上界，
/// 每个并发子代理都持独立子会话 + DB 行 + 一条真实 LLM 流。这是「有界性」的真实缺口：
/// 单批看起来有界，全进程无界。
///
/// 取值 8 的依据：本机 12 逻辑 CPU，主任务自身（LLM 流 + 工具轮）与 HTTP/SSE 也要占核；
/// 子代理是 IO 密集型（等 LLM 上游），8 个并发流既能把上游带宽吃满，又留得下 CPU 给
/// 事件落库与 SSE 序列化。
pub const GLOBAL_CONCURRENCY: usize = 8;
/// 全局并发上限的允许范围（经设置键 [`SETTING_MAX_CONCURRENCY`] 调整）。
///
/// 下限 1：0 会让所有子代理永久排队（看起来像卡死，实际是配置）。
/// 上限 64：每个并发子代理 = 一条 LLM 流 + 一个子会话，无上限时 DB 写与内存都会失控。
pub const GLOBAL_CONCURRENCY_MIN: usize = 1;
pub const GLOBAL_CONCURRENCY_LIMIT: usize = 64;
/// 全局并发上限的设置键。
pub const SETTING_MAX_CONCURRENCY: &str = "subagent_max_concurrency";

/// 全局并发闸门的内部计数。`limit` 可在运行期调整。
#[derive(Debug, Default)]
struct GateInner {
    limit: usize,
    in_use: usize,
    /// 正在等槽的调用数（健康读数用：它是「排队深度」的唯一来源）。
    waiting: usize,
}

/// 全进程共享的并发闸门：**计数 + Notify**，而不是 `Semaphore`。
///
/// 为什么不用 `tokio::sync::Semaphore`：它的容量**构造后不可变**。要让上限可经设置键调整，
/// 只能重建一个新信号量替换指针，而替换时在飞的 permit 仍握在旧信号量上 ⇒ 瞬时并发
/// 可达「旧上限 + 新上限」，那等于在调整那一刻把有界性破掉（`AGENTS.md` 要求上限是
/// **硬**上界，不是过渡期近似）。
///
/// 本实现把 `limit` 与 `in_use` 放进同一把锁：
/// - 上限**调低**到当前占用以下时不驱逐任何在飞任务，只让新的 acquire 排队，
///   直到 `in_use < limit` 才放行 ⇒ `in_use` 恒 `<= max(调整前占用, limit)`，
///   且**只会**因调低上限而出现短暂的「占用 > 上限」，不会因调高而超发。
/// - 判据唯一：谁算「满了」只由 [`GateInner::limit`] 一处决定。
pub(crate) struct GlobalGate {
    inner: std::sync::Mutex<GateInner>,
    notify: tokio::sync::Notify,
}
/// 一次全局并发槽的占用凭据（Drop 即释放并唤醒一个等待者）。
struct GlobalPermit {
    gate: Arc<GlobalGate>,
}

impl Drop for GlobalPermit {
    fn drop(&mut self) {
        let mut g = self.gate.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.in_use = g.in_use.saturating_sub(1);
        drop(g);
        // `notify_one` 而非 `notify_waiters`：一次释放只应唤醒一个等待者
        // （唤醒全部会让它们抢同一张 permit，被唤醒又睡回去，白白抖动）。
        self.gate.notify.notify_one();
    }
}

/// 「正在排队」这段区间的 RAII 标记，Drop 时把 `waiting` 减回去。
///
/// **为什么必须是 RAII 而不是「醒来后手动减」**（2026-10-20 实测的真实缺陷）：
/// 等待中的 `acquire` future 会被**取消**——主任务 Stop 时 `agent` 的回收循环
/// `join_set.shutdown()` 会 drop 掉整个批次，正在 `notified().await` 上等的那些
/// 子任务随之消失。手动减的写法在取消路径上永远走不到，`waiting` 就**只增不减**：
/// 健康端点会长期报「有 N 个在排队」，而实际一个都没有，把排查引向完全错误的方向
/// （「上限偏小」而其实是读数坏了）。RAII 让取消路径自动收敛。
struct WaitingGuard {
    gate: Arc<GlobalGate>,
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        let mut g = self.gate.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.waiting = g.waiting.saturating_sub(1);
    }
}

impl GlobalGate {
    fn new(limit: usize) -> Self {
        Self {
            inner: std::sync::Mutex::new(GateInner {
                limit: limit.max(GLOBAL_CONCURRENCY_MIN),
                ..GateInner::default()
            }),
            notify: tokio::sync::Notify::new(),
        }
    }

    /// 申请一个全局并发槽；满则排队等待（**无超时**：子代理的执行本来就无预算）。
    async fn acquire(self: &Arc<Self>) -> GlobalPermit {
        loop {
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if g.in_use < g.limit {
                    g.in_use += 1;
                    return GlobalPermit {
                        gate: Arc::clone(self),
                    };
                }
                g.waiting += 1;
            }
            // `_waiting` 在本轮等待的整个作用域内有效：正常醒来、被唤醒后重判、
            // 以及**future 被取消**三条路径都会经 Drop 把计数减回去。
            let _waiting = WaitingGuard {
                gate: Arc::clone(self),
            };
            // 只等一次通知：醒来后回到循环顶部重判（释放者只唤醒一个，
            // 若被别的等待者抢走就继续等——不能假设「被唤醒 = 有槽」）。
            self.notify.notified().await;
        }
    }

    /// `(limit, in_use, waiting)`：健康端点与测试的唯一读数来源。
    fn stats(&self) -> (usize, usize, usize) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.limit, g.in_use, g.waiting)
    }

    /// 调整上限（已钳制）。**不驱逐**在飞任务，见类型文档。
    fn set_limit(&self, limit: usize) {
        let limit = limit.clamp(GLOBAL_CONCURRENCY_MIN, GLOBAL_CONCURRENCY_LIMIT);
        let newly_free = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let before = g.limit;
            g.limit = limit;
            // 上限调高 = 腾出槽位：唤醒一个等待者（它醒来会自己重判，
            // 多唤醒无益；后续释放会继续唤醒）。
            limit > before && g.in_use < limit
        };
        if newly_free {
            self.notify.notify_one();
        }
    }
}

/// 进程级全局闸门。
///
/// 为什么是 `static` 而不是 `AppState` 的字段：`subagent::execute` 的签名已被 8 个参数占满，
/// 且现有调用点（`agent/mod.rs` 的派发分支）只传业务上下文；再挂一个「闸门」参数会让
/// 「谁能派子代理」这个判据散到调用点。而闸门本身是**进程唯一**的（不是每 State 一份），
/// 与 `RUNNER` 同款 `OnceLock`。
///
/// 这与 `Db` / `residents` 刻意挂实例的理由不冲突：那两处的读数是**每库 / 每实例**的属性，
/// 测试并发装配多个 `SharedState` 时会互相覆盖；而「全进程同时跑几个子代理」本就是
/// 跨 State 的物理事实（内存与上游带宽只有一份）。
static GLOBAL_GATE: OnceLock<Arc<GlobalGate>> = OnceLock::new();

/// 取全局闸门（首次调用时按默认上限建）。
fn gate() -> Arc<GlobalGate> {
    GLOBAL_GATE
        .get_or_init(|| Arc::new(GlobalGate::new(GLOBAL_CONCURRENCY)))
        .clone()
}

/// 按设置值设定全局并发上限（钳制到 [`GLOBAL_CONCURRENCY_MIN`]..=[`GLOBAL_CONCURRENCY_LIMIT`]）。
///
/// 调用点：`bootstrap` 读一次设置、`PUT /api/settings` 写入后立刻生效
/// （与 `lan_enabled` 同口径：不必重启）。
pub fn set_global_limit(limit: usize) {
    gate().set_limit(limit);
}

/// 全局并发读数：`(limit, in_use, waiting)`，供 `/api/health` 的 `subagents` 段。
///
/// 「从未派发过子代理」返回的是真实的 `(8, 0, 0)`，不是 null——闸门恒存在，
/// 读不到的情形不存在，因此这里不用 `Option`。
pub fn global_gate_stats() -> (usize, usize, usize) {
    gate().stats()
}

/// **测试可见入口**：占住全局闸门的全部槽位并制造一个真实的等待者，
/// 返回一个「Drop 即释放」的守卫。用于断言「子代理读数不参与健康降级」——
/// 该断言必须真的造出 `in_use > 0 && waiting > 0`，只检查空闲态快照测不出任何东西
/// （读数恒 0，接不接进降级判据都一样）。
///
/// 为什么由本模块提供、而不让 `health` 直接调 `GlobalGate::acquire`：那是私有原语，
/// 让另一个模块去操作它会把「谁能占槽」这条边界拆掉。这里只给一个
/// 「造出现场 → 用完释放」的黑盒。
#[cfg(test)]
pub(crate) struct GateLoadForTest {
    held: Option<GlobalPermit>,
    waiter: tokio::task::JoinHandle<()>,
    prev_limit: usize,
}

#[cfg(test)]
impl Drop for GateLoadForTest {
    fn drop(&mut self) {
        // 释放槽位并恢复上限：闸门是进程级单例，不恢复会污染同进程的其它用例。
        self.held.take();
        set_global_limit(self.prev_limit);
        self.waiter.abort();
    }
}

/// 把全局上限压到 1、占住唯一的槽、并起一个必然排队的等待者；
/// 返回时已确认 `waiting > 0`（轮询到出现为止，避免快照拍在排队之前）。
#[cfg(test)]
pub(crate) async fn occupy_gate_for_test() -> GateLoadForTest {
    let prev_limit = global_gate_stats().0;
    set_global_limit(1);
    let gate = gate();
    let held = gate.acquire().await;
    let waiter = {
        let gate = gate.clone();
        tokio::spawn(async move {
            // 拿到槽后立刻释放，仅制造一次真实的等待
            let _p = gate.acquire().await;
        })
    };
    for _ in 0..200 {
        if global_gate_stats().2 > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    GateLoadForTest {
        held: Some(held),
        waiter,
        prev_limit,
    }
}

/// 全局并发上限（已钳制），从设置键 [`SETTING_MAX_CONCURRENCY`] 读。
///
/// **唯一判据**：启动（`bootstrap`）与保存设置（`PUT /api/settings`）都只经它取值，
/// 两处各写一份解析必然漂移（一处钳到 64、一处不钳），而漂移的后果是「界面上写着 8、
/// 实际跑着 200」。坏值 / 缺失 / 0 一律回落默认 [`GLOBAL_CONCURRENCY`]。
pub fn setting_global_limit(db: &crate::db::Db) -> usize {
    db.get_setting(SETTING_MAX_CONCURRENCY)
        .ok()
        .flatten()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(GLOBAL_CONCURRENCY)
        .clamp(GLOBAL_CONCURRENCY_MIN, GLOBAL_CONCURRENCY_LIMIT)
}

/// **测试可见入口**：造一个**独立的**闸门实例（不碰进程单例）。
///
/// 为什么需要它：进程单例闸门是并行测试共享的，而 `subagent` 的多个用例都会经
/// `execute() → run_single → gate().acquire()` 摸到它。于是在单例上断言
/// 「全部释放后 `waiting` 必须精确等于 0」**必然受并行用例干扰**——实测全量跑时
/// 报「实际 4」，而单跑绿（那就是命中这条）。这种断言本质上是测试设计错误，
/// 不是实现缺陷。
///
/// 于是分工：*机制本身*（RAII 计数、取消路径、上限调整）在隔离实例上做**精确**断言；
/// *接线*（派发真的过闸门）在单例上做**不变量式**断言（如峰值 ≤ 上限）。
#[cfg(test)]
pub(crate) fn isolated_gate_for_test(limit: usize) -> Arc<GlobalGate> {
    Arc::new(GlobalGate::new(limit))
}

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

/// 子代理类型自己的**完整系统提示词**（`None` = 类型解析不到或指令为空，回落主 agent 的 system）。
///
/// 与 [`child_tools`] 同一收敛方向：类型名解析不到时回落内置 `general`（仅告警，不阻断）。
fn agent_system(cwd: &str, sub: &SubTask) -> Option<String> {
    let agent_type = sub.effective_agent().to_string();
    let def = crate::agents::find(cwd, &agent_type).or_else(|| {
        tracing::warn!(
            "子代理类型不存在: {}（回落内置 general）: {}",
            agent_type,
            sub.name
        );
        crate::agents::find(cwd, crate::agents::BUILTIN_GENERAL)
    })?;
    let text = def.instructions.trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 子代理的工具白名单解析结果（供日志如实区分「类型声明了白名单」与「不限制」）。
struct ChildTools {
    /// 该类型允许的工具（`None` = 不限制）。
    tools: Option<Vec<String>>,
    /// 生效的子代理类型名（供日志；类型不存在时回落内置 general）。
    agent_type: String,
}

/// 纯函数：由**子代理类型名**算出它该用哪些工具。
///
/// 这是「子代理定制工具权限」的唯一判据入口：能力边界来自**类型自己**，
/// 与父任务的运行模式无关（父模式只约束主任务）。
///
/// 判定本身走 [`crate::agents::Agent::restriction`]（与执行期 `Pipeline` 消费的是同一个
/// `ToolRestriction`），这里只把它**展开成 runner 要的那份名单**——两处各写一份
/// 「空 tools 是什么意思」必然分叉，而分叉的症状是「界面上写着不限制、子代理却一个工具都没有」。
///
/// 类型名解析不到时回落内置 `general`（**不限制**）：派发时类型写错名字，
/// 按现状是跑通用子代理并记 warn，不该顺带把它变成「一个工具都不给」。
/// 注意这不构成提权：父任务的能力上限由父模式约束，而**子代理从设计上就不受父模式约束**
/// （用户明确要求「父只读、子代理由类型决定」）。父任务想让子代理别动手，正确做法是
/// 挑一个白名单里没有写类工具的类型（或用内置的 explore）。
fn child_tools(cwd: &str, agent_type: &str) -> ChildTools {
    let want = agent_type.trim();
    let found = crate::agents::find(cwd, want).or_else(|| {
        tracing::warn!("子代理类型不存在: {want}（回落内置 general），按「不限制工具」处理");
        crate::agents::find(cwd, crate::agents::BUILTIN_GENERAL)
    });
    let Some(agent) = found else {
        // 内置表恒存在，这里只在「连内置都读不到」的极端情况下命中。
        return ChildTools {
            tools: None,
            agent_type: crate::agents::BUILTIN_GENERAL.to_string(),
        };
    };
    // `allow == None` = 不限制；`Some(集)` = 白名单（`Agent::restriction` 只在 `tools`
    // 非空时才给 `Some`，因此这里不会产生「空集 = 全拒」那一档）。
    let tools = agent
        .restriction()
        .allow
        .as_ref()
        .map(|set| set.iter().cloned().collect::<Vec<String>>());
    ChildTools {
        tools,
        agent_type: agent.name,
    }
}

/// 单个子任务的执行闭环：建子会话 → 调 runner → 成功 done / 失败重试（退避 3s/9s）→ 终态落库。
/// 返回该 run 落库后的最终记录。
///
/// `sem` 为**批次**并发闸门：**只在真正调用 runner 期间持槽**，重试退避（3s/9s）期间释放，
/// 否则一个失败重试的子代理会空占并发槽十几秒，饿死排队中的其他子任务。
///
/// 除批次闸门还要过**全局**闸门（[`gate`]）：批次闸门只管「这一次 `spawn_subagent` 里同时
/// 跑几个」，N 个任务各派一批即 N×5 个并发、全进程无上界。两道闸门在同一处获取、
/// 同一作用域释放，且**全局先取**——先占全局槽再占批次槽不会造成「批次槽被占着等全局槽」
/// 的假排队（反过来的顺序会让批次里明明有空位却整体卡在全局闸门上）。
// 参数是「一个子任务执行闭环所需的全部上下文」（含批次归属与并发闸门）；
// 抽成结构体只会把同一批借用再包一层，调用点更冗长，故保留扁平签名。
/// 测试兼容：无批次/层级上下文。
#[cfg(test)]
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
    run_single_ctx(
        state,
        parent_session_id,
        cwd,
        sub,
        on_event,
        parent_sink,
        sem,
        parent_run_id,
        parent_tool_call_id,
        task_index,
        None,
        1,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_single_ctx(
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
    batch_id: Option<String>,
    depth: u32,
    parent_subagent_run_id: Option<String>,
    root_run_id: Option<String>,
) -> SubagentRun {
    let ts = crate::clock::now_rfc3339();
    // 事件耗时基准：Start 事件发出的时刻。Done 事件带的 `elapsed_ms` 就是从它算起的
    // 墙钟时间。放在最外层（不是每次 attempt 内）：「这个子任务跑了多久」问的是整段
    // 生命周期（含重试退避），而不是最后一次尝试的那几秒。
    let started = std::time::Instant::now();
    let mut run = SubagentRun {
        id: new_run_id(),
        parent_session_id: parent_session_id.to_string(),
        parent_run_id,
        parent_tool_call_id,
        task_index: Some(task_index),
        batch_id,
        depth,
        parent_subagent_run_id,
        root_run_id,
        isolation: None,
        patch_path: None,
        diff_stat: None,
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
    if run.depth == 1 && run.root_run_id.is_none() {
        run.root_run_id = Some(run.id.clone());
    }
    if let Err(e) = ensure_schema(&state.db).and_then(|_| db_insert_run(&state.db, &run)) {
        tracing::error!("子代理 {} 运行记录创建失败: {e:#}", run.name);
        run.status = RunStatus::Failed;
        run.error = Some(format!("运行记录创建失败: {e}"));
        run.updated_at = crate::clock::now_rfc3339();
        send_event(
            &on_event,
            SubagentEvent::Done {
                run_id: run.id.clone(),
                task_index,
                name: run.name.clone(),
                status: run.status.as_str().into(),
                summary: run.error.clone().unwrap_or_default(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                batch_id: run.batch_id.clone(),
                depth: run.depth,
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
    run.updated_at = crate::clock::now_rfc3339();
    save_run_or_log(&state, &run, "running");

    // runner 未注册 → 直接失败
    let runner = match current_runner() {
        Some(r) => r,
        None => {
            let msg = "subagent runner 未注册：请由集成者在启动时调用 subagent::set_runner(...) 注册子代理执行器";
            return finish_failed(
                &state,
                &mut run,
                msg,
                task_index,
                started.elapsed().as_millis() as u64,
                &on_event,
            )
            .await;
        }
    };

    // worktree 隔离：子代理在独立工作树里执行，结束后产出补丁；主工作区零改动。
    let isolation = sub
        .isolation
        .as_deref()
        .filter(|v| *v == "worktree")
        .map(|_| "worktree");
    let child_cwd = if isolation.is_some() {
        run.isolation = Some("worktree".into());
        run.updated_at = crate::clock::now_rfc3339();
        save_run_or_log(&state, &run, "isolation");
        match create_worktree(cwd, &run.id) {
            Ok(wt) => wt.to_string_lossy().to_string(),
            Err(e) => {
                let msg = format!("创建 worktree 失败: {e}");
                return finish_failed(
                    &state,
                    &mut run,
                    &msg,
                    task_index,
                    started.elapsed().as_millis() as u64,
                    &on_event,
                )
                .await;
            }
        }
    } else {
        cwd.to_string()
    };

    // 创建独立子会话，标题标明子代理角色
    match state.db.create_session(&child_cwd) {
        Ok(s) => {
            run.session_id = Some(s.id.clone());
            run.updated_at = crate::clock::now_rfc3339();
            save_run_or_log(&state, &run, "session_id");
            if let Err(e) = set_session_title(&state.db, &s.id, &format!("[子代理] {}", run.name))
            {
                tracing::warn!("子代理任务 {} 子会话标题设置失败: {e:#}", run.id);
            }
        }
        Err(e) => {
            let msg = format!("创建子会话失败: {e}");
            return finish_failed(
                &state,
                &mut run,
                &msg,
                task_index,
                started.elapsed().as_millis() as u64,
                &on_event,
            )
            .await;
        }
    }
    let session_id = run.session_id.clone().unwrap_or_default();
    if parent_sink.as_ref().is_some_and(|sink| sink.cancelled()) {
        return finish_cancelled(
            &state,
            &mut run,
            task_index,
            started.elapsed().as_millis() as u64,
            &on_event,
        )
        .await;
    }
    // 子会话就绪后才广播 Start（带 session_id，前端据此订阅其工具调用事件流）。
    // 同时带上 description / 生效类型 / 是否显式指定 / 参数问题：前端卡片据此如实展示
    // 「这个子任务要做什么、用了哪种类型、模型漏写了什么」——缺了它们，卡片只能拿
    // 英文 slug 当标题，且参数遗漏完全不可见。
    send_event(
        &on_event,
        SubagentEvent::Start {
            run_id: run.id.clone(),
            task_index,
            name: run.name.clone(),
            description: sub.description.clone(),
            agent: sub.effective_agent().to_string(),
            agent_explicit: sub.agent_explicit(),
            warnings: sub.warnings.clone(),
            task: run.task.clone(),
            session_id: session_id.clone(),
            batch_id: run.batch_id.clone(),
            depth: run.depth,
        },
    )
    .await;

    // 子代理的能力边界：**由它自己的类型决定**（类型 `tools` = 真门禁），
    // 与父任务的运行模式无关。父模式只约束主任务本身。
    // 类型解析不到时回落内置 general（不限制）并记 warn —— 与「指令前缀回落」同一收敛方向，
    // 不把「名字写错」顺带变成「一个工具都不给」。
    let child_caps = child_tools(cwd, sub.effective_agent());
    let sub_tools = child_caps.tools.clone();
    match &sub_tools {
        Some(t) => tracing::info!(
            "子代理任务 {} 按类型 {} 的工具白名单裁剪（{} 项）",
            run.id,
            child_caps.agent_type,
            t.len()
        ),
        None => tracing::debug!(
            "子代理任务 {} 的类型 {} 未声明工具白名单 → 不限制",
            run.id,
            child_caps.agent_type
        ),
    }
    // 子代理类型自己的完整系统提示词（类型指令 = 子代理的 system 全文，不前置进任务正文）。
    let agent_system = agent_system(cwd, &sub);
    // 子代理的模型覆盖：类型专属 → 子代理默认 → 父会话级指定（均未配置时为 None，
    // 让 `load_llm_config` 走默认链条）。在**调用 runner 之前**算一次，重试之间保持一致。
    let sub_model = crate::settings::subagent_model_override(
        &state.db,
        sub.effective_agent(),
        parent_session_id,
    );
    if let Some(name) = &sub_model {
        tracing::info!(
            "子代理任务 {} 使用模型覆盖 {name}（类型 {}）",
            run.id,
            sub.effective_agent()
        );
    }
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
        // 任务正文即用户消息（类型指令已作为 system 全文，不再拼接前缀）
        let task_text = task_body;

        run.attempts = attempt as u32;
        run.updated_at = crate::clock::now_rfc3339();
        save_run_or_log(&state, &run, "attempts");
        tracing::info!(
            "子代理任务 {} 开始第 {attempt}/{MAX_ATTEMPTS} 次尝试（子会话 {session_id}）",
            run.id
        );

        let started = std::time::Instant::now();
        // 只在调用 runner 期间持有并发槽；两个 permit 都在 `outcome` 块内，
        // 块结束即释放，之后的退避 sleep 不再占用（见函数文档）——
        // 否则一个失败重试的子代理会空占全局槽十几秒，把**全进程**的并发额度拖住。
        //
        // **全局槽先取、批次槽后取**：反过来的话，批次槽会先被占满，
        // 然后整批卡在全局闸门上——而此刻别的批次可能还剩空位。
        let outcome = {
            let _permit = sem.acquire().await;
            let _global = gate().acquire().await;
            let child = (runner)(
                state.clone(),
                session_id.clone(),
                task_text,
                sub_tools.clone(),
                sub_model.clone(),
                agent_system.clone(),
            );
            if let Some(parent_sink) = &parent_sink {
                tokio::select! {
                    result = child => result,
                    _ = parent_sink.cancelled_changed() => {
                        // 先唤醒子 agent 的取消协作点，再立即收拢其活跃 run；
                        // 当前 future 随后会被丢弃，因此不能依赖子 agent 自己执行 finalize。
                        state.runs.cancel_and_finish_session_runs(&session_id);
                        return finish_cancelled(&state, &mut run, task_index, started.elapsed().as_millis() as u64, &on_event).await;
                    }
                }
            } else {
                child.await
            }
        };
        // 取消可能让 runner 返回 Some/None 任一种：判据必须是「子会话自己的 run
        // 已是 cancelled」，而不是 runner 的返回形状。`db_get_run_by_session` 查的是
        // `subagent_runs`（本行自己的记录），不能拿来判主 runs 表的状态。
        let child_run_cancelled = state
            .db
            .latest_run(&session_id)
            .ok()
            .flatten()
            .is_some_and(|r| r.status == "cancelled");
        if child_run_cancelled {
            return finish_cancelled(
                &state,
                &mut run,
                task_index,
                started.elapsed().as_millis() as u64,
                &on_event,
            )
            .await;
        }
        match outcome {
            Some(text) if !text.trim().is_empty() => {
                run.status = RunStatus::Done;
                if run.isolation.as_deref() == Some("worktree") {
                    if let Some(sid) = run.session_id.as_deref() {
                        if let Ok(Some(s)) = state.db.get_session(sid) {
                            match finalize_worktree(cwd, &s.cwd, &run.id) {
                                Ok((patch, stat)) => {
                                    run.patch_path = Some(patch);
                                    run.diff_stat = Some(stat);
                                }
                                Err(e) => tracing::warn!(
                                    "子代理 {} worktree 补丁收尾失败（工作树保留待人工清理）: {e}",
                                    run.id
                                ),
                            }
                        }
                    }
                }
                run.result = Some(truncate_bytes_with_note(
                    &text,
                    RESULT_TRUNCATE_BYTES,
                    &format!("…（结果过大，已截断前 {RESULT_TRUNCATE_BYTES} 字节）"),
                ));
                run.error = None;
                run.updated_at = crate::clock::now_rfc3339();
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
                        task_index,
                        name: run.name.clone(),
                        status: run.status.as_str().into(),
                        summary: run.result.clone().unwrap_or_default(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        batch_id: run.batch_id.clone(),
                        depth: run.depth,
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
                // 取消已在上面统一判过；到这里 None 就是真实失败。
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
    finish_failed(
        &state,
        &mut run,
        &msg,
        task_index,
        started.elapsed().as_millis() as u64,
        &on_event,
    )
    .await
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
    task_index: usize,
    elapsed_ms: u64,
    on_event: &Option<SubagentEventTx>,
) -> SubagentRun {
    run.status = status;
    run.error = Some(error.to_string());
    run.updated_at = crate::clock::now_rfc3339();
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
            task_index,
            name: run.name.clone(),
            status: run.status.as_str().into(),
            summary: error.to_string(),
            elapsed_ms,
            batch_id: run.batch_id.clone(),
            depth: run.depth,
        },
    )
    .await;
    run.clone()
}

/// 终态：主任务已取消。
async fn finish_cancelled(
    state: &SharedState,
    run: &mut SubagentRun,
    task_index: usize,
    elapsed_ms: u64,
    on_event: &Option<SubagentEventTx>,
) -> SubagentRun {
    finish_terminal(
        state,
        run,
        RunStatus::Cancelled,
        "主任务已取消",
        task_index,
        elapsed_ms,
        on_event,
    )
    .await
}

/// 终态失败：落库 + 事件 + 日志，返回最终记录。
async fn finish_failed(
    state: &SharedState,
    run: &mut SubagentRun,
    msg: &str,
    task_index: usize,
    elapsed_ms: u64,
    on_event: &Option<SubagentEventTx>,
) -> SubagentRun {
    finish_terminal(
        state,
        run,
        RunStatus::Failed,
        msg,
        task_index,
        elapsed_ms,
        on_event,
    )
    .await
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
/// 无上下文的兼容入口（旧调用点与测试）：批次/层级走默认值。
#[cfg(test)]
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
    execute_with_context(
        state,
        parent_session_id,
        cwd,
        tasks,
        parent_run_id,
        parent_tool_call_id,
        on_event,
        parent_sink,
        None,
        1,
        None,
        None,
    )
    .await
}

/// 后台派发：立即返回批次 id，子任务在独立 Tokio task 中继续执行。
/// 父轮结束后仍可通过 `subagents_status` / `subagents_wait` / `subagents_cancel` 操作。
#[allow(clippy::too_many_arguments)]
pub async fn execute_background(
    state: SharedState,
    parent_session_id: &str,
    cwd: &str,
    tasks: Vec<SubTask>,
    parent_run_id: Option<String>,
    parent_tool_call_id: Option<String>,
    on_event: Option<SubagentEventTx>,
    parent_sink: Option<crate::runs::RunSink>,
) -> serde_json::Value {
    let batch_id = format!("sb-{}", new_run_id());
    let (depth, parent_sa, root) = parent_lineage(&state.db, parent_session_id);
    let st = state.clone();
    let parent = parent_session_id.to_string();
    let cwd = cwd.to_string();
    let bid = batch_id.clone();
    tokio::spawn(async move {
        let _ = execute_with_context(
            st,
            &parent,
            &cwd,
            tasks,
            parent_run_id,
            parent_tool_call_id,
            on_event,
            parent_sink,
            Some(bid),
            depth,
            parent_sa,
            root,
        )
        .await;
    });
    serde_json::json!({
        "ok": true,
        "background": true,
        "batch_id": batch_id,
        "results": [],
        "note": "已后台派发；用 subagents_status / subagents_wait 查询结果"
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_with_context(
    state: SharedState,
    parent_session_id: &str,
    cwd: &str,
    tasks: Vec<SubTask>,
    parent_run_id: Option<String>,
    parent_tool_call_id: Option<String>,
    on_event: Option<SubagentEventTx>,
    parent_sink: Option<crate::runs::RunSink>,
    batch_id: Option<String>,
    depth: u32,
    parent_subagent_run_id: Option<String>,
    root_run_id: Option<String>,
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

    let batch_id = batch_id.unwrap_or_else(|| format!("sb-{}", new_run_id()));
    if depth > 1 {
        if let Some(root) = root_run_id.as_deref() {
            let used = db_count_by_root(&state.db, root).unwrap_or(0);
            let limit = max_runs_per_root(&state.db);
            if used + tasks.len() > limit {
                return serde_json::json!({
                    "ok": false,
                    "error": format!("单根委派预算已用尽（已 {used}/{limit}，本次再派 {} 个）", tasks.len())
                });
            }
        }
    }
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
        let batch_for_task = batch_id.clone();
        let parent_sub_for_task = parent_subagent_run_id.clone();
        let root_for_task = root_run_id.clone();
        join_set.spawn(async move {
            // 并发闸门由 run_single 内部在「调用 runner」期间持有，退避 sleep 不占槽
            let run = run_single_ctx(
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
                Some(batch_for_task),
                depth,
                parent_sub_for_task,
                root_for_task,
            )
            .await;
            (idx, run)
        });
    }

    // 按输入顺序回填。等待**无上界**：等全部子任务到达终态（或 panic）才返回。
    //
    // 这里刻意不设等待预算（旧的 `join_deadline` + `BATCH_WAIT_*` 已删除）。那种判据是
    // 「同批已完成项的最长耗时 × 2」，而子任务耗时天然相差一个量级（只读定位几秒、深度
    // 调研几十分钟），任何按同批推算的预算都会在慢批次上误杀正常任务，还把失败原因写成
    // 与真实故障无关的「执行超时未返回结果」——那是对用户的谎报。
    //
    // 提前退出只由**取消**打断：主任务 Stop 时 `agent/mod.rs` 的回收循环跳出并
    // `shutdown()` 掉本 future，子代理自身也通过 `parent_sink.cancelled()` 收尾。
    // 代价是「某项真的永不返回」时整批不会自行交付——那是故障现场该暴露的事，
    // 而不是由计时器把它伪装成一条 failed。
    let mut done: Vec<Option<SubagentRun>> = vec![None; join_set.len()];
    while let Some(res) = join_set.join_next().await {
        match res {
            Ok((idx, run)) => done[idx] = Some(run),
            // panic / 被取消的子任务来不及写自己的终态：槽位留 `None`，由下面的
            // 「异常终止」分支如实标注 failed，让整批结果照常交付。
            Err(e) => tracing::error!("子代理任务 panic 或被取消: {e}"),
        }
    }

    let mut ok_all = true;
    let mut results = Vec::with_capacity(done.len());
    for (idx, slot) in done.into_iter().enumerate() {
        // 本子任务的参数字段（description / 生效类型 / 是否显式指定 / 参数问题）
        let task_meta = meta
            .get(idx)
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let Some(run) = slot else {
            ok_all = false;
            // 走到这里只有一个成因：该子任务的 future **panic 或被取消**，来不及写自己的终态。
            // 文案只说这两者，不得再写「超时」——等待已无预算，不存在超时终止这条路径。
            let mut entry = serde_json::json!({
                "name": "", "status": "failed",
                "error": "子代理任务异常终止（panic 或被取消，未返回结果）"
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
            "batch_id": run.batch_id,
            "depth": run.depth,
            "parent_subagent_run_id": run.parent_subagent_run_id,
            "root_run_id": run.root_run_id,
            "isolation": run.isolation,
            "patch_path": run.patch_path,
            "diff_stat": run.diff_stat,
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
    let n = state.db.lock().and_then(|conn| {
        let n = conn.execute(
            "UPDATE subagent_runs SET status='failed', error='进程重启中断', updated_at=?1 WHERE status IN ('pending','running')",
            rusqlite::params![crate::clock::now_rfc3339()],
        )?;
        // 同步终态化子代理子会话里遗留的活跃 run：它们与主任务 run 同表，但不会被
        // recover_runs 恢复（list_recoverable_runs 已排除子代理子会话）。若不在此收尾，
        // 会永久停留在 running，成为「僵尸任务」（占着 idx_runs_one_active 的活跃位）。
        let orphan_runs = conn.execute(
            "UPDATE runs SET status='interrupted', error='进程重启中断（子代理任务）', updated_at=?1, finished_at=?1
             WHERE status IN ('pending','running')
               AND session_id IN (SELECT session_id FROM subagent_runs WHERE session_id IS NOT NULL)",
            rusqlite::params![crate::clock::now_rfc3339()],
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
        Err(e) => crate::routes::server_err(e),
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
        Err(e) => crate::routes::server_err(e),
    }
}

// ---------------------------------------------------------------------------
// 子模块
// ---------------------------------------------------------------------------

/// 子代理结果回填（历史重建时修补一次数据）。见模块注释。
pub(crate) mod recover;

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
