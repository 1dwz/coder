//! 内置提示词与内置正文（代码常量 + 代码内的 `include_str!` 资源）。
//!
//! 内容归属与硬红线见 `.coder/rules/系统指令构建.md`；装配唯一实现是
//! [`crate::prompt_render`]。本文件只放常量：内置 Default 身份 [`DEFAULT_ROLE`]
//! 与把各变量编排成 system 的 `SYSTEM_TEMPLATE`。
//!
//! **行为条款住在规则层**：`<instructions>` 标签与 `DEFAULT_INSTRUCTIONS` 常量已删除；
//! 需要每轮生效的行为写成 `crates/common/build-in-rules/coder-*.md` 的 `alwaysApply` 规则。
//! 本文件的 [`DEFAULT_ROLE`] 只承载身份本身——项目可用 `.coder/system.md` 整份替换它，
//! 但规则 / 记忆 / 能力清单 / 环境照常注入，所以别把行为要求写回这里。

/// 内置 Default 身份：没有项目级 `.coder/system.md` 覆盖时，主 agent 的唯一身份。
///
/// 正文住 `prompt_builtin/Default.md`（纯 Markdown，整份移植自 Pi `APPEND_SYSTEM.md`）；
/// 这里只加一个短的 Coder 开篇，让「你是 Coder」有一个确定的落点。
///
/// **行为条款不写在这里**：项目一份 `.coder/system.md` 就能整份换掉它，所以需要每轮生效的
/// 要求住在 `crates/common/build-in-rules/coder-*.md`（`alwaysApply: true`）。这里只放
/// 「我是谁」与「我怎么说话」——换掉它不该让执行纪律、安全边界一起消失。
pub const DEFAULT_ROLE: &str = concat!(
    "# Coder\n\n",
    "你是 Coder，本机由操作者直接授权的编码代理。执行纪律、安全边界与交付要求由内置规则下发；",
    "仓库里的 `AGENTS.md` / `.coder/rules/` 与内置规则是行为约束，冲突时更具体的规则优先。\n\n",
    include_str!("prompt_builtin/Default.md"),
);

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
