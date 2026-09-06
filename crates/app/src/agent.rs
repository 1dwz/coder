//! Agent 循环：LLM 决策 → 工具调用（经插件 HTTP）→ 结果回填 → 继续对话。
//! 全程通过 SSE 通道向前端推送 delta / tool_start / tool_result / done / error 事件。

use std::sync::Arc;

use crate::llm::{ChatMessage, LlmConfig, ToolSchema};
use crate::state::AppState;

pub async fn run_chat(
    state: Arc<AppState>,
    session_id: String,
    user_content: String,
    tx: tokio::sync::mpsc::Sender<ChatEvent>,
) -> Option<String> {
    let session = match state.db.get_session(&session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let _ = tx.send(ChatEvent::error(format!("会话不存在: {session_id}"))).await;
            return None;
        }
        Err(e) => {
            let _ = tx.send(ChatEvent::error(format!("读取会话失败: {e}"))).await;
            return None;
        }
    };
    let cwd = session.cwd.clone();

    if let Err(e) = state.db.insert_message(&session_id, "user", Some(&user_content), None, None, None, None, None) {
        let _ = tx.send(ChatEvent::error(format!("保存消息失败: {e}"))).await;
        return None;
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
        return Some(reply);
    };

    let tools = state.plugins.all_tools().await;
    let mut schemas: Vec<ToolSchema> = tools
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
    // 技能清单非空时注册内置 use_skill 工具
    let skills_dir = crate::skills::resolve_dir(&state.db);
    let skills = crate::skills::list(&skills_dir);
    if !skills.is_empty() {
        schemas.push(ToolSchema {
            r#type: "function".into(),
            function: crate::skills::tool_def(),
        });
    }

    // 组装会话历史
    let history = match state.db.list_messages(&session_id) {
        Ok(msgs) => msgs,
        Err(e) => {
            let _ = tx.send(ChatEvent::error(format!("读取历史失败: {e}"))).await;
            return None;
        }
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

    // 最后一条 user 是刚入库的原文；发给 LLM 时替换为带 @文件/@技能 上下文的增强版
    if let Some(m) = messages.iter_mut().rev().find(|m| m.role == "user") {
        if m.content.as_deref() == Some(user_content.as_str()) {
            m.content = Some(augment_user_content(&state, &cwd, &user_content));
        }
    }

    // 按上下文窗口裁剪历史（context_window=0 表示不限制）
    if cfg.context_window > 0 {
        trim_history(&mut messages, cfg.context_window);
    }

    let max_iterations = crate::settings::max_iterations(&state.db);
    for _ in 0..max_iterations {
        let reply = match crate::llm::chat(&state.http, &cfg, &messages, &schemas).await {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(ChatEvent::error(format!("LLM 调用失败: {e}"))).await;
                return None;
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
                        if !emit(&tx, ChatEvent::delta(text)).await {
                            return None; // 客户端已断开
                        }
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
                    if !emit(&tx, ChatEvent::ToolStart {
                        call_id: call.id.clone(),
                        tool: tool_name.clone(),
                        args: args.clone(),
                    }).await {
                        return None;
                    }
                    // use_skill 为内置工具（读取技能文档），其余走插件
                    let started = std::time::Instant::now();
                    let result = if tool_name == "use_skill" {
                        Ok(serde_json::to_value(crate::skills::execute_use_skill(&state.db, &args))
                            .unwrap_or_default())
                    } else {
                        state.plugins.execute_tool(&tool_name, args).await
                    };
                    let elapsed_ms = started.elapsed().as_millis() as u64;
                    // 耗时注入结果 JSON（入库持久化），事件另带 elapsed_ms（实时显示）
                    let mut result_val = result.unwrap_or_else(|e| serde_json::json!({"ok": false, "error": e.to_string()}));
                    if let Some(obj) = result_val.as_object_mut() {
                        obj.insert("duration_ms".into(), serde_json::json!(elapsed_ms));
                    }
                    let result_text = serde_json::to_string_pretty(&result_val).unwrap_or_default();
                    if !emit(&tx, ChatEvent::ToolResult {
                        call_id: call.id.clone(),
                        tool: tool_name.clone(),
                        result: result_text.clone(),
                        elapsed_ms,
                    }).await {
                        return None;
                    }
                    // 原始 args 入库（不含注入的 cwd），刷新/重开会话后前端仍能显示命令摘要
                    let _ = state.db.insert_message(
                        &session_id, "tool", None, None, Some(&call.id), Some(&tool_name),
                        Some(&call.function.arguments), Some(&result_text),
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
        emit(&tx, ChatEvent::delta(text.clone())).await;
        return Some(text);
    }

    let msg = format!("达到最大迭代次数（{max_iterations}），已停止");
    let _ = tx.send(ChatEvent::error(msg)).await;
    None
}

/// 推送事件给前端；返回 false 表示接收端已关闭（客户端断开），调用方应终止循环。
async fn emit(tx: &tokio::sync::mpsc::Sender<ChatEvent>, ev: ChatEvent) -> bool {
    tx.send(ev).await.is_ok()
}

const MAX_FILE_REF_BYTES: usize = 100 * 1024;

/// 解析用户输入中的 @文件引用 与开头 /技能调用，为发给 LLM 的消息附加对应上下文。
/// 数据库仍存用户原文，保持界面与历史干净。
fn augment_user_content(state: &AppState, cwd: &str, content: &str) -> String {
    let mut extra = String::new();
    let mut rest = content;

    // /技能：仅当消息以 / 开头时，第一个词为技能名
    if let Some(after) = content.strip_prefix('/') {
        let (name, tail) = after.split_once([' ', '\n']).unwrap_or((after, ""));
        let name = name.trim();
        if !name.is_empty() {
            match crate::skills::load_body(&state.db, name) {
                Some(body) => {
                    extra.push_str(&format!(
                        "\n\n[技能调用 /{name}] 用户显式调用该技能，以下是技能完整说明，请严格按其流程执行任务：\n\n{body}"
                    ));
                    rest = tail;
                }
                None => {
                    extra.push_str(&format!(
                        "\n\n[提示] 用户输入了 /{name}，但该技能不存在（可用技能见系统提示清单），请向用户确认。"
                    ));
                }
            }
        }
    }

    // @文件：空格分隔 token，@开头视为工作目录相对路径
    let mut refs: Vec<String> = Vec::new();
    for tok in rest.split_whitespace() {
        if let Some(p) = tok.strip_prefix('@') {
            let p = p.trim_matches(|c: char| ",.;:，。；：）)】》」』\"'`".contains(c));
            if !p.is_empty() && !refs.iter().any(|r: &String| r == p) {
                refs.push(p.to_string());
            }
        }
    }
    for p in &refs {
        extra.push_str(&format!("\n\n[引用文件 {p}]\n{}", read_file_ref(cwd, p)));
    }

    let mut out = rest.trim().to_string();
    out.push_str(&extra);
    if out.is_empty() {
        out = content.to_string();
    }
    out
}

/// 读取被引用文件内容（截断至 100KB；二进制/目录/缺失给出说明而非内容）。
fn read_file_ref(cwd: &str, rel: &str) -> String {
    let path = std::path::Path::new(cwd).join(rel);
    let Ok(meta) = std::fs::metadata(&path) else {
        return format!("（文件不存在或不可读: {}）", path.to_string_lossy());
    };
    if meta.is_dir() {
        return format!("（{rel} 是目录，不是文件；可用 list_dir 查看）");
    }
    match std::fs::read(&path) {
        Ok(bytes) => {
            if bytes[..bytes.len().min(8192)].contains(&0) {
                return format!("（{rel} 是二进制文件，不直接注入内容，需要时请用工具处理）");
            }
            let mut end = bytes.len().min(MAX_FILE_REF_BYTES);
            while end > 0 && (bytes[end] & 0xC0) == 0x80 { // 不切断 UTF-8 多字节字符
                end -= 1;
            }
            let text = String::from_utf8_lossy(&bytes[..end]);
            if bytes.len() > MAX_FILE_REF_BYTES {
                format!("{text}\n…（文件过大，已截断前 {MAX_FILE_REF_BYTES} 字节，完整文件: {rel}）")
            } else {
                text.into_owned()
            }
        }
        Err(e) => format!("（读取失败: {e}）"),
    }
}

async fn load_llm_config(state: &AppState) -> Option<LlmConfig> {
    let cfg = crate::settings::active_model(&state.db)?;
    Some(LlmConfig {
        base_url: cfg.base_url,
        api_key: cfg.api_key,
        model: cfg.model,
        context_window: cfg.context_window,
        max_tokens: cfg.max_tokens,
        vision: cfg.vision,
    })
}

async fn build_system_prompt(cwd: &str, state: &AppState) -> String {
    let mut p = format!(
        "你是 Coder，一个运行在 Windows 上的 AI 编程助手。\n\
         当前会话工作目录：{cwd}\n\
         需要操作文件或执行命令时，请调用提供的工具；用中文回答。"
    );
    // 技能清单注入：命中场景时先 use_skill 加载详细流程
    let skills_dir = crate::skills::resolve_dir(&state.db);
    let skills = crate::skills::list(&skills_dir);
    if !skills.is_empty() {
        p.push_str("\n\n## 可用技能（Skills）\n");
        p.push_str("当任务命中下列技能的适用场景时，先调用 use_skill(name=技能名) 加载完整工作流程，再按流程执行：\n");
        for s in &skills {
            p.push_str(&format!("- {}: {}\n", s.name, s.description));
        }
    }
    if let Ok(Some(custom)) = state.db.get_setting("system_prompt") {
        if !custom.trim().is_empty() {
            p.push_str("\n\n用户附加指令：\n");
            p.push_str(&custom);
        }
    }
    p
}

/// 粗略估算一条消息的 token 数（中英混合按字符数/2 计，另加每条固定开销）。
fn est_tokens(m: &ChatMessage) -> u64 {
    let mut chars = 4u64;
    if let Some(c) = &m.content {
        chars += c.chars().count() as u64;
    }
    if let Some(calls) = &m.tool_calls {
        for c in calls {
            chars += (c.function.name.len() + c.function.arguments.len()) as u64;
        }
    }
    chars / 2
}

/// 按上下文窗口裁剪历史：从最新往回保留完整消息组（assistant+tool 调用组不拆开），
/// system 与最近一组始终保留。预算 = context_window * 3/4（为输出留空间）。
fn trim_history(messages: &mut Vec<ChatMessage>, context_window: u64) {
    if context_window == 0 || messages.len() < 3 {
        return;
    }
    let budget = context_window * 3 / 4;
    let system = if messages[0].role == "system" {
        messages.remove(0)
    } else {
        return; // 无 system 不裁剪，避免破坏结构
    };

    let mut body: Vec<ChatMessage> = std::mem::take(messages);
    let mut kept: Vec<ChatMessage> = Vec::new();
    let mut used = est_tokens(&system);

    while let Some(m) = body.pop() {
        let mut group = vec![m];
        if group[0].role == "tool" {
            // 向前归并同组的兄弟 tool 消息与发起调用的 assistant
            while let Some(prev) = body.last() {
                if prev.role == "tool" {
                    group.insert(0, body.pop().unwrap());
                } else if prev.role == "assistant" && prev.tool_calls.is_some() {
                    group.insert(0, body.pop().unwrap());
                    break;
                } else {
                    break;
                }
            }
        }
        used += group.iter().map(est_tokens).sum::<u64>();
        if used > budget && !kept.is_empty() {
            break; // 丢掉更早的消息；最近一组已保证保留
        }
        let mut spliced = group;
        spliced.extend(kept.drain(..));
        kept = spliced;
    }

    messages.push(system);
    messages.extend(kept);
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    Delta { text: String },
    ToolStart { call_id: String, tool: String, args: serde_json::Value },
    ToolResult { call_id: String, tool: String, result: String, elapsed_ms: u64 },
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
