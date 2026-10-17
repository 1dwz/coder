//! 工具调用序列的自愈：把「上游会 400 拒收」的历史修成合法块。
//!
//! ## 为什么单独成模块
//!
//! 这四条原先住在 `agent/mod.rs`（3580 行）里，但它们**只操作 `Vec<ChatMessage>`**：
//! 不碰 `AppState`、不碰 DB、不碰 LLM 客户端。抽出来之后，「历史消息怎么修」这件事
//! 有一个能一眼读完的落点，而不是散在 agent 执行循环的两千行之间。
//!
//! ## 上游的硬约束
//!
//! 请求里 `assistant(tool_calls)` 之后必须紧跟**每一条**调用的 `tool` 结果：
//! 缺一条 → 400 `tool calls and tool results do not match`；多一条无前置声明的
//! `tool` → 同样被拒。历史里这两种破损的来源是真实的：
//!
//! - **缺结果**：assistant 先入库、工具结果后入库，中途客户端断开 / 进程被杀 →
//!   孤儿 assistant（写入侧由 `backfill_dangling_tool_results` 兜底，读取侧由本模块兜底）。
//! - **游离 tool**：结果行在、声明它的 assistant 行被压缩取代或错删。
//! - **夹在中间的非 tool 消息**（2026-09-28 实测）：工具图片原先「就地追加」在产出它的
//!   tool 结果后，并行批次发出的序列是
//!   `assistant(3 调用) → tool → tool → user(图片) → tool`，上游按块校验即 400。
//!   写入侧已改为整批结果之后统一追加；本模块修**库里已经写坏**的历史。
//!
//! ## 两条不变量
//!
//! ① `messages` 与 `ids` **严格等长**（`ids[i]` 是 `messages[i]` 的 DB 行 id，
//!    `None` = 占位/临时/system）。所有增删必须同步改两处，否则后续按位置对 id 的逻辑全部错位。
//! ② **只修内存、不写回 DB**：DB 保留原始历史，每次重建都重新自愈一次，幂等安全。

use crate::llm::ChatMessage;

/// 读取侧归位：把夹在工具块中间的非 tool 消息（历史遗留的「工具图片」user 消息）移到
/// 本块最后一条 tool 结果之后，恢复「assistant(tool_calls) → 连续 tool 结果」的配对。
///
/// 不先归位的话，[`heal_orphan_tool_calls`] 会把夹层当块边界——给尚未返回的调用补插
/// 「结果缺失」占位，并把其后**真实的** tool 结果当游离消息删掉，模型永久丢失该结果。
///
/// 只后移「其后还有本块 tool 结果」的夹层；块尾消息（调用已全部满足，或其后不再有 tool
/// 结果）原地不动，真正的孤儿仍交给 [`heal_orphan_tool_calls`] 处理。
pub(crate) fn hoist_tool_block_interlopers(
    messages: &mut Vec<ChatMessage>,
    ids: &mut Vec<Option<i64>>,
) {
    // 不变量 ①：messages 与 ids 严格等长
    debug_assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");
    let mut i = 0usize;
    while i < messages.len() {
        let mut pending: Vec<String> = match messages[i].tool_calls.as_ref() {
            Some(cs) if messages[i].role == "assistant" && !cs.is_empty() => {
                cs.iter().map(|c| c.id.clone()).collect()
            }
            _ => {
                i += 1;
                continue;
            }
        };
        let mut last_tool: Option<usize> = None;
        let mut interlopers: Vec<usize> = Vec::new();
        let mut j = i + 1;
        while j < messages.len() && !pending.is_empty() {
            match messages[j].role.as_str() {
                "assistant" | "system" => break,
                "tool" => {
                    if let Some(id) = messages[j].tool_call_id.as_deref() {
                        pending.retain(|x| x != id);
                    }
                    last_tool = Some(j);
                    j += 1;
                }
                _ => {
                    interlopers.push(j);
                    j += 1;
                }
            }
        }
        let to_move: Vec<usize> = match last_tool {
            Some(lt) => interlopers.into_iter().filter(|&k| k < lt).collect(),
            None => Vec::new(),
        };
        if to_move.is_empty() {
            // 无夹层：既有序列已经是连续块（或中断块，交给 heal 处理缺失结果）
            i += 1;
            continue;
        }
        // 从后往前摘出夹层（按住下标删除不会串位），再按原相对顺序插到本块最后一条 tool 结果之后。
        // 夹层均取自 last_tool 之前：删除后它前移 to_move.len() 位，插入点即其后一位。
        let mut moved: Vec<(ChatMessage, Option<i64>)> = Vec::with_capacity(to_move.len());
        for &k in to_move.iter().rev() {
            let m = messages.remove(k);
            let id = ids.remove(k);
            moved.push((m, id));
        }
        moved.reverse();
        let insert_at = last_tool.expect("to_move 非空必有 last_tool") - to_move.len() + 1;
        for (offset, (m, id)) in moved.into_iter().enumerate() {
            messages.insert(insert_at + offset, m);
            ids.insert(insert_at + offset, id);
        }
        tracing::warn!(
            moved = to_move.len(),
            "修复历史：夹在工具块中间的非 tool 消息已移到本块 tool 结果之后（配对被切断会被上游 400 拒收）"
        );
        i = insert_at + to_move.len();
    }
}

/// 读取侧自愈：修复历史中「有 tool_calls 无对应 tool 结果」的孤儿消息序列。
///
/// 处理策略（原地修改，保持角色顺序）：
/// 1. 遍历 assistant 消息，收集其 tool_calls 中所有 call_id；
/// 2. 后续出现的 tool 消息若 call_id 已声明则正常保留；
/// 3. 直到下一条 user/assistant 边界，若有声明了调用却无结果的 call_id（历史中断），
///    在边界处补插占位 tool 消息——**保留 assistant.tool_calls 与已有结果**，只补缺失项，
///    保证配对完整（不剥离 tool_calls，否则已入库的正常结果会反过来变成游离消息）；
/// 4. 无前置声明的游离 tool 消息（call_id 为空或从未声明）→ 删除。
///
/// 仅修复内存中的消息序列，不写回 DB（不变量 ②）。
pub(crate) fn heal_orphan_tool_calls(messages: &mut Vec<ChatMessage>, ids: &mut Vec<Option<i64>>) {
    // 不变量 ①：messages 与 ids 严格等长
    debug_assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");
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
                        ids.remove(i);
                    }
                }
            }
            "assistant" => {
                // 进入新组前：上一组声明过但结果缺失的调用，在边界处补插占位结果
                if !pending.is_empty() {
                    splice_placeholders(messages, ids, &mut i, &pending);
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
                    splice_placeholders(messages, ids, &mut i, &pending);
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
        // 占位消息不入库 → id 全为 None
        ids.extend(std::iter::repeat_n(None, placeholders.len()));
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
                    let ok = m
                        .tool_call_id
                        .as_deref()
                        .is_some_and(|id| declared.contains(id));
                    assert!(ok, "自愈后仍有游离 tool 消息: {:?}", m.tool_call_id);
                }
                _ => {}
            }
        }
    }
}

/// 在 `index` 处（当前边界消息之前）补插缺失调用 id 的占位 tool 消息，
/// 并推进 `index` 越过插入内容。
pub(crate) fn splice_placeholders(
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    index: &mut usize,
    ids: &[String],
) {
    if ids.is_empty() {
        return;
    }
    let placeholders = build_placeholders(ids);
    tracing::warn!(
        missing = %ids.join(","),
        placeholder_count = placeholders.len(),
        "修复孤儿 assistant：为缺失的工具调用在消息边界补插占位结果"
    );
    msg_ids.splice(
        *index..*index,
        std::iter::repeat_n(None, placeholders.len()),
    );
    messages.splice(*index..*index, placeholders);
    *index += ids.len();
}

/// 为缺失的 call_id 构造占位 tool 消息（带原 call_id，上游配对校验可通过）。
pub(crate) fn build_placeholders(ids: &[String]) -> Vec<ChatMessage> {
    ids.iter()
        .map(|id| ChatMessage {
            role: "tool".into(),
            content: Some(format!(
                "[工具结果缺失（历史中断，客户端曾断开或进程终止）：调用 {id} 无返回结果，由客户端自愈时补插占位]"
            )),
            tool_calls: None,
            tool_call_id: Some(id.clone()),
            images: Vec::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    /// 防复发：这四条实现必须留在本模块，`agent/mod.rs` 不得再长出本地副本。
    ///
    /// 判据沿用 `tool_catalog.rs` 的同一手法（`include_str!` 读源码 + 断言定义不存在）。
    #[test]
    fn 实现不得在_agent_里长出副本() {
        let agent = include_str!("mod.rs");
        for f in [
            "fn hoist_tool_block_interlopers(",
            "fn heal_orphan_tool_calls(",
            "fn splice_placeholders(",
            "fn build_placeholders(",
        ] {
            assert!(
                !agent.contains(f),
                "agent/mod.rs 里又出现了本地方案 {f} —— 它只该有一处实现（本文件）"
            );
        }
        // 正向：调用点与既有测试都必须真的走新模块
        assert!(
            agent.contains(
                "use tool_calls::{heal_orphan_tool_calls, hoist_tool_block_interlopers};"
            ),
            "agent/mod.rs 必须从新模块导入（只抽出不接线 = 白抽）"
        );
        let tests = include_str!("tests.rs");
        assert!(
            tests.contains("heal_orphan_tool_calls(")
                && tests.contains("hoist_tool_block_interlopers("),
            "既有回归用例必须仍覆盖这两条（搬走后测试也得跟上）"
        );
    }
}
