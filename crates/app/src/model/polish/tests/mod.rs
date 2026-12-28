//! 指令优化的单元测试：产物提取 + 输出清理 + 上下文拼装 + 端点错误分档。

use super::*;

mod context;
mod decide;
mod e2e;
mod extract;
mod output;
mod prompt;

fn mk_state(tag: &str) -> (SharedState, std::path::PathBuf) {
    crate::test_support::state(tag)
}

/// 造一个只带一个工具调用的回复（弱模型用例共用）。
fn reply_with_tool(name: &str, args: &str, content: &str) -> crate::model::llm::ChatReply {
    crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            content: Some(content.to_string()),
            tool_calls: Some(vec![crate::model::llm::ToolCall {
                id: "c1".into(),
                r#type: "function".into(),
                function: crate::model::llm::ToolCallFunction {
                    name: name.into(),
                    arguments: args.into(),
                },
            }]),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("tool_calls".into()),
    }
}

/// 起一个假网关，记录收到的请求体。
///
/// 返回 `(base_url, 请求体清单, 收到请求数)`。`mode` 决定它怎么回：
/// - `Tool`：按 `tool_choice` 的期望形态回一个 `tool_calls`（模拟正常上游）；
/// - `Text`：回正文（模拟忽略 `tool_choice` 的上游）；
/// - `Slow`：睡够 `slow_secs` 再回（模拟超时）。
async fn stub_gateway(
    mode: StubMode,
    slow_secs: u64,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
) {
    use axum::extract::State as AxumState;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::Router;

    #[derive(Clone)]
    struct St {
        bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        mode: StubMode,
        slow_secs: u64,
    }

    async fn handler(
        AxumState(st): AxumState<St>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> Response {
        st.bodies.lock().unwrap().push(body.clone());
        match st.mode {
            StubMode::Tool => {
                // 只有真的收到了强制工具才走这条：tool_choice 缺失时上游通常回正文，
                // 那时本桩也该回正文——判据才有意义。
                let forced = body
                    .get("tool_choice")
                    .and_then(|c| c.get("function"))
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or_default()
                    .to_string();
                if forced.is_empty() {
                    return axum::Json(serde_json::json!({
                        "choices": [{
                            "message": {"role": "assistant", "content": "没有收到强制工具"},
                            "finish_reason": "stop"
                        }]
                    }))
                    .into_response();
                }
                axum::Json(serde_json::json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{
                                "id": "c1",
                                "type": "function",
                                "function": {
                                    "name": forced,
                                    "arguments": serde_json::json!({
                                        "instruction": "把 crates/app/src/model/polish.rs 的超时预算写成常量"
                                    }).to_string()
                                }
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }]
                }))
                .into_response()
            }
            StubMode::Text => axum::Json(serde_json::json!({
                "choices": [{
                    "message": {"role": "assistant", "content": "```\n把 A 改成 B\n```"},
                    "finish_reason": "stop"
                }]
            }))
            .into_response(),
            StubMode::Slow => {
                tokio::time::sleep(std::time::Duration::from_secs(st.slow_secs)).await;
                axum::Json(serde_json::json!({
                    "choices": [{
                        "message": {"role": "assistant", "content": "太晚了"},
                        "finish_reason": "stop"
                    }]
                }))
                .into_response()
            }
            StubMode::WeakTruncated => {
                if is_repair(&body) {
                    return tool_reply("把 A 改成 B，并把超时写成常量");
                }
                // 正文一个字都不给、参数被截断在半截（`instruction` 的值是空的）：这是弱模型
                // 最典型的一次失败（旧实现会把整次点击报成「模型没有返回任何内容」）。
                axum::Json(serde_json::json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{
                                "id": "c1",
                                "type": "function",
                                "function": {
                                    "name": TOOL_NAME,
                                    "arguments": "{\"instruction\": \""
                                }
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }]
                }))
                .into_response()
            }
            StubMode::WeakQuestion => {
                if is_repair(&body) {
                    return tool_reply("把 A 改成 B，并补一条回归测试。");
                }
                tool_reply("把 A 改成 B。要不要顺便加上测试？")
            }
            StubMode::WeakHopeless => tool_reply("把 A 改成 B。要不要顺便加上测试？"),
        }
    }

    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St {
            bodies: bodies.clone(),
            mode,
            slow_secs,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), bodies)
}

#[derive(Debug, Clone, Copy)]
enum StubMode {
    Tool,
    Text,
    Slow,
    /// 首版参数被截断（弱模型的「提取失败」），追问后给出完整参数。
    WeakTruncated,
    /// 首版带一句把选择丢回用户的提问，追问后给出已决策版本。
    WeakQuestion,
    /// 怎么问都不改（追问也把同一句提问交回来）——验确定性删除兜底。
    WeakHopeless,
}

/// 请求里带着「追问」标记（`repair_prompt` 拼的那段引文）时，桩网关换一份回答。
fn is_repair(body: &serde_json::Value) -> bool {
    body.get("messages")
        .and_then(|m| m.as_array())
        .is_some_and(|arr| {
            arr.iter().any(|m| {
                m.get("content")
                    .and_then(|c| c.as_str())
                    .is_some_and(|c| c.contains("上一版"))
            })
        })
}

/// 桩网关的「结构化产物」响应（与真实上游的 `tool_calls` 形状一致）。
fn tool_reply(instruction: &str) -> axum::response::Response {
    use axum::response::IntoResponse;
    axum::Json(serde_json::json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "c1",
                    "type": "function",
                    "function": {
                        "name": TOOL_NAME,
                        "arguments": serde_json::json!({ "instruction": instruction }).to_string()
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    }))
    .into_response()
}

/// 把一个会话的模型指向桩网关。
///
/// `model` 参与思考格式探测（`detect_format` 会看模型名）：传 `deepseek-v4` 就走
/// `Format::Deepseek`（有公认的关闭写法），传一个无特征的名称则落到 `Format::Openai`
/// （对那个格式，「不发思考字段」是唯一安全形态——见下面的 `openai原生格式不凭空发非法关闭值`）。
fn point_model_at(state: &SharedState, base_url: &str, model: &str) {
    let cfg = crate::config::settings::ModelCfg {
        name: "stub".into(),
        base_url: base_url.into(),
        api_key: "k".into(),
        model: model.into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        thinking_level: String::new(),
        thinking_map: String::new(),
        thinking_format: "auto".into(),
        effort_mode: "auto".into(),
        source: String::new(),
        turn_budget_limits: None,
        synced: None,
    };
    crate::config::settings::save_models(&state.db, &[cfg], "stub").unwrap();
}
