//! 生效工具预览的**唯一实现**——子代理类型预览端点使用它。
//!
//! # 它回答的问题
//!
//! 「这个子代理类型实际会下发哪些工具？被拦的又是被**哪一层**拦的？」
//!
//! 此前这个问题只能靠试。工具限制是**绝对白名单**，写错一项的后果是那个工具**静默消失**：
//! 模型只是说「我没有那个工具」，用户看不到任何报错。
//!
//! # 为什么必须有这个模块（而不是端点里各写一遍）
//!
//! 本仓已经踩过「同一个判定写两份，只有一份真的生效」的坑（项目级工具开关）。
//! 预览若自己拼候选集、自己写归因，它们的差异会在用户看不见的地方累积，
//! 而症状恰好是「预览说能用、实际不行」——最难归因的一类。
//!
//! 因此这里只做一件事：**调与真实运行完全相同的装配与裁定**。
//!
//! 候选集 = [`crate::agent::assemble_tool_defs`]（真实下发的**过滤前**全集）；
//! 裁定 = [`crate::tools::pipeline::Pipeline::check`]——与下发侧
//! `tool_catalog::apply_pipeline` 和执行侧 `agent::execute_tool_round` 是同一个实现。
//!
//! # 一条必须守住的纪律：绝不连接外部服务
//!
//! 这是**只读**预览，连一个外部进程都不该拉起。因此这里从不调用
//! `McpManager::ensure_eager_connected` / `PluginManager::ensure_all_connected`；
//! 未连接的来源在 `external_sources` 里如实标出状态。工具名只在握手之后的 `tools/list`
//! 里存在，所以未连接的来源**列不出具体工具名**——这不是缺陷，而是它让前端能区分
//! 「名字写错」（来源已连接、确凿不存在）与「核对不了」（来源没接上）的依据。

use crate::state::AppState;

/// 一次预览的归因结果。
pub struct Preview {
    /// 候选集规模（= 该 cwd 下**可能**被下发的全部工具，未过闸门）。
    pub candidates: usize,
    /// 放行项：`{name, group, source}`。
    pub allowed: Vec<serde_json::Value>,
    /// 拦截项：`{name, layer, reason}`。
    pub blocked: Vec<serde_json::Value>,
}

/// 一个工具全名属于哪条来源（`allowed` 每项的 `source`）。
fn tool_source(state: &AppState, name: &str) -> &'static str {
    if name.starts_with(crate::mcp::TOOL_PREFIX) {
        "mcp"
    } else if name.starts_with(crate::plugins::TOOL_PREFIX) {
        "plugin"
    } else if state.tools.is_dynamic_tool(name) {
        "dynamic"
    } else {
        "builtin"
    }
}

/// 归因一次「被拦」：是**哪一层**拦的。
///
/// 取值域只有两个（`workspace` / `agent_type`），因为它们正是用户下一步要改的东西：
/// 恢复工作区目录 vs 改这个子代理类型的 `tools`。`Pipeline::check` 先判工作区只读、
/// 再判类型白名单，因此**两层都拦时归给工作区**（先撞的那一层）。
fn blocked_layer(cwd: &str, name: &str) -> &'static str {
    if !crate::workspaces::dir_exists(cwd) && crate::tools::pipeline::MUTATING_TOOLS.contains(&name)
    {
        "workspace"
    } else {
        "agent_type"
    }
}

/// 跑一次预览：装配候选集，逐名归因。
///
/// 入参必须与**真实运行**给出的完全一致，否则预览就是在描述另一件事：
/// - `allow_subagents`：主任务传 `true`；**子代理恒传 `false`**（限深 1）。
/// - `round`：该 run 属于目标的哪个阶段（`GoalRound`）。
/// - `tool_limit`：子代理类型自己的 `tools`（空 = 不限制，见 [`crate::agents::Agent::restriction`]）。
pub async fn preview(
    state: &AppState,
    cwd: &str,
    allow_subagents: bool,
    round: crate::goal::GoalRound,
    tool_limit: Option<&[String]>,
) -> Preview {
    let injected = crate::tool_catalog::injected_names(round);
    let (mut candidates, _skills, _commands) =
        crate::agent::assemble_tool_defs(state, cwd, allow_subagents).await;
    // 注入项进候选集的条件与真实下发**完全一致**（过滤之后注入），
    // 否则预览会少列两个目标轮里真的会下发的工具。
    crate::tool_catalog::inject_goal_defs(&mut candidates, round);
    let pipeline = crate::tools::pipeline::Pipeline::new(cwd, &injected, tool_limit);
    let mut allowed: Vec<serde_json::Value> = Vec::new();
    let mut blocked: Vec<serde_json::Value> = Vec::new();
    for d in &candidates {
        let decision = pipeline.check(&d.name, &d.name);
        if decision.allowed() {
            allowed.push(serde_json::json!({
                "name": d.name,
                "group": crate::tool_catalog::group_of(&d.name),
                "source": tool_source(state, &d.name),
            }));
        } else {
            blocked.push(serde_json::json!({
                "name": d.name,
                "layer": blocked_layer(cwd, &d.name),
                "reason": decision.reason.unwrap_or_default(),
            }));
        }
    }
    // 确定性输出：候选集来自多个来源，顺序不稳定。
    let by_name = |a: &serde_json::Value, b: &serde_json::Value| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    };
    allowed.sort_by(by_name);
    blocked.sort_by(by_name);
    Preview {
        candidates: candidates.len(),
        allowed,
        blocked,
    }
}

/// `counts` 段（界面按它算结论，不自己重算）。
pub fn counts(p: &Preview) -> serde_json::Value {
    serde_json::json!({
        "candidates": p.candidates,
        "allowed": p.allowed.len(),
        "blocked": p.blocked.len(),
    })
}

/// 外部来源状态（**只读**，不连接——见模块文档）。
pub async fn external_sources(state: &AppState) -> serde_json::Value {
    serde_json::json!({
        "mcp": state.mcp.status().await,
        "plugins": state.plugins.status().await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每种来源都有稳定的 `source` 取值（界面按它分组/标注）。
    ///
    /// 反向对照：把 `tool_source` 里 MCP 那一段删掉，`mcp` 会掉进 `builtin` 兜底，本用例即红。
    #[test]
    fn 来源分类覆盖四类且互不重叠() {
        let (state, dir) = crate::test_support::state("tool-preview-source");
        assert_eq!(tool_source(&state, "read_file"), "builtin");
        assert_eq!(
            tool_source(&state, &format!("{}gh__x", crate::mcp::TOOL_PREFIX)),
            "mcp"
        );
        assert_eq!(
            tool_source(&state, &format!("{}p__x", crate::plugins::TOOL_PREFIX)),
            "plugin"
        );
        state
            .tools
            .register_dynamic_tool(common::ToolDef {
                name: "dyn_probe".into(),
                description: "d".into(),
                parameters: serde_json::json!({"type": "object"}),
            })
            .expect("注册动态工具应成功");
        assert_eq!(tool_source(&state, "dyn_probe"), "dynamic");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 工作区不存在时写类归 `workspace`；其余（被类型白名单拦）归 `agent_type`。
    #[test]
    fn 拦截层按工作区与类型白名单归因() {
        let missing = "Z:/__coder_preview_不存在的工作区__";
        assert_eq!(blocked_layer(missing, "write_file"), "workspace");
        assert_eq!(blocked_layer(missing, "read_file"), "agent_type");

        let existing = std::env::temp_dir();
        let cwd = existing.to_string_lossy();
        assert_eq!(blocked_layer(&cwd, "write_file"), "agent_type");
    }

    /// `counts` 的三项必须自洽：放行 + 拦截 = 候选。
    #[test]
    fn counts三项自洽() {
        let p = Preview {
            candidates: 5,
            allowed: vec![serde_json::json!({"name": "a"})],
            blocked: vec![
                serde_json::json!({"name": "b"}),
                serde_json::json!({"name": "c"}),
            ],
        };
        let c = counts(&p);
        assert_eq!(c["candidates"], 5);
        assert_eq!(c["allowed"], 1);
        assert_eq!(c["blocked"], 2);
    }
}
