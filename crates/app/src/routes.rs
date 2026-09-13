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
use crate::state::SharedState;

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
        .route("/api/pins/toggle", post(toggle_pin))
        .route("/api/sessions/:id/messages", get(list_messages))
        .route("/api/sessions/:id/tokens", get(session_tokens))
        .route("/api/sessions/:id/active-run", get(session_active_run))
        .route("/api/chat", post(chat))
        .route("/api/runs/:id/events", get(run_events))
        .route("/api/runs/:id/cancel", post(cancel_run))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/tools", get(list_tools))
        .route("/api/mcp/servers", get(list_mcp_servers))
        .route("/api/mcp/servers/:name/reconnect", post(mcp_reconnect))
        .route("/api/mcp/servers/:name/stop", post(mcp_stop))
        .route("/api/mcp/servers/:name/enabled", post(mcp_set_enabled))
        .route(
            "/api/plugins/servers",
            get(list_plugins).post(plugin_upsert),
        )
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

async fn health() -> &'static str {
    "ok"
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
    // 置顶集合：会话 DTO 里带上 `pinned`，前端据此排出「置顶」分组（无需额外往返）。
    let pins = crate::pins::load(&state.db);
    let pinned_set: std::collections::HashSet<&str> = pins.iter().map(String::as_str).collect();
    // 会话级模型选择集合：DTO 里带上 `model`（未指定为 undefined）→ 前端按会话显示/恢复。
    let session_models = crate::session_models::load(&state.db);
    match state.db.list_sessions_with_runs(!q.include_subagents) {
        Ok(rows) => {
            let dtos: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(s, brief)| {
                    let pinned = pinned_set.contains(s.id.as_str());
                    let model = session_models.get(&s.id);
                    serde_json::json!({
                        "id": s.id,
                        "cwd": s.cwd,
                        "title": s.title,
                        "created_at": s.created_at,
                        "updated_at": s.updated_at,
                        "pinned": pinned,
                        "model": model,
                        "active_run": brief,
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
            StatusCode::BAD_REQUEST,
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

/// 切换会话置顶状态（侧栏「置顶」分组）。返回 `{pinned, pins}`。
#[derive(Deserialize)]
struct PinToggleReq {
    session_id: String,
}

async fn toggle_pin(State(state): State<SharedState>, Json(req): Json<PinToggleReq>) -> Response {
    let id = req.session_id.trim();
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "session_id 不能为空"})),
        )
            .into_response();
    }
    if state.db.get_session(id).ok().flatten().is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "会话不存在"})),
        )
            .into_response();
    }
    match crate::pins::toggle(&state.db, id) {
        Ok((pinned, pins)) => {
            Json(serde_json::json!({ "pinned": pinned, "pins": pins })).into_response()
        }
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
            // 同步剔除置顶残留（会话已不存在，避免下次列表读到悬空 id）
            let _ = crate::pins::remove(&state.db, &id);
            // 同步剔除会话级模型选择残留
            let _ = crate::session_models::remove(&state.db, &id);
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
    match state
        .db
        .list_messages_filtered(&id, query.include_superseded)
    {
        Ok(m) => Json(m).into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话 token 汇总：prompt 原始总计 / 输出总计 / 输入实收（扣缓存） / 缓存读 / 缓存写。
/// 前端顶栏展示「输入总 / 输出总 / 当前上下文」。
async fn session_tokens(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.message_token_totals(&id) {
        Ok((prompt, completion, billed, cache_read, cache_write)) => {
            let current_prompt = state.db.last_prompt_tokens(&id).unwrap_or(0);
            Json(serde_json::json!({
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "prompt_tokens_billed": billed,
                "cache_read_tokens": cache_read,
                "cache_write_tokens": cache_write,
                "current_prompt_tokens": current_prompt,
            }))
            .into_response()
        }
        Err(e) => server_err(e),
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

/// 提交任务：创建 run（DB pending）→ 后台执行 → 立即返回 202 {run}。
/// 事件订阅走 GET /api/runs/:id/events（先重放后实时）；
/// **任务生命周期与前端连接解耦**——F5 刷新 / 切换会话 / 断网均不影响后台执行。
async fn chat(State(state): State<SharedState>, Json(req): Json<ChatReq>) -> Response {
    if req.content.trim().is_empty() && req.images.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "内容为空"})),
        )
            .into_response();
    }
    let Some(_session) = state.db.get_session(&req.session_id).ok().flatten() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "会话不存在"})),
        )
            .into_response();
    };
    // 图片序列化为 JSON 数组落 runs.images（与 user 消息一起幂等插入，重启恢复不丢）
    let images_json = if req.images.is_empty() {
        None
    } else {
        serde_json::to_string(&req.images).ok()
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
    let st = state.clone();
    let run_id = run.id.clone();
    tokio::spawn(async move {
        agent::run_chat(st, run_id).await;
    });
    (StatusCode::ACCEPTED, Json(run)).into_response()
}

#[derive(Deserialize)]
struct RunEventsQuery {
    /// 重放起点（事件 seq，不含）；EventSource 断线重连时自动带 Last-Event-ID 头
    #[serde(default)]
    since: Option<i64>,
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
            return; // 任务已是终态：重放完即收尾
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
}

async fn get_settings(State(state): State<SharedState>) -> Response {
    let get = |k: &str| state.db.get_setting(k).ok().flatten().unwrap_or_default();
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
        max_iterations: crate::settings::max_iterations(&state.db),
    })
    .into_response()
}

#[derive(Deserialize)]
struct SettingsPut {
    skills_dir: Option<String>,
    llm_models: Option<Vec<crate::settings::ModelCfg>>,
    llm_active: Option<String>,
    max_iterations: Option<usize>,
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
            // 0 视为恢复默认（读取端 0/未设置都回落 DEFAULT_MAX_ITERATIONS）
            state.db.set_setting("max_iterations", &n.to_string())?;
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
                    StatusCode::BAD_REQUEST,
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

async fn list_tools(State(state): State<SharedState>) -> Response {
    let (builtin, mcp, plugin_tools) = tokio::join!(
        async { state.tools.status() },
        async { state.mcp.tool_defs().await },
        async { state.plugins.tool_defs().await },
    );
    let mcp_tools: Vec<serde_json::Value> = mcp
        .into_iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
                "mcp": true,
            })
        })
        .collect();
    let plugin_tools: Vec<serde_json::Value> = plugin_tools
        .into_iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
                "plugin": true,
            })
        })
        .collect();
    Json(serde_json::json!({
        "builtin": true,
        "tools": builtin,
        "mcp_tools": mcp_tools,
        "plugin_tools": plugin_tools,
    }))
    .into_response()
}

/// MCP server 列表与连接状态（前端 MCP 面板 / 调试用）。
async fn list_mcp_servers(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({
        "config_path": state.mcp.config_path(),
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
            StatusCode::BAD_REQUEST,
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
                    StatusCode::BAD_REQUEST,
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
    // 父目录：盘根/根目录 → null
    let parent = if path.parent().is_none() || is_drive_root(&path) {
        None
    } else {
        path.parent().map(|p| p.to_string_lossy().into_owned())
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

/// 是否为盘根（如 `D:\`）——Windows 下 `Path::parent()` 对盘根会返回 `Some("D:")`，
/// 需显式拦截，否则「↑ 上级」会回到自身、且无法判定已到顶层。
fn is_drive_root(p: &std::path::Path) -> bool {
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

/// 新建默认工作区：~/.coder/workspace/日期（已存在则复用），返回 {cwd}。
async fn new_workspace() -> Response {
    let home = match std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        Ok(h) if !h.trim().is_empty() => std::path::PathBuf::from(h),
        _ => return server_err(anyhow::anyhow!("无法定位用户主目录")),
    };
    let dir = home
        .join(".coder")
        .join("workspace")
        .join(chrono::Local::now().format("%Y-%m-%d").to_string());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return server_err(anyhow::anyhow!("创建工作区失败: {e}"));
    }
    Json(serde_json::json!({ "cwd": dir.to_string_lossy() })).into_response()
}

fn server_err(e: anyhow::Error) -> Response {
    tracing::error!("服务端错误: {e:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({"error": e.to_string()})),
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
}
