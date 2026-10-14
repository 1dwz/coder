//! 系统提示词模板渲染：替换两处占位符，**模板没写的段补在正文之后**。
//!
//! # 设计
//!
//! 每个模式 / 子代理类型对应一份**完整、自足**的提示词模板：
//! - 内置：`crates/app/resources/prompt/mode/{default,minimal,plan}.md`、`agent/{general,explore}.md`；
//! - 自定义：`<工作区>/.coder/modes/<名>/mode.md` 正文、`.coder/agents/<名>.md` 正文。
//!
//! 宿主**不做分节拼接**——只把模板里的两个占位符替换成运行时内容：
//! - [`ENV_PLACEHOLDER`] `{{env}}`：工作目录 + 操作系统/架构 + 当前模型事实
//!   （配置名 / 上游模型 id / 是否支持图片输入，由调用方传入——渲染期不解析模型）；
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

/// 支持图片输入时环境段里的那一行：**能力 + 可执行做法**（能看就别说看不了）。
const IMAGE_SUPPORTED_LINE: &str = "- 图片输入：支持 —— `read_file` 读图片会把图片作为多模态输入\
                                     直接发给你，你能看图（不要说自己看不了图片）";

/// 不支持图片输入时环境段里的那一行：说清哪条路走不通（读图直接报错），并给出出路——
/// 不得靠猜画面内容，需要图像信息就让用户换模型。
const IMAGE_UNSUPPORTED_LINE: &str = "- 图片输入：不支持 —— `read_file` 读图片会直接报错；\
                                      不要声称看过图片，也不要凭文件名或字节数猜测画面内容\
                                      （需要图像内容时告诉用户改用支持图片输入的模型）";

/// 生成 `{{env}}` 的替换文本：工作目录（反斜杠归一为正斜杠）+ 操作系统/架构 + 当前模型事实。
///
/// 模型事实（[`crate::settings::ModelIdentity`]）由调用方传入**当前 run 解析出的那份配置**：
/// 渲染期不查库、不二次解析模型，否则就会出现「系统提示词说 A、实际请求用 B」——
/// 那正是本段要防的失效形态。`None`（未解析到可用模型）时只有前两行，与未引入本段时逐字节一致。
///
/// **刻意不含当前时间**：分钟级时间戳会让系统提示词每分钟变化一次，击穿上游 KV cache 前缀复用。
pub fn env_text(cwd: &str, model: Option<&crate::settings::ModelIdentity>) -> String {
    let cwd = cwd.trim().replace('\\', "/");
    let mut lines = vec![
        format!("- 工作目录：{cwd}"),
        format!(
            "- 操作系统：{} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    ];
    if let Some(m) = model {
        let name = one_line(&m.name);
        // 名字为空的配置根本解析不出来（`settings::resolve_model` 只认非空名字）；
        // 这道门只是不让一个残缺的「- 模型：」标题行进入提示词。
        if !name.is_empty() {
            let upstream = one_line(&m.upstream);
            let ask = "被问到「你是什么模型」时以此为准";
            lines.push(if upstream.is_empty() || upstream == name {
                format!("- 模型：{name} —— {ask}")
            } else {
                format!("- 模型：{name}（上游模型 ID：{upstream}；{ask}）")
            });
            lines.push(if m.vision {
                IMAGE_SUPPORTED_LINE.to_string()
            } else {
                IMAGE_UNSUPPORTED_LINE.to_string()
            });
        }
    }
    lines.join("\n")
}

/// 把已渲染的 system 里的**环境段**就地换成新事实（模型热切换用）。
///
/// 只替换 [`env_text`] 的产物，system 的其余部分（AGENTS.md / 规则 / 模式正文）逐字节不动——
/// 它们的快照语义是「每个 run 取一次」（改文件从下一个任务起生效），本函数不该顺带刷新它们。
///
/// 返回 `Some(新文本)` = 真的换掉了；`None` = 没换（旧环境段不在 `system` 里，或新旧相同）。
/// 调用方对 `None` 要自己拿主意：本函数无法区分这两种情形，而「system 说的模型 ≠ 本轮请求的模型」
/// 是必须避免的（模型会照着旧事实说自己看不了图片）。
pub fn refresh_env(
    system: &str,
    cwd: &str,
    old: Option<&crate::settings::ModelIdentity>,
    new: Option<&crate::settings::ModelIdentity>,
) -> Option<String> {
    let old_env = env_text(cwd, old);
    let new_env = env_text(cwd, new);
    if old_env == new_env || !system.contains(&old_env) {
        return None;
    }
    Some(system.replacen(&old_env, &new_env, 1))
}

/// 折成一行：内部任何空白（含换行 / 制表）压成单个空格——用户填的模型名若含换行，
/// 列表格式会当场散架（与 `mcp::McpServerConfig::when_use_text` 同一手法）。
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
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

    /// 模型事实：给定时写明配置名 / 上游模型 ID / 图片能力；缺省时与未引入本段时逐字节一致。
    ///
    /// 反向对照：把 `env_text` 里 `if let Some(m) = model` 整块去掉，前四条断言即红。
    #[test]
    fn 环境段写明模型身份与图片能力() {
        let id = |name: &str, upstream: &str, vision: bool| crate::settings::ModelIdentity {
            name: name.into(),
            upstream: upstream.into(),
            vision,
        };

        // ① 能读图：两个名字都在场，并给出「能看」的做法
        let env = env_text(
            "D:/w",
            Some(&id("DeepSeek V4.1 Flash", "deepseek-v4.1-flash", true)),
        );
        assert!(
            env.contains("- 模型：DeepSeek V4.1 Flash（上游模型 ID：deepseek-v4.1-flash；"),
            "{env}"
        );
        assert!(env.contains(IMAGE_SUPPORTED_LINE), "{env}");
        assert!(
            !env.contains(IMAGE_UNSUPPORTED_LINE),
            "两态不得同时出现: {env}"
        );

        // ② 不能读图：写「不支持」并给出 `read_file` 会报错这条事实
        let env = env_text("D:/w", Some(&id("纯文本模型", "text-only", false)));
        assert!(env.contains(IMAGE_UNSUPPORTED_LINE), "{env}");
        assert!(env.contains("read_file"), "{env}");

        // ③ 配置名与上游 id 相同（或 id 为空）→ 不写括号（否则两个名字重复一遍）
        let same = env_text("D:/w", Some(&id("glm-5.3", "glm-5.3", false)));
        assert!(same.contains("- 模型：glm-5.3 —— "), "{same}");
        assert!(!same.contains("上游模型 ID"), "{same}");
        let no_upstream = env_text("D:/w", Some(&id("glm-5.3", "   ", false)));
        assert!(!no_upstream.contains("上游模型 ID"), "{no_upstream}");

        // ④ 名字里带换行 / 多余空白 → 仍是一行（不得撑破列表格式）
        let multiline = env_text("D:/w", Some(&id("name\n\nwith   spaces", "id", false)));
        let model_line = multiline
            .lines()
            .find(|l| l.starts_with("- 模型："))
            .expect("模型行必须在场");
        assert_eq!(
            model_line,
            "- 模型：name with spaces（上游模型 ID：id；被问到「你是什么模型」时以此为准）"
        );

        // ⑤ 没有模型事实 → 与未引入本段时逐字节一致（预览端点解析不到模型就走这里）
        assert_eq!(
            env_text("D:/w", None),
            format!(
                "- 工作目录：D:/w\n- 操作系统：{} ({})",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        );
    }

    #[test]
    fn 环境文本无反斜杠无时间词() {
        let with_model = crate::settings::ModelIdentity {
            name: "m".into(),
            upstream: "id".into(),
            vision: true,
        };
        for env in [
            env_text("D:\\MyFiles\\proj", None),
            env_text("D:\\MyFiles\\proj", Some(&with_model)),
        ] {
            assert!(env.contains("D:/MyFiles/proj"));
            assert!(!env.contains('\\'));
            for bad in ["当前时间", "今天", "20"] {
                assert!(!env.contains(bad), "环境文本不得含时间词: {bad}");
            }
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
