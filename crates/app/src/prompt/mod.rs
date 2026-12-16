//! 提示词：模型每一轮看到什么（身份、规则、记忆、技能、命令、上下文段）。
//!
//! 只负责采集与编排，不负责模型调用；身份 / 规则的注入顺序只有这里一条路径。

pub(crate) mod builtin;
/// 命令机制：人机双入口的流程指引（全局 + 项目级两层层叠；宿主不内置任何命令）。
pub(crate) mod commands;
pub(crate) mod identity;
pub(crate) mod memory;
pub(crate) mod render;
pub(crate) mod roles;
pub(crate) mod rules;
pub(crate) mod skills;
pub(crate) mod system;
/// 本会话「上下文里的文件」（规则 `globs` 判定的唯一实现）。
///
/// 两个消费者：`engine::agent`（真跑的 system 装配）与 `model::polish`（优化指令看到的规则集
/// 必须与真跑同一批）。它必须住在两者的公共上游：否则 `polish -> agent` 会与
/// `agent -> title -> polish` 组成环。
pub(crate) mod touched;
