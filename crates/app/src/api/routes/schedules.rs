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
//! [`crate::engine::schedule::normalize`]，因为 `spec` / `kind` / `enabled` 的任一处变化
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
pub(in crate::api::routes) struct ScheduleCreateReq {
    pub(in crate::api::routes) title: String,
    pub(in crate::api::routes) cwd: String,
    pub(in crate::api::routes) prompt: String,
    /// `cron` 或 `interval`（大小写不敏感，服务端归一）
    pub(in crate::api::routes) kind: String,
    /// cron 表达式或间隔秒数（字符串形态，便于前端原样回填）
    pub(in crate::api::routes) spec: String,
    #[serde(default = "default_enabled")]
    pub(in crate::api::routes) enabled: bool,
}

/// 缺省启用：没有一个显式 `enabled` 的提交，按「用户想让它跑」理解。
fn default_enabled() -> bool {
    true
}

/// 部分更新：只发改动过的字段。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::routes) struct SchedulePatchReq {
    #[serde(default)]
    pub(in crate::api::routes) title: Option<String>,
    #[serde(default)]
    pub(in crate::api::routes) cwd: Option<String>,
    #[serde(default)]
    pub(in crate::api::routes) prompt: Option<String>,
    #[serde(default)]
    pub(in crate::api::routes) kind: Option<String>,
    #[serde(default)]
    pub(in crate::api::routes) spec: Option<String>,
    #[serde(default)]
    pub(in crate::api::routes) enabled: Option<bool>,
}

/// `GET /api/schedules`：全部定时任务 + 上限（界面上「已用 N/上限」的读数）。
pub(in crate::api::routes) async fn list_schedules(State(state): State<SharedState>) -> Response {
    match state.db.list_scheduled_tasks() {
        Ok(tasks) => Json(serde_json::json!({
            "tasks": tasks,
            "limit": crate::engine::schedule::MAX_SCHEDULES,
        }))
        .into_response(),
        Err(e) => server_err(e),
    }
}

/// `POST /api/schedules`：新建。成功 201 + 落库后的行（含服务端算出的 `next_run_at`）。
pub(in crate::api::routes) async fn create_schedule(
    State(state): State<SharedState>,
    Json(req): Json<ScheduleCreateReq>,
) -> Response {
    let draft = crate::engine::schedule::Draft {
        title: req.title,
        cwd: req.cwd,
        prompt: req.prompt,
        kind: req.kind,
        spec: req.spec,
        enabled: req.enabled,
    };
    let norm = match crate::engine::schedule::normalize(&draft, crate::platform::clock::unix_secs())
    {
        Ok(n) => n,
        Err(message) => return bad_request(message),
    };
    match crate::engine::schedule::create(&state.db, &norm) {
        Ok(task) => (StatusCode::CREATED, Json(task)).into_response(),
        Err(e) if e.is::<crate::platform::db::ScheduleFull>() => {
            error_response(StatusCode::CONFLICT, e.to_string())
        }
        Err(e) => server_err(e),
    }
}

/// `PATCH /api/schedules/:id`：合并式更新。不存在 → 404（不静默成功）。
pub(in crate::api::routes) async fn update_schedule(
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
    let draft = crate::engine::schedule::Draft {
        title: req.title.unwrap_or(existing.title),
        cwd: req.cwd.unwrap_or(existing.cwd),
        prompt: req.prompt.unwrap_or(existing.prompt),
        kind: req.kind.unwrap_or(existing.kind),
        spec: req.spec.unwrap_or(existing.spec),
        enabled: req.enabled.unwrap_or(existing.enabled),
    };
    let norm = match crate::engine::schedule::normalize(&draft, crate::platform::clock::unix_secs())
    {
        Ok(n) => n,
        Err(message) => return bad_request(message),
    };
    match state
        .db
        .update_scheduled_task(&id, &crate::engine::schedule::patch_of(&norm))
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
pub(in crate::api::routes) async fn delete_schedule(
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
/// 与到点触发共用 [`crate::engine::schedule::trigger`]：会话里已有活跃任务时返回 **409**
/// （同一任务不叠加），其余失败 500。
pub(in crate::api::routes) async fn run_schedule_now(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let task = match state.db.get_scheduled_task(&id) {
        Ok(Some(t)) => t,
        Ok(None) => return schedule_not_found(),
        Err(e) => return server_err(e),
    };
    match crate::engine::schedule::trigger(&state, &task) {
        Ok((session_id, run_id)) => {
            // 记账：不动 `next_run_at`（到点那次照常会来），但要留下「刚跑过」的事实。
            if let Err(e) = state.db.record_schedule_fired(
                &task.id,
                crate::platform::clock::unix_secs(),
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
        Err(crate::engine::schedule::TriggerError::Busy(message)) => {
            error_response(StatusCode::CONFLICT, message)
        }
        Err(crate::engine::schedule::TriggerError::Failed(message)) => {
            server_err(anyhow::anyhow!(message))
        }
    }
}

/// `POST /api/schedules/preview`：只算不存——把「这条排期接下来会在什么时候跑」
/// 当场告诉界面。
///
/// 为什么必须有它（这是体验上最要紧的一条）：cron 表达式写错了**保存才知道**，
/// 而用户唯一能判断「我写对了吗」的依据就是「下次几点」。没有预览，普通人只能靠
/// 反复保存、看列表、再改——每次都是一次真实写库。
///
/// 判据与真实触发**同一实现**（[`crate::engine::schedule::normalize_spec`] +
/// `next_run_at`）：预览说会跑，到点就一定会跑；前端不另写一份 cron 解析。
///
/// 响应形状刻意**不用 `error` 字段**：排期非法在这里是**正常结果**（用户正在打字），
/// 不是请求失败。`valid:false` + `message` 让界面把话显示在输入框旁边，
/// 而 `request()` 也不会把它当成异常抛出来。
pub(in crate::api::routes) async fn preview_schedule(
    Json(req): Json<SchedulePreviewReq>,
) -> Response {
    let kind = match crate::engine::schedule::normalize_kind(&req.kind) {
        Ok(k) => k,
        Err(message) => {
            return Json(serde_json::json!({ "valid": false, "message": message })).into_response()
        }
    };
    let spec = match crate::engine::schedule::normalize_spec(kind, &req.spec) {
        Ok(s) => s,
        Err(message) => {
            return Json(serde_json::json!({ "valid": false, "message": message })).into_response()
        }
    };
    // 接下来三次：只给一次的话「每周一 9:00」与「每天 9:00」看起来一样，
    // 用户还是要自己推理。三次足以看出节奏（含跨周末 / 跨月）。
    let mut next_runs: Vec<u64> = Vec::new();
    let mut cursor = crate::platform::clock::unix_secs();
    for _ in 0..3 {
        match crate::engine::schedule::next_run_at(kind, &spec, cursor) {
            Ok(n) => {
                next_runs.push(n);
                // 往前挪一秒再算，避免同一次时刻被算两遍（cron 是分钟粒度，
                // 推进到下一分钟由 `next_after` 自己保证；这里只保证游标前进）。
                cursor = n;
            }
            Err(message) => {
                return Json(serde_json::json!({ "valid": false, "message": message }))
                    .into_response()
            }
        }
    }
    Json(serde_json::json!({
        "valid": true,
        "kind": kind,
        "spec": spec,
        "next_runs": next_runs,
    }))
    .into_response()
}

/// 预览请求体（只要排期本身：工作目录 / 标题与「什么时候跑」无关）。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::routes) struct SchedulePreviewReq {
    pub(in crate::api::routes) kind: String,
    pub(in crate::api::routes) spec: String,
}

/// 「定时任务不存在」的唯一出口：一律 404。
fn schedule_not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, "定时任务不存在（可能已被删除）")
}
