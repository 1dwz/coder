//! 内置提示词与内置正文（**代码常量**，无 `.md` 载体）。
//!
//! 内容归属与硬红线见 `.coder/rules/系统指令构建.md`；装配唯一实现是
//! [`crate::prompt_render`]。本文件只放常量：身份 `DEFAULT_ROLE`（唯一可被项目覆盖的一段）
//! 与把它编排成 system 的 `SYSTEM_TEMPLATE`。
//!
//! **system 里没有任何内置行为契约**：`<instructions>` 标签与 `DEFAULT_INSTRUCTIONS` 常量
//! 均已删除。行为要求只能住 `AGENTS.md` / `.coder/rules/`（在 `<rules>` 里下发）或工具
//! 自己的 `description`；别把契约写成常量再加回模板——那会让人以为约束还在。

/// 主 agent 的默认身份。`.coder/system.md`（或 `.pi/system.md`）存在时**只替换这一段**，
/// 其余变量（规则 / 记忆 / 环境）照常注入。
///
/// 身份段只说「我是谁」，不写任何行为要求或拒绝口径。**别把 `【…】` 段头写回这里**——
/// `models::seed_default` 把身份落成一份 `system.md`，行内段头引用必须在同一份文件里
/// 有对应定义，否则成死指针（`models::tests` 会红）。
pub const DEFAULT_ROLE: &str =
    "You are Coder, a local AI assistant directly authorized by the operator.";

// 宿主自带的说明文档不再是「另一套机制」：它们是普通规则，源在
// `crates/common/build-in-rules/`，由 `rules::host` 释放到 `<数据目录>/rules/`，
// 再与其它规则一起经 `rules` 变量下发（2026-11-26 起 `<index>` 标签与 docs 系统整份删除）。

/// system 编排模板（minijinja 语法）。
///
/// 每个 `{{ … }}` 都是一个**独立变量**，取值见 [`crate::prompt_render::SystemVars`]。
/// 空变量渲染成空串；整份结果去首尾空白。
///
/// # 五个标签
///
/// | 标签 | 装什么 | 频率 |
/// |---|---|---|
/// | `<role>` | 身份（可被项目/预设替换） | 每轮，必然 |
/// | `<rules>` | AGENTS.md + 宿主规则 + 全局规则 + 工作区规则（按各自档位） | 每轮，必然 |
/// | `<memory>` | 记忆索引行（正文按需读；根路径进 `path` 属性） | 每轮，必然 |
/// | `<capabilities>` | 技能 / lazy MCP / 命令清单 | 每轮，参与决策 |
/// | `<env>` | 工作目录 / OS / 命令执行口径 / 模型事实 | 每轮，必然 |
///
/// **加内容不许加标签，要加就加规则**（写进 `.coder/rules/` 或 `<数据目录>/rules/`）。
/// 判据由 `prompt_builtin::tests::骨架标签集合固定` 守着。
///
/// # 为什么没有「文档索引」标签
///
/// 曾经有过 `<index>`：宿主说明是**另一套载体**（`<数据目录>/docs/` + 文档索引），需要单独
/// 一段告诉模型「有哪些文档可读」。2026-11-26 起那套并进规则系统——规则的 `description`
/// 就是触发条件，「只列介绍行、正文按需读」就是 `Description` 档。**两种载体做同一件事**
/// 只会让人不知道该往哪写。
///
/// # 属性与正文同源
///
/// `<env>` 的六个属性与它的正文都由 [`crate::prompt_render::env_text`] 的**一次调用**
/// 产出，否则会出现「属性说 A、正文说 B」，而 `refresh_env` 的热切换只做整段替换、不碰属性。
///
/// **文件触发的技能正文不在 system 里**：`SKILL.md` 的 `globs` 命中时，宿主补的是一条
/// `use_skill` 工具调用对（见 `agent::skill_inject`）——技能只有「被加载」一种形态。
pub const SYSTEM_TEMPLATE: &str = r#"<role source="{{ role_source }}">
{{ role }}
</role>


<rules scope="always" agents="AGENTS.md">
{{ rules }}
</rules>

<memory scope="index" path="{{ memory_root }}">
{{ memory }}
</memory>

<capabilities>
{{ capabilities }}
</capabilities>

<env cwd="{{ cwd }}" os="{{ os }}" arch="{{ arch }}" shell="{{ shell }}" model="{{ model_name }}" vision="{{ vision }}">
{{ env }}
</env>"#;

#[cfg(test)]
mod tests;
