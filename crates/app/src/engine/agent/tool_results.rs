//! 工具结果的**收尾**：按调用顺序广播、落库、回填内存历史。
//!
//! 从 `agent/mod.rs` 抽出（该文件已到 1200 行上限）：这里整块都是「一批工具结果
//! 跑完之后要做的四件事」——广播 `BlockDone`、按序落库、回填 `messages`/`msg_ids`、
//! 以及工具图片的回收。工具结果**逐条**调用 [`persist_tool_results`]（工具一结束就落库 + 广播，
//! `BlockDone` 的 `elapsed_ms` 就是它自己的耗时，不跟着同批最慢的那条等），
//! 整批结束后再由 [`flush_tool_images`] 统一追加工具图片。
//!
//! # 两条不可颠倒的顺序
//!
//! - **先落库，后广播**：广播失败只损失一次 UI 通知，`emit` 失败时调用方以 error 收尾，
//!   而顺序反过来会在 DB 里留下「有调用无结果」的永久缺口。
//! - **工具图片统一追加在整批 tool 结果之后**：图片只能随 user 消息投喂，插入中间会切断
//!   `assistant(tool_calls) → 连续 tool 结果` 的配对（上游直接 400）。
//!
//! 体积裁剪（`cap_tool_result_text` / `stored` 回写）也在本函数里，理由见
//! [`cap_tool_result_text`] 与 `inherited_stored` 的文档。

use super::*;
/// 阶段三中**单条工具**的落库 + 广播（`BlockDone` → `BlockPersisted`）。
///
/// 调用方按 `calls` 原始顺序逐条调用（传单元素切片）：工具一结束就落库并广播
/// `BlockDone`，所以 `elapsed_ms` / 计时停表的时刻只属于这条工具自己，
/// 不会跟着同批最慢的那条一起等（同批工具顺序执行，共用批次起点时快工具会显示
/// 成最慢那条的耗时——操作者截图里的 13.4s × 2）。
///
/// 也接受多元素切片（按 `calls` 顺序写库，保证历史重建时 tool 结果顺序与
/// assistant 声明的调用顺序一致）。**先落库，后广播**的顺序不可颠倒。
///
/// 工具图片不在这里追加：由整批结束后的 [`flush_tool_images`] 统一处理。
///
/// 返回 `false` 表示广播失败（DB 故障），调用方应以 error 收尾。
#[allow(clippy::too_many_arguments)]
pub(crate) fn persist_tool_results(
    state: &SharedState,
    session_id: &str,
    sink: &RunSink,
    calls: &[crate::model::llm::ToolCall],
    results: &[Option<serde_json::Value>],
    elapsed: &[u64],
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    pending_images: &mut Vec<(String, Vec<ImagePart>)>,
) -> bool {
    for (i, call) in calls.iter().enumerate() {
        let tool_name = call.function.name.clone();
        // `execute_tool_round` 保证每个槽位都填过（解析失败 / 门禁拒绝 / hook 拒绝 / 取消 /
        // 正常执行各写一次）；缺口是调用方不变量被破坏，此时伪造一条「工具执行结果缺失」
        // 只会把 bug 伪装成一次正常失败。
        let mut result_val = results[i]
            .clone()
            .expect("execute_tool_round 保证每个槽位已填");
        // 耗时注入结果 JSON（入库持久化），事件另带 elapsed_ms（实时显示）
        if let Some(obj) = result_val.as_object_mut() {
            obj.insert("duration_ms".into(), serde_json::json!(elapsed[i]));
        }
        // read_file 读取图片（模型支持图片输入）时结果带 `images`：把图片从工具结果文本中
        // 摘出（避免 base64 灌进 tool 结果导致 DB/文本爆炸），改由整批之后的 user 消息作多模态输入投喂。
        let tool_images: Vec<ImagePart> = result_val
            .as_object_mut()
            .and_then(|obj| obj.remove("images"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let result_json = serde_json::to_string_pretty(&result_val).unwrap_or_default();
        // 落盘路径的**两个来源**，优先级不可颠倒：
        //
        // 1. 本次裁剪刚落的盘（`capped_stored`）；
        // 2. 结果 JSON 里**已经带着**的路径——要么读取类工具在 `tools::mod::results_to_json`
        //    裁过并写过，要么工具自己给了完整副本（`run_command` 的完整 stdout）。
        //    这条路径不只是「报给模型看」：它同时是「**不要再裁一次**」的判据。
        //
        // 为什么必须先取它：工具已给出完整副本时，它的截断方向是按语义定的
        // （`run_command` 保「头 1000 + 尾 1000」，报错在尾部），而这一层只保头——
        // 二次裁会把尾部那半段正好切掉（实测：`FINAL_ERROR_MARKER` 消失）。
        let inherited = inherited_stored(&result_val);
        let (result_text, capped_stored) = if inherited.is_some() {
            (result_json, None)
        } else {
            cap_tool_result_text(result_json, &tool_name)
        };
        // 为什么必须回写进 JSON 再重出文本：`stored` 要**同时**出现在给模型的文本与入库
        // 的那份里，否则模型只能从人话提示里抠路径，而重开会话后连人话提示也可能被压缩掉。
        let stored = capped_stored.or(inherited);
        let result_text = match stored {
            Some(p) => {
                if let Some(obj) = result_val.as_object_mut() {
                    obj.insert("stored".into(), p.into());
                }
                serde_json::to_string_pretty(&result_val).unwrap_or(result_text)
            }
            None => result_text,
        };
        // **先落库，后广播**（顺序不可颠倒）。
        //
        // 为什么：`emit` 在 DB 故障时返回 false，调用方随即 `return None` 终止任务。
        // 旧顺序（广播 → 入库）下，广播失败时该轮 tool 结果**永远不入库**，而 assistant
        // 的 tool_calls 已在 `run_exec` 里落库 → DB 留下永久「有调用无结果」缺口，
        // 前端表现为工具卡停在无结论状态、重开会话只剩助手一句空声明。
        // 反转为「先入库再广播」后：DB 配对完整，广播失败只损失一次 UI 通知
        // （SSE 订阅端可从 DB 重放补齐），不会破坏历史。
        //
        // 原始 args 入库（不含注入的 cwd），刷新/重开会话后前端仍能显示命令摘要。
        // 工具结果行也带 Goal 三列（证据窗按 goalContext 过滤；目标三工具的结果由
        // evidence 层按工具名判为非证据）。
        let goal_ctx = crate::engine::goal::run_goal_context(state, session_id, sink.run_id());
        let tool_msg_id = match state.db.insert_message(
            session_id,
            NewMessage::tool_result(&call.id, &tool_name, &call.function.arguments, &result_text)
                .with_goal(goal_ctx.as_ref().map(|ctx| ctx.as_goal_context())),
        ) {
            Ok(m) => Some(m.id),
            Err(e) => {
                // 入库失败：内存 messages 仍回填，但 DB 会缺这一行 tool 结果，
                // 下次会话由 `heal_orphan_tool_calls` / `backfill_dangling_tool_results` 自愈；
                // 此处告警便于排查 DB 故障。
                tracing::error!(
                    call_id = %call.id,
                    tool = %tool_name,
                    "tool 结果入库失败（DB 故障？），下次会话将自愈游离消息: {e}"
                );
                None
            }
        };
        // 工具结果**只发 typed 一条**：`block_done.data` 已带 `call_id` / `tool` /
        // `result` / `elapsed_ms`，是 legacy `tool_result` 的超集（见 `event.rs` 文件头）。
        //
        // 顺序：`block_done` → `block_persisted`。前者说「内容已说完」，后者说「已成历史行」：
        // 前端收到后者才会把 live 卡换成 `rows` 里的那一行，两件事合并会让卡片在行进入
        // 历史快照之前就消失（内容闪一下再回来）。
        if !sink.emit(&ChatEvent::BlockDone {
            block_id: tool_block_id(sink.run_id(), &call.id),
            block_type: "tool".into(),
            status: if result_val.get("ok").and_then(|v| v.as_bool()) == Some(false) { "error".into() } else { "done".into() },
            data: serde_json::json!({"call_id": call.id, "tool": tool_name, "result": result_text, "elapsed_ms": elapsed[i]}),
            error: None,
        }) {
            return false; // DB 故障：以 error 收尾（结果已入库，配对完整）
        }
        // 工具卡已成历史行：前端据此摘掉 live 卡，改由 `rows` 渲染。
        // 入库失败（`tool_msg_id` 为 None）时不发——没有行可指，live 卡继续扮那一行。
        if let Some(id) = tool_msg_id {
            emit_block_persisted(sink, id, &[tool_block_id(sink.run_id(), &call.id)]);
        }
        messages.push(ChatMessage {
            role: "tool".into(),
            content: Some(result_text),
            tool_calls: None,
            tool_call_id: Some(call.id.clone()),
            images: Vec::new(),
            reasoning: None,
        });
        msg_ids.push(tool_msg_id);
        // 工具结果携带图片（read_file 读图 / 截图）：图片只能随 user 消息作多模态输入
        // 投喂（tool 角色消息不能带图），收集起来等整批 tool 结果入座后再追加。
        if !tool_images.is_empty() {
            pending_images.push((tool_name, tool_images));
        }
    }
    true
}

/// 整批工具结果入座**之后**再追加工具图片消息（顺序不可提前）。
///
/// 为什么不能在某条 tool 结果后就地追加：图片只能随 user 消息投喂，而
/// 「assistant(tool_calls) → 连续 tool 结果」必须配成连续块——并行批次里第 k 个调用
/// 返回图片时，就地追加会发出 `assistant(3 调用) → tool → tool → user(图片) → tool`，
/// 上游按块校验直接 400「tool calls and tool results do not match」（实测 2026-09-28：
/// 图片行落库 11ms 后的下一次请求即被拒，此后 12 次重试全败）。
///
/// 逐条落库并 push（与 tool 结果同序），保证 `msg_ids` 与 `messages` 仍严格等长；
/// 随后回收超出保留上限的工具图片（当场做，不等小时级维护）。
pub(crate) fn flush_tool_images(
    state: &SharedState,
    session_id: &str,
    run_id: &str,
    pending_images: Vec<(String, Vec<ImagePart>)>,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    if pending_images.is_empty() {
        return;
    }
    for (tool_name, tool_images) in pending_images {
        let note = format!("[工具 {tool_name} 返回图片，以下为图片内容]");
        // 工具图片消息属于这一轮（user 角色的多模态输入）；带 Goal 三列与其他目标轮消息一致。
        let goal_ctx = crate::engine::goal::run_goal_context(state, session_id, run_id);
        let img_msg_id = match state.db.insert_message(
            session_id,
            NewMessage {
                role: "user",
                content: Some(&note),
                images: Some(&serde_json::to_string(&tool_images).unwrap_or_default()),
                // 标成工具图片：这是它与用户上传的图**唯一**的结构化区别，
                // 保留上限据此只回收前者（用户上传的图丢了回不来）。
                kind: Some(crate::platform::db::TOOL_IMAGE_MESSAGE_KIND),
                goal: goal_ctx.as_ref().map(|ctx| ctx.as_goal_context()),
                ..NewMessage::default()
            },
        ) {
            Ok(m) => Some(m.id),
            Err(e) => {
                tracing::warn!(
                    session = %session_id,
                    tool = %tool_name,
                    "工具图片消息落库失败（本轮模型仍可见，刷新后将丢失）: {e:#}"
                );
                None
            }
        };
        messages.push(ChatMessage {
            role: "user".into(),
            content: Some(note),
            tool_calls: None,
            tool_call_id: None,
            images: tool_images,
            reasoning: None,
        });
        msg_ids.push(img_msg_id);
    }
    // 回收超出上限的工具图片（单张全屏截图 base64 实测约 4.98 MB）。
    // 当场做、不等小时级维护：一次连拍几十张的任务会先把库撑起来。
    if let Err(e) = state.db.prune_tool_images(session_id) {
        tracing::warn!(session = %session_id, "工具图片回收失败（下轮维护重试）: {e:#}");
    }
    // **内存历史也要跟上**：发给模型的是 `messages`，不是库。只回收库里而不清内存，
    // 本 run 剩下的每一轮仍然会带上全部历史截图（几十 MB 的请求体）。
    // 判据取自库里的 `kind`：`ChatMessage` 没有 kind，用正文前缀去认会在改文案时
    // 静默失效，还有把**用户上传**的图一起清掉的风险（那些不在这张表里，天然不会被波及）。
    match state.db.tool_image_states(session_id) {
        Ok(states) => {
            for (i, m) in messages.iter_mut().enumerate() {
                if m.images.is_empty() {
                    continue;
                }
                let Some(id) = msg_ids.get(i).copied().flatten() else {
                    continue;
                };
                if states.iter().any(|(sid, kept)| *sid == id && !*kept) {
                    m.images.clear();
                }
            }
        }
        Err(e) => {
            tracing::warn!(session = %session_id, "读取工具图片状态失败（本轮仍会带着已回收的旧图）: {e:#}")
        }
    }
}
