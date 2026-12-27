//! 后台任务（`background_run` 启动的 shell 进程）的**只读管理端点**。
//!
//! 为何需要这一层：后台任务此前**完全没有 HTTP 面**——只有模型能通过
//! `background_kill` / `background_output` 工具间接操作，用户与运维在 UI 上既看不见它，
//! 也无法终止它。而单个后台任务可跑至 `ASYNC_HARD_LIMIT`（24 小时），
//! 于是「点停止只取消了 run 的等待，后台进程仍在跑且无任何入口终止」。
//!
//! 端点设计刻意保持**只读 + 终止**两件事，不引入「启动后台任务」的 HTTP 入口：
//! 启动路径归 agent 工具所有（cwd / 权限由 `ToolContext` 约束），HTTP 层若也能启动，
//! 就等于开出一个绕过工具上下文约束的旁路。

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::platform::state::SharedState;

use super::error_response;

#[derive(Deserialize)]
pub(super) struct TaskQuery {
    /// 状态过滤：`running` / `completed` / `failed` / `killed` / `timed_out`
    #[serde(default)]
    pub(super) status: Option<String>,
    /// 返回条数上限（默认 100，夹到 1..=500）
    #[serde(default)]
    pub(super) limit: Option<usize>,
    /// 按会话过滤：只返回该会话名下的任务（右栏只展示当前会话；设置页不传 = 全局）。
    #[serde(default)]
    pub(super) session_id: Option<String>,
}

/// 后台任务清单：`{ tasks: [...], stats: { total, running }, durable, session_id }`。
///
/// 任务注册表是**纯内存**的（进程重启即丢，见 [`crate::tools::tasks`] 模块文档），
/// 因此响应里如实带上这一点，避免调用方把「空列表」误解为「从来没跑过任务」。
/// `session_id` 是过滤回显：传了就只算该会话的任务与 stats；没传 = 全局。
pub(super) async fn list_tasks(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<TaskQuery>,
) -> Response {
    let status = q.status.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let limit = q.limit.unwrap_or(100);
    let session = q
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (total, running) = state.tools.task_stats_for(session);
    Json(serde_json::json!({
        "tasks": state.tools.task_snapshots(status, limit, session),
        "stats": { "total": total, "running": running },
        // 如实声明生命周期边界：本列表只反映**本次进程**启动以来的任务。
        "durable": false,
        "session_id": session,
    }))
    .into_response()
}

/// 终止一个后台任务（整个进程树）。幂等：已终态的任务返回 200 并说明当前状态。
pub(super) async fn cancel_task(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.tools.kill_background_task(&id) {
        Some(message) => {
            Json(serde_json::json!({ "ok": true, "id": id, "message": message })).into_response()
        }
        None => error_response(
            StatusCode::NOT_FOUND,
            "任务不存在（可能 ID 无效，或服务已重启——后台任务仅保存在内存中）",
        ),
    }
}
