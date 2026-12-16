//! 协议工具名单：**哪些名字是宿主自己的协议动作，动态注册不得顶掉**。
//!
//! 为什么单独成模块（2026-11）：`finish_task` / `todo_write` 的名字由各自模块的
//! `tool_def_def()` 给出（改名不会让判据失配），但「谁在用这份名单」横跨两侧——
//! 工具注册表（拒绝同名动态注册）与工具目录（下发时去重）。原先它住在
//! `tool_catalog` 里，于是 `tools::registry` 要反向依赖 `tool_catalog`，
//! 而 `tool_catalog` 又要依赖 `tools`——两者成环。本模块只依赖那两个定义，
//! 是两个方向都能安全依赖的汇点。
//!
//! `finish_task`：模型显式声明本轮可以收尾。关掉它任务不会更安全，只会让每次运行
//! 多一轮追问后仍以正文结束（见 `agent::run_exec` 的 `finish_nudge_retried` 分支）。
//! `todo_write`：结构化任务计划，只写库不写盘。
//!
//! **判据用工具定义本身而不是字面量**：改名不会让这里失配。

/// 协议工具名清单（唯一来源）。
pub fn protocol_names() -> Vec<String> {
    vec![
        crate::engine::todo::tool_def_def().name,
        crate::engine::finish::tool_def_def().name,
    ]
}

/// 该名是不是协议工具。
///
/// 存在理由：动态注册一个同名工具会把宿主自己的协议动作顶掉，而症状只是
/// 「模型调了它却没有任何效果」。**不得**在各处自己写一份字面量清单。
pub fn is_protocol(name: &str) -> bool {
    protocol_names().iter().any(|p| p == name)
}

#[cfg(test)]
mod tests;
