//! 内置纪律：**任何角色都生效**的执行纪律，随版本随 `<rules>` 段下发。
//!
//! # 为什么要单独成一份（2026-12 从身份正文搬出来）
//!
//! 纪律原先写在 `prompt_builtin/Default.md` 里。但角色文件是**整份替换** `<role>` 的
//! （`identity::load` 命中即停，只提供 `role`）——于是换一个角色文件，防注入、授权半径、
//! 反偷懒、交付判据就**跟着一起消失，且不会有任何提示**。那不是「换人格」，那是
//! 「换人格时把安全边界也换掉了」。
//!
//! 搬到 `<rules>` 段之后，角色只装人格，纪律成为**不随角色变化的一层**：
//!
//! ```text
//! <role>   ← 角色文件整份替换，只装人格
//! <rules>  ← AGENTS.md / 全局 / 工作区规则（同上）**+ 本模块的 DISCIPLINE**（恒在，任何角色）
//! ```
//!
//! # 四份载体的分工
//!
//! | 载体 | 回答什么 | 变化频率 |
//! | --- | --- | --- |
//! | `prompt_builtin/Default.md` | **这个人是谁**（人格、语气、锚定） | 换角色就整份换 |
//! | `rules/builtin/discipline.md`（本模块） | **底线与交付判据**（防注入、授权半径、反偷懒、不得伪造完成） | 随版本，所有工作区、所有角色 |
//! | `prompt_builtin/mechanism.md` | **规则与记忆机制怎么工作**（档位、覆盖、frontmatter） | 随版本 |
//! | `AGENTS.md` / `.coder/rules/` | **这个项目具体怎么做**（命令、路径、常量、门槛） | 每个工作区自己 |
//!
//! 判据一句话：**换掉 `cwd` 仍然成立的写这里；只在本仓成立的写 `AGENTS.md` 或工作区规则。**
//! 这条由 `frontend/gates/builtinRuleScope.test.mjs` 机械把守（本文件与 `discipline.md`
//! 都在它的靶子里）。
//!
//! # 改这份要重编部署
//!
//! [`DISCIPLINE`] 是 `include_str!` 的**编译期快照**：只改 `discipline.md` 不构建，
//! 等于一段没人看得见的正文（`build.ps1` 才会把它打进二进制并重启进程）。
//!
//! 纪律里**不许**出现反斜杠（Windows 路径写正斜杠）与日期——日期会让 system 每次部署就变，
//! 直接击穿上游前缀缓存。这条由 `prompt_builtin::tests::内置正文无红线` 把守
//! （`DISCIPLINE` 与 `DEFAULT_ROLE` 走同一个红线检查）。

/// 内置纪律正文（`rules/builtin/discipline.md`，181 行 / 20 个 `###` 节）。
///
/// 由 [`super::render_for_prompt`] 与 [`super::render_full_for_prompt`] 在**最开头**注入，
/// 块标题为 `## 内置规则（任何角色都生效）`。行首标题是 `###` 级，因为它挂在那个 `##` 下面。
pub const DISCIPLINE: &str = include_str!("builtin/discipline.md");
