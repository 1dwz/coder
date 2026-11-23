//! 对话入口：ChatReq + 两道上限 + validate_input + chat
//!

use super::*;

#[derive(Deserialize)]
pub(in crate::routes) struct ChatReq {
    pub(in crate::routes) session_id: String,
    pub(in crate::routes) content: String,
    /// 可选：随消息提交的图片（粘贴/拖拽的 PNG 等）。
    /// 每项 `{ mime, data }`，data 为 base64（不含 data URL 前缀）。
    #[serde(default)]
    pub(in crate::routes) images: Vec<crate::llm::ImagePart>,
    /// **已移除**：旧客户端可能仍发送 `mode`。非空值返回 400（不静默降级）。
    /// 单系统之后没有任何模式可选，`system.md` / `append_system.md` 是唯一的主 agent 定制面。
    #[serde(default)]
    pub(in crate::routes) mode: Option<String>,
}

/// 单条用户消息的**正文上限**（字节）。
///
/// 原本无上限：`content` 直接连同 base64 图片写进 SQLite，且每次 LLM 请求都带上，
/// 一次超大请求即可显著撑大 DB 与每轮上下文（局域网开启时同网段设备都可发）。
/// 1 MiB 远超正常输入；更大的内容应改用 `/api/paste`（有独立的 5 MiB 上限）或 @引用文件。
pub(in crate::routes) const MAX_CHAT_CONTENT_BYTES: usize = 1024 * 1024;
/// 单条消息随附图片的**base64 总字节上限**。单张图片按 data URL 发给模型，且会落库、
/// 并进入后续每轮上下文；不设限时几张超大图即可让每轮请求爆掉窗口。
pub(in crate::routes) const MAX_CHAT_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// 校验一条用户输入（正文与图片）：返回错误响应或已序列化的 images JSON。
///
/// `/api/chat`、`/api/runs/:id/input`、`/api/sessions/:id/queue` 共用同一套上限，
/// 避免新入口成为绕过限制的旁路（三处各自复制上限必然漂移）。
/// 错误用 `Box<Response>` 规避 clippy 的 large-err-variant 告警（axum Response 较大）。
#[allow(clippy::result_large_err)]
pub(crate) fn validate_input(
    content: &str,
    images: &[crate::llm::ImagePart],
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
pub(in crate::routes) async fn chat(
    State(state): State<SharedState>,
    Json(req): Json<ChatReq>,
) -> Response {
    // 旧客户端残留的 `mode`：**不静默忽略**。本仓纪律是不交付一个能力与所选不同的任务，
    // 而现在已经不存在“所选模式”；接受并忽略会让旧客户端以为模式仍生效。
    if req.mode.as_deref().is_some_and(|m| !m.trim().is_empty()) {
        return bad_request(
            "模式已移除：请去掉请求里的 mode 字段。主 agent 只有一套 system，\
             项目级定制请用 .coder/system.md 与 .coder/append_system.md",
        );
    }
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
    // 但排队执行、旧客户端或直接调 API 仍可能把整条命令送进这里。`Set` 按目标轮处理
    // （用户消息就是目标正文）；纯状态命令**不**创建任务，明确指路到目标端点。
    if let Some(command) = crate::goal::parse_command(&req.content) {
        return match command {
            crate::goal::Command::Set { objective } => {
                match crate::goal::engine::set_goal_and_start(
                    &state,
                    &req.session_id,
                    &objective,
                    /*token_budget*/ None,
                    images_json.as_deref(),
                ) {
                    Ok(outcome) => match outcome.run {
                        Some(run) => (StatusCode::ACCEPTED, Json(run)).into_response(),
                        None => (
                            StatusCode::CONFLICT,
                            Json(serde_json::json!({
                                "error": "目标已设置；当前任务结束后会自动开始推进",
                                "goal": outcome.goal,
                            })),
                        )
                            .into_response(),
                    },
                    Err(crate::goal::engine::CommandError::Invalid(message)) => {
                        bad_request(message)
                    }
                    Err(crate::goal::engine::CommandError::Internal(message)) => {
                        server_err(anyhow::anyhow!(message))
                    }
                }
            }
            // 裸 `/goal`（按工作区规格书开跑）与 `Set` 同一条路径：都建一轮任务。
            // 走 `run_command` 而不是直接 `set_goal_and_start`，是因为「有没有规格书」
            // 只有它知道（要在会话 cwd 下找文件）。
            crate::goal::Command::SetFromFile => {
                match crate::goal::engine::run_command(
                    &state,
                    &req.session_id,
                    crate::goal::Command::SetFromFile,
                    None,
                ) {
                    Ok(outcome) => match outcome.run {
                        Some(run) => (StatusCode::ACCEPTED, Json(run)).into_response(),
                        None => Json(serde_json::json!({
                            "error": "没有找到工作区规格书（.coder/goal.md 或 .pi/goal.md），已退化为查看目标",
                            "goal": outcome.goal,
                        }))
                        .into_response(),
                    },
                    Err(crate::goal::engine::CommandError::Invalid(message)) => {
                        bad_request(message)
                    }
                    Err(crate::goal::engine::CommandError::Internal(message)) => {
                        server_err(anyhow::anyhow!(message))
                    }
                }
            }
            _ => bad_request(
                "这是目标状态命令，不创建任务：请发到 POST /api/sessions/:id/goal（前端目标条会自动走这条）",
            ),
        };
    }
    let run =
        match state
            .runs
            .create_with_images(&req.session_id, &req.content, images_json.as_deref())
        {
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
    agent::spawn_run(state.clone(), run.id.clone());
    (StatusCode::ACCEPTED, Json(run)).into_response()
}
