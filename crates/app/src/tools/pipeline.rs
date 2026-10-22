//! 工具执行流水线的门禁：**装配期**（下发哪些工具）与**执行期**（允许不允许跑）
//! 共用同一份判据。
//!
//! 为什么必须共用（血的教训）：这两个阶段原先各写一份判定——装配期在 `tool_catalog::apply_*`，
//! 执行期在 `agent::execute_tool_round` 的 `verdict` 闭包。任何一处漏改都会留下
//! 「不下发但照样执行」或「下发却执行报错」的旁路，而症状都不报错、极难归因。
//! 现在两边都调 [`Pipeline::check`]，改判据只改一处。
//!
//! # 两条轴
//!
//! 1. **工作区缺失 ⇒ 只读**：工作目录被删除/改名/盘未挂载时，写类工具与命令执行一律拒绝
//!    （判据唯一实现在 [`crate::workspaces::dir_exists`]）。这是宿主的安全回退，不是用户可选的模式。
//! 2. **子代理类型自己的 `tools`**（`tool_limit`，主任务为 `None`）：白名单，名单外既不下发
//!    也不执行；协议工具（`update_plan` / `finish_task`）不受它约束。
//!
//! 两条轴在同一个 [`Pipeline::check`] 里求交，拒绝文案**说清是哪一层拦的**——
//! 「工作区不存在」与「你这种子代理类型不让用」的下一步动作完全不同。
//!
//! 历史：模式 roster / read_only / `external` 这套第三、第四条轴已随单系统改造删除；
//! `.coder/tools.json` 项目级工具开关更早已删除。不要再引入「又一个装配期过滤器」。

/// 「会改变本机状态」的内置工具名（唯一清单）。
///
/// 只列**内置工具的规范名**：外部工具一律带命名空间前缀（`mcp__server__tool` / `ex__插件__工具`），
/// 而 `tool_catalog` 已保证外部工具不得占用内置名（影子检测），因此命中的一定是宿主自己实现的
/// 那个工具——不存在「远端工具恰好叫 write_file」这种绕过口。
///
/// 判据用白名单而不是黑名单：新加的内置工具默认按**只读**归类，但
/// `内置工具全部被显式分类` 测试会遍历全部内置工具名，漏分类即红。
pub const MUTATING_TOOLS: &[&str] = &[
    "write_file",
    "edit_file",
    "run_command",
    "run_background",
    "kill_task",
    "mcp_reconnect",
];

/// 一次门禁裁定。
#[derive(Debug, Clone)]
pub struct GateDecision {
    /// 归一化后的规范名（拒绝文案按它生成）。
    pub canonical: String,
    /// `None` = 放行；`Some(reason)` = 拒绝及人读原因。
    pub reason: Option<String>,
}

impl GateDecision {
    /// 是否放行。
    pub fn allowed(&self) -> bool {
        self.reason.is_none()
    }
}

/// 门禁：工作区存在性 + 子代理类型白名单。
pub struct Pipeline<'a> {
    /// 工作区根（判 `dir_exists` 用）。
    cwd: &'a str,
    /// 本 run **注入**的工具名（普通对话为空；目标轮 = `finish_goal` / `get_goal_status`）。
    ///
    /// 注入项**不受任何白名单管辖**（子代理类型 `tools` 不裁它们）——不是因为「协议工具要豁免」，
    /// 而是因为它们**不在白名单管辖的集合里**：组装侧由 `tool_catalog::inject_goal_defs`
    /// 在过滤之后放进 `defs`，本字段只是让执行期认得出同一个集合。
    injected: &'a [String],
    /// 额外的工具白名单（`None` = 不额外限制）。唯一来源是**子代理类型自己的 `tools`**。
    tool_limit: Option<&'a [String]>,
}

impl<'a> Pipeline<'a> {
    pub fn new(cwd: &'a str, injected: &'a [String], tool_limit: Option<&'a [String]>) -> Self {
        Self {
            cwd,
            injected,
            tool_limit,
        }
    }

    /// 本名是否属于本次**注入**的集合。
    fn is_injected(&self, canonical: &str) -> bool {
        self.injected.iter().any(|n| n == canonical)
    }

    /// 工作区目录是否不存在（⇒ 写类工具一律拒绝）。
    fn workspace_read_only(&self) -> bool {
        !crate::workspaces::dir_exists(self.cwd)
    }

    /// 裁定一次调用（或一个待下发的定义）。
    pub fn check(&self, canonical: &str, _raw: &str) -> GateDecision {
        if self.is_injected(canonical) {
            return GateDecision {
                canonical: canonical.to_string(),
                reason: None,
            };
        }

        if self.workspace_read_only() && MUTATING_TOOLS.contains(&canonical) {
            return GateDecision {
                canonical: canonical.to_string(),
                reason: Some(format!(
                    "不允许调用 {canonical}：本会话的工作目录不存在（被删除、改名，或所在盘未挂载），\
                     本次任务已被强制为只读。请改用读类工具；需要落地改动时，先恢复工作区目录，\
                     再由用户新开会话提交任务"
                )),
            };
        }

        // 子代理类型白名单。协议工具不受本层约束：类型白名单回答「这个类型能对外部世界做什么」，
        // 而 `update_plan` / `finish_task` 只是本轮的协议动作（一个写库、一个声明收尾）。
        if let Some(limit) = self.tool_limit {
            if !crate::tool_catalog::is_protocol(canonical) {
                let allowed = limit
                    .iter()
                    .any(|p| crate::tools::restriction::pattern_matches(p, canonical));
                if !allowed {
                    return GateDecision {
                        canonical: canonical.to_string(),
                        reason: Some(format!(
                            "不允许调用 {canonical}：它不在本子代理类型的工具白名单里（白名单：{}）。\
                             需要这个能力请换一个放行了该工具的子代理类型，或由用户调整该类型的 tools",
                            limit.join("、")
                        )),
                    };
                }
            }
        }

        GateDecision {
            canonical: canonical.to_string(),
            reason: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 无注入项的空切片：普通对话（非目标轮）的工具集里没有任何注入工具。
    const NONE: &[String] = &[];

    fn existing_dir() -> String {
        std::env::temp_dir().to_string_lossy().to_string()
    }

    fn missing_dir() -> String {
        "Z:/__coder_pipeline_不存在的工作区__".to_string()
    }

    #[test]
    fn 工作区存在时默认放行一切() {
        let cwd = existing_dir();
        let p = Pipeline::new(&cwd, NONE, None);
        assert!(p.check("write_file", "write_file").allowed());
        assert!(p.check("run_command", "run_command").allowed());
        assert!(p.check("mcp__x__y", "mcp__x__y").allowed());
    }

    #[test]
    fn 工作区不存在时拒绝写类但放行读类与外部工具() {
        let cwd = missing_dir();
        let p = Pipeline::new(&cwd, NONE, None);
        for name in MUTATING_TOOLS {
            assert!(
                !p.check(name, name).allowed(),
                "工作区不存在时必须拒绝 {name}"
            );
        }
        for name in [
            "read_file",
            "list_dir",
            "search_code",
            "update_plan",
            "finish_task",
            "ask_user_question",
            "spawn_subagent",
            "mcp__github__search_code",
        ] {
            assert!(
                p.check(name, name).allowed(),
                "工作区只读不得误伤读类/协议/外部工具: {name}"
            );
        }
    }

    /// **协议工具不受子代理类型白名单约束**。
    ///
    /// 反向对照：把 `check` 里的 `is_protocol` 判断删掉，本用例即红。
    #[test]
    fn 协议工具不受子代理类型白名单约束() {
        let limit: Vec<String> = ["read_file", "list_dir", "search_code"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let cwd = existing_dir();
        let p = Pipeline::new(&cwd, NONE, Some(&limit));
        for proto in crate::tool_catalog::protocol_names() {
            assert!(
                p.check(&proto, &proto).allowed(),
                "协议工具 {proto} 不得被类型白名单裁掉"
            );
        }
        assert!(!p.check("write_file", "write_file").allowed());
        assert!(!p.check("search_code_x", "search_code_x").allowed());
        assert!(p.check("read_file", "read_file").allowed());
        assert!(!p.check("mcp__github__x", "mcp__github__x").allowed());
    }

    /// 注入项不受**类型白名单**与**工作区只读**任何一层管辖：
    /// 目标轮里 `finish_goal` 必须可用，否则目标永远结束不了。
    ///
    /// 反向对照：把 `injected` 恒传 [`NONE`]，第一段即红。
    #[test]
    fn 注入项不受白名单管辖() {
        let limit: Vec<String> = ["read_file", "list_dir"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let injected = crate::tool_catalog::injected_names(crate::goal::GoalRound::Execute);
        let cwd = missing_dir();
        let g = Pipeline::new(&cwd, &injected, Some(&limit));
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                g.check(&name, &name).allowed(),
                "目标轮里 {name} 必须可用（注入项不受白名单/只读约束）"
            );
        }
        assert!(!g.check("write_file", "write_file").allowed());
        assert!(g.check("read_file", "read_file").allowed());
    }

    /// 拒绝文案必须说清是**哪一层**拦的，且点出工具名。
    #[test]
    fn 拒绝文案可读且含工具名() {
        let cwd = missing_dir();
        let p = Pipeline::new(&cwd, NONE, None);
        let reason = p.check("write_file", "write_file").reason.unwrap();
        assert!(reason.contains("write_file"), "{reason}");
        assert!(reason.contains("工作目录不存在"), "{reason}");

        let limit: Vec<String> = vec!["read_file".into()];
        let cwd = existing_dir();
        let q = Pipeline::new(&cwd, NONE, Some(&limit));
        let reason = q.check("write_file", "write_file").reason.unwrap();
        assert!(reason.contains("子代理类型"), "{reason}");
        assert!(reason.contains("write_file"), "{reason}");
    }

    /// 反向护栏：新加内置工具时必须显式归类，否则工作区只读会悄悄放行一个写工具。
    #[test]
    fn 内置工具全部被显式分类() {
        let known = |n: &str| {
            matches!(
                n,
                "read_file"
                    | "list_dir"
                    | "search_code"
                    | "write_file"
                    | "edit_file"
                    | "run_command"
                    | "run_background"
                    | "wait_task"
                    | "get_task_output"
                    | "kill_task"
                    | "ask_user_question"
            )
        };
        for name in crate::tools::BuiltinTools::builtin_tool_names() {
            assert!(
                known(&name),
                "内置工具未归类，请补进 MUTATING_TOOLS 判据: {name}"
            );
        }
    }
}
