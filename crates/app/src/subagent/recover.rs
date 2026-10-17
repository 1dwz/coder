//! 子代理结果回填：把历史里**声明过但缺失**的 `spawn_subagent` 结果补回落库。
//!
//! ## 为什么单独成模块
//!
//! 这段原先住在 `agent/mod.rs`（3655 行）里，但它与 agent 执行循环无关：
//! 它是「历史重建时修补一次数据」的纯搬运——入参是消息数组，出参是改过的数组。
//! 抽出来后它与 [`crate::subagent::recover_tool_result`]（真正读库取结果的实现）同住一层，
//! 「谁负责恢复子代理结果」不再需要跨 3000 行去找。
//!
//! ## 两个容易写错的地方
//!
//! ① **插入点不能固定 `assistant + 1`**：旧实现那样写，同一 assistant 的多条子任务会
//!    **倒序**，且只处理历史里第一条 `spawn_subagent`，后续轮次全部漏恢复。
//!    正确做法是跳过这条 assistant 之后**连续的 tool 结果行**，再按声明顺序逐个插入
//!    （见下方 `insert_at` 的推进）。
//! ② **已有结果的不要覆盖**：唯一例外是「误标的中断占位」（内容含「工具结果缺失」）——
//!    那是 panic / 进程重启留下的假结果，必须换成真实结果并回写库；
//!    真结果已在时跳过，覆盖会把真实输出弄丢。

use crate::agent::resolve_builtin_tool;
use crate::llm::ChatMessage;
use crate::state::AppState;

/// 把历史里声明过、但结果缺失的 `spawn_subagent` 调用，用落库的子代理结果补齐。
///
/// `messages` / `ids` 必须**等长同步改**：`ids` 是 messages 对应的 DB 行 id
/// （新补的占位行没有 id，插 `None`）。两者不同步会让后续按位置对 id 的逻辑错位。
pub(crate) fn recover_subagent_results(
    state: &AppState,
    session_id: &str,
    parent_run_id: &str,
    messages: &mut Vec<ChatMessage>,
    ids: &mut Vec<Option<i64>>,
) {
    let mut i = 0usize;
    while i < messages.len() {
        if messages[i].role != "assistant" {
            i += 1;
            continue;
        }
        let Some(calls) = messages[i].tool_calls.clone() else {
            i += 1;
            continue;
        };
        let sub_calls: Vec<_> = calls
            .into_iter()
            .filter(|c| resolve_builtin_tool(&c.function.name) == Some(crate::subagent::TOOL_NAME))
            .collect();
        if sub_calls.is_empty() {
            i += 1;
            continue;
        }

        // 插入点：本条 assistant 之后、其连续 tool 结果之后（见模块注释 ①）。
        let mut insert_at = i + 1;
        while insert_at < messages.len() && messages[insert_at].role == "tool" {
            insert_at += 1;
        }

        for call in sub_calls {
            let Ok(Some(result)) =
                crate::subagent::recover_tool_result(&state.db, parent_run_id, &call.id)
            else {
                continue;
            };
            let text = serde_json::to_string_pretty(&result).unwrap_or_default();

            if let Some(pos) = messages.iter().position(|m| {
                m.role == "tool" && m.tool_call_id.as_deref() == Some(call.id.as_str())
            }) {
                // 已有结果：只有「误标的中断占位」才换掉（见模块注释 ②）。
                let is_placeholder = messages[pos]
                    .content
                    .as_deref()
                    .is_some_and(|s| s.contains("工具结果缺失"));
                if is_placeholder {
                    messages[pos].content = Some(text.clone());
                    if let Err(e) = state
                        .db
                        .update_tool_result_text(session_id, &call.id, &text)
                    {
                        tracing::warn!(
                            call_id = %call.id,
                            "回写恢复的子代理结果失败: {e:#}"
                        );
                    }
                }
                continue;
            }

            messages.insert(
                insert_at,
                ChatMessage {
                    role: "tool".into(),
                    content: Some(text),
                    tool_calls: None,
                    tool_call_id: Some(call.id),
                    images: Vec::new(),
                },
            );
            ids.insert(insert_at, None);
            insert_at += 1;
        }
        i = insert_at;
    }
}

#[cfg(test)]
mod tests {
    /// 防复发：实现必须留在本模块，`agent/mod.rs` 不得再长出本地副本。
    ///
    /// 判据沿用 `tool_catalog.rs` 的同一手法（`include_str!` 读源码 + 断言定义不存在）：
    /// 抽走之后最可能的退化形态是「有人照着旧印象在 agent 里再写一份」——
    /// 那份不会有任何症状，直到两处的「插入点/占位覆盖」判据分叉。
    #[test]
    fn 实现不得在_agent_里长出副本() {
        for (name, src) in [
            ("agent/mod.rs", include_str!("../agent/mod.rs")),
            ("agent/tests.rs", include_str!("../agent/tests.rs")),
        ] {
            assert!(
                !src.contains("fn recover_subagent_results("),
                "{name} 里又出现了本地方案 fn recover_subagent_results( —— \
                 它只该有一处实现（本文件），请改调 crate::subagent::recover::recover_subagent_results"
            );
        }
        // 正向：调用点必须真的走新模块（否则函数抽出来了却没人用）
        let agent = include_str!("../agent/mod.rs");
        assert!(
            agent.contains("use crate::subagent::recover::recover_subagent_results;"),
            "agent/mod.rs 必须从新模块导入（只抽出不接线 = 白抽）"
        );
    }
}
