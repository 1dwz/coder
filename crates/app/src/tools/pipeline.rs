//! 工具执行流水线的门禁：**装配期**（下发哪些工具）与**执行期**（允许不允许跑）
//! 共用同一份判据。
//!
//! 为什么必须共用（血的教训）：这两个阶段原先各写一份判定——装配期在 `tool_catalog` 的下发
//! 装配处，执行期在 `agent::execute_tool_round` 的 `verdict` 闭包。任何一处漏改都会留下
//! 「不下发但照样执行」或「下发却执行报错」的旁路，而症状都不报错、极难归因。
//! 现在两边都调 [`Pipeline::check`]，改判据只改一处。
//!
//! # 唯一的轴：工作区缺失 ⇒ 只读
//!
//! 工作目录被删除/改名/盘未挂载时，写类工具与命令执行一律拒绝
//! （判据唯一实现在 [`crate::workspace::workspaces::dir_exists`]）。这是宿主的安全回退，不是用户可选的模式。
//!
//! 历史：模式 roster / read_only / `external` 这套轴已随单系统改造删除；
//! `.coder/tools.json` 项目级工具开关更早已删除。不要再引入「又一个装配期过滤器」。

/// 「会改变本机状态」的内置工具名（唯一清单）。
///
/// 只列**内置工具的规范名**：外部工具一律带命名空间前缀（`mcp__server__tool` / `ex__插件__工具`），
/// 而 `tool_catalog` 已保证外部工具不得占用内置名（影子检测），因此命中的一定是宿主自己实现的
/// 那个工具——不存在「远端工具恰好叫 write_file」这种绕过口。
///
/// 判据用白名单而不是黑名单：新加的内置工具默认按**只读**归类，两条测试把守——
/// `内置工具全部被显式分类`（遍历 `builtin_tool_names`）与
/// `条件性追加的工具也被显式分类`（遍历 `append_conditional_defs` 的实际产出，
/// 因为条件性工具不在前一个清单里）。
pub const MUTATING_TOOLS: &[&str] = &[
    "write_file",
    "edit_file",
    "run_command",
    "background_run",
    "background_kill",
    "mcp_reconnect",
];

/// 一次门禁裁定。
#[derive(Debug, Clone)]
pub struct GateDecision {
    /// `None` = 放行；`Some(reason)` = 拒绝及人读原因。
    pub reason: Option<String>,
}

impl GateDecision {
    /// 是否放行。
    pub fn allowed(&self) -> bool {
        self.reason.is_none()
    }
}

/// 门禁：工作区存在性。
pub struct Pipeline<'a> {
    /// 工作区根（判 `dir_exists` 用）。
    cwd: &'a str,
}

impl<'a> Pipeline<'a> {
    pub fn new(cwd: &'a str) -> Self {
        Self { cwd }
    }

    /// 工作区目录是否不存在（⇒ 写类工具一律拒绝）。
    fn workspace_read_only(&self) -> bool {
        !crate::workspace::workspaces::dir_exists(self.cwd)
    }

    /// 裁定一次调用（或一个待下发的定义）。
    pub fn check(&self, canonical: &str, _raw: &str) -> GateDecision {
        if self.workspace_read_only() && MUTATING_TOOLS.contains(&canonical) {
            return GateDecision {
                reason: Some(format!(
                    "不允许调用 {canonical}：本会话的工作目录不存在（被删除、改名，或所在盘未挂载），\
                     本次任务已被强制为只读。请改用读类工具；需要落地改动时，先恢复工作区目录，\
                     再由用户新开会话提交任务"
                )),
            };
        }

        GateDecision { reason: None }
    }
}

#[cfg(test)]
mod tests;
