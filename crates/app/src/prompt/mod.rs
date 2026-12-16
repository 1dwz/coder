//! 提示词：模型每一轮看到什么（身份、规则、记忆、技能、命令、上下文段）。
//!
//! 只负责采集与编排，不负责模型调用；身份 / 规则的注入顺序只有这里一条路径。

pub(crate) mod builtin;
pub(crate) mod commands;
pub(crate) mod identity;
pub(crate) mod memory;
pub(crate) mod render;
pub(crate) mod roles;
pub(crate) mod rules;
pub(crate) mod session_roles;
pub(crate) mod skills;
pub(crate) mod system;
pub(crate) mod touched;
