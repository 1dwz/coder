//! 指令优化端点：`POST /api/sessions/:id/polish`。
//!
//! 语义是「一次性改写」而不是「发一条消息」：不建 run、不写消息、不推进目标。
//! 因此它**不需要**排队、不需要忙态判据，也不需要与 `runs` 的活跃位打交道——
//! 会话正在跑的时候用户也能先把自己的下一句话改好。
//!
//! 上限与错误分档都在 [`crate::model::polish`] 里；本文件只做「HTTP 形状 → 领域调用 → 状态码」。

use super::*;

#[derive(Deserialize)]
pub(in crate::api::routes) struct PolishReq {
    /// 输入框里的草稿（原样提交，不做前端截断——截断会在用户不知情时改掉他的字）。
    #[serde(default)]
    pub(in crate::api::routes) instruction: String,
    /// 草稿里待发送的图片（base64，不含 data URL 前缀）。
    ///
    /// 为什么要收：用户往往先拖进一张截图再打「按这个改」——只发文字时模型不知道
    /// 「这个」是什么，改写只能是猜。上限与体积校验在 [`crate::model::polish::prepare`] 与
    /// `MAX_REQUEST_BODY_BYTES` 两层把守。
    #[serde(default)]
    pub(in crate::api::routes) images: Vec<crate::model::llm::ImagePart>,
}

/// `POST /api/sessions/:id/polish` → `{ "instruction": "…", "has_context": true, "via_tool": true,
/// "repaired": false, "requests": 1, "removed_pending": 0, "removed_identity": 0 }`
///
/// `repaired` / `requests` 是「这次点击花了几次上游」的现场读数（`requests` > 1 就是
/// 补救追问过）；`removed_pending` 是被确定性删除的待询问句条数，`removed_identity` 是
/// 被删的**上游身份自述行**条数（模型把自己的 system 段写进产物，不是本仓注入的）。
/// 两处删除都有代价且界面上不可见，不报出来用户就再也归因不了「结果怎么不一样了」。
///
/// 错误分档（客户端据此决定是「改输入」还是「稍后重试」）：
/// - 400：指令为空 / 超长、未配置可用模型——用户能自己处理；
/// - 404：会话不存在；
/// - 504：超过 [`crate::model::polish::POLISH_DEADLINE_SECS`] 硬时限——上游慢，**不是**服务挂了；
/// - 502：上游调用失败（有正文原因，可重试）。
///
/// 为什么 504 要从 502 里拆出来：旧实现把所有失败都归 502，而前端的 `describeError`
/// 对 `kind === 'transport'` 统一说「连不上后端」。超时那条路径在旧实现里根本到不了
/// 502（它先被客户端的 180s 掉完），用户于是把「上游模型响应慢」读成「本地服务挂了」，
/// 并去做完全不对症的自救（重启服务 / 检查端口）。状态码分开后文案能分开。
pub(in crate::api::routes) async fn polish_instruction(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<PolishReq>,
) -> Response {
    // 读库与拼上下文（两次 SQLite 查询）挪到**阻塞线程池**：`Db` 是单连接 `Mutex`，
    // 在 async worker 上持它跑大查询会顶住同进程里所有其他 DB 操作（流式落库、
    // 事件重放）。与 `Db::maintain_storage` 同一取向（见 `.coder/rules/7x24服务器标准.md`）。
    let sid = id.clone();
    let instruction = req.instruction;
    let images = req.images;
    let outcome = {
        // 线程池里那份是**副本**（`Arc` 不 `Copy`，move 后外层就没了）；
        // `finish` 仍用原的一份——它只读 `http` 客户端。
        let block_state = state.clone();
        let blocking = tokio::task::spawn_blocking(move || {
            crate::model::polish::prepare(&block_state, &sid, &instruction, &images)
        });
        // `spawn_blocking` 的 JoinError = 阻塞线程 panic。它必须是一种**可观测的失败**，
        // 不得 `let _ =` 吞掉（那等于「这一轮实际没做却报了完成」）。
        match blocking.await {
            Ok(prepared) => match prepared {
                Ok(p) => {
                    crate::model::polish::finish(
                        &state,
                        p,
                        std::time::Duration::from_secs(crate::model::polish::POLISH_DEADLINE_SECS),
                    )
                    .await
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(crate::api::respond::ServerFault::wrap(anyhow::anyhow!(
                "优化任务在线程池里崩溃，本次未能执行：{e}"
            ))),
        }
    };
    match outcome {
        Ok(v) => Json(serde_json::json!({
            "instruction": v.instruction,
            "has_context": v.has_context,
            "via_tool": v.via_tool,
            "repaired": v.repaired,
            "requests": v.requests,
            "removed_pending": v.removed_pending,
            "removed_identity": v.removed_identity,
        }))
        .into_response(),
        Err(e) => match polish_error_status(&e) {
            StatusCode::INTERNAL_SERVER_ERROR => server_err(e),
            status => error_response(
                status,
                crate::platform::text::truncate_chars(&polish_error_message(&e, status), 500),
            ),
        },
    }
}

/// 「优化指令」失败 → HTTP 状态码（**唯一实现**）。
///
/// 原先这段分流内联在 handler 里，并将**除白名单以外的一切**归 502 并回显原文。
/// 它漏掉了一类：**读库失败**（`state.db.get_session` 的裸 `?`）——库故障也会落到 502、
/// 把 `database is locked` 回显给用户，且服务端零日志。现在产生侧把它标成
/// `ServerFault`，这里优先判它 → 500 + `server_err`。
/// 502 只留给真正的**上游失败**（限流 / 余额 / 401）：那些原文对用户有用，各要不同处理。
pub(in crate::api::routes) fn polish_error_status(e: &anyhow::Error) -> StatusCode {
    if is_server_fault(e) {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    let msg = format!("{e:#}");
    if msg.contains("会话不存在") {
        StatusCode::NOT_FOUND
    } else if msg.contains("指令为空") || msg.contains("指令过长") || msg.contains("未配置可用")
    {
        StatusCode::BAD_REQUEST
    } else if msg.contains("本次优化超时") {
        // 504：上游慢。与 502 分档是为了让前端能说清「这不是连不上后端」。
        StatusCode::GATEWAY_TIMEOUT
    } else {
        StatusCode::BAD_GATEWAY
    }
}

/// 与 [`polish_error_status`] 同源的响应文案（两处都读同一份状态码）。
fn polish_error_message(e: &anyhow::Error, status: StatusCode) -> String {
    let msg = format!("{e:#}");
    if status == StatusCode::BAD_GATEWAY {
        // 上游失败的原文对用户有用（限流 / 余额 / 401 各要不同处理），加一句前缀说明这是哪一步。
        format!("指令优化失败：{msg}")
    } else {
        msg
    }
}
