//! 从 DB 历史**重建模型上下文**，以及首轮的各类注入段。
//!
//! 从 `agent/mod.rs` 切出来的理由与判据：那边是「一轮 run 的调度与终态」
//! （spawn / 分发 / 收尾 / 队列推进），这里是「给模型看什么历史」——重放、归位、
//! 自愈、上下文段与插入消息的注入。两者改动动因不同：前者随并发与生命周期策略变，
//! 后者随上下文装配规则变。切走前 `mod.rs` 到 1110 行、逼近 1200 行上限。
//!
//! 切分只改位置与可见性，**语义一行未改**。对外经 `agent/mod.rs` 的
//! `pub(super) use context::{…}` 重导出，`run_loop` / `manual_compaction` 的调用路径不变。
//!
//! 事件与消息行解析助手（`tool_block_id` / `emit_block_persisted` / `persist_usage` /
//! `parse_message_images` / `parse_summary_message` / `strip_images_if_no_vision`）
//! 留在 `agent/mod.rs`：它们服务于**每个轮次的事件与落库**，不是上下文装配的一部分。

use super::{
    augment_user_content, heal_orphan_tool_calls, hoist_tool_block_interlopers,
    parse_message_images, parse_summary_message, AppState, ChatEvent, ChatMessage, NewMessage,
    RunSink, CONTEXT_KIND, CONTEXT_MARK_PREFIX, WORKSPACE_FILES_CALL_ID, WORKSPACE_FILES_KIND,
    WORKSPACE_FILES_TOOL,
};
use crate::platform::state::SharedState;

/// 从 DB 历史重建完整上下文序列 `(messages, msg_ids)`。
///
/// 三步不可调换顺序：
/// 1. **重放**历史行（摘要检查点在前，其余正文在后）；
/// 2. **归位**夹在工具块中间的非 tool 消息（见 [`hoist_tool_block_interlopers`]）——
///    必须早于第 3 步，否则 heal 会误删被夹住的内容；
/// 3. **自愈**真孤儿（有 tool_calls 无结果）——上游会校验并返回 400
///    「tool calls and tool results do not match」，必须就地补占位。
///
/// 返回的 `msg_ids` 与 `messages` 严格等长，供压缩落库时把位置翻译成真实 DB 行 id。
///
/// 第三个返回值是**本次新注入**的上下文段消息 id（已注入过 / 无上下文段 / 落库失败均为 None）。
/// 调用方靠它发 `ContextInjected` 事件：那一行是此刻才进 DB 的，不告诉前端，
/// 「工作区上下文」卡就只能等用户刷新（F5）才出现（实测）。
pub(crate) fn rebuild_messages_from_history(
    state: &AppState,
    session_id: &str,
    history: &[crate::platform::db::Message],
    cwd: &str,
    system_text: String,
    context_text: &str,
) -> (Vec<ChatMessage>, Vec<Option<i64>>, Option<i64>) {
    let mut messages = vec![ChatMessage::text("system", system_text)];
    // 与 `messages` 严格等长：每条消息对应的 messages.id（system 与临时/占位消息为 None）。
    // 压缩落库时靠它把「被替换的后缀区间（位置）」翻译成真实的 DB 行 id 来打 superseded 标记。
    let mut msg_ids: Vec<Option<i64>> = vec![None];

    // 上下文段（`build_initial_context` 的产物：现在只剩「工作区目录不存在」通知）：
    // 作为**首轮 user 消息**注入并落库，之后进入历史自然复用，不再重复；空则不发。
    // （可用知识库 / lazy MCP / 可派发角色 / 可用命令四份清单已搬进 system 的
    // `<capabilities>` 段，住 `system_assembly::capabilities_text`——不是首轮上下文段。）
    //
    // 判据：历史中已存在 `kind='context'` 的消息（或库里有）→ 已注入过，跳过。
    //
    // 查库失败时**按「已注入过」处理**（`unwrap_or(true)`，不是 `false`）：`false` 的含义是
    // 「这个会话还没有上下文段」，于是会**再注入一份**——若随后写入成功（瞬时错误、锁竞争），
    // 库里就有两条 `kind='context'` 行，F5 后用户看到两遍，模型上下文也重复一份。
    // 两个方向不对称：少一段上下文只是本轮少些提示（下一轮还会再判断），
    // 多一份会**持久化**进历史且无法自动消除。
    let already_injected = history
        .iter()
        .any(|m| m.kind.as_deref() == Some(CONTEXT_KIND))
        || state.db.has_context_message(session_id).unwrap_or(true);
    let mut injected_id = None;
    if !context_text.is_empty() && !already_injected {
        injected_id =
            inject_context_segment(state, session_id, context_text, &mut messages, &mut msg_ids);
    }
    // 工作区根目录清单：**一次性注入为一次 `list_dir` 工具调用 + 结果**（不是文字段）。
    // 判据与上下文段同源（`kind` 结构化标记，不做正文嗅探），读失败的处理也同源
    // （`unwrap_or(true)`：宁可少一次，不要多一份持久化进历史）。
    let ws_files_injected = history
        .iter()
        .any(|m| m.kind.as_deref() == Some(WORKSPACE_FILES_KIND))
        || state
            .db
            .has_kind_message(session_id, WORKSPACE_FILES_KIND)
            .unwrap_or(true);
    if !ws_files_injected {
        inject_workspace_files(state, session_id, cwd, &mut messages, &mut msg_ids);
    }
    replay_history(history, &mut messages, &mut msg_ids);
    hoist_tool_block_interlopers(&mut messages, &mut msg_ids);
    heal_orphan_tool_calls(&mut messages, &mut msg_ids);
    (messages, msg_ids, injected_id)
}

/// 把 DB 历史行转换成 `(ChatMessage, row_id)` 序列，并归位到 `messages` / `msg_ids`。
///
/// 两段顺序很关键：**先所有摘要检查点，再其余正文**。压缩采用「替换语义」，
/// 摘要代表被裁掉的早期上下文，必须紧跟在 system 之后、位于保留尾部之前，
/// 否则模型看到的时序会颠倒（先看后文再看摘要）。
fn replay_history(
    history: &[crate::platform::db::Message],
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    let mut summary_messages: Vec<(ChatMessage, i64)> = Vec::new();
    let mut body_messages: Vec<(ChatMessage, i64)> = Vec::new();
    for m in history {
        match m.role.as_str() {
            "summary" => {
                // 历史压缩检查点：重建到最前（紧跟 system），供 LLM 了解被裁掉的早期上下文
                if let Some(cm) = parse_summary_message(m) {
                    summary_messages.push((cm, m.id));
                }
            }
            // 历史回放（图片 / 思考原文 / tool_calls）的唯一实现在
            // `super::replay_message_of`——摘要请求与真实请求必须看到逐字相同的前缀。
            _ => {
                if let Some(cm) = super::replay_message_of(m) {
                    body_messages.push((cm, m.id));
                }
            }
        }
    }
    for (cm, id) in summary_messages {
        messages.push(cm);
        msg_ids.push(Some(id));
    }
    for (cm, id) in body_messages {
        messages.push(cm);
        msg_ids.push(Some(id));
    }
}

/// 首轮 user 上下文段（现在只剩「工作区目录不存在」这类一次性通知）作为首轮 user 消息
/// 注入并落库。能力清单（可用知识库 / lazy MCP / 可派发角色 / 可用命令）已搬进 system 的
/// `<capabilities>` 段（`system_assembly::capabilities_text`），不在这里。
///
/// 判据用**结构化标记**（`kind='context'`）而非正文前缀嗅探：用户粘贴 `⟦ctx⟧` 开头的
/// 文本不会被误判为「已注入」而让整段上下文被静默跳过。
///
/// 返回落库后的消息 id（DB 写失败时为 None：那一行只存在于内存里）。调用方拿它发
/// `ContextInjected` 事件，让「工作区上下文」卡在任务开始时就出现，而不是等用户刷新。
fn inject_context_segment(
    state: &AppState,
    session_id: &str,
    context_text: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> Option<i64> {
    let ctx_msg = format!("{CONTEXT_MARK_PREFIX}\n{context_text}");
    let id = match state.db.insert_context_message(session_id, &ctx_msg) {
        Ok(m) => Some(m.id),
        Err(e) => {
            tracing::warn!("上下文段落库失败（本轮仅内存生效）: {e:#}");
            None
        }
    };
    messages.push(ChatMessage::text("user", ctx_msg));
    msg_ids.push(id);
    id
}

/// 工作区根目录一层清单：**一次性注入为一次 `list_dir` 工具调用 + 结果**并落库。
///
/// 为什么是工具对而不是文字段：这段内容的用途就是「省掉模型先 `list_dir` 摸清结构的第一步」，
/// 而模型自己调 `list_dir` 时拿到的是**工具结果**。把它写成一段散文会让模型面对两种形态的同源
/// 信息（自己调一次得到的 JSON 行 vs. 上下文里的一段 markdown 列表），既占上下文又容易被忽略；
/// 注入成工具对后，模型看到的是同一种「工具结果」形态，且天然带 `tool_call_id` 配对。
///
/// **形态并不与真 `list_dir` 逐字同形**（2026-12-29 核对）：真 `list_dir` 每行是
/// `{name,type,size}` JSON 对象，这里注入的是 `render_root_files` 的 markdown 列表
/// （只有名字、目录带尾随 `/`、上限 200 条）。别把这里的注释当「格式已对齐」写。
/// 兼容 `list_dir` 的调用名是为了让历史回放/配对照常工作。
///
/// 落库成 `assistant(tool_calls) + tool(result)` 两行：历史重建时按真实工具调用回放，
/// 与 `heal_orphan_tool_calls` / 压缩逻辑的既有配对假设一致（见 [`build_placeholders`]）。
/// `kind` 标记写在 assistant 那一行上（判据只需查一次）。
///
/// 目录不存在/不可读 → `collect_root_files` 返回空 → **不注入**（工作区目录不存在的场景
/// 另有专门的「工作区」段说明，不在这里重复）。
fn inject_workspace_files(
    state: &AppState,
    session_id: &str,
    cwd: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    let names = crate::prompt::rules::collect_root_files(cwd);
    if names.is_empty() {
        return;
    }
    let args = serde_json::json!({ "path": "." });
    let tool_calls = serde_json::json!([{
        "id": WORKSPACE_FILES_CALL_ID,
        "type": "function",
        "function": { "name": WORKSPACE_FILES_TOOL, "arguments": args.to_string() }
    }])
    .to_string();
    let result = crate::prompt::rules::render_root_files(&names);
    // 与两侧内存消息同源的落库：assistant 行带 kind 标记（判据只需查一次），tool 行不带。
    let assistant_id = state
        .db
        .insert_message(
            session_id,
            crate::platform::db::NewMessage {
                kind: Some(WORKSPACE_FILES_KIND),
                ..crate::platform::db::NewMessage::assistant_calls(None, &tool_calls)
            },
        )
        .map(|m| m.id)
        .map_err(|e| tracing::warn!("工作区文件清单落库失败（本轮仅内存生效）: {e:#}"))
        .ok();
    let tool_id = state
        .db
        .insert_message(
            session_id,
            crate::platform::db::NewMessage::tool_result(
                WORKSPACE_FILES_CALL_ID,
                WORKSPACE_FILES_TOOL,
                &args.to_string(),
                &result,
            ),
        )
        .map(|m| m.id)
        .map_err(|e| tracing::warn!("工作区文件清单落库失败（本轮仅内存生效）: {e:#}"))
        .ok();
    messages.push(ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: serde_json::from_str(&tool_calls).ok(),
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    });
    msg_ids.push(assistant_id);
    messages.push(ChatMessage {
        role: "tool".into(),
        content: Some(result),
        tool_calls: None,
        tool_call_id: Some(WORKSPACE_FILES_CALL_ID.into()),
        images: Vec::new(),
        reasoning: None,
    });
    msg_ids.push(tool_id);
}

/// 把运行中补入的用户消息落到当前上下文（轮边界调用）。
///
/// 行为与首轮 user 消息完全一致：`insert_message` 落库 + push 进 `messages`/`msg_ids`，
/// 因此重启后由 `load_history` 自然重建，不存在「内存有、库里没有」的分叉。
/// 内容同样过 `augment_with_mode`（@文件 / /技能 / /命令 增强），DB 仍存原文。
///
/// 返回 `false` 表示 DB 故障（已 emit error），调用方应终止任务——与其它入库失败路径一致。
///
/// 消息带 `kind='input'` 标记：前端据此区分「任务中途补入」的气泡，模型侧不受影响。
pub(crate) fn inject_pending_inputs(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    let pending = sink.take_inputs();
    for input in pending {
        // 落位：此刻处于轮边界（上一轮的全部消息已落库、下一轮尚未开始），
        // 作为普通消息追加（surface_seq 为空、按 id 排序）即精确落在真实时间线位置——
        // 上一轮输出之后、下一轮输出之前。既不会漂到任务末尾之后，也不会锚回首轮提问顶部。
        //
        // kind 由条目自带（`input` = 用户纠偏，`background_task` = 后台任务回注）；
        // 未指定时退化为 `input`，与历史行为一致。回落判据住在 `db::resolve_message_kind`，
        // 与 `finish_run`、「待生效」回读三条路径共用（不得在此处再写一份 `unwrap_or`）。
        let kind = crate::platform::db::resolve_message_kind(input.kind.as_deref());
        // 补入输入属于这一轮（目标轮同样带 Goal 三列，verifier 证据窗按 goalContext 过滤）。
        let goal_ctx = crate::engine::goal::run_goal_context(state, session_id, sink.run_id());
        let new_msg = NewMessage {
            kind: Some(kind),
            goal: goal_ctx.as_ref().map(|ctx| ctx.as_goal_context()),
            ..NewMessage::user(&input.content).with_images(input.images.as_deref())
        };
        // 「落消息」与「回填 input ↔ message 关联」必须在**同一事务**里完成。
        // 分两步会让崩溃窗口留下 `consumed=1 且 message_id IS NULL` 的行：恢复路径按
        // `message_id IS NULL` 重放它，用户就看到重复的一条（详见
        // `Db::insert_message_confirming_input` 的文档——那个重放去重的旧修法正是
        // 「重启删掉用户输入」这条数据丢失路径的来源）。
        // `input.id == 0` 只出现在没有落库来源的条目（单测直接构造的 PendingInput）上。
        let msg = if input.id != 0 {
            state
                .db
                .insert_message_confirming_input(session_id, new_msg, input.id)
        } else {
            state.db.insert_message(session_id, new_msg)
        };
        let msg_id = match msg {
            Ok(m) => m.id,
            Err(e) => {
                tracing::error!(run = %sink.run_id(), "补入输入落库失败: {e:#}");
                let _ = sink.emit(&ChatEvent::error(format!("保存插入消息失败: {e}")));
                return false;
            }
        };
        // 发给模型的是增强版（@文件 / /技能 / /命令），DB 存原文——与首轮 user 消息的处理一致。
        // `/技能名` 只能命中本轮作用域内的技能，`/命令名` 同理（判据与下发侧同源）。
        let scope = crate::prompt::skills::resolve_scope(&state.db, cwd, Some(session_id));
        let enhanced = augment_user_content(&scope, cwd, &input.content);
        messages.push(ChatMessage {
            role: "user".into(),
            content: Some(enhanced),
            tool_calls: None,
            tool_call_id: None,
            images: parse_message_images(input.images.as_deref()),
            reasoning: None,
        });
        msg_ids.push(Some(msg_id));
        tracing::info!(run = %sink.run_id(), input_id = input.id, "已并入补入的用户消息");
        if !sink.emit(&ChatEvent::InputInserted {
            message_id: msg_id,
            input_id: input.id,
            content: input.content.clone(),
            images: input.images.clone(),
            // 与上面落库用的 kind 同源：前端据此分流渲染（卡片 / 插入气泡）。
            kind: kind.to_string(),
        }) {
            return false;
        }
        // 同上：静默失败会让会话不再按「最近活动」上浮，且无从诊断。
        if let Err(e) = state.db.touch_session(session_id) {
            tracing::warn!(session = %session_id, "刷新会话 updated_at 失败: {e:#}");
        }
    }
    debug_assert_eq!(
        messages.len(),
        msg_ids.len(),
        "messages 与 msg_ids 必须等长"
    );
    true
}
