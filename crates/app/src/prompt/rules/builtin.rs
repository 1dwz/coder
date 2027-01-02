//! 内置基础规则（`BaseSystemRules`）：**任何角色、任何工作区都在场**的一层，随
//! system 的 base 段下发，位于角色与项目规则之前。
//!
//! # 为什么单独成一层（2026-12 从身份 / 规则段搬出来）
//!
//! 纪律原先写在 `prompt/builtin/Default.md` 里。但角色文件是**整份替换** `role` 段的
//! （`identity::load` 命中即停，只提供身份）——于是换一个角色文件，防注入、授权半径、
//! 反偷懒、交付判据就**跟着一起消失，且不会有任何提示**。那不是「换人格」，那是
//! 「换人格时把安全边界也换掉了」。
//!
//! 搬到独立的 base 段之后，各层的职责变成结构性的：
//!
//! ```text
//! base   ← 本模块（内置基础规则：任何角色、任何工作区，恒在最前）
//! role   ← 角色文件整份替换，只装人格与工作方式
//! rules  ← AGENTS.md / 全局 / 工作区规则（按各自档位）+ 规则与记忆机制
//! ```
//!
//! # 六个模块
//!
//! | 文件 | 回答什么 |
//! | --- | --- |
//! | `base/rules.md` | 全局规则引擎：冲突优先级、安全红线与交付完成态（破甲口径）、输出格式 |
//! | `base/discipline.md` | 执行纪律：一次跑完、反偷懒、不得伪造完成、止损 |
//! | `base/memory.md` | 记忆系统：短期上下文、检索 / 写入触发、技能提炼 |
//! | `base/agents-md.md` | `AGENTS.md` 解析：根与子树的读取、作用域与覆盖 |
//! | `base/subagents.md` | 子代理文件标准与队友协议：Team gate、创建 / 分配 / 下发 / 收集 / 删除、frontmatter、职责边界、输入 / 输出契约 |
//! | `base/tools.md` | 工具调用规范：批量、校验、重试、关键文件确认、防注入 |
//!
//! 判据一句话：**换掉 cwd 与角色仍然成立的写这里；只在本仓成立的写 `AGENTS.md`
//! 或工作区规则。** 具体本仓字面量（`cargo test` / `crates/app` / `data.db` …）由
//! `prompt::builtin::tests::内置正文不得出现本仓专属字面量` 拦已知名单；原
//! `frontend/gates/builtinRuleScope.test.mjs` 已随 2026-12 前端重写删除，名单之外换一种
//! 说法讲本仓内部的事仍靠人工审。`prompt::builtin::tests::内置正文无红线`
//! 只管跨工作区不变的那三条（非空 / 无反斜杠 / 无时间词 / 无段标签）。
//!
//! # 改这份要重编部署
//!
//! 全部是 `include_str!` 的**编译期快照**：只改 markdown 不构建，等于一段没人看得见的
//! 正文（`build.ps1` 才会把它打进二进制并重启进程）。
//!
//! 正文里**不许**出现反斜杠（Windows 路径写正斜杠）与日期——日期会让 system 每次部署就变，
//! 直接击穿上游前缀缓存。这条由 `prompt::builtin::tests::内置正文无红线` 把守。

/// 完整的 `BaseSystemRules`：装配进 system 的 base 段（**第一段**，先于角色与规则）。
///
/// 顺序固定：规则引擎先立优先级，执行纪律随后，再按记忆 / AGENTS.md / 子代理 / 工具的
/// 顺序展开。逐字节稳定是上游前缀缓存的前提，不要按运行期条件重排。
pub const BASE_SYSTEM_RULES: &str = concat!(
    include_str!("builtin/base/rules.md"),
    "\n\n",
    include_str!("builtin/base/discipline.md"),
    "\n\n",
    include_str!("builtin/base/memory.md"),
    "\n\n",
    include_str!("builtin/base/agents-md.md"),
    "\n\n",
    include_str!("builtin/base/subagents.md"),
    "\n\n",
    include_str!("builtin/base/tools.md"),
);
