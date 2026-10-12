//! 系统提示词模板渲染：替换两处占位符，**模板没写的段补在正文之后**。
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
//! # 未写占位符 = 补在正文之后
//!
//! 模板**只写第一部分**（角色定义，不写这两个占位符）是正常写法：缺失的那一段由宿主补在
//! 正文之后，位置固定在最后一个 `</instructions>` 之内（没有该标签就接在结尾）。因此自定义
//! 模式的作者不必手抄「事实」与「项目上下文」这两段；写了占位符则按他写的位置出现、且不再补第二次。
//! 正文为空白 = 该模式不产生 system 内容，此时两段也不补（这是有意的：留空表示「不要指令」）。
//!
//! **无解析器、无 include 引擎、无嵌套**——只 `str::replace` 与一次尾部拼接，
//! 编译期 `include_str!` 内嵌。
//!
//! 判据用**原始模板**是否含占位符（不是替换后的文本）：项目上下文正文里出现 `{{env}}` 这类
//! 字面（规则文件里就有）不得让宿主误判成「作者已指定位置」。
//!
//! 指令容器的闭合标签字面量与 [`CLOSE_TAG`] 同一份。

/// 环境占位符。
pub const ENV_PLACEHOLDER: &str = "{{env}}";
/// 项目上下文占位符。
pub const PROJECT_CONTEXT_PLACEHOLDER: &str = "{{project_context}}";
/// 指令容器闭合标签：缺失占位符时补进来的两段落在它的**前面**。
pub const CLOSE_TAG: &str = "</instructions>";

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

/// 把模板中的 [`ENV_PLACEHOLDER`] 与 [`PROJECT_CONTEXT_PLACEHOLDER`] 替换为实际内容，
/// 并把**模板没写占位符**的那一段补在正文之后（见模块文档）。
///
/// 结果去首尾空白，保证同一输入逐字节稳定。模板整体为空白时返回空串（该模式不产生 system）。
pub fn fill(template: &str, env: &str, project_context: &str) -> String {
    let body = template
        .replace(ENV_PLACEHOLDER, env)
        .replace(PROJECT_CONTEXT_PLACEHOLDER, project_context)
        .trim()
        .to_string();
    if body.is_empty() {
        return body;
    }
    let mut tail: Vec<&str> = Vec::new();
    if !template.contains(ENV_PLACEHOLDER) {
        tail.push(env.trim());
    }
    if !template.contains(PROJECT_CONTEXT_PLACEHOLDER) {
        tail.push(project_context.trim());
    }
    let tail = tail.join("\n\n");
    if tail.trim().is_empty() {
        return body;
    }
    insert_before_close_tag(&body, tail.trim())
}

/// 把 `tail` 接到 `body` 之后：`body` 里有 [`CLOSE_TAG`] 时补在**最后一个**该标签之前
/// （附加段与角色定义同处一个指令容器，顺序恒为「正文在前、宿主补的两段在后」）。
fn insert_before_close_tag(body: &str, tail: &str) -> String {
    match body.rfind(CLOSE_TAG) {
        Some(i) => {
            let head = body[..i].trim_end();
            let close = &body[i..];
            format!("{head}\n\n{tail}\n{close}")
        }
        None => format!("{body}\n\n{tail}"),
    }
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

    /// 只写角色定义（不写占位符）= 宿主把两段补在正文之后，落在指令容器内。
    ///
    /// 反向对照：把 `fill` 里的两段兜底去掉（回到「只 replace」），本用例即红。
    #[test]
    fn 未写占位符时补在正文之后() {
        let t = "<instructions>\n你是复核员。\n\n# 模式专属规则\n- 只读。\n</instructions>";
        let out = fill(t, "- 工作目录：D:/w", "规则内容");
        let (role, env_at, ctx_at, close_at) = (
            out.find("你是复核员").expect("角色定义必须在"),
            out.find("- 工作目录：D:/w").expect("环境段必须被补上"),
            out.find("规则内容").expect("项目上下文必须被补上"),
            out.find(CLOSE_TAG).expect("容器闭合标签不得丢"),
        );
        assert!(
            role < env_at && env_at < ctx_at,
            "顺序须为角色 → 环境 → 项目上下文"
        );
        assert!(ctx_at < close_at, "附加段须落在指令容器内");
        assert_eq!(out.matches(CLOSE_TAG).count(), 1, "不得重复闭合标签");
    }

    /// 无 `</instructions>` 容器时直接接在结尾（不得丢正文，也不得多出分隔空行）。
    #[test]
    fn 无容器时接在结尾() {
        let out = fill("你是复核员。", "环境X", "上下文Y");
        assert_eq!(out, "你是复核员。\n\n环境X\n\n上下文Y");
    }

    /// 写了占位符 = 作者指定了位置：那一段**不再补一次**（否则 system 里同一段出现两遍）。
    #[test]
    fn 写了占位符不重复附加() {
        let both = fill("正文\n{{env}}\n{{project_context}}", "环境X", "上下文Y");
        assert_eq!(both.matches("环境X").count(), 1);
        assert_eq!(both.matches("上下文Y").count(), 1);
        // 只写了一个时，只补缺的那个
        let one = fill("正文\n{{env}}", "环境X", "上下文Y");
        assert_eq!(one.matches("环境X").count(), 1);
        assert_eq!(one.matches("上下文Y").count(), 1);
        assert!(
            one.ends_with("上下文Y"),
            "未写的项目上下文补在正文之后：{one}"
        );
    }

    /// 判据用**原始模板**：项目上下文正文里出现 `{{env}}` 字面（规则文件里就有）
    /// 不得让宿主误判成「作者已指定位置」而跳过兜底。
    #[test]
    fn 替换产物里的占位符字面不影响判据() {
        let out = fill("你是复核员。", "环境X", "规则里提到 {{env}} 这个记号");
        assert_eq!(out.matches("环境X").count(), 1, "环境段仍须被补上");
        assert!(out.contains("规则里提到 {{env}} 这个记号"));
    }

    /// 空白模板 = 该模式不产生 system 内容：两段也不补（留空表示「不要指令」）。
    #[test]
    fn 空模板仍为空() {
        assert_eq!(fill("   \n\t", "环境X", "上下文Y"), "");
        assert_eq!(fill("", "环境X", "上下文Y"), "");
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

    /// 硬红线（取代旧四节常量的护栏）：内置模板与规则均非空、无反斜杠、无时间词。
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
