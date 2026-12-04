//! 定时任务的 HTTP 面：列表 / 新建 / 改 / 删 / 立即运行。
//!
//! # 请求体只带「用户改得动的东西」
//!
//! 排期算出来的 `next_run_at`、绑定到的 `session_id`、最近一次 run 的成败，
//! 一律由服务端算、由服务端写回（`服务器权威.md`）：请求体里出现这些字段会被
//! `deny_unknown_fields` 当场 422，而不是静默忽略后「改了不生效」。
//!
//! # PATCH 是**合并语义**
//!
//! 少发的字段保持原值——但合并后的整份草稿仍要重新过一遍
//! [`crate::schedule::normalize`]，因为 `spec` / `kind` / `enabled` 的任一处变化
//! 都要求重算下一次触发时刻。这也是「改排期之后到点时间立刻正确」的唯一保障。
//!
//! # 立即运行不推进排期
//!
//! 「现在就跑一次」是用户的即时要求，不是到点触发：它**不**改动 `next_run_at`
//! （到点那次照常会来）。它仍然记账（`last_run_*` / `run_count`），否则界面上
//! 看不出刚才那次真的跑过。

use super::*;

/// 新建一条定时任务的请求体。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::routes) struct ScheduleCreateReq {
    pub(in crate::routes) title: String,
    pub(in crate::routes) cwd: String,
    pub(in crate::routes) prompt: String,
    /// `cron` 或 `interval`（大小写不敏感，服务端归一）
    pub(in crate::routes) kind: String,
    /// cron 表达式或间隔秒数（字符串形态，便于前端原样回填）
    pub(in crate::routes) spec: String,
    #[serde(default = "default_enabled")]
    pub(in crate::routes) enabled: bool,
}

/// 缺省启用：没有一个显式 `enabled` 的提交，按「用户想让它跑」理解。
fn default_enabled() -> bool {
    true
}

/// 部分更新：只发改动过的字段。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::routes) struct SchedulePatchReq {
    #[serde(default)]
    pub(in crate::routes) title: Option<String>,
    #[serde(default)]
    pub(in crate::routes) cwd: Option<String>,
    #[serde(default)]
    pub(in crate::routes) prompt: Option<String>,
    #[serde(default)]
    pub(in crate::routes) kind: Option<String>,
    #[serde(default)]
    pub(in crate::routes) spec: Option<String>,
    #[serde(default)]
    pub(in crate::routes) enabled: Option<bool>,
}

/// `GET /api/schedules`：全部定时任务 + 上限（界面上「已用 N/上限」的读数）。
pub(in crate::routes) async fn list_schedules(State(state): State<SharedState>) -> Response {
    match state.db.list_scheduled_tasks() {
        Ok(tasks) => Json(serde_json::json!({
            "tasks": tasks,
            "limit": crate::schedule::MAX_SCHEDULES,
        }))
        .into_response(),
        Err(e) => server_err(e),
    }
}

/// `POST /api/schedules`：新建。成功 201 + 落库后的行（含服务端算出的 `next_run_at`）。
pub(in crate::routes) async fn create_schedule(
    State(state): State<SharedState>,
    Json(req): Json<ScheduleCreateReq>,
) -> Response {
    let draft = crate::schedule::Draft {
        title: req.title,
        cwd: req.cwd,
        prompt: req.prompt,
        kind: req.kind,
        spec: req.spec,
        enabled: req.enabled,
    };
    let norm = match crate::schedule::normalize(&draft, crate::clock::unix_secs()) {
        Ok(n) => n,
        Err(message) => return bad_request(message),
    };
    match crate::schedule::create(&state.db, &norm) {
        Ok(task) => (StatusCode::CREATED, Json(task)).into_response(),
        Err(e) if e.is::<crate::db::ScheduleFull>() => {
            error_response(StatusCode::CONFLICT, e.to_string())
        }
        Err(e) => server_err(e),
    }
}

/// `PATCH /api/schedules/:id`：合并式更新。不存在 → 404（不静默成功）。
pub(in crate::routes) async fn update_schedule(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SchedulePatchReq>,
) -> Response {
    let existing = match state.db.get_scheduled_task(&id) {
        Ok(Some(t)) => t,
        Ok(None) => return schedule_not_found(),
        Err(e) => return server_err(e),
    };
    // 合并：没发的字段沿用库里那份。整份再过一次校验——`spec` / `kind` / `enabled`
    // 任一处变化都必须重算 `next_run_at`，否则改了排期却按旧时刻触发。
    let draft = crate::schedule::Draft {
        title: req.title.unwrap_or(existing.title),
        cwd: req.cwd.unwrap_or(existing.cwd),
        prompt: req.prompt.unwrap_or(existing.prompt),
        kind: req.kind.unwrap_or(existing.kind),
        spec: req.spec.unwrap_or(existing.spec),
        enabled: req.enabled.unwrap_or(existing.enabled),
    };
    let norm = match crate::schedule::normalize(&draft, crate::clock::unix_secs()) {
        Ok(n) => n,
        Err(message) => return bad_request(message),
    };
    match state
        .db
        .update_scheduled_task(&id, &crate::schedule::patch_of(&norm))
    {
        Ok(Some(task)) => Json(task).into_response(),
        Ok(None) => schedule_not_found(),
        Err(e) => server_err(e),
    }
}

/// `DELETE /api/schedules/:id`：删除配置。204（幂等：不存在也是 404，不假装删掉了）。
///
/// 只删定时任务本身，**不删**它跑出来的会话与历史：那些是用户读过的记录，
/// 删配置不该带走历史（与「删会话」是两件独立的事）。
pub(in crate::routes) async fn delete_schedule(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.delete_scheduled_task(&id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => schedule_not_found(),
        Err(e) => server_err(e),
    }
}

/// `POST /api/schedules/:id/run`：立即跑一次（不等到点）。
///
/// 与到点触发共用 [`crate::schedule::trigger`]：会话里已有活跃任务时返回 **409**
/// （同一任务不叠加），其余失败 500。
pub(in crate::routes) async fn run_schedule_now(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let task = match state.db.get_scheduled_task(&id) {
        Ok(Some(t)) => t,
        Ok(None) => return schedule_not_found(),
        Err(e) => return server_err(e),
    };
    match crate::schedule::trigger(&state, &task) {
        Ok((session_id, run_id)) => {
            // 记账：不动 `next_run_at`（到点那次照常会来），但要留下「刚跑过」的事实。
            if let Err(e) = state.db.record_schedule_fired(
                &task.id,
                crate::clock::unix_secs(),
                task.next_run_at,
                &session_id,
                &run_id,
            ) {
                // 任务已经跑起来了，只是记账失败：如实记日志，不谎报失败。
                tracing::warn!(schedule = %task.id, "立即运行已启动，但结果记账失败: {e:#}");
            }
            (
                StatusCode::ACCEPTED,
                Json(serde_json::json!({
                    "ok": true,
                    "run_id": run_id,
                    "session_id": session_id,
                })),
            )
                .into_response()
        }
        Err(crate::schedule::TriggerError::Busy(message)) => {
            error_response(StatusCode::CONFLICT, message)
        }
        Err(crate::schedule::TriggerError::Failed(message)) => server_err(anyhow::anyhow!(message)),
    }
}

/// 「定时任务不存在」的唯一出口：一律 404。
fn schedule_not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, "定时任务不存在（可能已被删除）")
}
