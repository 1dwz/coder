//! HTTP 路由：会话/消息/任务/设置/工具/技能 API、任务事件 SSE、内嵌前端静态资源。
//!
//! 任务模型：/api/chat 创建 Run（DB 持久化，pending）后立即返回 202，agent 后台执行；
//! 事件先写 run_events（唯一事实源）再广播，前端经 GET /api/runs/:id/events 先重放后实时订阅。
//! 任务生命周期与 SSE 连接解耦：F5 刷新/切换会话/断网不影响任务，进程重启自动恢复执行。

use std::convert::Infallible;

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

use crate::agent;
use crate::state::{AppState, SharedState};

/// 主路由（State = SharedState）：由 main.rs 在 merge 完 autopilot::router() 后统一 with_state。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/", get(assets))
        .route("/*path", get(assets))
        .route("/api/health", get(health))
        .route("/api/session", post(create_session))
        .route("/api/sessions", get(list_sessions))
        .route("/api/sessions/:id", delete(delete_session))
        .route("/api/sessions/:id/model", post(set_session_model))
        .route("/api/pins", get(list_pins))
        .route("/api/pins/toggle", post(toggle_pin))
        .route("/api/workspaces/names", get(list_workspace_names))
        .route("/api/workspaces/rename", post(rename_workspace))
        .route("/api/sessions/:id/messages", get(list_messages))
        .route("/api/sessions/:id/tokens", get(session_tokens))
        .route("/api/sessions/:id/active-run", get(session_active_run))
        .route("/api/sessions/:id/goal", post(goal_command))
        .route("/api/chat", post(chat))
        .route("/api/runs/:id/events", get(run_events))
        .route("/api/runs/:id/status", get(run_status))
        .route("/api/runs/:id/cancel", post(cancel_run))
        .route("/api/runs/:id/input", post(input_to_run))
        .route("/api/sessions/:id/queue", get(list_queue).post(queue_run))
        .route("/api/sessions/:id/queue/:qid", delete(remove_queue))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/tools", get(list_tools))
        .route(
            "/api/tools/policy",
            get(get_tool_policy).put(put_tool_policy),
        )
        .route("/api/tools/reload", post(tool_policy_reload))
        .route("/api/mcp/servers", get(list_mcp_servers))
        .route("/api/mcp/reload", post(mcp_reload))
        .route("/api/mcp/servers/:name/reconnect", post(mcp_reconnect))
        .route("/api/mcp/servers/:name/stop", post(mcp_stop))
        .route("/api/mcp/servers/:name/enabled", post(mcp_set_enabled))
        .route(
            "/api/plugins/servers",
            get(list_plugins).post(plugin_upsert),
        )
        .route("/api/plugins/reload", post(plugin_reload))
        .route("/api/plugins/servers/:name", delete(plugin_remove))
        .route(
            "/api/plugins/servers/:name/reconnect",
            post(plugin_reconnect),
        )
        .route("/api/plugins/servers/:name/stop", post(plugin_stop))
        .route(
            "/api/plugins/servers/:name/enabled",
            post(plugin_set_enabled),
        )
        .route("/api/skills", get(list_skills))
        .route("/api/files", get(list_files))
        .route("/api/rules", get(list_rules))
        .route("/api/agents", get(list_agents))
        .route("/api/pick-workspace", post(pick_workspace))
        .route("/api/new-workspace", post(new_workspace))
        .route("/api/dirs", get(list_dirs))
        .route("/api/bookmarks", post(add_bookmark))
        .route("/api/bookmarks/remove", post(remove_bookmark))
        .route("/api/paste", post(save_paste))
}

async fn health(State(state): State<SharedState>) -> Response {
    let snap = crate::health::snapshot(&state).await;
    // 半死（DB 探针失败）返回 503，使外部 watchdog 能据此判定「进程活着但不可用」，
    // 而不是像裸 "ok" 那样无法区分健康与僵死。
    let code = if snap["status"] == "ok" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(snap)).into_response()
}

#[derive(Deserialize)]
struct CreateSessionReq {
    cwd: String,
}

async fn create_session(
    State(state): State<SharedState>,
    Json(req): Json<CreateSessionReq>,
) -> Response {
    let cwd = req.cwd.trim().to_string();
    if cwd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "cwd 不能为空"})),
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
    match state.db.create_session(&cwd) {
        Ok(s) => Json(s).into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话列表 + 各会话最新任务摘要（侧栏「运行中」标记）。
///
/// 默认**排除子代理子会话**（`include_subagents=false`）——子代理为执行子任务各自 create_session，
/// 若不排除会混入用户任务列表。需要查看时传 `?include_subagents=true`。
async fn list_sessions(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ListSessionsQuery>,
) -> Response {
    // 会话级模型选择集合：DTO 里带上 `model`（未指定为 undefined）→ 前端按会话显示/恢复。
    // 置顶是**工作区级**的（见 GET /api/pins），不再随会话 DTO 下发。
    let session_models = crate::session_models::load(&state.db);
    let queued_counts = state.db.queued_counts().unwrap_or_default();
    match state.db.list_sessions_with_runs(!q.include_subagents) {
        Ok(rows) => {
            let dtos: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(s, brief)| {
                    let model = session_models.get(&s.id);
                    let queued = queued_counts.get(&s.id).copied().unwrap_or(0);
                    serde_json::json!({
                        "id": s.id,
                        "cwd": s.cwd,
                        "title": s.title,
                        "created_at": s.created_at,
                        "updated_at": s.updated_at,
                        "model": model,
                        "active_run": brief,
                        "queued": queued,
                    })
                })
                .collect();
            Json(dtos).into_response()
        }
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
struct SessionModelReq {
    /// 模型名（须存在于 llm_models 的 name）；空串 = 清除该会话的显式指定（回退全局）。
    model: String,
}

/// 设置某会话使用的模型（会话级隔离，互不影响）。返回 `{ ok, model }`。
///
/// 校验：会话必须存在；非空的 model 必须在 llm_models 中（按 name），否则 400
/// （避免会话被指定到一个不存在的模型而无声退回 mock）。空串表示「跟随全局」。
async fn set_session_model(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SessionModelReq>,
) -> Response {
    if state.db.get_session(&id).ok().flatten().is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "会话不存在"})),
        )
            .into_response();
    }
    let model = req.model.trim();
    if !model.is_empty() {
        let exists = crate::settings::load_models(&state.db)
            .iter()
            .any(|m| m.name == model);
        if !exists {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": format!("模型不存在: {model}")})),
            )
                .into_response();
        }
    }
    match crate::session_models::set(&state.db, &id, model) {
        Ok(applied) => Json(serde_json::json!({ "ok": true, "model": applied })).into_response(),
        Err(e) => server_err(e),
    }
}

/// 置顶工作区列表（侧栏「置顶」分组）。返回 `{pins: [cwd...]}`。
///
/// 置顶是**工作区级**的：置顶的工作区即使没有任何会话也应在侧栏常驻，
/// 因此不随会话列表下发，而是单独读取这份 cwd 列表。
async fn list_pins(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({ "pins": crate::pins::load(&state.db) })).into_response()
}

/// 切换工作区置顶状态（侧栏「置顶」分组）。返回 `{pinned, pins}`。
#[derive(Deserialize)]
struct PinToggleReq {
    cwd: String,
}

async fn toggle_pin(State(state): State<SharedState>, Json(req): Json<PinToggleReq>) -> Response {
    let cwd = req.cwd.trim();
    if cwd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "cwd 不能为空"})),
        )
            .into_response();
    }
    match crate::pins::toggle(&state.db, cwd) {
        Ok((pinned, pins)) => {
            Json(serde_json::json!({ "pinned": pinned, "pins": pins })).into_response()
        }
        Err(e) => server_err(e),
    }
}

/// 工作区别名（侧栏显示名）列表。返回 `{names: [{cwd, name}]}`。
///
/// 与置顶同样是**工作区级**属性：单独读取，不随会话列表下发（工作区可能没有会话）。
/// 前端按路径归一比较把别名应用到「置顶」与「工作区」两处分组标题。
async fn list_workspace_names(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({ "names": crate::workspaces::load(&state.db) })).into_response()
}

#[derive(Deserialize)]
struct WorkspaceRenameReq {
    cwd: String,
    /// 新显示名；去空白后为空 = 清除别名（回落目录名）。
    #[serde(default)]
    name: String,
}

/// 重命名工作区（设置侧栏显示名）。返回 `{names: [...]}`。
///
/// 只改显示名，不动真实路径——工作目录仍是执行隔离边界。
async fn rename_workspace(
    State(state): State<SharedState>,
    Json(req): Json<WorkspaceRenameReq>,
) -> Response {
    let cwd = req.cwd.trim();
    if cwd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "cwd 不能为空" })),
        )
            .into_response();
    }
    match crate::workspaces::set_name(&state.db, cwd, &req.name) {
        Ok(names) => Json(serde_json::json!({ "names": names })).into_response(),
        Err(e) => server_err(e),
    }
}

async fn delete_session(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    // 先请求取消该会话所有活跃任务（协作式信号），再删库（任务若仍在跑，其后续事件成为孤儿记录，可接受）
    state.runs.cancel_session_runs(&id);
    match state.db.delete_session(&id) {
        Ok(_) => {
            // 置顶按工作区（cwd）保存，不随会话删除而变——无需清理。
            // 同步剔除会话级模型选择残留。失败只告警：主删除已成功，残留行
            // 只是脏数据，不该把整个删除请求判为失败。
            if let Err(e) = crate::session_models::remove(&state.db, &id) {
                tracing::warn!(session = %id, "会话已删除，但会话级模型残留剔除失败: {e:#}");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => server_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct ListSessionsQuery {
    /// 是否把子代理子会话也计入列表（默认 false = 只看用户任务）。
    #[serde(default, deserialize_with = "de_bool_or_int")]
    include_subagents: bool,
}

#[derive(Debug, Deserialize)]
struct MessagesQuery {
    /// UI 默认展示完整历史；传 0/false 可仅取未被压缩取代的上下文历史。
    /// 兼容 `0`/`1`/`true`/`false`（此前只认 true/false，文档承诺的 0/1 会 400）。
    #[serde(default = "default_true", deserialize_with = "de_bool_or_int")]
    include_superseded: bool,
}

fn default_true() -> bool {
    true
}

/// 宽松布尔：`true`/`1`/`yes` → true，`false`/`0`/`no` → false（否则反序列化错误）。
fn de_bool_or_int<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => Err(serde::de::Error::custom(format!(
            "expected true/false or 0/1, got {other:?}"
        ))),
    }
}

async fn list_messages(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    AxumQuery(query): AxumQuery<MessagesQuery>,
) -> Response {
    // 中断缺口落盘：用户重开会话查看历史时，把「assistant 声明了工具调用但无结果」的缺口
    // 补写成显式占位 tool 结果（幂等）。否则用户看到的是「助手说了要做但什么都没发生」，
    // 无法判断是被中断；且缺口只能靠每次重放时重新推断（隐性状态）。
    if let Err(e) = state
        .db
        .backfill_dangling_tool_results(&id, "上次任务中断（进程重启/看门狗重启）")
    {
        tracing::warn!(session = %id, "list_messages 触发中断缺口落盘失败: {e:#}");
    }
    match state
        .db
        .list_messages_filtered(&id, query.include_superseded)
    {
        Ok(m) => Json(m).into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话 token 汇总：主会话合计 + 子代理子会话合计 + 合并总计 + 缓存命中率。
///
/// 顶栏「输入/输出」应为**含子任务的总消耗**：子代理各自在独立子会话里执行，其 usage
/// 不在主会话 messages 中，必须按 `subagent_runs.parent_session_id` 关联求和。
///
/// 缓存命中率 = 缓存读 / 全部输入（缓存读 + 实收 + 缓存写），以**千分比整数**返回，
/// 避免浮点误差；分母为 0 时返回 0（无输入 → 无命中率可言）。
async fn session_tokens(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let main = state.db.message_token_totals(&id);
    let sub = state.db.subagent_token_totals(&id);
    match (main, sub) {
        (Ok(main), Ok(sub)) => {
            let (p0, c0, b0, r0, w0) = main;
            let (p1, c1, b1, r1, w1) = sub;
            let current_prompt = state.db.last_prompt_tokens(&id).unwrap_or(0);
            // 合并总计（主会话 + 子代理子会话）
            let prompt = p0 + p1;
            let completion = c0 + c1;
            let billed = b0 + b1;
            let cache_read = r0 + r1;
            let cache_write = w0 + w1;
            let input_total = cache_read + billed + cache_write;
            let hit_permille = if input_total > 0 {
                cache_read * 1000 / input_total
            } else {
                0
            };
            Json(serde_json::json!({
                // 合并总计（含子代理）：顶栏展示用
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "prompt_tokens_billed": billed,
                "cache_read_tokens": cache_read,
                "cache_write_tokens": cache_write,
                "current_prompt_tokens": current_prompt,
                // 缓存命中率（千分比整数，如 875 = 87.5%）
                "cache_hit_permille": hit_permille,
                // 主会话 / 子代理分开返回：便于前端区分「主任务」与「子任务」消耗
                "main": {
                    "prompt_tokens": p0,
                    "completion_tokens": c0,
                    "prompt_tokens_billed": b0,
                    "cache_read_tokens": r0,
                    "cache_write_tokens": w0,
                },
                "subagent": {
                    "prompt_tokens": p1,
                    "completion_tokens": c1,
                    "prompt_tokens_billed": b1,
                    "cache_read_tokens": r1,
                    "cache_write_tokens": w1,
                },
            }))
            .into_response()
        }
        (Err(e), _) | (_, Err(e)) => server_err(e),
    }
}

#[derive(Deserialize)]
struct GoalReq {
    command: String,
}

async fn goal_command(
    State(state): State<SharedState>,
    AxumPath(session_id): AxumPath<String>,
    Json(req): Json<GoalReq>,
) -> Response {
    if state.db.get_session(&session_id).ok().flatten().is_none() {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"会话不存在"}))).into_response();
    }
    let command = req.command.trim();
    let current = crate::goal::load(&state.db, &session_id);
    let lower = command.to_ascii_lowercase();
    if lower == "status" || lower == "help" || command.is_empty() {
        return Json(serde_json::json!({"ok":true,"goal":current,"action":"status"})).into_response();
    }
    if lower == "clear" {
        return match crate::goal::clear(&state.db, &session_id) {
            Ok(()) => Json(serde_json::json!({"ok":true,"goal":null,"action":"clear"})).into_response(),
            Err(e) => server_err(e),
        };
    }
    if lower == "pause" {
        if let Some(mut goal) = current {
            goal.status = crate::goal::Status::Paused;
            return match crate::goal::save(&state.db, &session_id, &goal) {
                Ok(()) => Json(serde_json::json!({"ok":true,"goal":goal,"action":"pause"})).into_response(),
                Err(e) => server_err(e),
            };
        }
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error":"当前没有 goal"}))).into_response();
    }
    if lower == "resume" || lower == "goal-resume" {
        let Some(mut goal) = current else { return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error":"当前没有 goal"}))).into_response(); };
        if matches!(goal.status, crate::goal::Status::Complete) { return Json(serde_json::json!({"ok":true,"goal":goal,"action":"resume"})).into_response(); }
        goal.status = crate::goal::Status::Active;
        goal.blocked_streak = 0;
        // 恢复状态落库失败必须上报：旧写法 `let _ =` 静默吞掉失败，用户以为已恢复，
        // 实际 goal 状态仍停在 paused，下轮 continue_prompt 会再次暂停。
        if let Err(e) = crate::goal::save(&state.db, &session_id, &goal) {
            return server_err(e);
        }
        let Some(prompt) = crate::goal::continue_prompt(&state.db, &session_id) else { return Json(serde_json::json!({"ok":true,"goal":crate::goal::load(&state.db,&session_id),"action":"resume"})).into_response(); };
        match state.runs.create_with_mode(&session_id, &prompt, None, None) {
            Ok(run) => { agent::spawn_run(state.clone(), run.id.clone(), true); Json(serde_json::json!({"ok":true,"goal":crate::goal::load(&state.db,&session_id),"run":run,"action":"resume"})).into_response() }
            Err(e) => (StatusCode::CONFLICT, Json(serde_json::json!({"error":e.to_string()}))).into_response(),
        }
    } else {
        let created = crate::goal::create(&state.db, &session_id, command, 100);
        if created.get("ok") != Some(&serde_json::Value::Bool(true)) { return (StatusCode::CONFLICT, Json(created)).into_response(); }
        let Some(goal) = crate::goal::load(&state.db, &session_id) else { return server_err(anyhow::anyhow!("goal 保存后无法读取")); };
        let prompt = crate::goal::initial_prompt(&goal);
        match state.runs.create_with_mode(&session_id, &prompt, None, None) {
            Ok(run) => { agent::spawn_run(state.clone(), run.id.clone(), true); Json(serde_json::json!({"ok":true,"goal":goal,"run":run,"action":"create"})).into_response() }
            Err(e) => (StatusCode::CONFLICT, Json(serde_json::json!({"error":e.to_string()}))).into_response(),
        }
    }
}

#[derive(Deserialize)]
struct ChatReq {
    session_id: String,
    content: String,
    /// 可选：随消息提交的图片（粘贴/拖拽的 PNG 等）。
    /// 每项 `{ mime, data }`，data 为 base64（不含 data URL 前缀）。
    #[serde(default)]
    images: Vec<crate::llm::ImagePart>,
}

/// 单条用户消息的**正文上限**（字节）。
///
/// 原本无上限：`content` 直接连同 base64 图片写进 SQLite，且每次 LLM 请求都带上，
/// 一次超大请求即可显著撑大 DB 与每轮上下文（局域网开启时同网段设备都可发）。
/// 1 MiB 远超正常输入；更大的内容应改用 `/api/paste`（有独立的 5 MiB 上限）或 @引用文件。
const MAX_CHAT_CONTENT_BYTES: usize = 1024 * 1024;
/// 单条消息随附图片的**base64 总字节上限**。单张图片按 data URL 发给模型，且会落库、
/// 并进入后续每轮上下文；不设限时几张超大图即可让每轮请求爆掉窗口。
const MAX_CHAT_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// 校验一条用户输入（正文与图片）：返回错误响应或已序列化的 images JSON。
///
/// `/api/chat`、`/api/runs/:id/input`、`/api/sessions/:id/queue` 共用同一套上限，
/// 避免新入口成为绕过限制的旁路（三处各自复制上限必然漂移）。
/// 错误用 `Box<Response>` 规避 clippy 的 large-err-variant 告警（axum Response 较大）。
#[allow(clippy::result_large_err)]
fn validate_input(
    content: &str,
    images: &[crate::llm::ImagePart],
) -> Result<Option<String>, Response> {
    if content.trim().is_empty() && images.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "内容为空"})),
        )
            .into_response());
    }
    if content.len() > MAX_CHAT_CONTENT_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({
                "error": format!(
                    "消息内容过大（{} 字节，上限 {} 字节）；长文本请改用大文本粘贴或 @引用文件",
                    content.len(),
                    MAX_CHAT_CONTENT_BYTES
                )
            })),
        )
            .into_response());
    }
    let images_bytes: usize = images.iter().map(|i| i.data.len()).sum();
    if images_bytes > MAX_CHAT_IMAGE_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({
                "error": format!(
                    "图片总大小过大（{images_bytes} 字节，上限 {MAX_CHAT_IMAGE_BYTES} 字节）"
                )
            })),
        )
            .into_response());
    }
    Ok(if images.is_empty() {
        None
    } else {
        serde_json::to_string(images).ok()
    })
}

/// 提交任务：创建 run（DB pending）→ 后台执行 → 立即返回 202 {run}。
/// 事件订阅走 GET /api/runs/:id/events（先重放后实时）；
/// **任务生命周期与前端连接解耦**——F5 刷新 / 切换会话 / 断网均不影响后台执行。
async fn chat(State(state): State<SharedState>, Json(req): Json<ChatReq>) -> Response {
    let images_json = match validate_input(&req.content, &req.images) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(_session) = state.db.get_session(&req.session_id).ok().flatten() else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "会话不存在"})),
        )
            .into_response();
    };
    let run = match state.runs.create_with_mode(
        &req.session_id,
        &req.content,
        None,
        images_json.as_deref(),
    ) {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({"error": e.to_string()})),
            )
                .into_response()
        }
    };
    // 经由 `agent::spawn_run` 而非裸 spawn：任务 future panic 时能补一次终态收尾，
    // 避免 run 永久停在 running / 活跃 entry 泄漏，把会话永久锁死（见 spawn_run 文档）。
    agent::spawn_run(state.clone(), run.id.clone(), true);
    (StatusCode::ACCEPTED, Json(run)).into_response()
}

#[derive(Deserialize)]
struct InputReq {
    /// 补入消息正文
    content: String,
    /// 可选图片（同 `/api/chat`）
    #[serde(default)]
    images: Vec<crate::llm::ImagePart>,
}

/// 运行中补入用户消息（**模拟用户输入**）：记录待插入的输入，在当前回合的**安全边界**并入上下文。
///
/// 语义：不在流式生成中途硬中断，而是在**当前一轮 LLM 请求完成后的边界**注入——
/// 与既有协作式取消同一节奏，代价是延迟一个 LLM 轮次，收益是注入点永远安全
/// （不会插进 assistant(tool_calls) 与其结果之间，破坏配对）。
///
/// 落位：插入消息按「插入当下已渲染到的位置」定位（`messages.surface_seq`），
/// 而不是因为 id 自增漂到回合输出之后——与用户界面所见一致。
///
/// 返回 202 `{ input }`；run 不存在或已终态 → 409（调用方应改用 `POST /api/chat`）。
///
/// 多条待生效插入按提交顺序排队，并在轮边界按 FIFO 顺序注入；调用方应在网络
/// 重试时自行避免重复提交。
async fn input_to_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
    Json(req): Json<InputReq>,
) -> Response {
    let images_json = match validate_input(&req.content, &req.images) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    // 会话 id 必须来自 run 本身（run 的归属会话，而非调用方声称的会话）；
    // 锚点由运行层按 session 定位（None → 本会话最后一条真实用户消息）。
    let Some(session_id) = state
        .db
        .get_run(&run_id)
        .ok()
        .flatten()
        .map(|r| r.session_id)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "任务不存在" })),
        )
            .into_response();
    };
    let run = state.runs.request_input(
        &run_id,
        &session_id,
        &req.content,
        images_json.as_deref(),
        None,
    );
    match run {
        Ok(Some(input)) => (StatusCode::ACCEPTED, Json(input)).into_response(),
        Ok(None) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "任务当前不在运行，无法插入消息；请改用普通消息提交"
            })),
        )
            .into_response(),
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
struct QueueReq {
    content: String,
    #[serde(default)]
    images: Vec<crate::llm::ImagePart>,
}

/// 排队提交任务：当前任务完成后自动执行（FIFO）。
///
/// 与 `POST /api/chat` 的区别：`/api/chat` 在会话忙时返回 409，本接口则**入队等待**，
/// 用于「依次提交多个任务」（完成 A 后自动开始 B），无需前端轮询重试。
async fn queue_run(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<QueueReq>,
) -> Response {
    let images_json = match validate_input(&req.content, &req.images) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if state.db.get_session(&id).ok().flatten().is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "会话不存在"})),
        )
            .into_response();
    }
    match state
        .db
        .enqueue_run(&id, &req.content, images_json.as_deref())
    {
        Ok(q) => {
            // 会话空闲（无活跃任务）时立刻出队执行，避免「排在队列里却没人推动」
            agent::promote_queued_now(&state, &id);
            (StatusCode::ACCEPTED, Json(q)).into_response()
        }
        // 队列满：是**调用方**的问题（且可自行等一会儿重试），必须给出 429 + 可读原因，
        // 而不是落到 server_err 的 500「服务端内部错误」——那会误导用户以为服务坏了。
        Err(e) if e.is::<crate::db::QueueFull>() => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话待执行队列（顺序即执行顺序）。
async fn list_queue(State(state): State<SharedState>, AxumPath(id): AxumPath<String>) -> Response {
    match state.db.list_queued_runs(&id) {
        Ok(items) => Json(serde_json::json!({ "queue": items })).into_response(),
        Err(e) => server_err(e),
    }
}

/// 撤销一条排队任务（用户取消尚未开始的任务）。
async fn remove_queue(
    State(state): State<SharedState>,
    AxumPath((id, qid)): AxumPath<(String, i64)>,
) -> Response {
    match state.db.get_queued_run(qid) {
        Ok(Some(q)) if q.session_id == id => match state.db.remove_queued_run(qid) {
            Ok(_) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => server_err(e),
        },
        Ok(_) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "排队任务不存在"})),
        )
            .into_response(),
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
struct RunEventsQuery {
    /// 重放起点（事件 seq，不含）；EventSource 断线重连时自动带 Last-Event-ID 头
    #[serde(default)]
    since: Option<i64>,
}

/// 任务轻量状态（**不建流**）：`{ id, status, phase, seq, terminal, outcome }`。
///
/// 为什么需要独立端点：SSE（`/events`）在浏览器把标签页切到后台时会**在客户端侧被静默
/// 节流甚至掐断**，而 EventSource 的自动重连同样受节流约束——回到前台时用户看到的就是
/// 「界面停在旧状态，按 F5 才恢复」。本端点是一条普通短请求，由前台的**心跳/前台恢复**
/// 探测主动调用，用来在「事件流已经不可信」时取得权威的 status 与事件游标 `seq`。
///
/// `seq` 与 `/api/runs/:id/events?since=<seq>` 的 `since` 同源（即 `run_events.id`），
/// 因此前端可以据此无缝重订阅，既不丢事件也不重复建流。
///
/// 不存在的 run 返回 200 + `terminal=true`：这是「终态」的如实表达（无从推进也无从恢复），
/// 前端据此直接收尾；返回 404 会让调用方多写一份错误分支。
async fn run_status(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    let status = state.db.get_run(&run_id).ok().flatten();
    match status {
        Some(run) => {
            let seq = state.db.run_event_max_seq(&run_id).unwrap_or(0);
            // 终态判据与 SSE 侧 is_terminal 一致，避免两处漂移
            let terminal = matches!(
                run.status.as_str(),
                "done" | "error" | "cancelled" | "interrupted"
            );
            Json(serde_json::json!({
                "id": run.id,
                "status": run.status,
                "phase": run.phase,
                "seq": seq,
                "terminal": terminal,
                // 终态原因（如中断原因）：前端收尾时可如实展示，无需再拉别的接口
                "error": run.error,
            }))
            .into_response()
        }
        None => Json(serde_json::json!({
            "id": run_id,
            "status": "error",
            "phase": null,
            "seq": 0,
            "terminal": true,
            "error": "任务不存在",
        }))
        .into_response(),
    }
}

/// 任务事件流（SSE）：① 重放 DB（id > since，无容量上限）→ ② 切实时广播（seq 去重）。
/// 广播丢帧（Lagged）回 DB 补齐；无活跃执行者时退化为 DB 轮询；任务终态后正常收尾。
/// 客户端断开只断订阅，任务不受影响。每条事件的 id = seq（Last-Event-ID 断点续传）。
async fn run_events(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
    headers: HeaderMap,
    AxumQuery(q): AxumQuery<RunEventsQuery>,
) -> Response {
    let since_from_header = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok());
    let since = q.since.or(since_from_header).unwrap_or(0);

    // 不存在的 run_id：立即收尾（发一条 error 事件），不要进入下方轮询——
    // is_terminal 对不存在的 run 恒为 false（is_some_and(None)），否则 loop 会每 300ms
    // 轮询一次 DB 永不退出，单次请求即长期占用一个后台 task（可被反复请求放大）。
    match state.db.get_run(&run_id) {
        Ok(None) => {
            let payload =
                serde_json::json!({"seq": 0, "type": "error", "message": "任务不存在"}).to_string();
            let stream = tokio_stream::once(Ok::<_, Infallible>(SseEvent::default().data(payload)));
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
        Ok(Some(_)) => {}
        Err(e) => {
            tracing::error!(run = %run_id, "查询任务失败: {e:#}");
            let payload = serde_json::json!({"seq": 0, "type": "error", "message": "查询任务失败"})
                .to_string();
            let stream = tokio_stream::once(Ok::<_, Infallible>(SseEvent::default().data(payload)));
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<(Option<i64>, String)>(128);
    tokio::spawn(async move {
        let mut last = since;
        let is_terminal = |state: &SharedState| -> bool {
            state.db.get_run(&run_id).ok().flatten().is_some_and(|r| {
                matches!(
                    r.status.as_str(),
                    "done" | "error" | "cancelled" | "interrupted"
                )
            })
        };

        // ① DB 重放（起点之后全部历史，无容量问题）
        match state.db.list_run_events(&run_id, since) {
            Ok(events) => {
                for e in events {
                    // 结构化 seq 直接来自 run_events.id，避免下游为取 id 再解析整条 payload
                    if tx.send((Some(e.id), e.payload)).await.is_err() {
                        return;
                    }
                    last = e.id;
                }
            }
            Err(e) => {
                tracing::error!(run = %run_id, "重放事件失败: {e:#}");
                // 该兜底错误事件没有真实 seq（id 传 None → 不写 SSE id 字段，保持原行为）
                let _ = tx
                    .send((
                        None,
                        serde_json::json!({"seq": 0, "type": "error", "message": "读取事件失败"})
                            .to_string(),
                    ))
                    .await;
                return;
            }
        }
        if is_terminal(&state) {
            // 终态 run 的事件已在 `finish_run` 中被清成**只剩一条 outcome 摘要**：
            // - 重放拿到了它 → 前端按既有终态契约（terminal=true）正常收尾，无需补发；
            // - `last == since`（即客户端起点已越过那条摘要，或库里没有）→ 必须显式补发，
            //   否则 SSE 以空 EOF 结束，浏览器 EventSource 会自动重连且前端永远收不到 onEnd。
            if last == since {
                let payload = terminal_event_payload(&state, &run_id, last);
                if tx.send((None, payload)).await.is_err() {
                    return;
                }
            }
            return;
        }

        // ② 实时段：广播优先，异动回 DB 补齐
        loop {
            if let Some(mut br) = state.runs.subscribe(&run_id) {
                loop {
                    match br.recv().await {
                        Ok((seq, payload)) => {
                            if seq <= last {
                                continue; // 竞态窗口内已重放过的
                            }
                            if tx.send((Some(seq), payload)).await.is_err() {
                                return;
                            }
                            last = seq;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            // 广播溢出：回 DB 补齐遗漏（DB 是权威）
                            if let Ok(events) = state.db.list_run_events(&run_id, last) {
                                for e in events {
                                    if tx.send((Some(e.id), e.payload)).await.is_err() {
                                        return;
                                    }
                                    last = e.id;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break, // 任务 finish：正常收尾
                    }
                }
            }
            // 无活跃 entry（任务尚未开始 / 已结束）：轮询 DB 兜底
            if let Ok(events) = state.db.list_run_events(&run_id, last) {
                for e in events {
                    if tx.send((Some(e.id), e.payload)).await.is_err() {
                        return;
                    }
                    last = e.id;
                }
            }
            if is_terminal(&state) {
                // 与初始重放相同：任务可能在本轮轮询期间完成并清理事件，
                // 必须发送显式终态而不是空 EOF。
                let payload = terminal_event_payload(&state, &run_id, last);
                let _ = tx.send((None, payload)).await;
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    });

    let stream = ReceiverStream::new(rx).map(|(seq, payload)| {
        // event id = seq：EventSource 断线自动带 Last-Event-ID 续传。
        // seq 直接取自上一步的结构化字段（run_events.id / 广播项），不再解析 payload。
        // 无 seq 的兜底事件（如重放失败的 error）不写 id，保持与旧行为一致。
        let mut ev = SseEvent::default().data(&payload);
        if let Some(seq) = seq {
            ev = ev.id(seq.to_string());
        }
        Ok::<_, Infallible>(ev)
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// 为「终态但重型事件已被回收」的 run 合成一条终态事件（SSE 收尾用）。
///
/// 为什么需要合成：`db::finish_run` 在终态事务里**清掉该 run 的重型流式事件**
/// （它们与 `messages.tool_result` 重复存整份工具输出，占库体积主体），只留一条
/// `outcome` 摘要。任何在终态之后才连上来的客户端（刷新页面、切换会话、断线重连）
/// 要么拿到那条 `outcome`，要么（`since` 已越过它时）什么都拿不到——后者必须靠本函数兜底，
/// 否则 SSE 以空 EOF 结束，浏览器 EventSource 会反复重连而前端永远收不到 onEnd。
///
/// 关键：**如实反映终态原因**，不要把不同的终态压成同一条模糊文案。
/// - `done` / `cancelled`：前端已有各自的收尾语义，`message` 留空（保持既有行为）。
/// - `interrupted`：任务被中断（如进程重启后清理僵尸 run），必须与 `done` 区分——
///   否则用户看到的就是「对话突然停了，什么提示都没有」。这里透传 `runs.error`
///   里的真实原因；缺失时给出兜底说明。
/// - 其它（含 `error`）：同样透传 `runs.error`，而不是硬编码「任务已结束」——
///   后者会丢掉失败原因，使前端与用户都无从判断到底为什么失败。
fn terminal_event_payload(state: &SharedState, run_id: &str, seq: i64) -> String {
    let run = state.db.get_run(run_id).ok().flatten();
    let status = run.as_ref().map(|r| r.status.as_str()).unwrap_or("error");
    let error = run.as_ref().and_then(|r| r.error.clone());
    terminal_payload_json(status, error.as_deref(), seq).to_string()
}

/// 终态事件的 JSON 构造（纯函数，供 SSE 合成与测试共用）。
///
/// `seq` 为 0 或负数时**不写** `seq` 字段：调用方以 `(None, payload)` 发送时
/// 本就不写 SSE 的 `id:`，避免 payload 里出现与 SSE id 不一致的 seq。
pub(crate) fn terminal_payload_json(
    status: &str,
    error: Option<&str>,
    seq: i64,
) -> serde_json::Value {
    let event_type = match status {
        "done" => "done",
        "cancelled" => "cancelled",
        // 中断在事件协议层用 `error` 承载（前端只认 done/cancelled/terminal），
        // 但正文必须说明「中断」而非笼统的「任务已结束」。
        _ => "error",
    };
    let message = match (status, error) {
        // done / cancelled 无需文案
        ("done", _) | ("cancelled", _) => String::new(),
        ("interrupted", Some(e)) if !e.trim().is_empty() => format!("任务已中断：{e}"),
        ("interrupted", _) => {
            "任务已中断（可能因进程重启或长时间无进展被回收）；可重新发送该消息继续".into()
        }
        (_, Some(e)) if !e.trim().is_empty() => e.to_string(),
        _ => "任务已结束".into(),
    };
    let mut v = serde_json::json!({
        "type": event_type,
        // 稳定的「摘要」标记：`type` 承载前端终态语义（done/error/cancelled）会变，
        // 而清理逻辑需要一条与 status 无关、恒定可识别的字段来区分「摘要」与「重型流式事件」。
        // 不用 `type` 做判据：它每终态不同，写在 SQL 里要枚举四种值，易漂移。
        "outcome": true,
        "terminal": true,
        // 补充结构化 status：前端据此把「中断」与「失败」区分展示，无需解析文案
        "status": status,
        "message": message,
    });
    if seq > 0 {
        v["seq"] = serde_json::Value::from(seq);
    }
    v
}

/// 取消任务（协作式：信号 → agent 在当前工具执行完成后、下轮边界停止）。幂等。
async fn cancel_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    state.runs.request_cancel(&run_id);
    StatusCode::NO_CONTENT.into_response()
}

/// 会话最新任务 + 事件游标（前端挂载/切换会话时恢复订阅：活跃 run 从 since=0 重放重建视图）。
async fn session_active_run(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.latest_run(&id) {
        Ok(Some(run)) => {
            let max_seq = state.db.run_event_max_seq(&run.id).unwrap_or(0);
            Json(serde_json::json!({ "run": run, "max_seq": max_seq })).into_response()
        }
        Ok(None) => Json(serde_json::json!({ "run": null, "max_seq": 0 })).into_response(),
        Err(e) => server_err(e),
    }
}

#[derive(serde::Serialize)]
struct SettingsDto {
    skills_dir: String,
    llm_models: Vec<crate::settings::ModelCfg>,
    llm_active: String,
    max_iterations: usize,
    /// 是否监听局域网（0.0.0.0）供同网段设备访问；保存后**立即生效**（无需重启，见 `spawn_lan_supervisor`）。
    #[serde(default)]
    lan_enabled: bool,
    /// 开启局域网时本机供设备访问的地址列表（如 `["http://192.168.1.5:7610"]`）。
    #[serde(default)]
    lan_urls: Vec<String>,
}

async fn get_settings(State(state): State<SharedState>) -> Response {
    let get = |k: &str| state.db.get_setting(k).ok().flatten().unwrap_or_default();
    let lan_enabled = get("lan_enabled") == "1";
    let lan_urls = if lan_enabled { lan_urls() } else { Vec::new() };
    Json(SettingsDto {
        skills_dir: state
            .db
            .get_setting("skills_dir")
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                crate::skills::resolve_dir(&state.db)
                    .to_string_lossy()
                    .into_owned()
            }),
        llm_models: crate::settings::load_models(&state.db),
        llm_active: get("llm_active"),
        // 回传**原始**存储值（未设置时回落默认 200，显式 0 就回传 0）。
        // 不能用 `max_iterations()`——它把 0 投影成 usize::MAX 供循环使用，
        // 回传后设置页会显示一个天文数字，用户无从判断自己填的是「不限制」。
        max_iterations: crate::settings::max_iterations_raw(&state.db),
        lan_enabled,
        lan_urls,
    })
    .into_response()
}

/// 探测本机局域网 IPv4 地址列表（供移动设备访问）。
///
/// 主路径：解析 `netstat -rn` 的默认路由（目的 0.0.0.0）对应的**本机接口 IP**。
/// 这是「真正能出局域网」的网卡——物理网卡有默认路由，而 VMware/Hyper-V 等
/// 虚拟网卡没有默认路由，天然被排除。Clash TUN 也有默认路由但地址落在
/// 198.18.0.0/15 fake-ip 保留段，显式排除。
///
/// 兜底：netstat 解析失败时枚举全部 IPv4，按名称/网段特征剔除虚拟网卡。
/// 返回形如 `http://192.168.1.5:7610`。无候选时返回空 Vec。
fn lan_urls() -> Vec<String> {
    let port = server_port();
    let mut ips = default_route_ips();
    if ips.is_empty() {
        ips = fallback_physical_ips();
    }
    let mut out: Vec<String> = ips
        .into_iter()
        .filter(|ip| !is_clash_fake_ip(*ip) && !ip.is_loopback() && !ip.is_unspecified())
        .map(|ip| format!("http://{ip}:{port}"))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// 是否为 Clash/Meta TUN 的 fake-ip 保留段（198.18.0.0/15）：这类地址只在代理
/// 虚拟网卡上出现，局域网设备无法访问。
fn is_clash_fake_ip(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 198 && o[1] & 0xFE == 18
}

fn server_port() -> u16 {
    crate::server_port()
}

/// 解析 `netstat -rn` 中默认路由（`0.0.0.0  0.0.0.0  <网关>  <接口IP>`）的接口 IP。
/// Windows 下物理网卡必有默认路由；虚拟网卡（VMware/Hyper-V）没有。
fn default_route_ips() -> Vec<std::net::Ipv4Addr> {
    let out = match std::process::Command::new("netstat").arg("-rn").output() {
        Ok(o) => o.stdout,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out);
    let mut ips = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // 默认路由行：目的=0.0.0.0 掩码=0.0.0.0 网关=任意 接口IP=本机地址
        if fields.len() >= 5 && fields[0] == "0.0.0.0" && fields[1] == "0.0.0.0" {
            if let Ok(ip) = fields[3].parse::<std::net::Ipv4Addr>() {
                ips.push(ip);
            }
        }
    }
    ips
}

/// 兜底：枚举本机全部 IPv4（get_if_addrs），剔除虚拟/代理网卡特征。
fn fallback_physical_ips() -> Vec<std::net::Ipv4Addr> {
    let Ok(ifs) = get_if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    ifs.into_iter()
        .filter_map(|iface| match iface.ip() {
            std::net::IpAddr::V4(v4) => Some((iface.name.to_lowercase(), v4)),
            _ => None,
        })
        .filter(|(name, ip)| {
            !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !is_clash_fake_ip(*ip)
                && ![
                    "vmnet",
                    "virtual",
                    "hyper-v",
                    "vethernet",
                    "bluetooth",
                    "tailscale",
                    "zerotier",
                    "docker",
                    "wsl",
                    "loopback",
                ]
                .iter()
                .any(|k| name.contains(k))
        })
        .map(|(_, ip)| ip)
        .collect()
}

/// 三态反序列化：字段**缺失** → `None`；字段为 `null` → `Some(None)`；字段为值 → `Some(Some(v))`。
///
/// 为什么需要：设置接口是「部分更新」，必须区分「没带这个字段（别动）」与
/// 「显式清空这个字段（恢复默认）」。`Option<usize>` 把两者合并成 None，导致
/// 设置页清空输入框后无法真正回到「未设置」——旧值一直留在库里。
fn double_option<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(de)?))
}

#[derive(Deserialize)]
struct SettingsPut {
    skills_dir: Option<String>,
    llm_models: Option<Vec<crate::settings::ModelCfg>>,
    llm_active: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    max_iterations: Option<Option<usize>>,
    /// 局域网监听开关（保存后立即生效，无需重启）
    #[serde(default)]
    lan_enabled: Option<bool>,
}

async fn put_settings(State(state): State<SharedState>, Json(req): Json<SettingsPut>) -> Response {
    let put = |k: &str, v: &Option<String>| -> Result<(), anyhow::Error> {
        if let Some(val) = v {
            state.db.set_setting(k, val)?;
        }
        Ok(())
    };
    let result = (|| -> anyhow::Result<()> {
        put("skills_dir", &req.skills_dir)?;
        if let Some(n) = req.max_iterations {
            match n {
                // 显式数字：原样落库（读取端三态解释：0 = 不限制 / N = 上限 N）。
                // **不得**把 0 改写成默认值——那会让「无限」静默退化为 200 轮上限。
                Some(n) => state.db.set_setting("max_iterations", &n.to_string())?,
                // 显式 null = 清空该设置 → 回到「未设置」，读取端回落默认 200。
                None => {
                    state.db.delete_setting("max_iterations")?;
                }
            }
        }
        if let Some(lan) = req.lan_enabled {
            // 局域网监听开关：写 settings；常驻的 `spawn_lan_supervisor` 会在 ≤2s 内读到并
            // 就地切换监听地址（无需重启）。防火墙规则同在此处同步。
            // 同时同步 Windows 防火墙入站规则（开启即放行端口、关闭即移除），
            // 否则即使已绑 0.0.0.0，局域网设备也会被防火墙拦截。
            state
                .db
                .set_setting("lan_enabled", if lan { "1" } else { "0" })?;
            let port = crate::server_port();
            std::thread::spawn(move || crate::apply_lan_firewall(port, lan));
        }
        if let Some(models) = &req.llm_models {
            let active = req
                .llm_active
                .clone()
                .or_else(|| models.first().map(|m| m.name.clone()))
                .unwrap_or_default();
            crate::settings::save_models(&state.db, models, &active)?;
        } else if let Some(active) = &req.llm_active {
            // 仅切换当前模型
            state.db.set_setting("llm_active", active)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        return server_err(e);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn list_skills(State(state): State<SharedState>) -> Response {
    let dir = crate::skills::resolve_dir(&state.db);
    Json(serde_json::json!({
        "dir": dir.to_string_lossy(),
        "skills": crate::skills::list(&dir),
    }))
    .into_response()
}

/// 子代理类型清单：内置两类 + `.coder/agents/` 与全局自定义。
/// 返回每类的 `name` / `description` / `when_to_use` / `tools` / `builtin`，
/// **不返回指令正文**（正文只在子代理运行时注入）。
async fn list_agents(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    let cwd = if !q.cwd.trim().is_empty() {
        q.cwd.trim().to_string()
    } else if !q.session_id.trim().is_empty() {
        match state.db.get_session(q.session_id.trim()) {
            Ok(Some(s)) => s.cwd,
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({"error": "会话不存在"})),
                )
                    .into_response()
            }
        }
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "需要 cwd 或 session_id 参数"})),
        )
            .into_response();
    };
    let agents = crate::agents::collect(&cwd);
    let items: Vec<serde_json::Value> = agents
        .iter()
        .map(|a| {
            serde_json::json!({
                "name": a.name,
                "description": a.description,
                "when_to_use": a.when_to_use,
                "tools": a.tools,
                "builtin": a.builtin,
                "source": a.source,
            })
        })
        .collect();
    Json(serde_json::json!({
        "dir": crate::agents::AGENTS_DIR,
        "global_dir": crate::paths::agents_dir().to_string_lossy(),
        "agents": items,
    }))
    .into_response()
}

/// 全部工具清单（`GET /api/tools`）：内置 + MCP + 插件。
///
/// **每个工具附带项目级开关状态**：`blocked`（是否被 `.coder/tools.json` 禁用）与
/// `reason`（可读原因）。没有这两个字段，用户会看到「工具在设置里关掉了，但列表里
/// 仍有它」——无法判断开关是否真的生效。
async fn list_tools(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ToolPolicyQuery>,
) -> Response {
    // 会话不存在时必须返回 404，**不可**吞掉错误回落到项目根——那会让调用方以为
    // 「该会话无限制」，实际读到的是另一个工作区的策略（与 `/api/tools/policy` 不一致）。
    let cwd = match resolve_policy_cwd(&state, Some(&q.cwd), Some(&q.session_id)) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response()
        }
    };
    let policy = state.tool_policy.policy_for(&cwd);
    let (builtin, mcp, plugin_tools) = tokio::join!(
        async {
            // `status()` 返回的是 `{name, description}` 列表；这里逐个补开关状态。
            state
                .tools
                .status()
                .into_iter()
                .map(|mut v| {
                    let name = v
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or_default()
                        .to_string();
                    mark_policy_fields(&mut v, &policy, &name);
                    v
                })
                .collect::<Vec<_>>()
        },
        async {
            state
                .mcp
                .tool_defs()
                .await
                .into_iter()
                .map(|t| {
                    let mut v = serde_json::json!({
                        "name": t.name,
                        "description": t.description,
                        "mcp": true,
                    });
                    mark_policy_fields(&mut v, &policy, &t.name);
                    v
                })
                .collect::<Vec<_>>()
        },
        async {
            state
                .plugins
                .tool_defs()
                .await
                .into_iter()
                .map(|t| {
                    let mut v = serde_json::json!({
                        "name": t.name,
                        "description": t.description,
                        "plugin": true,
                    });
                    mark_policy_fields(&mut v, &policy, &t.name);
                    v
                })
                .collect::<Vec<_>>()
        },
    );
    // 条件性内置工具（use_skill / spawn_subagent / mcp_reconnect）不在 `status()` 里，
    // 但它们是真实可被禁用的工具（白名单模式下未勾选即禁用），必须一并列出——
    // 否则设置页会出现「开关里关了、列表里找不到」的空白。
    let mut builtin = builtin;
    for d in [
        crate::skills::tool_def_def(),
        crate::subagent::tool_def_def(),
        crate::agent::mcp_reconnect_tool_def_def(),
        crate::plan::tool_def_def(),
    ] {
        if builtin
            .iter()
            .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(d.name.as_str()))
        {
            continue;
        }
        let mut v = serde_json::json!({ "name": d.name, "description": d.description });
        mark_policy_fields(&mut v, &policy, &d.name);
        builtin.push(v);
    }
    Json(serde_json::json!({
        "builtin": true,
        "tools": builtin,
        "mcp_tools": mcp,
        "plugin_tools": plugin_tools,
        "policy_enabled": policy.is_enabled(),
    }))
    .into_response()
}

/// 给单个工具的 JSON 对象补 `blocked` / `reason` 字段（未禁用时不写 `reason`，
/// 保持既有 payload 形状逐字节稳定）。
fn mark_policy_fields(v: &mut serde_json::Value, policy: &crate::tool_policy::ToolPolicy, name: &str) {
    let reason = policy.deny_reason(name);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("blocked".into(), serde_json::Value::Bool(reason.is_some()));
        if let Some(r) = reason {
            obj.insert("reason".into(), serde_json::Value::String(r));
        }
    }
}

/// 项目级工具开关的当前配置（`GET /api/tools/policy`）。
///
/// 返回**完整策略**（含每个内置工具的勾选状态）供前端直接渲染，而不是只给差量文件内容
/// ——前端若自己推算「未列出 = 什么默认值」，黑白两种模式的默认值相反，极易算错。
/// 工具开关端点的 cwd 解析：与 `/api/rules`、`/api/agents` 同口径。
///
/// 优先用显式 `cwd`；否则由 `session_id` 查会话工作目录。两者都拿不到时返回
/// 进程工作目录（`paths::project_dir()`）——这是「未指定工作区」时唯一合理的兜底，
/// 但**不再**像重构前那样把它当作全局生效的配置路径。
fn resolve_policy_cwd(
    state: &AppState,
    cwd: Option<&str>,
    session_id: Option<&str>,
) -> Result<String, String> {
    if let Some(c) = cwd {
        if !c.trim().is_empty() {
            return Ok(c.trim().to_string());
        }
    }
    if let Some(sid) = session_id {
        let sid = sid.trim();
        if !sid.is_empty() {
            return match state.db.get_session(sid) {
                Ok(Some(s)) => Ok(s.cwd),
                Ok(None) => Err("会话不存在".to_string()),
                Err(e) => Err(format!("读取会话失败: {e}")),
            };
        }
    }
    Ok(crate::paths::project_dir().to_string_lossy().to_string())
}

/// 工具开关端点的查询参数（`cwd` 优先，其次 `session_id`）。
#[derive(Deserialize)]
struct ToolPolicyQuery {
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    session_id: String,
}

async fn get_tool_policy(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ToolPolicyQuery>,
) -> Response {
    let cwd = match resolve_policy_cwd(&state, Some(&q.cwd), Some(&q.session_id)) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response()
        }
    };
    let policy = state.tool_policy.policy_for(&cwd);
    let builtin_names: Vec<String> = crate::tools::BuiltinTools::builtin_tool_names()
        .into_iter()
        .chain(["use_skill", "spawn_subagent", "mcp_reconnect", "update_plan", "CreateGoal", "GetGoal", "UpdateGoal"].map(String::from))
        .collect();
    let builtin: Vec<serde_json::Value> = builtin_names
        .iter()
        .map(|n| {
            serde_json::json!({
                "name": n,
                "checked": policy.builtin_checked(n),
                "allowed": policy.allow_builtin(n),
            })
        })
        .collect();
    let mcp_servers: Vec<serde_json::Value> = state
        .mcp
        .status()
        .await
        .iter()
        .map(|s| {
            let name = s.get("name").and_then(|v| v.as_str()).unwrap_or_default();
            serde_json::json!({
                "name": name,
                "checked": policy.mcp_server_checked(name),
                "allowed": policy.allow_mcp_tool("", name),
                "status": s.get("status").cloned().unwrap_or(serde_json::Value::Null),
            })
        })
        .collect();
    let mcp_tools: Vec<serde_json::Value> = state
        .mcp
        .tool_defs()
        .await
        .into_iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
                "allowed": policy.allow_tool(&t.name),
            })
        })
        .collect();
    let plugin_tools: Vec<serde_json::Value> = state
        .plugins
        .tool_defs()
        .await
        .into_iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
                "allowed": policy.allow_tool(&t.name),
            })
        })
        .collect();
    Json(serde_json::json!({
        "cwd": cwd,
        "path": state.tool_policy.path_for(&cwd).to_string_lossy(),
        "exists": state.tool_policy.exists_for(&cwd),
        "enabled": policy.is_enabled(),
        "scope": match policy.scope() {
            crate::tool_policy::Scope::Project => "project",
            crate::tool_policy::Scope::Global => "global",
        },
        "mode": match policy.mode() {
            crate::tool_policy::Mode::Blacklist => "blacklist",
            crate::tool_policy::Mode::Whitelist => "whitelist",
        },
        "error": state.tool_policy.last_error_for(&cwd),
        "builtin": builtin,
        "mcp_servers": mcp_servers,
        "mcp_tools": mcp_tools,
        "plugin_tools": plugin_tools,
        "disabled_builtin": policy.disabled_builtin(),
    }))
    .into_response()
}

/// 写入项目级工具开关（`PUT /api/tools/policy`）。
///
/// 请求体是**部分更新**：只传要改的字段，其余保持。字段语义与配置文件一一对应。
/// 写盘走 `text::write_atomic`（UTF-8 无 BOM，原子替换）。
async fn put_tool_policy(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ToolPolicyQuery>,
    Json(req): Json<ToolPolicyPut>,
) -> Response {
    let cwd = match resolve_policy_cwd(&state, Some(&q.cwd), Some(&q.session_id)) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response()
        }
    };
    let mut policy = (*state.tool_policy.policy_for(&cwd)).clone();
    if let Some(scope) = req.scope.as_deref() {
        match scope {
            "project" => policy.set_scope(crate::tool_policy::Scope::Project),
            "global" => policy.set_scope(crate::tool_policy::Scope::Global),
            other => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": format!("scope 只能是 project 或 global，收到 {other:?}")
                    })),
                )
                    .into_response()
            }
        }
    }
    if let Some(enabled) = req.enabled {
        policy.set_enabled(enabled);
    }
    // 切模式要**先**切再套用勾选值：`set_builtin` 的语义在两种模式下一致（都是「勾选」），
    // 但 `disabled_builtin()` 的解释随模式变化，因此顺序不影响结果，仍按「先模式后项」写，
    // 便于阅读时确认这一点。
    if let Some(m) = req.mode.as_deref() {
        match m {
            "blacklist" => policy.set_mode(crate::tool_policy::Mode::Blacklist),
            "whitelist" => policy.set_mode(crate::tool_policy::Mode::Whitelist),
            other => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": format!("mode 只能是 blacklist 或 whitelist，收到 {other:?}")
                    })),
                )
                    .into_response()
            }
        }
    }
    if let Some(map) = &req.builtin {
        for (k, v) in map {
            policy.set_builtin(k, *v);
        }
    }
    if let Some(map) = &req.mcp_servers {
        for (k, v) in map {
            policy.set_mcp_server(k, *v);
        }
    }
    if let Some(map) = &req.mcp_tools {
        for (k, v) in map {
            policy.set_mcp_tool(k, *v);
        }
    }
    if let Some(map) = &req.plugin_tools {
        for (k, v) in map {
            policy.set_plugin_tool(k, *v);
        }
    }
    match state.tool_policy.set_policy_for(&cwd, policy).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

/// 部分更新请求体。全部字段可选；缺省表示「不改该项」。
#[derive(Deserialize)]
struct ToolPolicyPut {
    enabled: Option<bool>,
    mode: Option<String>,
    /// 作用域：`project`（默认，只作用于该工作区）/ `global`（作用于所有工作区）
    scope: Option<String>,
    /// 内置工具名 → 是否勾选
    builtin: Option<std::collections::HashMap<String, bool>>,
    #[serde(default, alias = "mcpServers")]
    mcp_servers: Option<std::collections::HashMap<String, bool>>,
    #[serde(default, alias = "mcpTools")]
    mcp_tools: Option<std::collections::HashMap<String, bool>>,
    #[serde(default, alias = "pluginTools")]
    plugin_tools: Option<std::collections::HashMap<String, bool>>,
}

/// 手动重载工具开关配置（`POST /api/tools/reload`）——手改文件后不必等 5 秒轮询。
async fn tool_policy_reload(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ToolPolicyQuery>,
) -> Response {
    let cwd = match resolve_policy_cwd(&state, Some(&q.cwd), Some(&q.session_id)) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response()
        }
    };
    let changed = state.tool_policy.reload_for(&cwd).await;
    let policy = state.tool_policy.policy_for(&cwd);
    Json(serde_json::json!({
        "ok": true,
        "cwd": cwd,
        "changed": changed,
        "enabled": policy.is_enabled(),
        "error": state.tool_policy.last_error_for(&cwd),
        "disabled_builtin": policy.disabled_builtin(),
    }))
    .into_response()
}

/// MCP server 列表与连接状态（前端 MCP 面板 / 调试用）。
/// 同时返回全局与项目级配置路径，以及两张文件的监测状态。
async fn list_mcp_servers(State(state): State<SharedState>) -> Response {
    let (global, project) = state.mcp.config_paths();
    Json(serde_json::json!({
        "config_path": global,
        "project_config_path": project,
        "servers": state.mcp.status().await,
    }))
    .into_response()
}

/// 手动重载 MCP 配置（重读全局与项目两文件并对账，不等指纹变化）。
///
/// 适用于前端「刷新配置」按钮，或自动监测尚未轮到的紧急场景。
/// 返回本次变更摘要（新增/变更/移除的 server 名）与最新 server 列表。
async fn mcp_reload(State(state): State<SharedState>) -> Response {
    let outcome = state.mcp.reload().await;
    Json(serde_json::json!({
        "ok": true,
        "added": outcome.added,
        "changed": outcome.changed,
        "removed": outcome.removed,
        "servers": state.mcp.status().await,
    }))
    .into_response()
}

/// 重连指定 MCP server（断开后立即重新连接，设置页「重连」按钮）。
async fn mcp_reconnect(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    state.mcp.reconnect(&name).await;
    Json(serde_json::json!({ "ok": true, "name": name })).into_response()
}

/// 断开指定 MCP server（工具从 agent 循环移除，直到重连/重启）。
async fn mcp_stop(State(state): State<SharedState>, AxumPath(name): AxumPath<String>) -> Response {
    if !state.mcp.disconnect(&name).await {
        return server_err(anyhow::anyhow!("未找到 MCP server `{name}`"));
    }
    Json(serde_json::json!({ "ok": true, "name": name })).into_response()
}

#[derive(Deserialize)]
struct McpEnabledReq {
    enabled: bool,
}

/// 启用/禁用 MCP server（写回 mcp.json；禁用即断开，启用立即连接）。
async fn mcp_set_enabled(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<McpEnabledReq>,
) -> Response {
    match state.mcp.set_enabled(&name, req.enabled).await {
        Ok(()) => Json(serde_json::json!({ "ok": true, "name": name, "enabled": req.enabled }))
            .into_response(),
        Err(e) => server_err(anyhow::anyhow!(e)),
    }
}

/// 插件列表与连接状态（前端插件面板 / 调试用）。**不返回 vars 值**（只给键名，防 token 泄漏）。
async fn list_plugins(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({
        "config_path": state.plugins.config_path(),
        "servers": state.plugins.status().await,
    }))
    .into_response()
}

/// 重载 `plugins.json`（无条件重读并对账；无需重启进程）。
///
/// 用途：AI 写完/改完 `plugins.json` 后立即生效，不必等 5 秒的周期轮询，
/// 与 `POST /api/mcp/reload` 同口径。返回新增/变更/删除的插件名，便于自检。
async fn plugin_reload(State(state): State<SharedState>) -> Response {
    let outcome = state.plugins.reload().await;
    Json(serde_json::json!({
        "ok": true,
        "added": outcome.added,
        "changed": outcome.changed,
        "removed": outcome.removed,
        "servers": state.plugins.status().await,
    }))
    .into_response()
}

/// 重连指定插件（断开后立即重新连接）。
async fn plugin_reconnect(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    state.plugins.reconnect(&name).await;
    Json(serde_json::json!({ "ok": true, "name": name })).into_response()
}

/// 断开指定插件（工具从 agent 循环移除，直到重连/重启）。
async fn plugin_stop(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !state.plugins.disconnect(&name).await {
        return server_err(anyhow::anyhow!("未找到插件 `{name}`"));
    }
    Json(serde_json::json!({ "ok": true, "name": name })).into_response()
}

#[derive(Deserialize)]
struct PluginEnabledReq {
    enabled: bool,
}

/// 新增/编辑插件配置（写回 `plugins.json`）。
///
/// body：`{ name, url, vars?, enabled?, original_name? }`。
/// `original_name` 存在则为编辑既有插件（允许改名）；否则为新增。
/// 校验失败返回 400，写回失败返回 500。成功后返回最新插件状态列表。
async fn plugin_upsert(
    State(state): State<SharedState>,
    Json(req): Json<PluginUpsertReq>,
) -> Response {
    let config = crate::plugins::PluginConfig {
        name: req.name,
        url: req.url,
        vars: req.vars,
        enabled: req.enabled,
    };
    match state
        .plugins
        .upsert_with_remove_vars(config, req.original_name.as_deref(), &req.remove_vars)
        .await
    {
        Ok(()) => Json(serde_json::json!({
            "ok": true,
            "servers": state.plugins.status().await,
        }))
        .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": e})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct PluginUpsertReq {
    name: String,
    url: String,
    /// 变量键值（如上认证 token）；缺省不写 set。
    #[serde(default)]
    vars: std::collections::HashMap<String, String>,
    /// 是否启用（缺省 true）
    #[serde(default = "plugin_default_enabled")]
    enabled: bool,
    /// 编辑既有插件时传旧名（允许改名）；新增时不传。
    /// `alias = "originalName"` 兼容旧前端发的 camelCase（serde 默认忽略未知字段，
    /// 只认 snake_case 时编辑保存会被误判为新增同名插件 → 400「插件名已存在」）。
    #[serde(default, alias = "originalName")]
    original_name: Option<String>,
    /// 编辑时从已有配置中明确删除的变量键（值留空不会删除）。
    /// `alias = "removeVars"` 对称兼容 camelCase 调用方。
    #[serde(default, alias = "removeVars")]
    remove_vars: Vec<String>,
}

fn plugin_default_enabled() -> bool {
    true
}

/// 删除插件（内存 + 写回 `plugins.json`）；未找到返回 404。
async fn plugin_remove(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    match state.plugins.remove(&name).await {
        Ok(true) => Json(serde_json::json!({
            "ok": true,
            "servers": state.plugins.status().await,
        }))
        .into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": format!("未找到插件 `{name}`")})),
        )
            .into_response(),
        Err(e) => server_err(anyhow::anyhow!(e)),
    }
}

/// 启用/禁用插件（禁用即断开，启用立即连接）。**写回 `plugins.json`**（持久化 enabled）。
async fn plugin_set_enabled(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<PluginEnabledReq>,
) -> Response {
    match state.plugins.set_enabled(&name, req.enabled).await {
        Ok(()) => Json(serde_json::json!({ "ok": true, "name": name, "enabled": req.enabled }))
            .into_response(),
        Err(e) => server_err(anyhow::anyhow!(e)),
    }
}

#[derive(Deserialize)]
struct FilesQuery {
    session_id: String,
    #[serde(default)]
    q: String,
}

const FILE_LIST_LIMIT: usize = 200;
const FILE_WALK_DEPTH: usize = 8;
/// 遍历时跳过的目录（依赖/构建产物/版本库等）
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".coder",
    ".codebuddy",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
];

/// @ 引用文件候选：递归列出会话工作目录下的文件（相对路径，/ 分隔，忽略大小写子串匹配 q）。
async fn list_files(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<FilesQuery>,
) -> Response {
    let Some(session) = state.db.get_session(&q.session_id).ok().flatten() else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "会话不存在"})),
        )
            .into_response();
    };
    let needle = q.q.to_lowercase();
    let mut files = Vec::new();
    collect_files(
        std::path::Path::new(&session.cwd),
        "",
        &needle,
        0,
        &mut files,
    );
    files.sort();
    files.truncate(FILE_LIST_LIMIT);
    Json(files).into_response()
}

#[derive(Deserialize)]
struct RulesQuery {
    /// 直接指定工作目录（优先）
    #[serde(default)]
    cwd: String,
    /// 或通过会话反查工作目录
    #[serde(default)]
    session_id: String,
}

/// 项目规则列表（AGENTS.md + .coder/rules/）：名称、来源、字节数与正文预览，供前端展示。
async fn list_rules(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    let cwd = if !q.cwd.trim().is_empty() {
        q.cwd.trim().to_string()
    } else if !q.session_id.trim().is_empty() {
        match state.db.get_session(q.session_id.trim()) {
            Ok(Some(s)) => s.cwd,
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({"error": "会话不存在"})),
                )
                    .into_response()
            }
        }
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "需要 cwd 或 session_id 参数"})),
        )
            .into_response();
    };
    let rules = crate::rules::collect(&cwd);
    let items: Vec<serde_json::Value> = rules
        .iter()
        .map(|r| {
            let preview: String = r.body.chars().take(crate::rules::PREVIEW_CHARS).collect();
            serde_json::json!({
                "name": r.name,
                "source": r.source,
                "bytes": r.body.len(),
                "truncated": r.truncated,
                "preview": preview,
            })
        })
        .collect();
    Json(serde_json::json!({ "cwd": cwd, "rules": items })).into_response()
}

/// 网页内置文件夹选择器：列出 `path` 下的子目录与父目录（跳过错目录与隐藏目录）。
/// 前端目录树浏览：每次只返回一层，点击子目录进入、点击父目录返回。
/// 返回体额外附带 `base`（默认基础路径=文档目录）、`drives`（逻辑盘符）与 `bookmarks`（书签），
/// 供前端做快捷跳转。
#[derive(Deserialize)]
struct DirsQuery {
    /// 要浏览的路径；空/缺省 → 默认基础路径（文档目录），不可用时回落系统盘根
    #[serde(default)]
    path: String,
}

async fn list_dirs(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<DirsQuery>,
) -> Response {
    use std::path::PathBuf;
    // 路径规范化：空 → 默认基础路径（文档目录）；盘根 X:\ 保留尾斜杠（见 normalize_dir_input）
    let raw = crate::folders::normalize_dir_input(&q.path);
    let path: PathBuf = if raw.is_empty() {
        crate::folders::default_base_dir()
    } else {
        PathBuf::from(&raw)
    };
    let base = crate::folders::default_base_dir();
    let drives = crate::folders::drives();
    let bookmarks = crate::folders::load_bookmarks(&state.db);
    if !path.is_dir() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": format!("目录不存在: {}", path.display())})),
        )
            .into_response();
    }
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&path) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // 跳过隐藏目录（. 开头）与常见超大目录，选择器聚焦工作区
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "node_modules" | "target" | "dist" | "build" | ".git" | ".pi" | ".coder"
                )
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                dirs.push(name);
            } else {
                files.push(name);
            }
        }
    }
    dirs.sort();
    files.sort();
    // 父目录：盘根/根目录 → null。
    // 相对路径输入（如 `path=target`）没有可表达的父路径——返回 null 而非空串，
    // 避免前端拿到 "" 后导航到无意义地址；同时 is_root 保持 true 以免前端尝试上溯。
    let parent: Option<String> = if path.parent().is_none() || is_drive_root(&path) {
        None
    } else {
        path.parent()
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|p| !p.is_empty())
    };
    let is_root = parent.is_none();
    Json(serde_json::json!({
        "path": path.to_string_lossy(),
        "is_root": is_root,
        "parent": parent,
        "dirs": dirs,
        "files": files,
        "base": base.to_string_lossy(),
        "drives": drives.into_iter().map(|(label, root)| serde_json::json!({"label": label, "path": root})).collect::<Vec<_>>(),
        "bookmarks": bookmarks,
    }))
    .into_response()
}

/// 是否为盘根（如 `D:\`）——`list_dirs` 据此把 `parent` 置 `null`（前端禁用「↑ 上级」）。
///
/// 判据：父路径的 `os_str` 为**空**。Windows 上 `Path::new("D:\\").parent()` 得
/// `Some("")`——这正是盘根（回到自身，必须拦下）；`None`（Unix `/`）同理视为根。
///
/// **相对路径**（如 `foo`）的父同样是空串，但它在盘符枚举语境下**不是**根——只是当前
/// 目录下的一个名字。故此处额外要求路径本身是绝对路径/带根，否则一律返回 false，
/// 避免 `/api/dirs?path=target` 这类相对输入把「↑ 上级」错误禁用（回归见
/// `相对路径不视为盘根` 测试）。
fn is_drive_root(p: &std::path::Path) -> bool {
    if !(p.is_absolute() || p.has_root()) {
        return false;
    }
    p.parent()
        .map(|par| par.as_os_str().is_empty())
        .unwrap_or(true)
}

#[derive(Deserialize)]
struct PasteReq {
    session_id: String,
    /// 待落盘的剪贴板文本（大文本粘贴优化：前端超阈值时写入临时文件）
    content: String,
}

/// 大剪贴板文本落盘的**大小上限**：超过则拒绝。
///
/// 原本无上限：任何客户端（局域网开启时同网段任何设备）都能用一次请求把超大 body
/// 写进工作区 `.coder/tmp/`，且文件不会被自动清理（只有命令输出的 `%TEMP%` 有回收），
/// 反复请求即可撑爆磁盘。前端超阈值才走本接口，5MB 已远超实际粘贴需求。
const MAX_PASTE_BYTES: usize = 5 * 1024 * 1024;

/// 清理某工作区 `.coder/tmp/` 下**过期的粘贴落盘文件**（`paste*.txt`，mtime 早于 `cutoff`）。
///
/// `save_paste` 会为每次大文本粘贴落一个文件，且**落盘后无删除路径**：只有命令输出的
/// `%TEMP%` 有回收。对 7x24 不重启的进程而言，反复粘贴会让工作区磁盘单调增长。
/// 本函数由启动维护与周期性维护调用，按时间窗口回收。
///
/// 只删 `paste*.txt`：`.coder/tmp/` 下可能有其它用途的文件（如用户/工具放入的），
/// 不应越权清理。目录不存在或单个文件删除失败都只跳过。
pub(crate) fn cleanup_paste_dir(cwd: &str, older_than: std::time::Duration) -> usize {
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(older_than) else {
        return 0;
    };
    purge_paste_in(
        &std::path::Path::new(cwd).join(".coder").join("tmp"),
        cutoff,
    )
}

/// 删除 `dir` 中名为 `paste*.txt` 且 mtime 早于 `cutoff` 的普通文件，返回删除数量。
/// 抽成纯函数便于测试（用可控 `cutoff` 覆盖「过期/未过期」两侧边界）。
fn purge_paste_in(dir: &std::path::Path, cutoff: std::time::SystemTime) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0; // 目录不存在 = 无落盘，正常情况
    };
    let mut removed = 0;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("paste") || !name.ends_with(".txt") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(mtime) = meta.modified() else { continue };
        if mtime < cutoff && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 大剪贴板文本落盘：把超长粘贴内容写入 `<cwd>/.coder/tmp/paste<时间戳>.txt`，
/// 返回相对工作目录的路径与字节数。前端据此在输入框上方显示「文本附件」而非塞满输入框。
/// 文件名含纳秒时间戳，避免同一次会话内多次粘贴互相覆盖。
async fn save_paste(State(state): State<SharedState>, Json(req): Json<PasteReq>) -> Response {
    let Some(session) = state.db.get_session(&req.session_id).ok().flatten() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "会话不存在"})),
        )
            .into_response();
    };
    if req.content.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "content 不能为空"})),
        )
            .into_response();
    }
    if req.content.len() > MAX_PASTE_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({
                "error": format!("粘贴内容过大（{} 字节，上限 {} 字节）", req.content.len(), MAX_PASTE_BYTES)
            })),
        )
            .into_response();
    }
    let tmp_dir = std::path::Path::new(&session.cwd)
        .join(".coder")
        .join("tmp");
    if let Err(e) = std::fs::create_dir_all(&tmp_dir) {
        return server_err(anyhow::anyhow!("创建 .coder/tmp 失败: {e}"));
    }
    // 纳秒时间戳：同秒多次粘贴也不冲突
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = format!("paste{ts}.txt");
    let full = tmp_dir.join(&file_name);
    if let Err(e) = std::fs::write(&full, req.content.as_bytes()) {
        return server_err(anyhow::anyhow!("写入临时文件失败: {e}"));
    }
    // 返回相对工作目录的路径（agent @引用 与前端展示都用相对路径）
    let rel = format!(".coder/tmp/{file_name}");
    Json(serde_json::json!({
        "path": rel,
        "abs_path": full.to_string_lossy(),
        "bytes": req.content.len(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct BookmarkReq {
    /// 目录路径；空 → 报错
    path: String,
    /// 书签显示名；空 → 取路径末段
    #[serde(default)]
    name: String,
}

/// 新增/更新书签（同名路径幂等覆盖，按 path 去重）。
async fn add_bookmark(State(state): State<SharedState>, Json(req): Json<BookmarkReq>) -> Response {
    let path = crate::folders::normalize_dir_input(&req.path);
    if path.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "path 不能为空"})),
        )
            .into_response();
    }
    if !std::path::Path::new(&path).is_dir() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": format!("目录不存在: {path}")})),
        )
            .into_response();
    }
    let name = if req.name.trim().is_empty() {
        std::path::Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone())
    } else {
        req.name.trim().to_string()
    };
    let mut list = crate::folders::load_bookmarks(&state.db);
    match list.iter_mut().find(|b| b.path.eq_ignore_ascii_case(&path)) {
        Some(b) => b.name = name.clone(),
        None => list.push(crate::folders::Bookmark {
            name: name.clone(),
            path: path.clone(),
        }),
    }
    if let Err(e) = crate::folders::save_bookmarks(&state.db, &list) {
        return server_err(e);
    }
    Json(serde_json::json!({"bookmarks": list})).into_response()
}

/// 删除书签（按 path 精确匹配，忽略大小写）。
async fn remove_bookmark(
    State(state): State<SharedState>,
    Json(req): Json<BookmarkReq>,
) -> Response {
    let path = crate::folders::normalize_dir_input(&req.path);
    let mut list = crate::folders::load_bookmarks(&state.db);
    list.retain(|b| !b.path.eq_ignore_ascii_case(&path));
    if let Err(e) = crate::folders::save_bookmarks(&state.db, &list) {
        return server_err(e);
    }
    Json(serde_json::json!({"bookmarks": list})).into_response()
}

fn collect_files(
    dir: &std::path::Path,
    prefix: &str,
    needle: &str,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth > FILE_WALK_DEPTH || out.len() >= FILE_LIST_LIMIT {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            if !SKIP_DIRS.contains(&name.to_lowercase().as_str()) && !name.starts_with('.') {
                subdirs.push((path, format!("{prefix}{name}/")));
            }
        } else if meta.is_file() {
            let rel = format!("{prefix}{name}");
            if needle.is_empty() || rel.to_lowercase().contains(needle) {
                out.push(rel);
                if out.len() >= FILE_LIST_LIMIT {
                    return;
                }
            }
        }
    }
    for (sub, sub_prefix) in subdirs {
        collect_files(&sub, &sub_prefix, needle, depth + 1, out);
        if out.len() >= FILE_LIST_LIMIT {
            return;
        }
    }
}

/// 弹出原生文件夹选择对话框，返回 {cwd}；用户取消时 cwd 为 null。
async fn pick_workspace() -> Response {
    // rfd 同步对话框阻塞线程，放 blocking 池避免卡死异步运行时
    let picked = tokio::task::spawn_blocking(|| {
        // 后台进程的对话框会被 Windows 压在浏览器后面，启动监视线程把它拉到前台
        #[cfg(windows)]
        crate::win_dialog::bring_to_front_when_seen("选择工作区目录");
        rfd::FileDialog::new()
            .set_title("选择工作区目录")
            .pick_folder()
    })
    .await
    .ok()
    .flatten();
    match picked {
        Some(p) => Json(serde_json::json!({ "cwd": p.to_string_lossy() })).into_response(),
        None => Json(serde_json::json!({ "cwd": null })).into_response(),
    }
}

/// 新建默认工作区：~/.coder/workspace/日期/时间，每次点击得到独立目录，返回 {cwd}。
///
/// 两级结构：日期目录按天聚合，时间目录（HH-MM-SS；Windows 目录名不允许冒号）
/// 保证同一天多次新建互不复用；同一秒内重复点击由 [`next_available_dir`] 追加序号消歧。
async fn new_workspace() -> Response {
    let home = match std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        Ok(h) if !h.trim().is_empty() => std::path::PathBuf::from(h),
        _ => return server_err(anyhow::anyhow!("无法定位用户主目录")),
    };
    let now = chrono::Local::now();
    let day_dir = home
        .join(".coder")
        .join("workspace")
        .join(now.format("%Y-%m-%d").to_string());
    let dir = next_available_dir(&day_dir, &now.format("%H-%M-%S").to_string());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return server_err(anyhow::anyhow!("创建工作区失败: {e}"));
    }
    Json(serde_json::json!({ "cwd": dir.to_string_lossy() })).into_response()
}

/// 在 `base` 下为 `stem` 找一个不存在的目录名：`stem` 可用则用之，否则依次尝试
/// `stem-2`、`stem-3`…（上限 100，防不可能的撞名循环空转）。
fn next_available_dir(base: &std::path::Path, stem: &str) -> std::path::PathBuf {
    let mut dir = base.join(stem);
    for n in 2..=100 {
        if !dir.exists() {
            return dir;
        }
        dir = base.join(format!("{stem}-{n}"));
    }
    dir
}

/// 内部错误的统一出口：**详情只进日志，不回客户端**。
///
/// 原始 `e.to_string()` 可能带 DB 路径、锁状态（"数据库连接锁已中毒"）、SQL 片段等
/// 内部信息；在局域网开启（bind 0.0.0.0）时同网段设备可见，属信息泄露。
/// 客户端只需知道「服务端内部错误」，用 err_id 关联日志即可定位。
fn server_err(e: anyhow::Error) -> Response {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let err_id = format!(
        "err-{:x}-{:04x}",
        chrono::Local::now().timestamp_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    );
    tracing::error!(err_id = %err_id, "服务端错误: {e:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "服务端内部错误", "id": err_id })),
    )
        .into_response()
}

// ---------- 内嵌前端静态资源 ----------

#[derive(rust_embed::RustEmbed)]
#[folder = "../../frontend/dist"]
struct Assets;

async fn assets(uri: Uri) -> Response {
    let raw = uri.path().trim_start_matches('/');
    let path = if raw.is_empty() { "index.html" } else { raw };
    // index.html 不缓存（引用带哈希的 assets）；哈希资源可永久缓存
    let cache = if path == "index.html" || path.ends_with(".html") {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    };
    match Assets::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path)
                .first_or_octet_stream()
                .to_string();
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, cache.to_string()),
                ],
                content.data,
            )
                .into_response()
        }
        // SPA 回退：未知路径一律回 index.html
        None => match Assets::get("index.html") {
            Some(content) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                content.data,
            )
                .into_response(),
            None => (
                StatusCode::NOT_FOUND,
                "前端资源未构建：请先执行 frontend 构建",
            )
                .into_response(),
        },
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::FromRequestParts;
    use axum::extract::Query;
    use axum::http::Request;

    /// 回归护栏：同一天内重复「新建工作区」不得复用同一目录（旧实现按日期合并，
    /// 导致同日多个会话挤进同一个工作区）；同一秒的第二次点击必须追加序号得到独立目录。
    #[test]
    fn 新建工作区同秒撞名时追加序号() {
        let base = std::env::temp_dir().join(format!("coder-ws-avail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let first = next_available_dir(&base, "10-00-00");
        std::fs::create_dir_all(&first).unwrap();
        assert!(first.ends_with("10-00-00"), "{}", first.display());
        let second = next_available_dir(&base, "10-00-00");
        assert!(second.ends_with("10-00-00-2"), "{}", second.display());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 回归护栏：终态合成事件必须**如实区分** done / cancelled / interrupted / error。
    ///
    /// 旧实现在两处重复硬编码 `_ => "error"` + `message: "任务已结束"`：
    /// ① `interrupted` 被退化成普通 error，且真实 `runs.error` 被丢弃；
    /// ② 前端拿不到任何区分依据，只会渲染成 [错误] 或干脆什么都不显 ——
    /// 这正是「任务莫名中断、界面上没有任何提示」的直接成因。
    #[tokio::test]
    async fn 终态事件如实反映中断与失败原因() {
        let dir = std::env::temp_dir().join(format!("coder-term-ev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
        let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();

        // done：terminal，无文案（保持旧行为）
        let r1 = db.create_run(&sid, "t", None, None).unwrap();
        db.finish_run(&r1.id, "done", None).unwrap();
        let v = parse(&terminal_event_payload(&state, &r1.id, 7));
        assert_eq!(v["type"], "done");
        assert_eq!(v["terminal"], true);
        assert_eq!(v["status"], "done");
        assert_eq!(v["message"], "");
        assert_eq!(v["seq"], 7);

        // interrupted：type 仍为 error（事件协议不变）但 status/message 必须体现「中断」
        let r2 = db.create_run(&sid, "t2", None, None).unwrap();
        db.finish_run(&r2.id, "interrupted", Some("仅保留于子会话之外的中断"))
            .unwrap();
        let v2 = parse(&terminal_event_payload(&state, &r2.id, 0));
        assert_eq!(v2["type"], "error");
        assert_eq!(v2["status"], "interrupted", "前端靠 status 区分中断");
        assert!(
            v2["message"].as_str().unwrap().contains("中断"),
            "文案必须说明是中断: {v2}"
        );
        assert!(
            v2["message"]
                .as_str()
                .unwrap()
                .contains("仅保留于子会话之外的中断"),
            "必须透传真实原因，不得硬编码「任务已结束」: {v2}"
        );
        assert_ne!(v2["message"], "任务已结束", "不得用模糊文案覆盖真实原因");

        // interrupted 且原因为空：仍有可读兜底（而不是空文案）
        let r3 = db.create_run(&sid, "t3", None, None).unwrap();
        db.finish_run(&r3.id, "interrupted", None).unwrap();
        let v3 = parse(&terminal_event_payload(&state, &r3.id, 0));
        assert_eq!(v3["status"], "interrupted");
        assert!(
            !v3["message"].as_str().unwrap().is_empty(),
            "无原因时也要有可读说明"
        );

        // error：透传真实失败原因（旧实现丢弃它，只留「任务已结束」）
        let r4 = db.create_run(&sid, "t4", None, None).unwrap();
        db.finish_run(&r4.id, "error", Some("LLM 调用失话: 401"))
            .unwrap();
        let v4 = parse(&terminal_event_payload(&state, &r4.id, 0));
        assert_eq!(v4["type"], "error");
        assert_eq!(v4["status"], "error");
        assert!(
            v4["message"].as_str().unwrap().contains("401"),
            "必须带上真实失败原因: {v4}"
        );

        // cancelled：terminal，无文案
        let r5 = db.create_run(&sid, "t5", None, None).unwrap();
        db.finish_run(&r5.id, "cancelled", None).unwrap();
        let v5 = parse(&terminal_event_payload(&state, &r5.id, 0));
        assert_eq!(v5["type"], "cancelled");
        assert_eq!(v5["message"], "");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：终态 run 的 `outcome` 摘要必须能作为**合法终态事件**被重放。
    ///
    /// 这是 `db::finish_run` 不再整表删事件的前提：前端 `subscribeRun` 只认
    /// `type==='done' | 'cancelled' | terminal===true`。若摘要写成 `type="outcome"`
    /// 而不带 `terminal:true`，重放到它的客户端就会卡住不收尾（事件流不结束）。
    #[tokio::test]
    async fn 终态摘要可作为合法终态事件重放() {
        use axum::body::to_bytes;
        let dir = std::env::temp_dir().join(format!("coder-term-replay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
        let run = db.create_run(&sid, "任务", None, None).unwrap();
        // 模拟执行中产生的重型事件 + 终态
        db.append_run_event(&run.id, r#"{"type":"delta","text":"hi"}"#)
            .unwrap();
        db.finish_run(&run.id, "interrupted", Some("进程重启回收"))
            .unwrap();

        // 从 since=0 订阅：必须收到那条摘要，且它本身就是一个终态事件
        let resp = run_events(
            State(state.clone()),
            AxumPath(run.id.clone()),
            HeaderMap::new(),
            AxumQuery(RunEventsQuery { since: None }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let raw = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("\"terminal\":true"), "应重放终态事件: {text}");
        assert!(
            text.contains("\"status\":\"interrupted\""),
            "应如实带中断状态: {text}"
        );
        assert!(text.contains("中断"), "中断文案应透传: {text}");
        // 重型事件不得泄漏回来（它已被终态清理）
        assert!(
            !text.contains("\"text\":\"hi\""),
            "重型流式事件应在终态被清理，不得重放: {text}"
        );

        // since 已越过摘要（客户端已消费过）→ 仍必须补发终态，不得以空 EOF 结束
        let seq = db.run_event_max_seq(&run.id).unwrap();
        let resp2 = run_events(
            State(state),
            AxumPath(run.id.clone()),
            HeaderMap::new(),
            AxumQuery(RunEventsQuery { since: Some(seq) }),
        )
        .await;
        let raw2 = to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
        let text2 = String::from_utf8_lossy(&raw2);
        assert!(
            text2.contains("\"terminal\":true"),
            "起点越过摘要时必须补发终态，否则前端永远收不到 onEnd: {text2}"
        );
        assert!(text2.contains("\"status\":\"interrupted\""));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：include_superseded 接受 0/1/true/false（文档承诺 0/1，旧实现只认
    /// true/false 会 400）；缺省为 true。
    #[tokio::test]
    async fn include_superseded_接受0和1() {
        let cases: [(&str, bool); 5] = [
            ("include_superseded=0", false),
            ("include_superseded=1", true),
            ("include_superseded=false", false),
            ("include_superseded=true", true),
            ("", true), // 缺省
        ];
        for (qs, want) in cases {
            let req = Request::builder().uri(format!("/?{qs}")).body(()).unwrap();
            let (mut parts, _) = req.into_parts();
            let q =
                <Query<MessagesQuery> as FromRequestParts<()>>::from_request_parts(&mut parts, &())
                    .await
                    .unwrap_or_else(|e| panic!("qs={qs:?} 应可解析: {e}"));
            assert_eq!(q.include_superseded, want, "qs={qs:?}");
        }
    }

    /// 回归护栏：`/api/runs/:id/status` 必须如实返回 status / seq / terminal。
    ///
    /// 这个端点是「浏览器把标签页切到后台 → SSE 被掐断 → 回到前台界面卡住必须 F5」的
    /// 修复基础：前台只在事件流不可信时调用它来取得权威状态与事件游标。三件事必须成立：
    /// ① `seq` 与 `/events?since=` 同源（`run_events.id`），否则重订阅会丢事件或重复；
    /// ② 活跃 run 的 `terminal` 为 false（前端据此重建流而不是收尾）；
    /// ③ 终态 run 的 `terminal` 为 true 且带 `error`（前端据此收尾并展示原因）。
    #[tokio::test]
    async fn 运行状态端点返回权威游标与终态标志() {
        use axum::body::to_bytes;
        let dir = std::env::temp_dir().join(format!("coder-run-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });

        let session = db.create_session(&dir.to_string_lossy()).unwrap();
        let run = db
            .create_run_if_idle(&session.id, "hello", None, None)
            .unwrap();

        // ① 活跃 run：terminal=false，seq 与 run_events 的 max(id) 一致（未产生事件时为 0）
        let resp = run_status(
            axum::extract::State(state.clone()),
            axum::extract::Path(run.id.clone()),
        )
        .await;
        let v: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert_eq!(v["status"], "pending");
        assert_eq!(v["terminal"], false, "活跃 run 不得报终态");
        assert_eq!(v["seq"], 0);

        // 产生一条事件后再查：seq 必须跟随 run_events.id
        let seq = db
            .append_run_event(&run.id, r#"{"type":"delta","text":"a"}"#)
            .unwrap();
        let resp = run_status(
            axum::extract::State(state.clone()),
            axum::extract::Path(run.id.clone()),
        )
        .await;
        let v: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert_eq!(v["seq"], seq, "seq 必须与 /events?since= 同源");

        // ② 终态 run：terminal=true 且带真实原因
        db.finish_run(&run.id, "interrupted", Some("进程重启"))
            .unwrap();
        let resp = run_status(
            axum::extract::State(state.clone()),
            axum::extract::Path(run.id.clone()),
        )
        .await;
        let v: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert_eq!(v["status"], "interrupted");
        assert_eq!(v["terminal"], true);
        assert_eq!(
            v["error"], "进程重启",
            "终态原因必须如实透传，前端据此提示用户"
        );

        // ③ 不存在的 run：视为终态（无从推进也无从恢复），不得让调用方陷入等待
        let resp = run_status(
            axum::extract::State(state.clone()),
            axum::extract::Path("no-such-run".to_string()),
        )
        .await;
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let v: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert_eq!(v["terminal"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：局域网地址枚举必须排除虚拟/代理网卡（Clash fake-ip 保留段
    /// 198.18.0.0/15、VMware/Hyper-V vEthernet 等），只保留真实物理网卡 IPv4。
    #[test]
    fn lan_urls_排除虚拟网卡地址() {
        let urls = lan_urls();
        // 物理网卡存在性无法在 CI 保证，但若本机有多网卡，绝不能出现虚拟段
        for u in &urls {
            let ip = u.trim_start_matches("http://").split(':').next().unwrap();
            assert!(!ip.starts_with("198.18."), "Clash fake-ip 不得入选: {u}");
            assert!(!ip.starts_with("198.19."), "Clash fake-ip 不得入选: {u}");
        }
    }

    /// 回归护栏：盘根判定。`D:\` 必须判为根（父为空串会回到自身）；其子目录 `D:\x`
    /// 不是根；`/` 是根；相对路径既不是根、也不得返回空串父路径（否则前端会导航到 ""）。
    #[test]
    fn 盘根判定与相对路径() {
        use std::path::Path;
        // 盘根（Windows）
        assert!(is_drive_root(Path::new("D:\\")), "D:\\ 应判为盘根");
        // 盘根的子目录不是根
        assert!(!is_drive_root(Path::new("D:\\x")), "D:\\x 不是盘根");
        assert!(!is_drive_root(Path::new("D:\\x\\y")), "D:\\x\\y 不是盘根");
        // 相对路径：不是根（否则「↑ 上级」会被错误禁用）
        assert!(
            !is_drive_root(Path::new("target")),
            "相对路径不是盘根——此前会误判为根导致上级按钮失效"
        );
        // 相对路径的父路径必须是 None（不得是空串，避免前端导航到 ""）
        let p = Path::new("target");
        let parent: Option<String> = if p.parent().is_none() || is_drive_root(p) {
            None
        } else {
            p.parent()
                .map(|q| q.to_string_lossy().into_owned())
                .filter(|q| !q.is_empty())
        };
        assert_eq!(parent, None, "相对路径不应给出空串父路径");
    }

    /// 回归护栏：`/api/chat` 必须有正文与图片上限——正文/图片直接落库并进入每轮 LLM 请求，
    /// 无上限时一次请求即可撑大 DB 与上下文（局域网下同网段设备皆可发）；上限内正常受理。
    #[tokio::test]
    async fn 消息正文与图片有上限() {
        use axum::body::to_bytes;
        let dir = std::env::temp_dir().join(format!("coder-chat-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

        // ① 正文超限 → 413，且不创建 run
        let resp = chat(
            State(state.clone()),
            Json(ChatReq {
                session_id: sid.clone(),
                content: "x".repeat(MAX_CHAT_CONTENT_BYTES + 1),
                images: Vec::new(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert!(
            v["error"].as_str().unwrap().contains("过大"),
            "应说明过大: {v}"
        );

        // ② 图片总量超限 → 413
        let resp2 = chat(
            State(state.clone()),
            Json(ChatReq {
                session_id: sid.clone(),
                content: "看图".into(),
                images: vec![crate::llm::ImagePart {
                    mime: "image/png".into(),
                    data: "A".repeat(MAX_CHAT_IMAGE_BYTES + 1),
                }],
            }),
        )
        .await;
        assert_eq!(resp2.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let b2 = to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
        let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
        assert!(
            v2["error"].as_str().unwrap().contains("图片"),
            "应说明图片过大: {v2}"
        );

        // ③ 上限内 → 202 受理
        let resp3 = chat(
            State(state),
            Json(ChatReq {
                session_id: sid,
                content: "正常消息".into(),
                images: Vec::new(),
            }),
        )
        .await;
        assert_eq!(resp3.status(), StatusCode::ACCEPTED, "上限内应受理");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：`/api/paste` 必须有大小上限——无上限时任何客户端都能反复把超大 body
    /// 写进工作区（`.coder/tmp/` 无自动清理），撑爆磁盘；上限内正常落盘。
    #[tokio::test]
    async fn 粘贴落盘有大小上限() {
        use axum::body::to_bytes;
        let dir = std::env::temp_dir().join(format!("coder-paste-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let session = db.create_session(&dir.to_string_lossy()).unwrap();

        // 超上限 → 413，且不落盘
        let huge = "x".repeat(MAX_PASTE_BYTES + 1);
        let resp = save_paste(
            State(state.clone()),
            Json(PasteReq {
                session_id: session.id.clone(),
                content: huge,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            v["error"].as_str().unwrap().contains("过大"),
            "应说明过大: {v}"
        );
        let tmp = dir.join(".coder").join("tmp");
        assert!(
            !tmp.exists() || std::fs::read_dir(&tmp).unwrap().next().is_none(),
            "超限请求不得落盘"
        );

        // 上限内 → 200 且写盘
        let resp2 = save_paste(
            State(state),
            Json(PasteReq {
                session_id: session.id.clone(),
                content: "正常粘贴内容".into(),
            }),
        )
        .await;
        assert_eq!(resp2.status(), StatusCode::OK);
        let body2 = to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
        let v2: serde_json::Value = serde_json::from_slice(&body2).unwrap();
        let rel = v2["path"].as_str().unwrap();
        assert!(rel.starts_with(".coder/tmp/paste"), "应返回相对路径: {rel}");
        assert!(dir.join(rel).is_file(), "上限内应落盘");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：插件保存契约必须同时接受后端 snake_case 与旧前端 camelCase 的
    /// original_name / remove_vars。曾因只认 snake_case、serde 静默丢弃 originalName，
    /// 导致编辑保存被误判为新增同名插件而 400「插件名已存在」。
    #[test]
    fn plugin_upsert_req_接受snake与camel两种字段名() {
        let snake: PluginUpsertReq = serde_json::from_value(serde_json::json!({
            "name": "github",
            "url": "http://127.0.0.1:1",
            "original_name": "gh",
            "remove_vars": ["token"],
        }))
        .expect("snake_case 应可解析");
        assert_eq!(snake.original_name.as_deref(), Some("gh"));
        assert_eq!(snake.remove_vars, vec!["token"]);

        let camel: PluginUpsertReq = serde_json::from_value(serde_json::json!({
            "name": "github",
            "url": "http://127.0.0.1:1",
            "originalName": "gh",
            "removeVars": ["token"],
        }))
        .expect("camelCase 应可解析（alias 兼容旧前端）");
        assert_eq!(camel.original_name.as_deref(), Some("gh"));
        assert_eq!(camel.remove_vars, vec!["token"]);

        // 新增（两者均缺省）→ original_name 为 None，不会被误判为编辑
        let fresh: PluginUpsertReq = serde_json::from_value(serde_json::json!({
            "name": "github",
            "url": "http://127.0.0.1:1",
        }))
        .expect("缺省字段应可解析");
        assert_eq!(fresh.original_name, None);
        assert!(fresh.remove_vars.is_empty());
    }

    /// 回归护栏：运行中插入消息的**三个入口共用同一套上限**（避免新入口成为绕过限制的旁路）。
    /// 同时验证：任务不在运行时返回 409（应改用普通提交），运行中返回 202。
    #[tokio::test]
    async fn 插入与排队入口共用输入上限并有运行态校验() {
        use axum::body::to_bytes;
        let dir = std::env::temp_dir().join(format!("coder-input-route-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::Db::open(&dir).unwrap();
        let state = std::sync::Arc::new(crate::state::AppState {
            db: db.clone(),
            runs: std::sync::Arc::new(crate::runs::RunManager::new(db.clone())),
            tools: std::sync::Arc::new(crate::tools::BuiltinTools::new()),
            mcp: std::sync::Arc::new(crate::mcp::McpManager::load(&dir)),
            plugins: std::sync::Arc::new(crate::plugins::PluginManager::load(
                &dir,
                crate::llm::build_client(),
            )),
            tool_policy: std::sync::Arc::new(crate::tool_policy::ToolPolicyRegistry::with_override(Some(dir.clone()))),
            http: crate::llm::build_client(),
            tool_schema_cache: crate::tool_catalog::ToolSchemaCache::new(),
        });
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
        let run = db.create_run(&sid, "任务", None, None).unwrap();

        // ① 任务未注册为活跃 → 409（不能留下无主输入）
        let resp = input_to_run(
            State(state.clone()),
            AxumPath(run.id.clone()),
            Json(InputReq {
                content: "纠偏".into(),
                images: Vec::new(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert!(
            db.list_run_inputs(&run.id).unwrap().is_empty(),
            "被拒绝的插入不得入库"
        );

        // ② 超限正文 → 413（与 /api/chat 同一上限）
        let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
        let resp2 = input_to_run(
            State(state.clone()),
            AxumPath(run.id.clone()),
            Json(InputReq {
                content: "x".repeat(MAX_CHAT_CONTENT_BYTES + 1),
                images: Vec::new(),
            }),
        )
        .await;
        assert_eq!(resp2.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(
            db.list_run_inputs(&run.id).unwrap().is_empty(),
            "超限不得入库"
        );

        // ③ 上限内 → 202 且落库
        let resp3 = input_to_run(
            State(state.clone()),
            AxumPath(run.id.clone()),
            Json(InputReq {
                content: "改成读取配置".into(),
                images: Vec::new(),
            }),
        )
        .await;
        assert_eq!(resp3.status(), StatusCode::ACCEPTED);
        assert_eq!(db.list_run_inputs(&run.id).unwrap().len(), 1);
        assert_eq!(sink.take_inputs().len(), 1);

        // ④ 排队入口：会话空闲时入队后**立即出队执行**（无活跃 run → 立刻创建新 run）
        state.runs.finish(&run.id);
        db.finish_run(&run.id, "done", None).unwrap();
        let resp4 = queue_run(
            State(state.clone()),
            AxumPath(sid.clone()),
            Json(QueueReq {
                content: "任务B".into(),
                images: Vec::new(),
            }),
        )
        .await;
        assert_eq!(resp4.status(), StatusCode::ACCEPTED);
        // 空闲会话入队即执行：队列被清空，且存在一条新的 pending/running run
        assert!(
            db.list_queued_runs(&sid).unwrap().is_empty(),
            "空闲会话入队后应立即出队执行"
        );

        // ⑤ 撤销排队任务
        let q = db.enqueue_run(&sid, "任务C", None).unwrap();
        let resp5 = remove_queue(State(state.clone()), AxumPath((sid.clone(), q.id))).await;
        assert_eq!(resp5.status(), StatusCode::NO_CONTENT);
        assert!(db.list_queued_runs(&sid).unwrap().is_empty());

        // ⑥ 队列查询端点
        let resp6 = list_queue(State(state.clone()), AxumPath(sid.clone())).await;
        assert_eq!(resp6.status(), StatusCode::OK);
        let body = to_bytes(resp6.into_body(), usize::MAX).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["queue"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归：`.coder/tmp` 的 paste 回收**不能只依赖现存会话的 cwd**。
    ///
    /// 缺陷（2026-09-15 实测）：周期维护的 cwd 来源是 `list_sessions_with_runs`，
    /// 一旦产生该 paste 文件的会话被删除（或换过工作目录），其 cwd 不再被枚举，
    /// 该目录下的过期 paste 文件**永不被扫**→ 磁盘单调增长，违反 7x24 有界要求。
    ///
    /// 本测试钉住事实：删除会话后 cwd 列表为空，故「按会话枚举」这一路径天然覆盖不到。
    #[test]
    fn paste回收不能只依赖现存会话的cwd() {
        let dir = std::env::temp_dir().join(format!("coder-paste-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("tmp")).unwrap();
        let cwd = dir.to_string_lossy().to_string();

        let db = crate::db::Db::open(&dir).unwrap();
        let session = db.create_session(&cwd).unwrap();
        db.create_run_if_idle(&session.id, "任务", None, None)
            .unwrap();

        // 该会话名下产生过一个 paste 落盘文件。
        let paste = dir.join(".coder").join("tmp").join("paste-regression.txt");
        std::fs::write(&paste, "pasted body").unwrap();
        assert!(paste.exists());

        let enumerated: Vec<String> = db
            .list_sessions_with_runs(false)
            .unwrap()
            .into_iter()
            .map(|(s, _)| s.cwd)
            .collect();
        assert!(
            enumerated.contains(&cwd),
            "会话存在时其 cwd 应被枚举（这是当前回收路径的唯一来源）"
        );

        db.delete_session(&session.id).unwrap();
        let after: Vec<String> = db
            .list_sessions_with_runs(false)
            .unwrap()
            .into_iter()
            .map(|(s, _)| s.cwd)
            .collect();
        assert!(
            !after.contains(&cwd),
            "会话删除后 cwd 不再被枚举 —— 故按会话枚举无法覆盖其残留 paste，需另设兜底扫描"
        );

        // 清理函数本身是对的：只要 cwd 被送到它面前，过期文件就会被删。
        let removed = cleanup_paste_dir(&cwd, std::time::Duration::from_secs(0));
        assert_eq!(removed, 1, "cwd 可达时过期 paste 应被回收");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归：维护任务的 cwd 收集必须**多源**（现存会话 + 置顶 + 当前工作区），
    /// 单靠现存会话会漏掉「会话已删但工作区仍置顶」的残留 paste。
    #[test]
    fn 维护收集的cwd需多源以覆盖孤儿工作区() {
        let root = std::env::temp_dir().join(format!("coder-paste-multi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        // 会话仍存在的工作区
        let live = root.join("live");
        std::fs::create_dir_all(live.join(".coder").join("tmp")).unwrap();
        let live_cwd = live.to_string_lossy().to_string();

        // 会话已删除、但工作区仍被置顶的「孤儿」工作区
        let orphan = root.join("orphan");
        std::fs::create_dir_all(orphan.join(".coder").join("tmp")).unwrap();
        let orphan_cwd = orphan.to_string_lossy().to_string();
        std::fs::write(
            orphan.join(".coder").join("tmp").join("paste-x.txt"),
            "body",
        )
        .unwrap();

        let db = crate::db::Db::open(&root).unwrap();
        let session = db.create_session(&live_cwd).unwrap();
        db.create_run_if_idle(&session.id, "任务", None, None)
            .unwrap();
        crate::pins::save(&db, std::slice::from_ref(&orphan_cwd)).unwrap();

        // 多源收集（与 main.rs::spawn_maintenance 同口径）
        let mut cwds: Vec<String> = db
            .list_sessions_with_runs(false)
            .unwrap()
            .into_iter()
            .map(|(s, _)| s.cwd)
            .collect();
        cwds.extend(crate::pins::load(&db));
        cwds.sort();
        cwds.dedup();

        assert!(cwds.contains(&live_cwd), "现存会话的 cwd 应在收集结果中");
        assert!(
            cwds.contains(&orphan_cwd),
            "置顶的孤儿工作区也必须在收集结果中，否则其过期 paste 永不被回收"
        );

        // 用收集结果逐个清理：两个工作区的过期 paste 都应被回收。
        std::fs::write(live.join(".coder").join("tmp").join("paste-y.txt"), "body").unwrap();
        let mut removed = 0usize;
        for cwd in &cwds {
            removed += cleanup_paste_dir(cwd, std::time::Duration::from_secs(0));
        }
        assert_eq!(
            removed, 2,
            "多源收集后，live 与 orphan 两个工作区的过期 paste 都应被回收"
        );
        assert!(!orphan
            .join(".coder")
            .join("tmp")
            .join("paste-x.txt")
            .exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
