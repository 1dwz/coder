//! Agent 循环：LLM 决策 → 工具调用（内置工具集）→ 结果回填 → 继续对话。
//! 事件通过任务事件日志（run_events 表）持久化 + 内存广播投递：delta / tool_start / tool_result /
//! done / error / cancelled 与子代理进度事件（subagent_start / subagent_done）。
//! 前端经 /api/runs/:id/events 先重放 DB（since 断点）再实时订阅；**任务生命周期与 SSE 连接解耦**——
//! 事件先落库再广播，连接断开（刷新/切换会话/断网）不影响任务，进程重启后自动恢复执行。
//!
//! 子代理（限深 1）：`run_chat`（allow_subagents=true）在 runner 已注册时暴露内置工具
//! `spawn_subagent`，同轮多个派发调用并发执行、普通工具保持顺序；`run_subagent`
//! （allow_subagents=false）作为子代理执行入口，不暴露该工具——子代理不能再派生子代理。
//!
//! 集成的四个模块：
//! - `system_prompt`：SystemPromptBuilder 结构化系统提示词（工具/技能/自定义指令/环境分段）
//! - `llm`：chat_stream_with_retry 流式调用（mpsc 事件流）+ chat_with_retry 摘要调用
//! - `context`：上下文压缩（needs_compaction / compact / trim_hard / SUMMARY_PROMPT）
//! - 溢出自恢复：LLM 返回 Overflow 或流中断错误时，强制压缩后重试（仅一次）

use crate::context::{self, CompactionConfig};
use crate::llm::{ChatMessage, LlmConfig, LlmError, StreamEvent, ToolSchema, TokenUsage};
use crate::runs::RunSink;
use crate::state::{AppState, SharedState};

/// 主会话入口：允许派发子代理（allow_subagents = true）。
/// 由 HTTP 提交（routes::chat）、autopilot runner、进程重启恢复统一调用；
/// 执行完成后 run 终态落库（done/error/cancelled）并通过事件日志广播终态事件。
/// 返回最终文本（None 表示失败/取消/客户端中断以外的终止，错误已写入 run.error）。
pub async fn run_chat(state: SharedState, run_id: String) -> Option<String> {
    run_dispatch(state, run_id, true).await
}

/// 子代理入口：由 `subagent::SubagentRunner` 包装调用。
/// `allow_subagents = false` → 不注册 spawn_subagent 工具，子代理不能再派生子代理（限深 1）。
pub async fn run_subagent(state: SharedState, run_id: String) -> Option<String> {
    run_dispatch(state, run_id, false).await
}

/// 统一执行入口：加载 run → 注册活跃 entry → 幂等插入 user 消息 → 执行 → 终态落库。
async fn run_dispatch(state: SharedState, run_id: String, allow_subagents: bool) -> Option<String> {
    let Ok(Some(run)) = state.db.get_run(&run_id) else {
        tracing::warn!(run = %run_id, "任务不存在，跳过执行");
        return None;
    };
    // 防重复执行：另一执行者已注册（如双重恢复调度）→ 静默让位，不重复跑
    let Some(sink) = state.runs.ensure_active(&run_id, &run.session_id) else {
        tracing::warn!(run = %run_id, "任务已在执行中，跳过重复调度");
        return None;
    };
    if let Err(e) = state.db.update_run_status(&run_id, "running") {
        tracing::error!(run = %run_id, "任务状态更新失败: {e:#}");
    }
    // 幂等插入 user 消息：pending 阶段进程重启时尚未插入；running 恢复时已插入则跳过
    if run.user_message_id.is_none() {
        match state.db.insert_message(
            &run.session_id, "user", Some(&run.user_content),
            None, None, None, None, None, None, None, None,
        ) {
            Ok(m) => {
                if let Err(e) = state.db.set_run_user_message(&run_id, m.id) {
                    tracing::warn!(run = %run_id, "回填 user 消息 id 失败: {e:#}");
                }
            }
            Err(e) => {
                tracing::error!(run = %run_id, "插入 user 消息失败: {e:#}");
                sink.emit(&ChatEvent::error(format!("保存消息失败: {e}")));
                let _ = state.db.finish_run(&run_id, "error", Some("保存消息失败"));
                state.runs.finish(&run_id);
                return None;
            }
        }
        let _ = state.db.touch_session(&run.session_id);
    }
    let text = run_exec(&state, &run.session_id, &run.user_content, &sink, allow_subagents).await;
    finalize_run(&state, &run_id, &sink, text).await
}

/// 任务终态收尾：广播终态事件（done/cancelled）→ DB 终态落库 → 释放活跃 entry。
async fn finalize_run(
    state: &SharedState,
    run_id: &str,
    sink: &RunSink,
    text: Option<String>,
) -> Option<String> {
    let (status, error): (&str, Option<&str>) = match &text {
        Some(t) => {
            sink.emit(&ChatEvent::Done { text: t.clone() });
            ("done", None)
        }
        None => {
            if sink.cancelled() {
                sink.emit(&ChatEvent::Cancelled);
                ("cancelled", None)
            } else {
                // 中断原因已由 agent 内部以 Error 事件说明；这里仅落库终态
                ("error", None)
            }
        }
    };
    if let Err(e) = state.db.finish_run(run_id, status, error) {
        tracing::error!(run = %run_id, "任务终态落库失败: {e:#}");
    }
    tracing::info!(run = %run_id, status, "任务结束");
    state.runs.finish(run_id);
    text
}

async fn run_exec(
    state: &SharedState,
    session_id: &str,
    user_content: &str,
    sink: &RunSink,
    allow_subagents: bool,
) -> Option<String> {
    let session = match state.db.get_session(session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let _ = sink.emit(&ChatEvent::error(format!("会话不存在: {session_id}")));
            return None;
        }
        Err(e) => {
            let _ = sink.emit(&ChatEvent::error(format!("读取会话失败: {e}")));
            return None;
        }
    };
    let cwd = session.cwd.clone();

    // MCP：任务开始时确保 lazy / 此前失败的 server 已连接（本轮才能注入其工具）
    state.mcp.ensure_all_connected().await;

    // 未配置 LLM → mock 回复，保证开箱可跑
    let llm_cfg = load_llm_config(&state).await;
    let Some(cfg) = llm_cfg else {
        let tools: Vec<String> = state
            .tools
            .all_defs()
            .into_iter()
            .map(|t| t.name)
            .chain(state.mcp.tool_names().await)
            .collect();
        let reply = format!(
            "[mock 模式] 未配置 LLM。会话工作目录: {cwd}\n已注册工具: {}",
            if tools.is_empty() { "(无)".into() } else { tools.join(", ") }
        );
        let _ = state.db.insert_message(&session_id, "assistant", Some(&reply), None, None, None, None, None, None, None, None);
        return Some(reply);
    };

    let mut tools = state.tools.all_defs();
    // MCP 外部工具（全名 `<server>__<tool>`），与内置工具一起注入本轮 schemas
    tools.append(&mut state.mcp.tool_defs().await);
    let mut schemas: Vec<ToolSchema> = tools
        .iter()
        .map(|td| ToolSchema {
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
    // 子代理工具：仅在允许派发且 runner 已注册时启用（未注册时派发必然失败，干脆不暴露给 LLM）
    if allow_subagents && crate::subagent::has_runner() {
        schemas.push(crate::subagent::tool_def());
    }

    // 组装会话历史：[system, 历史压缩摘要(role=summary), 其余消息]
    let history = match state.db.list_messages(session_id) {
        Ok(msgs) => msgs,
        Err(e) => {
            let _ = sink.emit(&ChatEvent::error(format!("读取历史失败: {e}")));
            return None;
        }
    };
    let mut messages: Vec<ChatMessage> = vec![ChatMessage {
        role: "system".into(),
        content: Some(build_system_prompt(&cwd, &state, allow_subagents).await),
        tool_calls: None,
        tool_call_id: None,
    }];
    let mut summary_messages: Vec<ChatMessage> = Vec::new();
    let mut body_messages: Vec<ChatMessage> = Vec::new();
    for m in &history {
        match m.role.as_str() {
            "summary" => {
                // 历史压缩摘要：重建到最前（紧跟 system），供 LLM 了解被裁掉的早期上下文
                if let Some(cm) = parse_summary_message(m) {
                    summary_messages.push(cm);
                }
            }
            "user" => body_messages.push(ChatMessage {
                role: "user".into(),
                content: m.content.clone(),
                tool_calls: None,
                tool_call_id: None,
            }),
            "assistant" => body_messages.push(ChatMessage {
                role: "assistant".into(),
                content: m.content.clone(),
                tool_calls: m.tool_calls.as_deref().and_then(|s| serde_json::from_str(s).ok()),
                tool_call_id: None,
            }),
            "tool" => body_messages.push(ChatMessage {
                role: "tool".into(),
                content: m.tool_result.clone(),
                tool_calls: None,
                tool_call_id: m.tool_call_id.clone(),
            }),
            _ => {}
        }
    }
    messages.extend(summary_messages);
    messages.extend(body_messages);
    // 读取侧自愈：修复历史中「有 tool_calls 无对应结果」的孤儿消息。
    // 旧版本在客户端断开 / 进程终止时可能把孤儿写进 DB（见 backfill_tool_results 注释），
    // 重开会话时上游会校验配对并返回 400「tool calls and tool results do not match」。
    heal_orphan_tool_calls(&mut messages);
    // 最后一条 user 刚插入过，去掉重复拼接（历史里已包含）

    // 最后一条 user 是刚入库的原文；发给 LLM 时替换为带 @文件/@技能 上下文的增强版
    if let Some(m) = messages.iter_mut().rev().find(|m| m.role == "user") {
        if m.content.as_deref() == Some(user_content) {
            m.content = Some(augment_user_content(&state, &cwd, &user_content));
        }
    }

    let compaction_cfg = CompactionConfig::default();
    // 自动压缩被关闭时，保留旧行为：按上下文窗口硬裁剪一次（context_window=0 表示不限制）
    if cfg.context_window > 0 && !compaction_cfg.enabled {
        messages = context::trim_hard(&messages, cfg.context_window);
    }

    let max_iterations = crate::settings::max_iterations(&state.db);
    // 溢出/中断自恢复标记：整轮对话内仅允许「强制压缩后重试」一次
    let mut recovered_once = false;
    // 输出截断（finish_reason=length）自动续写标记：整轮对话内仅允许一次
    let mut continued_once = false;

    for _ in 0..max_iterations {
        // 每轮 LLM 调用前的自动压缩检查
        if context::needs_compaction(&messages, cfg.context_window, &compaction_cfg) {
            match compact_with_llm(&state, &cfg, &messages).await {
                Ok(res) if res.dropped_count > 0 => {
                    persist_summary(&state, &session_id, &res);
                    messages = res.messages;
                }
                Ok(_) => messages = degrade_trim(&cfg, &messages),
                Err(e) => {
                    tracing::warn!("自动压缩失败，降级为硬裁剪: {e:#}");
                    messages = degrade_trim(&cfg, &messages);
                }
            }
        }

        // 协作式取消：每轮 LLM 调用前检查（当前工具执行完成后、下轮边界优雅停止）
        if sink.cancelled() {
            tracing::info!(run = %sink.run_id(), "任务被取消，停止执行");
            return None;
        }
        let (message, finish_reason, usage) = match stream_round(state, &cfg, session_id, &mut messages, &schemas, sink, &mut recovered_once).await {
            Some(m) => m,
            None => return None, // DB 故障或错误已上报
        };
        let truncated = finish_reason.as_deref() == Some("length");

        if let Some(calls) = &message.tool_calls {
            if !calls.is_empty() {
                // 截断的工具调用参数不可信（JSON 可能被切断）：不执行，提示模型精简后重发（整轮限一次）
                if truncated {
                    if continued_once {
                        let msg = "模型输出因 max_tokens 上限被截断（finish_reason=length），工具调用不完整，已停止。请调大模型 max_tokens 配置后重试";
                        let _ = sink.emit(&ChatEvent::error(msg));
                        return None;
                    }
                    continued_once = true;
                    tracing::warn!("工具调用输出被截断（finish_reason=length），丢弃不完整调用并提示模型重发");
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(TRUNCATION_HINT.into()),
                        tool_calls: None,
                        tool_call_id: None,
                    });
                    continue;
                }
                let calls_json = serde_json::to_string(&calls).unwrap_or_default();
                let assistant_msg = state.db.insert_message(
                    &session_id, "assistant", message.content.as_deref(), Some(&calls_json),
                    None, None, None, None, None, None, None,
                );
                if let Err(e) = &assistant_msg {
                    // 入库失败：内存 messages 仍回填，但后续 tool 结果入库后 DB 里只有 tool 无 assistant
                    // （游离 tool），下次会话将由 heal_orphan_tool_calls 自愈删除；此处告警便于排查。
                    tracing::error!("assistant(tool_calls) 入库失败（DB 故障？），下次会话将自愈游离 tool: {e}");
                }
                persist_usage(&state, usage.as_ref(), assistant_msg.as_ref().ok());
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: message.content.clone(),
                    tool_calls: message.tool_calls.clone(),
                    tool_call_id: None,
                });
                // 阶段一：解析参数并注入 cwd，按顺序广播全部 ToolStart
                let mut prepared_args: Vec<serde_json::Value> = Vec::with_capacity(calls.len());
                for call in calls {
                    let mut args: serde_json::Value =
                        serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::json!({}));
                    // 执行隔离：cwd 一律由主进程注入为会话工作目录
                    if let Some(obj) = args.as_object_mut() {
                        obj.insert("cwd".into(), serde_json::Value::String(cwd.clone()));
                    }
                    if !sink.emit(&ChatEvent::ToolStart {
                        call_id: call.id.clone(),
                        tool: call.function.name.clone(),
                        args: args.clone(),
                    }) {
                        return None; // DB 故障：以 error 收尾（非连接断开，任务不再被客户端影响）
                    }
                    prepared_args.push(args);
                }

                // 是否按子代理派发：仅主会话（allow_subagents）注册了该工具；
                // 子代理会话（allow=false）即便 LLM 幻觉调用也走普通工具路径报错，保证限深 1。
                let is_subagent =
                    |name: &str| allow_subagents && resolve_builtin_tool(name) == Some(crate::subagent::TOOL_NAME);

                // 阶段二：spawn_subagent 调用全部并发执行（JoinSet），普通工具保持顺序执行。
                // results/elapsed 按原始下标回填，最终按 calls 顺序统一入库，保证 DB 顺序确定。
                let mut results: Vec<Option<serde_json::Value>> = vec![None; calls.len()];
                let mut elapsed: Vec<u64> = vec![0; calls.len()];
                let mut join_set: tokio::task::JoinSet<(usize, serde_json::Value, u64)> =
                    tokio::task::JoinSet::new();
                for (i, call) in calls.iter().enumerate() {
                    if !is_subagent(&call.function.name) {
                        continue;
                    }
                    // 子代理执行失败兜底结果（JoinSet 任务 panic/取消时不会被覆盖）
                    results[i] = Some(serde_json::json!(
                        {"ok": false, "error": "子代理派发任务异常终止（panic/取消）"}
                    ));
                    let args = prepared_args[i].clone();
                    let state2 = state.clone();
                    let session_id2 = session_id.to_string();
                    let cwd2 = cwd.clone();
                    let sink2 = sink.clone();
                    join_set.spawn(async move {
                        let started = std::time::Instant::now();
                        let val = match crate::subagent::parse_args(&args) {
                            // 参数校验失败：直接生成错误 tool result，不让主循环崩溃
                            Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
                            Ok(tasks) => {
                                // 事件转发：execute 产生的进度事件转成 SSE ChatEvent 推给前端
                                let (ev_tx, mut ev_rx) =
                                    tokio::sync::mpsc::channel::<crate::subagent::SubagentEvent>(64);
                                let fwd = tokio::spawn(async move {
                                    while let Some(ev) = ev_rx.recv().await {
                                        let ce = match ev {
                                            crate::subagent::SubagentEvent::Start { run_id, name, task, session_id } =>
                                                ChatEvent::SubagentStart { run_id, name, task, session_id },
                                            crate::subagent::SubagentEvent::Done { run_id, name, status, summary } =>
                                                ChatEvent::SubagentDone { run_id, name, status, summary },
                                        };
                                        // 子代理进度事件同样写日志 + 广播（任务与前端连接解耦）
                                        if !sink2.emit(&ce) {
                                            break; // DB 故障：剩余进度事件丢弃
                                        }
                                    }
                                });
                                let v = crate::subagent::execute(
                                    state2, &session_id2, &cwd2, tasks, Some(ev_tx),
                                ).await;
                                // execute 返回时全部事件发送端已关闭，等转发任务排空收尾
                                let _ = fwd.await;
                                v
                            }
                        };
                        (i, val, started.elapsed().as_millis() as u64)
                    });
                }
                for (i, call) in calls.iter().enumerate() {
                    if is_subagent(&call.function.name) {
                        continue;
                    }
                    let tool_name = call.function.name.clone();
                    let args = prepared_args[i].clone();
                    // 内置工具名容错匹配（模型常仿照命名幻觉出 use-skill 等），
                    // use_skill 为内置工具（读取技能文档），其余走内置工具集分发
                    let started = std::time::Instant::now();
                    let result = match resolve_builtin_tool(&tool_name) {
                        Some("use_skill") => Ok(serde_json::to_value(
                            crate::skills::execute_use_skill(&state.db, &args),
                        ).unwrap_or_default()),
                        Some(name) if name == crate::subagent::TOOL_NAME => {
                            // 由下方 JoinSet 并发执行，这里不会走到
                            Err(format!("内部错误：子代理工具应走并发路径: {name}"))
                        }
                        _ => {
                            // MCP 外部工具优先（全名 `<server>__<tool>`），否则内置工具集
                            match state.mcp.call_by_full_name(&tool_name, &args).await {
                                Some(v) => Ok(v),
                                None => Ok(state.tools.execute(&tool_name, args).await),
                            }
                        }
                    };
                    elapsed[i] = started.elapsed().as_millis() as u64;
                    results[i] = Some(
                        result.unwrap_or_else(|e| serde_json::json!({"ok": false, "error": e.to_string()})),
                    );
                }
                // 回收并发子代理结果（Err = panic/取消，保留兜底错误结果）
                while let Some(res) = join_set.join_next().await {
                    match res {
                        Ok((i, val, ms)) => {
                            results[i] = Some(val);
                            elapsed[i] = ms;
                        }
                        Err(e) => tracing::error!("子代理派发任务 panic 或被取消: {e}"),
                    }
                }

                // 阶段三：按 calls 原始顺序统一 emit ToolResult + 入库 + 回填消息
                for (i, call) in calls.iter().enumerate() {
                    let tool_name = call.function.name.clone();
                    let mut result_val = results[i].clone()
                        .unwrap_or_else(|| serde_json::json!({"ok": false, "error": "工具执行结果缺失"}));
                    // 耗时注入结果 JSON（入库持久化），事件另带 elapsed_ms（实时显示）
                    if let Some(obj) = result_val.as_object_mut() {
                        obj.insert("duration_ms".into(), serde_json::json!(elapsed[i]));
                    }
                    let result_text = serde_json::to_string_pretty(&result_val).unwrap_or_default();
                    if !sink.emit(&ChatEvent::ToolResult {
                        call_id: call.id.clone(),
                        tool: tool_name.clone(),
                        result: result_text.clone(),
                        elapsed_ms: elapsed[i],
                    }) {
                        return None; // DB 故障：以 error 收尾
                    }
                    // 原始 args 入库（不含注入的 cwd），刷新/重开会话后前端仍能显示命令摘要
                    if let Err(e) = state.db.insert_message(
                        &session_id, "tool", None, None, Some(&call.id), Some(&tool_name),
                        Some(&call.function.arguments), Some(&result_text), None, None, None,
                    ) {
                        // 入库失败：本轮消息仍继续（内存 messages 已回填），但 DB 会留下孤儿 tool 结果，
                        // 下次会话将靠 heal_orphan_tool_calls 自愈；此处告警便于排查 DB 故障。
                        tracing::error!(
                            call_id = %call.id,
                            tool = %tool_name,
                            "tool 结果入库失败（DB 故障？），下次会话将自愈游离消息: {e}"
                        );
                    }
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

        // 无工具调用 → 最终回答（delta 已在流式阶段实时转发，此处不再重复发送）
        let text = message.content.unwrap_or_default();
        // 最终回答被截断：自动续写一次（把已输出文本留在上下文，让模型接着说）；再截断则明确告知
        if truncated {
            if !continued_once {
                continued_once = true;
                tracing::warn!("最终回答被截断（finish_reason=length），自动提示模型继续");
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: Some(text.clone()),
                    tool_calls: None,
                    tool_call_id: None,
                });
                messages.push(ChatMessage {
                    role: "user".into(),
                    content: Some(TRUNCATION_HINT.into()),
                    tool_calls: None,
                    tool_call_id: None,
                });
                continue;
            }
            let _ = sink.emit(&ChatEvent::error(
                "模型输出因 max_tokens 上限被截断（finish_reason=length），回复可能不完整。请调大模型 max_tokens 配置",
            ));
        }
        let assistant_msg = state.db.insert_message(&session_id, "assistant", Some(&text), None, None, None, None, None, None, None, None);
        persist_usage(&state, usage.as_ref(), assistant_msg.as_ref().ok());
        return Some(text);
    }

    let msg = format!("达到最大迭代次数（{max_iterations}），已停止");
    let _ = sink.emit(&ChatEvent::error(msg));
    None
}

// ---------------------------------------------------------------------------
// 流式 LLM 调用与溢出自恢复
// ---------------------------------------------------------------------------

/// 一轮流式 LLM 调用：Delta 实时转发前端，折叠出最终 (ChatMessage, finish_reason, usage)（含 usage 日志与 Usage 事件）。
/// 建立阶段错误（chat_stream_with_retry 的可重试退避已耗尽）与流中断错误
/// 均走一次「强制压缩后重试」（`recovered_once` 标记保证整轮对话内仅一次）。
/// 返回 `None` 表示客户端已断开或错误已上报（调用方应终止循环）。
/// 上游未返回 usage 时第三个元素为 None（前端顶栏跳过本轮，不误报 0）。
async fn stream_round(
    state: &SharedState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    schemas: &[ToolSchema],
    sink: &RunSink,
    recovered_once: &mut bool,
) -> Option<(ChatMessage, Option<String>, Option<TokenUsage>)> {
    loop {
        let mut rx = match crate::llm::chat_stream_with_retry(&state.http, cfg, messages, schemas).await {
            Ok(rx) => rx,
            Err(e) => {
                if !try_recover(state, cfg, session_id, messages, sink, recovered_once, &e).await {
                    return None;
                }
                continue; // 压缩后重试本轮调用
            }
        };

        let mut message = ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
        };
        let mut usage = None;
        let mut finish_reason = None;
        let mut stream_err: Option<LlmError> = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                Ok(StreamEvent::Delta { text }) => {
                    crate::llm::fold_stream_into(&mut message, &mut usage, &mut finish_reason, &StreamEvent::Delta { text: text.clone() });
                    if !sink.emit(&ChatEvent::delta(text)) {
                        return None; // DB 故障
                    }
                }
                Ok(ev) => crate::llm::fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev),
                Err(e) => {
                    stream_err = Some(e);
                    break;
                }
            }
        }

        if let Some(e) = stream_err {
            // 流中断（非建立阶段）错误：同样走一次「压缩后重试」
            if !try_recover(state, cfg, session_id, messages, sink, recovered_once, &e).await {
                return None;
            }
            continue; // 注意：中断前已转发的 delta 会随重试重复，属可接受的降级
        }

        if let Some(u) = usage {
            tracing::info!(
                prompt_tokens = u.prompt_tokens,
                completion_tokens = u.completion_tokens,
                total_tokens = u.total_tokens,
                finish_reason = finish_reason.as_deref().unwrap_or("none"),
                "LLM 流式调用完成"
            );
            if finish_reason.as_deref() == Some("length") {
                tracing::warn!("模型输出达到 max_tokens 上限被截断（completion_tokens={})", u.completion_tokens);
            }
            // 实时透传真实 usage（前端顶栏累计本轮用量；上游未提供 usage 时保持静默）
            if !sink.emit(&ChatEvent::Usage {
                prompt_tokens: u.prompt_tokens,
                completion_tokens: u.completion_tokens,
                prompt_tokens_billed: u.prompt_tokens_billed(),
                cache_read_tokens: u.cache_read_tokens,
                cache_write_tokens: u.cache_write_tokens,
                current_prompt_tokens: u.prompt_tokens,
            }) {
                return None; // DB 故障
            }
        }
        return Some((message, finish_reason, usage));
    }
}

/// 溢出/中断恢复：强制压缩（忽略 needs_compaction 阈值判断）后允许重试。
/// 返回 true 表示已恢复可重试；false 表示恢复次数已用尽，错误已上报应终止。
async fn try_recover(
    state: &SharedState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    sink: &RunSink,
    recovered_once: &mut bool,
    e: &LlmError,
) -> bool {
    if *recovered_once {
        let _ = sink.emit(&ChatEvent::error(format!("LLM 调用失败: {e}")));
        return false;
    }
    *recovered_once = true;
    tracing::warn!("LLM 调用失败（{e}），执行强制压缩后重试（仅此一次）");
    *messages = force_compact(state, cfg, messages, Some(session_id)).await;
    true
}

/// 强制压缩（忽略阈值判断）：LLM 摘要压缩成功后把摘要以 role="summary" 入库；
/// 失败 / 无可压缩内容时降级为 trim_hard 硬裁剪。
/// `session_id` 传 `Some` 时持久化摘要（run_chat 全部路径均传入）。
async fn force_compact(
    state: &AppState,
    cfg: &LlmConfig,
    messages: &[ChatMessage],
    session_id: Option<&str>,
) -> Vec<ChatMessage> {
    match compact_with_llm(state, cfg, messages).await {
        Ok(res) if res.dropped_count > 0 => {
            if let Some(sid) = session_id {
                persist_summary(state, sid, &res);
            }
            res.messages
        }
        Ok(_) => degrade_trim(cfg, messages), // 无可压缩内容（单组超大等）
        Err(e) => {
            tracing::warn!("强制压缩失败，降级为硬裁剪: {e:#}");
            degrade_trim(cfg, messages)
        }
    }
}

/// 压缩降级：按上下文窗口硬裁剪；窗口未设置（0）时按近期预算（keep_recent_tokens）兜底。
fn degrade_trim(cfg: &LlmConfig, messages: &[ChatMessage]) -> Vec<ChatMessage> {
    let window = if cfg.context_window > 0 {
        cfg.context_window
    } else {
        // trim_hard 预算 = window * 3/4，反推 window 使预算 ≈ keep_recent_tokens
        let kr = CompactionConfig::default().keep_recent_tokens;
        kr + kr / 3
    };
    context::trim_hard(messages, window)
}

/// 用 LLM（chat_with_retry，无 tools）执行一次上下文压缩。
/// summarize 回调：单条 user 消息 = SUMMARY_PROMPT + 序列化内容，取 content，为空 → Err。
async fn compact_with_llm(
    state: &AppState,
    llm_cfg: &LlmConfig,
    messages: &[ChatMessage],
) -> anyhow::Result<context::CompactionResult> {
    let http = state.http.clone();
    let cfg = llm_cfg.clone();
    let summarize: context::SummarizeFn = Box::new(move |prompt| {
        Box::pin(async move {
            let msgs = [ChatMessage {
                role: "user".into(),
                content: Some(prompt),
                tool_calls: None,
                tool_call_id: None,
            }];
            let reply = crate::llm::chat_with_retry(&http, &cfg, &msgs, &[]).await?;
            reply
                .message
                .content
                .filter(|c| !c.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("摘要响应为空"))
        })
    });
    context::compact(messages, &CompactionConfig::default(), summarize).await
}

/// 压缩成功后把摘要以 role="summary" 入库：
/// content 存紧凑 JSON {summary, tokens_before, tokens_after, dropped_count}，便于历史重建。
fn persist_summary(state: &AppState, session_id: &str, res: &context::CompactionResult) {
    let content = serde_json::json!({
        "summary": res.summary,
        "tokens_before": res.tokens_before,
        "tokens_after": res.tokens_after,
        "dropped_count": res.dropped_count,
    })
    .to_string();
    if let Err(e) = state.db.insert_message(session_id, "summary", Some(&content), None, None, None, None, None, None, None, None) {
        tracing::warn!("压缩摘要入库失败: {e}");
    }
}

/// 把本轮 LLM 返回的真实 usage 记到 assistant 消息上（会话累计 token 的历史来源）。
/// usage 缺失（上游未返回）或消息入库失败时静默跳过，不影响主流程。
fn persist_usage(state: &AppState, usage: Option<&TokenUsage>, msg: Option<&crate::db::Message>) {
    let Some(u) = usage else { return };
    let Some(m) = msg else { return };
    let p = u.prompt_tokens as i64;
    let c = u.completion_tokens as i64;
    let total = u.total_tokens as i64;
    let cache_read = u.cache_read_tokens as i64;
    let cache_write = u.cache_write_tokens as i64;
    if let Err(e) = state.db.set_message_usage(m.id, p, c, total, cache_read, cache_write) {
        tracing::warn!("记录消息 token 用量失败: {e}");
    }
}

/// 历史重建：把 role=="summary" 的消息解析回摘要 user 消息（前缀与 compact 生成时一致）。
/// 兼容纯文本摘要（JSON 解析失败时把 content 原样当摘要）。
fn parse_summary_message(m: &crate::db::Message) -> Option<ChatMessage> {
    let content = m.content.as_deref()?;
    let summary = serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|v| v.get("summary").and_then(|s| s.as_str()).map(str::to_string))
        .unwrap_or_else(|| content.to_string());
    if summary.trim().is_empty() {
        return None;
    }
    Some(ChatMessage {
        role: "user".into(),
        content: Some(format!(
            "[上下文压缩摘要] 以下是对早期对话的结构化摘要，请基于它并结合后续消息继续任务：\n\n{summary}"
        )),
        tool_calls: None,
        tool_call_id: None,
    })
}

// ---------------------------------------------------------------------------
// 事件与辅助
// ---------------------------------------------------------------------------

/// 输出截断（finish_reason=length）时回填给模型的续写提示。
const TRUNCATION_HINT: &str = "（系统提示：你上一条输出因达到 max_tokens 输出上限被截断，未能完成。请从截断处继续完成任务；如需调用工具请精简参数内容，避免再次截断。）";

/// 内置工具名容错匹配：把 LLM 实际调用的工具名映射为内置工具规范名。
/// 容错规则：忽略大小写；剥离 `-tool`/`_tool` 后缀；`-` 归一为 `_`。
/// 返回 None 表示走内置工具集（fs/shell）分发。
fn resolve_builtin_tool(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    let stem = n
        .strip_suffix("-tool")
        .or_else(|| n.strip_suffix("_tool"))
        .unwrap_or(&n)
        .replace('-', "_");
    match stem.as_str() {
        "use_skill" => Some("use_skill"),
        "spawn_subagent" => Some(crate::subagent::TOOL_NAME),
        _ => None,
    }
}

/// 推送事件给前端；返回 false 表示接收端已关闭（客户端断开），调用方应终止循环。
async fn emit(tx: &tokio::sync::mpsc::Sender<ChatEvent>, ev: ChatEvent) -> bool {
    tx.send(ev).await.is_ok()
}

/// 读取侧自愈：修复历史中「有 tool_calls 无对应 tool 结果」的孤儿消息序列。
///
/// 背景：工具循环中 assistant 消息先入库、工具结果后入库（见 backfill_tool_results），
/// 若中途客户端断开 / 进程终止，tool 结果永不入库，DB 留下孤儿 assistant；
/// 下次重开会话把历史发给上游时，上游校验「每条 tool_calls 必有对应结果」→ 400
/// `tool calls and tool results do not match`。
///
/// 处理策略（原地修改，保持角色顺序）：
/// 1. 遍历 assistant 消息，收集其 tool_calls 中所有 call_id；
/// 2. 后续出现的 tool 消息若 call_id 已声明则正常保留；
/// 3. 直到下一条 user/assistant 边界，若有声明了调用却无结果的 call_id（历史中断），
///    在边界处补插占位 tool 消息——**保留 assistant.tool_calls 与已有结果**，只补缺失项，
///    保证配对完整（不剥离 tool_calls，否则已入库的正常结果会反过来变成游离消息）；
/// 4. 无前置声明的游离 tool 消息（call_id 为空或从未声明）→ 删除。
///
/// 仅修复内存中的消息序列，不写回 DB（DB 仍保留原始历史，每次重建都会重新自愈，幂等安全）；
/// 新产生的中断缺口由 backfill_tool_results 在写入侧兜底。
fn heal_orphan_tool_calls(messages: &mut Vec<ChatMessage>) {
    // 当前 assistant 已声明但尚未收到结果的 call_id（按声明顺序）。
    let mut pending: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < messages.len() {
        match messages[i].role.as_str() {
            "tool" => {
                let id = messages[i].tool_call_id.clone();
                match id {
                    Some(id) if pending.contains(&id) => {
                        // 正常结果：消费声明，保留消息
                        pending.retain(|x| x != &id);
                        i += 1;
                    }
                    _ => {
                        // 游离 tool（无前置声明 / 重复结果）：删除，不推进 i
                        tracing::warn!(
                            call_id = %messages[i].tool_call_id.as_deref().unwrap_or("<none>"),
                            "修复孤儿序列：删除无前置声明的游离 tool 消息"
                        );
                        messages.remove(i);
                    }
                }
            }
            "assistant" => {
                // 进入新组前：上一组声明过但结果缺失的调用，在边界处补插占位结果
                if !pending.is_empty() {
                    splice_placeholders(messages, &mut i, &pending);
                }
                // 重建声明集：取本 assistant 的 tool_calls
                pending = messages[i]
                    .tool_calls
                    .as_ref()
                    .map(|cs| cs.iter().map(|c| c.id.clone()).collect())
                    .unwrap_or_default();
                i += 1;
            }
            _ => {
                // user / summary / 其他角色：消息边界，上一组的缺失结果在此补插占位
                if !pending.is_empty() {
                    splice_placeholders(messages, &mut i, &pending);
                    pending.clear();
                }
                i += 1;
            }
        }
    }
    // 序列末尾：最后一个 assistant 的调用结果缺失（会话中断，如 wait_task 300s 后断开）
    if !pending.is_empty() {
        let placeholders = build_placeholders(&pending);
        tracing::warn!(
            missing = %pending.join(","),
            placeholder_count = placeholders.len(),
            "修复孤儿 assistant：末尾工具调用结果缺失，补插占位"
        );
        messages.extend(placeholders);
    }

    // 二次清理校验（debug 构建）：残留 tool 消息全部有 call_id 且在前文有对应声明。
    if cfg!(debug_assertions) {
        let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
        for m in messages.iter() {
            match m.role.as_str() {
                "assistant" => {
                    if let Some(cs) = &m.tool_calls {
                        for c in cs {
                            declared.insert(c.id.clone());
                        }
                    }
                }
                "tool" => {
                    let ok = m.tool_call_id.as_deref().is_some_and(|id| declared.contains(id));
                    assert!(ok, "自愈后仍有游离 tool 消息: {:?}", m.tool_call_id);
                }
                _ => {}
            }
        }
    }
}

/// 在 `index` 处（当前边界消息之前）补插缺失调用 id 的占位 tool 消息，
/// 并推进 `index` 越过插入内容。返回补插条数。
fn splice_placeholders(messages: &mut Vec<ChatMessage>, index: &mut usize, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let placeholders = build_placeholders(ids);
    tracing::warn!(
        missing = %ids.join(","),
        placeholder_count = placeholders.len(),
        "修复孤儿 assistant：为缺失的工具调用在消息边界补插占位结果"
    );
    messages.splice(*index..*index, placeholders);
    *index += ids.len();
}

/// 为缺失的 call_id 构造占位 tool 消息（带原 call_id，上游配对校验可通过）。
fn build_placeholders(ids: &[String]) -> Vec<ChatMessage> {
    ids.iter()
        .map(|id| ChatMessage {
            role: "tool".into(),
            content: Some(format!(
                "[工具结果缺失（历史中断，客户端曾断开或进程终止）：调用 {id} 无返回结果，由客户端自愈时补插占位]"
            )),
            tool_calls: None,
            tool_call_id: Some(id.clone()),
        })
        .collect()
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
/// 复用编码 hook：GBK/UTF-16 等非 UTF-8 文件与换行符自动归一。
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
            // 编码 hook：统一转 UTF-8 + LF 换行符
            let decoded = crate::tools::encoding::decode_file_bytes(&bytes);
            let mut end = decoded.text.len().min(MAX_FILE_REF_BYTES);
            while end > 0 && !decoded.text.is_char_boundary(end) { // 不切断 UTF-8 多字节字符
                end -= 1;
            }
            let text = &decoded.text[..end];
            if bytes.len() > MAX_FILE_REF_BYTES {
                format!("{text}\n…（文件过大，已截断前 {MAX_FILE_REF_BYTES} 字节，完整文件: {rel}）")
            } else {
                text.to_string()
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

/// 「子代理协作」系统提示词段正文：说明 spawn_subagent 的用法与适用场景。
const SUBAGENT_PROMPT_SECTION: &str = r#"你可以通过内置工具 spawn_subagent 把可并行的独立子任务派发给子代理执行。每个子代理拥有独立会话与全部工具，与主会话共享同一工作目录（引用文件请用相对路径）。

调用方式：tasks 数组，每项包含 name（子代理角色名）、description（一句话职责）、task（完整任务描述：目标 / 验收标准 / 工作目录相对路径说明）。多个子任务并发执行（上限 4），单个任务失败自动重试（最多 3 次）。

何时拆分子任务：相互不依赖、可并行的独立调研、代码探索、批量处理等；有依赖关系的步骤应留在主会话顺序执行。

结果以 JSON 回填：{"ok": bool, "results": [{run_id, name, status, session_id, result|error}]}；失败项包含 error 字段，你可自行决定重试、换方案或向用户说明，不要假装子任务成功。"#;

/// 结构化系统提示词：SystemPromptBuilder 分段组装（工具/技能/自定义指令/环境）。
/// `allow_subagents` 为 true 且子代理 runner 已注册时，追加「子代理协作」段
/// （子代理会话不含该段，保证限深 1）。
async fn build_system_prompt(cwd: &str, state: &AppState, allow_subagents: bool) -> String {
    let mut tools = state.tools.all_defs();
    tools.append(&mut state.mcp.tool_defs().await);
    let skills_dir = crate::skills::resolve_dir(&state.db);
    let skills = crate::skills::list(&skills_dir);
    let custom = state.db.get_setting("system_prompt").ok().flatten();
    let builder = crate::system_prompt::SystemPromptBuilder::new(cwd)
        .with_tools(tools.iter().map(|td| (td.name.clone(), td.description.clone())))
        .with_skills(skills.iter().map(|s| (s.name.clone(), s.description.clone())))
        .with_custom_instructions(custom.as_deref())
        .with_environment("");
    let builder = if allow_subagents && crate::subagent::has_runner() {
        builder.with_section("子代理协作", SUBAGENT_PROMPT_SECTION)
    } else {
        builder
    };
    // 项目规则：AGENTS.md + .coder/rules/ 自动载入（主 agent 与子代理共用，无人值守同样生效）
    let rules = crate::rules::collect(cwd);
    builder
        .with_section("项目规则", &crate::rules::render(&rules))
        .build()
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    Delta { text: String },
    ToolStart { call_id: String, tool: String, args: serde_json::Value },
    ToolResult { call_id: String, tool: String, result: String, elapsed_ms: u64 },
    /// 子代理开始执行（spawn_subagent 进度事件；session_id 供前端订阅子代理工具调用）
    SubagentStart {
        run_id: String,
        name: String,
        task: String,
        session_id: String,
    },
    /// 子代理到达终态 done/failed（spawn_subagent 进度事件）
    SubagentDone { run_id: String, name: String, status: String, summary: String },
    /// 任务被用户取消（POST /api/runs/:id/cancel 协作式信号触发，运行中工具执行完成后停止）
    Cancelled,
    Error { message: String },
    Done { text: String },
    /// 单轮 LLM 调用的真实 token 用量（取自 provider 响应 usage 字段），供前端顶栏实时展示
    /// - prompt_tokens / completion_tokens：上游原始输入/输出 token
    /// - prompt_tokens_billed：输入实收 = prompt_tokens - cache_read - cache_write（与 octopus 口径一致）
    /// - cache_read_tokens / cache_write_tokens：本轮命中/新写入的缓存 token
    /// - current_prompt_tokens：本轮请求实际发出的 prompt token 数（等于 prompt_tokens），
    ///   即"当前上下文占用"，前端顶栏用其覆盖旧的 current 值
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        prompt_tokens_billed: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        current_prompt_tokens: u64,
    },
}

impl ChatEvent {
    pub fn delta(text: impl Into<String>) -> Self {
        Self::Delta { text: text.into() }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error { message: message.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asst(content: Option<&str>, calls: Vec<(&str, &str)>) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: content.map(String::from),
            tool_calls: Some(
                calls
                    .into_iter()
                    .map(|(id, name)| crate::llm::ToolCall {
                        id: id.into(),
                        r#type: "function".into(),
                        function: crate::llm::ToolCallFunction {
                            name: name.into(),
                            arguments: "{}".into(),
                        },
                    })
                    .collect(),
            ),
            tool_call_id: None,
        }
    }

    fn tool_resp(id: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some("ok".into()),
            tool_calls: None,
            tool_call_id: Some(id.into()),
        }
    }

    fn user_msg(s: &str) -> ChatMessage {
        ChatMessage {
            role: "user".into(),
            content: Some(s.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// 校验：每条 tool 消息都有前置声明；每个 assistant 的 tool_calls 都不缺结果（有占位也算）。
    fn assert_paired(messages: &[ChatMessage]) {
        let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
        for m in messages {
            match m.role.as_str() {
                "assistant" => {
                    if let Some(cs) = &m.tool_calls {
                        for c in cs {
                            declared.insert(c.id.clone());
                        }
                    }
                }
                "tool" => {
                    let id = m.tool_call_id.as_deref().expect("tool 消息必须有 call_id");
                    assert!(
                        declared.contains(id),
                        "tool 消息 {id} 在位置无前置 assistant 声明"
                    );
                }
                _ => {
                    // user/其他角色不重置 declared：占位工具结果允许跨消息（但正常历史不会跨 assistant）
                }
            }
        }
    }

    #[test]
    fn 自愈_孤儿_尾部缺失_补插占位() {
        // 场景复现 id=912：assistant 声明 wait_task 但会话在此中断（无 tool 结果）
        let mut msgs = vec![
            user_msg("用户提问"),
            asst(None, vec![("call_wait", "wait_task")]),
        ];
        heal_orphan_tool_calls(&mut msgs);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2].role, "tool");
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_wait"));
        assert!(msgs[2].content.as_deref().unwrap_or("").contains("占位"));
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_孤儿_中间缺失_保留已有结果() {
        // 场景复现 id=842：assistant 声明两个调用，仅第一个有结果，第二个缺失
        // 之后直接跟 user 消息（中断后用户继续发言）
        let mut msgs = vec![
            user_msg("改 bug"),
            asst(None, vec![("call_edit", "edit_file"), ("call_wait", "wait_task")]),
            tool_resp("call_edit"),
            user_msg("继续完成"),
        ];
        heal_orphan_tool_calls(&mut msgs);
        // 原 4 条 + 补插 1 条占位
        assert_eq!(msgs.len(), 5);
        // 顺序：asst -> tool(call_edit) -> tool(占位 call_wait) -> user
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_edit"));
        assert_eq!(msgs[3].tool_call_id.as_deref(), Some("call_wait"));
        assert_eq!(msgs[3].role, "tool");
        assert_eq!(msgs[4].role, "user");
        // assistant 的 tool_calls 必须保留（不能剥离，否则已有结果变游离）
        assert_eq!(
            msgs[1].tool_calls.as_ref().unwrap().len(),
            2,
        );
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_游离tool消息_删除() {
        // 畸形序列：tool 结果出现在没有任何声明的 assistant 之前
        let mut msgs = vec![
            user_msg("开始"),
            tool_resp("call_orphan"), // 游离 tool：前面无声明
            asst(None, vec![("call_a", "read_file")]),
            tool_resp("call_a"),
        ];
        heal_orphan_tool_calls(&mut msgs);
        assert_eq!(msgs.len(), 3);
        // 游离 tool 被删除，序列变为 user -> asst(call_a) -> tool(call_a)
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[1].tool_calls.as_ref().unwrap()[0].id, "call_a");
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_a"));
        assert!(!msgs.iter().any(|m| m.tool_call_id.as_deref() == Some("call_orphan")));
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_正常序列不动() {
        let mut msgs = vec![
            user_msg("任务"),
            asst(None, vec![("call_1", "run_command")]),
            tool_resp("call_1"),
            user_msg("继续"),
        ];
        heal_orphan_tool_calls(&mut msgs);
        assert_eq!(msgs.len(), 4);
        assert_paired(&msgs);
    }

    #[test]
    fn 自愈_重复结果_保留一条() {
        // 同一 call_id 出现两个结果：后者视为游离删除，序列仍合法
        let mut msgs = vec![
            user_msg("任务"),
            asst(None, vec![("call_1", "run_command")]),
            tool_resp("call_1"),
            tool_resp("call_1"), // 重复结果
            user_msg("继续"),
        ];
        heal_orphan_tool_calls(&mut msgs);
        assert_eq!(msgs.len(), 4);
        assert!(!msgs[..].iter().filter(|m| m.tool_call_id.as_deref() == Some("call_1") && m.role == "tool").count() > 1);
        assert_paired(&msgs);
    }

    #[test]
    fn 内置工具名容错匹配() {
        // 规范名直接命中
        assert_eq!(resolve_builtin_tool("use_skill"), Some("use_skill"));
        assert_eq!(resolve_builtin_tool("spawn_subagent"), Some("spawn_subagent"));
        // 连字符 / 大小写容错
        assert_eq!(resolve_builtin_tool("use-skill"), Some("use_skill"));
        // 内置工具集（fs/shell）不在容错表内，走工具集分发
        assert_eq!(resolve_builtin_tool("read_file"), None);
        assert_eq!(resolve_builtin_tool("run_command"), None);
        assert_eq!(resolve_builtin_tool("fs-tool"), None);
        assert_eq!(resolve_builtin_tool("shell-tool"), None);
        // 任意 xxx-tool 不应误映射到内置
        assert_eq!(resolve_builtin_tool("foo-tool"), None);
    }
}
