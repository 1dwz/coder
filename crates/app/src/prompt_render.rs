//! 系统提示词模板渲染：**只做两处占位符替换**。
//!
//! # 设计
//!
//! 每个模式 / 子代理类型对应一份**完整、自足**的提示词模板：
//! - 内置：`crates/app/resources/prompt/mode/{default,minimal,plan}.md`、`agent/{general,explore}.md`；
//! - 自定义：`<工作区>/.coder/modes/<名>/mode.md` 正文、`.coder/agents/<名>.md` 正文。
//!
//! 宿主**不做分节拼接**——只把模板里的两个占位符替换成运行时内容：
//! - [`ENV_PLACEHOLDER`] `{{env}}`：工作目录 + 操作系统/架构；
//! - [`PROJECT_CONTEXT_PLACEHOLDER`] `{{project_context}}`：AGENTS.md + 内置规则 + 工作区规则。
//!
//! 因此「模式 = 一个独立智能体」：改动行为 = 改那一份模板，不存在跨文件拼装。
//!
//! **无解析器、无 include 引擎、无嵌套**——只 `str::replace`，编译期 `include_str!` 内嵌。

/// 环境占位符。
pub const ENV_PLACEHOLDER: &str = "{{env}}";
/// 项目上下文占位符。
pub const PROJECT_CONTEXT_PLACEHOLDER: &str = "{{project_context}}";

/// 生成 `{{env}}` 的替换文本：工作目录（反斜杠归一为正斜杠）+ 操作系统/架构。
///
/// **刻意不含当前时间**：分钟级时间戳会让系统提示词每分钟变化一次，击穿上游 KV cache 前缀复用。
pub fn env_text(cwd: &str) -> String {
    let cwd = cwd.trim().replace('\\', "/");
    format!(
        "- 工作目录：{cwd}\n- 操作系统：{} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// 把模板中的 [`ENV_PLACEHOLDER`] 与 [`PROJECT_CONTEXT_PLACEHOLDER`] 替换为实际内容。
///
/// 模板不含某占位符时该处原样保留（自定义模式可选择不注入环境/项目上下文）。
/// 结果去首尾空白，保证同一输入逐字节稳定。
pub fn fill(template: &str, env: &str, project_context: &str) -> String {
    template
        .replace(ENV_PLACEHOLDER, env)
        .replace(PROJECT_CONTEXT_PLACEHOLDER, project_context)
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 替换两个占位符() {
        let t =
            "<instructions>\n你是谁\n{{env}}\n# 项目上下文\n{{project_context}}\n</instructions>";
        let out = fill(t, "- 工作目录：D:/w", "规则内容");
        assert!(out.contains("- 工作目录：D:/w"));
        assert!(out.contains("规则内容"));
        assert!(!out.contains("{{env}}"));
        assert!(!out.contains("{{project_context}}"));
    }

    #[test]
    fn 缺占位符不改动() {
        let t = "<instructions>\n没有占位符的正文\n</instructions>";
        let out = fill(t, "env", "ctx");
        assert!(!out.contains("env"));
        assert!(!out.contains("ctx"));
        assert!(out.contains("没有占位符的正文"));
    }

    #[test]
    fn 环境文本无反斜杠无时间词() {
        let env = env_text("D:\\MyFiles\\proj");
        assert!(env.contains("D:/MyFiles/proj"));
        assert!(!env.contains('\\'));
        for bad in ["当前时间", "今天", "20"] {
            assert!(!env.contains(bad), "环境文本不得含时间词: {bad}");
        }
    }

    #[test]
    fn 同一输入逐字节稳定() {
        let t = "{{env}}\n{{project_context}}";
        assert_eq!(fill(t, "e", "c"), fill(t, "e", "c"));
    }

    /// 全部内置提示词与内置规则模板清单（名称 + 正文）。
    fn builtin_templates() -> Vec<(&'static str, &'static str)> {
        vec![
            (
                "mode/default",
                include_str!("../resources/prompt/mode/default.md"),
            ),
            (
                "mode/minimal",
                include_str!("../resources/prompt/mode/minimal.md"),
            ),
            (
                "mode/plan",
                include_str!("../resources/prompt/mode/plan.md"),
            ),
            (
                "agent/general",
                include_str!("../resources/prompt/agent/general.md"),
            ),
            (
                "agent/explore",
                include_str!("../resources/prompt/agent/explore.md"),
            ),
            (
                "rules/working-principles",
                include_str!("../resources/rules/working-principles.md"),
            ),
            (
                "rules/engineering-facts",
                include_str!("../resources/rules/engineering-facts.md"),
            ),
            (
                "rules/tool-discipline",
                include_str!("../resources/rules/tool-discipline.md"),
            ),
            (
                "rules/rule-maintenance",
                include_str!("../resources/rules/rule-maintenance.md"),
            ),
            (
                "rules/how-to-write-mode",
                include_str!("../resources/rules/how-to-write-mode.md"),
            ),
            (
                "rules/how-to-write-agent",
                include_str!("../resources/rules/how-to-write-agent.md"),
            ),
        ]
    }

    /// 硬红线（取代旧 `system_instruction` 的四节护栏）：内置模板与规则均非空、无反斜杠、无时间词。
    #[test]
    fn 内置模板与规则无红线() {
        for (name, body) in builtin_templates() {
            assert!(!body.trim().is_empty(), "{name} 不得为空");
            assert!(
                !body.contains('\\'),
                "{name} 含反斜杠——Windows 路径一律写正斜杠"
            );
            for bad in ["当前时间", "今天", "2024-", "2025-", "2026-"] {
                assert!(!body.contains(bad), "{name} 不得含时间词: {bad}");
            }
        }
    }

    /// 三个内置模式提示词都必须含两个占位符（否则环境 / 项目上下文无法注入）。
    #[test]
    fn 内置模式提示词含占位符() {
        for (name, body) in [
            (
                "default",
                include_str!("../resources/prompt/mode/default.md"),
            ),
            (
                "minimal",
                include_str!("../resources/prompt/mode/minimal.md"),
            ),
            ("plan", include_str!("../resources/prompt/mode/plan.md")),
        ] {
            assert!(body.contains(ENV_PLACEHOLDER), "{name} 缺 {{env}}");
            assert!(
                body.contains(PROJECT_CONTEXT_PLACEHOLDER),
                "{name} 缺 {{project_context}}"
            );
        }
    }
}
