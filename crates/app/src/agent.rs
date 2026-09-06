//! Agent 循环：LLM 决策 → 工具调用（经插件 HTTP）→ 结果回填 → 继续对话。
//! 全程通过 SSE 通道向前端推送 delta / tool_start / tool_result / done / error 事件。

use std::sync::Arc;

use crate::llm::{ChatMessage, LlmConfig, ToolSchema};
use crate::state::AppState;

const MAX_ITERATIONS: usize = 8;

pub async fn run_chat(state: Arc<AppState>, session_id: String, user_content: String) -> ChatOutcome {
    let session = match state.db.get_session(&session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return ChatOutcome::error(format!("会话不存在: {session_id}")),
        Err(e) => return ChatOutcome::error(format!("读取会话失败: {e}")),
    };
    let cwd = session.cwd.clone();

    if let Err(e) = state.db.insert_message(&session_id, "user", Some(&user_content), None, None, None, None, None) {
        return ChatOutcome::error(format!("保存消息失败: {e}"));
    }
    let _ = state.db.touch_session(&session_id);

    // 未配置 LLM → mock 回复，保证开箱可跑
    let llm_cfg = load_llm_config(&state).await;
    let Some(cfg) = llm_cfg else {
        let tools: Vec<String> = state.plugins.all_tools().await.into_iter().map(|(n, _, _)| n).collect();
        let reply = format!(
            "[mock 模式] 未配置 LLM。会话工作目录: {cwd}\n已注册工具: {}",
            if tools.is_empty() { "(无)".into() } else { tools.join(", ") }
        );
        let _ = state.db.insert_message(&session_id, "assistant", Some(&reply), None, None, None, None, None);
        return ChatOutcome::done(reply);
    };

    let tools = state.plugins.all_tools().await;
    let schemas: Vec<ToolSchema> = tools
        .iter()
        .map(|(_, _, td)| ToolSchema {
            r#type: "function".into(),
            function: serde_json::json!({
                "name": td.name,
                "description": td.description,
                "parameters": td.parameters,
            }),
        })
        .collect();

    // 组装会话历史
    let history = match state.db.list_messages(&session_id) {
        Ok(msgs) => msgs,
        Err(e) => return ChatOutcome::error(format!("读取历史失败: {e}")),
    };
    let mut messages: Vec<ChatMessage> = vec![ChatMessage {
        role: "system".into(),
        content: Some(build_system_prompt(&cwd, &state).await),
        tool_calls: None,
        tool_call_id: None,
    }];
    for m in &history {
        match m.role.as_str() {
            "user" => messages.push(ChatMessage {
                role: "user".into(),
                content: m.content.clone(),
                tool_calls: None,
                tool_call_id: None,
            }),
            "assistant" => messages.push(ChatMessage {
                role: "assistant".into(),
                content: m.content.clone(),
                tool_calls: m.tool_calls.as_deref().and_then(|s| serde_json::from_str(s).ok()),
                tool_call_id: None,
            }),
            "tool" => messages.push(ChatMessage {
                role: "tool".into(),
                content: m.tool_result.clone(),
                tool_calls: None,
                tool_call_id: m.tool_call_id.clone(),
            }),
            _ => {}
        }
    }
    // 最后一条 user 刚插入过，去掉重复拼接（历史里已包含）

    let mut events = Vec::new();
    for _ in 0..MAX_ITERATIONS {
        let reply = match crate::llm::chat(&state.http, &cfg, &messages, &schemas).await {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("LLM 调用失败: {e}");
                events.push(ChatEvent::error(msg.clone()));
                return ChatOutcome { events, final_text: None };
            }
        };

        if let Some(calls) = &reply.tool_calls {
            if !calls.is_empty() {
                let calls_json = serde_json::to_string(&calls).unwrap_or_default();
                let _ = state.db.insert_message(
                    &session_id, "assistant", reply.content.as_deref(), Some(&calls_json),
                    None, None, None, None,
                );
                if let Some(text) = reply.content.clone() {
                    if !text.trim().is_empty() {
                        events.push(ChatEvent::delta(text));
                    }
                }
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: reply.content.clone(),
                    tool_calls: reply.tool_calls.clone(),
                    tool_call_id: None,
                });
                for call in calls {
                    let tool_name = call.function.name.clone();
                    let mut args: serde_json::Value =
                        serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::json!({}));
                    // 执行隔离：cwd 一律由主进程注入为会话工作目录
                    if let Some(obj) = args.as_object_mut() {
                        obj.insert("cwd".into(), serde_json::Value::String(cwd.clone()));
                    }
                    events.push(ChatEvent::ToolStart {
                        call_id: call.id.clone(),
                        tool: tool_name.clone(),
                        args: args.clone(),
                    });
                    let result = state.plugins.execute_tool(&tool_name, args).await;
                    let result_text = match &result {
                        Ok(v) => serde_json::to_string_pretty(v).unwrap_or_default(),
                        Err(e) => format!("{{\"ok\":false,\"error\":\"{e}\"}}"),
                    };
                    events.push(ChatEvent::ToolResult {
                        call_id: call.id.clone(),
                        tool: tool_name.clone(),
                        result: result_text.clone(),
                    });
                    let _ = state.db.insert_message(
                        &session_id, "tool", None, None, Some(&call.id), Some(&tool_name), None, Some(&result_text),
                    );
                    messages.push(ChatMessage {
                        role: "tool".into(),
                        content: Some(result_text),
                        tool_calls: None,
                        tool_call_id: Some(call.id.clone()),
                    });
                }
                continue; // 带着工具结果继续问 LLM
            }
        }

        // 无工具调用 → 最终回答
        let text = reply.content.unwrap_or_default();
        let _ = state.db.insert_message(&session_id, "assistant", Some(&text), None, None, None, None, None);
        events.push(ChatEvent::delta(text.clone()));
        return ChatOutcome { events, final_text: Some(text) };
    }

    let msg = format!("达到最大迭代次数（{MAX_ITERATIONS}），已停止");
    events.push(ChatEvent::error(msg.clone()));
    ChatOutcome { events, final_text: None }
}

async fn load_llm_config(state: &AppState) -> Option<LlmConfig> {
    let base = state.db.get_setting("llm_base_url").ok().flatten().unwrap_or_default();
    if base.trim().is_empty() {
        return None;
    }
    Some(LlmConfig {
        base_url: base,
        api_key: state.db.get_setting("llm_api_key").ok().flatten().unwrap_or_default(),
        model: state.db.get_setting("llm_model").ok().flatten().unwrap_or_default(),
    })
}

async fn build_system_prompt(cwd: &str, state: &AppState) -> String {
    let mut p = format!(
        "你是 Coder，一个运行在 Windows 上的 AI 编程助手。\n\
         当前会话工作目录：{cwd}\n\
         所有文件与命令操作都会被限制在该目录内执行。\n\
         需要操作文件或执行命令时，请调用提供的工具；用中文回答。"
    );
    if let Ok(Some(custom)) = state.db.get_setting("system_prompt") {
        if !custom.trim().is_empty() {
            p.push_str("\n\n用户附加指令：\n");
            p.push_str(&custom);
        }
    }
    p
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    Delta { text: String },
    ToolStart { call_id: String, tool: String, args: serde_json::Value },
    ToolResult { call_id: String, tool: String, result: String },
    Error { message: String },
    Done { text: String },
}

impl ChatEvent {
    pub fn delta(text: impl Into<String>) -> Self {
        Self::Delta { text: text.into() }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error { message: message.into() }
    }
}

pub struct ChatOutcome {
    pub events: Vec<ChatEvent>,
    pub final_text: Option<String>,
}

impl ChatOutcome {
    pub fn done(text: impl Into<String>) -> Self {
        let t = text.into();
        Self { events: vec![ChatEvent::delta(t.clone()), ChatEvent::Done { text: t.clone() }], final_text: Some(t) }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self { events: vec![ChatEvent::error(message)], final_text: None }
    }
}
