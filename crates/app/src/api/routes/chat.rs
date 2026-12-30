//! 对话入口：ChatReq + 两道上限 + validate_input + chat
//!

use super::*;

#[derive(Deserialize)]
pub(in crate::api::routes) struct ChatReq {
    pub(in crate::api::routes) session_id: String,
    pub(in crate::api::routes) content: String,
    /// 可选：随消息提交的图片（粘贴/拖拽的 PNG 等）。
    /// 每项 `{ mime, data }`，data 为 base64（不含 data URL 前缀）。
    #[serde(default)]
    pub(in crate::api::routes) images: Vec<crate::model::llm::ImagePart>,
}

/// 单条用户消息的**正文上限**（字节）。
///
/// 原本无上限：`content` 直接连同 base64 图片写进 SQLite，且每次 LLM 请求都带上，
/// 一次超大请求即可显著撑大 DB 与每轮上下文（局域网开启时同网段设备都可发）。
/// 1 MiB 远超正常输入；更大的内容应改用 `/api/paste`（有独立的 5 MiB 上限）或 @引用文件。
pub(in crate::api::routes) const MAX_CHAT_CONTENT_BYTES: usize = 1024 * 1024;
/// 单条消息随附图片的**base64 总字节上限**。单张图片按 data URL 发给模型，且会落库、
/// 并进入后续每轮上下文；不设限时几张超大图即可让每轮请求爆掉窗口。
pub(in crate::api::routes) const MAX_CHAT_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// 校验一条用户输入（正文与图片）：返回错误响应或已序列化的 images JSON。
///
/// `/api/chat`、`/api/runs/:id/input`、`/api/sessions/:id/queue` 共用同一套上限，
/// 避免新入口成为绕过限制的旁路（三处各自复制上限必然漂移）。
/// 错误用 `Box<Response>` 规避 clippy 的 large-err-variant 告警（axum Response 较大）。
#[allow(clippy::result_large_err)]
pub(crate) fn validate_input(
    content: &str,
    images: &[crate::model::llm::ImagePart],
) -> Result<Option<String>, Response> {
    if content.trim().is_empty() && images.is_empty() {
        return Err(bad_request("内容为空"));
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
pub(in crate::api::routes) async fn chat(
    State(state): State<SharedState>,
    Json(req): Json<ChatReq>,
) -> Response {
    let images_json = match validate_input(&req.content, &req.images) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let session = match state.db.get_session(&req.session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    let _ = session;
    // `/goal …` 的兜底入口：前端正常会把目标命令发到 `POST /api/sessions/:id/goal`，
    // 但旧客户端或直接调 API 仍可能把整条命令送进这里——走同一套命令逻辑（同一个解析器 / 回执）。
    if super::goal::is_goal_command_line(&req.content) {
        return super::goal::run_goal_command(&state, &req.session_id, &req.content);
    }
    // 会话正在做（手动）上下文压缩 → **等它压完再发这条消息**。
    //
    // 旧行为：这里立刻建 run，而压缩在落库前的活跃复检处发现「会话开始了新任务」
    // 而被放弃（用户点了压缩、随手发一句，压缩就没了）。压缩现在把「正在压缩」
    // 置在会话闸门上（`state.compacting`），于是这条消息等在那里，压完才建 run——
    // 它看到的也是压缩后的上下文。等满仍在压则**不建 run**（建了就把压缩打断）。
    if let Err(msg) = agent::wait_compaction_idle(&state, &req.session_id).await {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response();
    }
    let run =
        match state
            .runs
            .create_with_images(&req.session_id, &req.content, images_json.as_deref())
        {
            Ok(r) => r,
            // 与 `retry_run` 同口径：类型分流，不把所有 Err 压成 409
            // （DB 故障报成「会话忙」会让用户一直等一个永远不来的空闲）。
            Err(e) if e.is::<crate::platform::db::SessionBusy>() => {
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({"error": e.to_string()})),
                )
                    .into_response()
            }
            Err(e) if e.is::<crate::platform::db::SessionGone>() => {
                return error_response(StatusCode::NOT_FOUND, e.to_string())
            }
            // 分组并发上限（父会话 + 子会话合计）是**客户端**错：等一条跑完就好，
            // 因此 429 而不是 500。与 ``QueueFull`` / ``InputFull`` 同一口径。
            Err(e) if e.is::<crate::platform::db::ConcurrencyFull>() => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({"error": e.to_string()})),
                )
                    .into_response()
            }
            Err(e) => return server_err(e),
        };
    // 经由 `agent::spawn_run` 而非裸 spawn：任务 future panic 时能补一次终态收尾，
    // 避免 run 永久停在 running / 活跃 entry 泄漏，把会话永久锁死（见 spawn_run 文档）。
    agent::spawn_run(state.clone(), run.id.clone());
    (StatusCode::ACCEPTED, Json(run)).into_response()
}
