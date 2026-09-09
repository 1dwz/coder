//! HTTP 路由：会话/消息/设置/工具/技能 API、SSE 对话、内嵌前端静态资源。

use std::convert::Infallible;

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

use crate::agent::{self, ChatEvent};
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
        .route("/api/sessions/:id/messages", get(list_messages))
        .route("/api/sessions/:id/tokens", get(session_tokens))
        .route("/api/chat", post(chat))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/tools", get(list_tools))
        .route("/api/skills", get(list_skills))
        .route("/api/files", get(list_files))
        .route("/api/rules", get(list_rules))
        .route("/api/pick-workspace", post(pick_workspace))
        .route("/api/new-workspace", post(new_workspace))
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

/// 会话 token 汇总：prompt 原始总计 / 输出总计 / 输入实收（扣缓存） / 缓存读 / 缓存写。
/// 前端顶栏展示「输入总 / 输出总 / 当前上下文」。
async fn session_tokens(State(state): State<SharedState>, AxumPath(id): AxumPath<String>) -> Response {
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
}

/// SSE 对话端点：delta / tool_start / tool_result / error / done（随 agent 执行实时下发）
async fn chat(State(state): State<SharedState>, Json(req): Json<ChatReq>) -> Response {
    if req.content.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "内容为空"}))).into_response();
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<ChatEvent>(64);
    tokio::spawn(async move {
        let final_text = agent::run_chat(state, req.session_id, req.content, tx.clone()).await;
        // 终止事件兜底（agent 内部不再发 done，统一在这里收尾）
        let _ = tx
            .send(ChatEvent::Done { text: final_text.unwrap_or_default() })
            .await;
    });
    let stream = ReceiverStream::new(rx).map(|ev| {
        let json = serde_json::to_string(&ev).unwrap_or_default();
        Ok::<_, Infallible>(SseEvent::default().data(json))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(serde::Serialize)]
struct SettingsDto {
    system_prompt: String,
    skills_dir: String,
    llm_models: Vec<crate::settings::ModelCfg>,
    llm_active: String,
    max_iterations: usize,
}

async fn get_settings(State(state): State<SharedState>) -> Response {
    let get = |k: &str| state.db.get_setting(k).ok().flatten().unwrap_or_default();
    Json(SettingsDto {
        system_prompt: get("system_prompt"),
        skills_dir: state
            .db
            .get_setting("skills_dir")
            .ok()
            .flatten()
            .unwrap_or_else(|| crate::skills::resolve_dir(&state.db).to_string_lossy().into_owned()),
        llm_models: crate::settings::load_models(&state.db),
        llm_active: get("llm_active"),
        max_iterations: crate::settings::max_iterations(&state.db),
    })
    .into_response()
}

#[derive(Deserialize)]
struct SettingsPut {
    system_prompt: Option<String>,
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
        put("system_prompt", &req.system_prompt)?;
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

async fn list_tools(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({
        "builtin": true,
        "tools": state.tools.status(),
    }))
    .into_response()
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
    ".git", ".svn", ".hg", "node_modules", "target", "dist", "build", "out",
    ".coder", ".codebuddy", "__pycache__", ".venv", "venv", ".idea", ".vscode",
];

/// @ 引用文件候选：递归列出会话工作目录下的文件（相对路径，/ 分隔，忽略大小写子串匹配 q）。
async fn list_files(State(state): State<SharedState>, AxumQuery(q): AxumQuery<FilesQuery>) -> Response {
    let Some(session) = state.db.get_session(&q.session_id).ok().flatten() else {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "会话不存在"}))).into_response();
    };
    let needle = q.q.to_lowercase();
    let mut files = Vec::new();
    collect_files(std::path::Path::new(&session.cwd), "", &needle, 0, &mut files);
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
async fn list_rules(State(state): State<SharedState>, AxumQuery(q): AxumQuery<RulesQuery>) -> Response {
    let cwd = if !q.cwd.trim().is_empty() {
        q.cwd.trim().to_string()
    } else if !q.session_id.trim().is_empty() {
        match state.db.get_session(q.session_id.trim()) {
            Ok(Some(s)) => s.cwd,
            _ => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "会话不存在"}))).into_response(),
        }
    } else {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({"error": "需要 cwd 或 session_id 参数"}))).into_response();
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

fn collect_files(dir: &std::path::Path, prefix: &str, needle: &str, depth: usize, out: &mut Vec<String>) {
    if depth > FILE_WALK_DEPTH || out.len() >= FILE_LIST_LIMIT {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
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
    // index.html 不缓存（引用带哈希的 assets）；哈希资源可永久缓存
    let cache = if path == "index.html" || path.ends_with(".html") {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    };
    match Assets::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream().to_string();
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
            None => (StatusCode::NOT_FOUND, "前端资源未构建：请先执行 frontend 构建").into_response(),
        },
    }
}
