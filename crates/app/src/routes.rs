//! HTTP 路由：会话/消息/设置/工具 API、插件注册接口、SSE 对话、内嵌前端静态资源。

use std::convert::Infallible;

use axum::extract::{Path as AxumPath, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tokio_stream::wrappers::ReceiverStream;

use crate::agent::{self, ChatEvent};
use crate::state::SharedState;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/", get(assets))
        .route("/*path", get(assets))
        .route("/api/health", get(health))
        .route("/api/session", post(create_session))
        .route("/api/sessions", get(list_sessions))
        .route("/api/sessions/:id", delete(delete_session))
        .route("/api/sessions/:id/messages", get(list_messages))
        .route("/api/chat", post(chat))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/tools", get(list_tools))
        .route("/api/pick-workspace", post(pick_workspace))
        .route("/api/new-workspace", post(new_workspace))
        .route("/internal/register", post(register))
        .with_state(state)
}

async fn health() -> &'static str {
    "ok"
}

#[derive(Deserialize)]
struct CreateSessionReq {
    cwd: String,
}

async fn create_session(State(state): State<SharedState>, Json(req): Json<CreateSessionReq>) -> Response {
    let cwd = req.cwd.trim().to_string();
    if cwd.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "cwd 不能为空"}))).into_response();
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

async fn list_sessions(State(state): State<SharedState>) -> Response {
    match state.db.list_sessions() {
        Ok(s) => Json(s).into_response(),
        Err(e) => server_err(e),
    }
}

async fn delete_session(State(state): State<SharedState>, AxumPath(id): AxumPath<String>) -> Response {
    match state.db.delete_session(&id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => server_err(e),
    }
}

async fn list_messages(State(state): State<SharedState>, AxumPath(id): AxumPath<String>) -> Response {
    match state.db.list_messages(&id) {
        Ok(m) => Json(m).into_response(),
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
struct ChatReq {
    session_id: String,
    content: String,
}

/// SSE 对话端点：delta / tool_start / tool_result / error / done
async fn chat(State(state): State<SharedState>, Json(req): Json<ChatReq>) -> Response {
    if req.content.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "内容为空"}))).into_response();
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<SseEvent, Infallible>>(64);
    tokio::spawn(async move {
        let outcome = agent::run_chat(state, req.session_id, req.content).await;
        for ev in outcome.events {
            let json = serde_json::to_string(&ev).unwrap_or_default();
            if tx.send(Ok(SseEvent::default().data(json))).await.is_err() {
                break;
            }
        }
        // 终止事件兜底
        let _ = tx
            .send(Ok(SseEvent::default().data(
                serde_json::to_string(&ChatEvent::Done { text: outcome.final_text.unwrap_or_default() })
                    .unwrap_or_default(),
            )))
            .await;
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(serde::Serialize)]
struct SettingsDto {
    llm_base_url: String,
    llm_api_key: String,
    llm_model: String,
    system_prompt: String,
}

async fn get_settings(State(state): State<SharedState>) -> Response {
    let get = |k: &str| state.db.get_setting(k).ok().flatten().unwrap_or_default();
    Json(SettingsDto {
        llm_base_url: get("llm_base_url"),
        llm_api_key: get("llm_api_key"),
        llm_model: get("llm_model"),
        system_prompt: get("system_prompt"),
    })
    .into_response()
}

#[derive(Deserialize)]
struct SettingsPut {
    llm_base_url: Option<String>,
    llm_api_key: Option<String>,
    llm_model: Option<String>,
    system_prompt: Option<String>,
}

async fn put_settings(State(state): State<SharedState>, Json(req): Json<SettingsPut>) -> Response {
    let put = |k: &str, v: &Option<String>| -> Result<(), anyhow::Error> {
        if let Some(val) = v {
            state.db.set_setting(k, val)?;
        }
        Ok(())
    };
    let result = put("llm_base_url", &req.llm_base_url)
        .and_then(|_| put("llm_api_key", &req.llm_api_key))
        .and_then(|_| put("llm_model", &req.llm_model))
        .and_then(|_| put("system_prompt", &req.system_prompt));
    if let Err(e) = result {
        return server_err(e);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn list_tools(State(state): State<SharedState>) -> Response {
    Json(state.plugins.status().await).into_response()
}

/// 弹出原生文件夹选择对话框，返回 {cwd}；用户取消时 cwd 为 null。
async fn pick_workspace() -> Response {
    // rfd 同步对话框阻塞线程，放 blocking 池避免卡死异步运行时
    let picked = tokio::task::spawn_blocking(|| {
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
    let home = match std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
    {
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

#[derive(Deserialize)]
struct RegisterBody {
    manifest: common::ToolManifest,
    base_url: String,
}

async fn register(State(state): State<SharedState>, Json(body): Json<RegisterBody>) -> Response {
    if body.manifest.name.is_empty() || !body.base_url.starts_with("http") {
        return (StatusCode::BAD_REQUEST, "invalid register payload").into_response();
    }
    state
        .plugins
        .register(common::RegisterRequest { manifest: body.manifest, base_url: body.base_url })
        .await;
    StatusCode::NO_CONTENT.into_response()
}

fn server_err(e: anyhow::Error) -> Response {
    tracing::error!("服务端错误: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": e.to_string()}))).into_response()
}

// ---------- 内嵌前端静态资源 ----------

#[derive(rust_embed::RustEmbed)]
#[folder = "../../frontend/dist"]
struct Assets;

async fn assets(uri: Uri) -> Response {
    let raw = uri.path().trim_start_matches('/');
    let path = if raw.is_empty() { "index.html" } else { raw };
    match Assets::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream().to_string();
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, mime)],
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
            None => (StatusCode::NOT_FOUND, "前端资源未构建：请先执行 frontend 构建").into_response(),
        },
    }
}
