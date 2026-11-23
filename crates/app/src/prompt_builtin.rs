//! 内置提示词与内置正文（**代码常量**，无 `.md` 载体）。
//!
//! 内容归属与硬红线见 `.coder/rules/系统指令构建.md`；装配唯一实现是
//! [`crate::prompt_render`]。本文件只放常量：身份 `DEFAULT_ROLE`（唯一可被项目覆盖的一段）
//! 与把它编排成 system 的 `SYSTEM_TEMPLATE`。
//! 规则与记忆的机制事实已于 2026-11-19 下沉成 `crates/common/build-in-docs/coder-MECHANISM-*.md`。
//!
//! **行为契约 `DEFAULT_INSTRUCTIONS` 已于 2026-11-20 整段删除**（操作者要求「彻底删除
//! 整个 `<instructions>` 变量与内容」）：system 里不再有 `<instructions>` 标签，也不再有
//! 任何内置英文行为契约。身份段现在只回答「我是谁」。

/// 主 agent 的默认身份。`.coder/system.md`（或 `.pi/system.md`）存在时**只替换这一段**，
/// 其余变量（规则 / 记忆 / 环境）照常注入。
///
/// 身份段只说「我是谁」，不写任何行为要求或拒绝口径。**别把 `【…】` 段头写回这里**——
/// `models::seed_default` 把身份落成一份 `system.md`，行内段头引用必须在同一份文件里
/// 有对应定义，否则成死指针（`models::tests` 会红）。
pub const DEFAULT_ROLE: &str =
    "You are Coder, a local AI assistant directly authorized by the operator.";

// 机制事实（`MECHANISM_FACTS`）已于 2026-11 下沉：规则与记忆的机制说明搬进
// `crates/common/build-in-docs/coder-MECHANISM-RULES.md` / `coder-MECHANISM-MEMORY.md`，
// 由 `<index>` 列出、模型按需 `read_file` 读取。
//
// **为什么可以沉**：这两段回答的是「宿主塞给你的规则与记忆长什么样」，只有真要改/读
// 规则或记忆时才需要；平时它们是每轮都在的查表知识，而且越长越容易被当成当前任务的指令。
//
// **为什么护栏没跟着删**：那两道（记忆键白名单、条数上限与常量一致）守的是「文档说的与
// 解析器实际读的必须一致」这个漂移风险，与载体是常量还是文件无关——它们现在指向内嵌
// 文档，见 `prompt_builtin/tests.rs`。

/// system 编排模板（minijinja 语法）。
///
/// 每个 `{{ … }}` 都是一个**独立变量**，取值见 [`crate::prompt_render::SystemVars`]。
/// 空变量渲染成空串；整份结果去首尾空白。
///
/// # 六个标签（`<instructions>` 已删除）
///
/// | 标签 | 装什么 | 频率 |
/// |---|---|---|
/// | `<role>` | 身份（可被项目/预设替换） | 每轮，必然 |
/// | `<rules>` | AGENTS.md + `alwaysApply: true` 的正文 | 每轮，必然 |
/// | `<memory>` | 记忆索引行（正文按需读；根路径进 `path` 属性） | 每轮，必然 |
/// | `<index>` | 数据目录 `docs/` 的文档清单（一行一份） | 每轮，必然 |
/// | `<capabilities>` | 技能 / lazy MCP / 命令清单 | 每轮，参与决策 |
/// | `<env>` | 工作目录 / OS / 命令执行口径 / 模型事实 | 每轮，必然 |
///
/// **加内容不许加标签，要加就加文件**（写进 `docs/`，让 `<index>` 列出来）。
/// 判据由 `prompt_builtin::tests::骨架标签集合固定` 守着。
///
/// **`<instructions>` 已于 2026-11-20 整段删除**：它曾承载内置行为契约 `DEFAULT_INSTRUCTIONS`，
/// 操作者要求「彻底删除整个 `<instructions>` 变量与内容」。现在行为要求只能住
/// `AGENTS.md` 与 `.coder/rules/`（在 `<rules>` 里下发），或住工具自己的 `description`。
/// **不要把行为契约写成常量再加回模板**——那等于把这次删除撤回，且会让人以为约束还在。
///
/// # `<index>` 与 `<capabilities>` 为什么分两个标签
///
/// 前者回答「有哪些**文档**可以读」（低频、按需），后者回答「有哪些**能力**能用」
/// （每轮都要判断该不该加载）。混在一起会让两种动作失去区分度。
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

<index path="{{ docs_root }}">
{{ docs_index }}
</index>

<capabilities>
{{ capabilities }}
</capabilities>

<env cwd="{{ cwd }}" os="{{ os }}" arch="{{ arch }}" shell="{{ shell }}" model="{{ model_name }}" vision="{{ vision }}">
{{ env }}
</env>"#;

#[cfg(test)]
mod tests;
