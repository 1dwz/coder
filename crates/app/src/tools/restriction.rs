//! 作用域工具限制（对齐 deepseek-harness `ToolRestriction`）：`allow` / `deny` 两条轴，
//! 多个限制**求交**。
//!
//! 与「全局工具表」的分工：注册表回答「进程里有哪些工具」，本类型回答「**这个作用域**
//! 看得见其中哪些」。coder 的作用域是**一次任务/会话**（`runs.mode` 一整列），
//! 因此它由 [`crate::run_mode::RunMode::restriction`] 构造，被
//! [`crate::tools::pipeline::Pipeline`] 在**下发期与执行期共用**。
//!
//! 为什么要有它（而不是继续用 `matches!(name, "write_file" | ...)`）：
//! - 模式（`plan`）只是「deny 一组写类工具」，预设（`minimal`）是「allow 一个 roster」，
//!   两者本是同一件事的两侧；用同一个类型表达，交集语义（预设 ∩ 项目白名单 ∩ 只读）才
//!   有唯一实现，不会出现「两道闸门各自算一遍、算得不一样」的旁路。
//! - `allow = Some(空集)` 必须能表达「一个都不许」，且与 `allow = None`（不限制）
//!   **不可混为一谈**——预设名解析失败时正是靠这个区分做到「全拒」而不是「全放行」。

use std::collections::BTreeSet;

/// 单个作用域的工具限制。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolRestriction {
    /// `Some` ⇒ 只保留名单内的工具；`None` ⇒ 不做 allow 限制。
    pub allow: Option<BTreeSet<String>>,
    /// 名单内的工具被移除（在 allow 通过之后生效）。
    pub deny: Option<BTreeSet<String>>,
}

impl ToolRestriction {
    /// 不限制任何工具。
    pub fn open() -> Self {
        Self::default()
    }

    /// 白名单：只允许 `names`（空集合 = 一个都不允许）。
    pub fn allow_only<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            allow: Some(names.into_iter().map(Into::into).collect()),
            deny: None,
        }
    }

    /// 黑名单：移除 `names`，其余放行。
    #[allow(dead_code)] // 类型 API：当前由 `and_deny` 覆盖，保留为完整的两轴构造口
    pub fn deny_only<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            allow: None,
            deny: Some(names.into_iter().map(Into::into).collect()),
        }
    }

    /// 该名字是否被本限制放行。
    pub fn permits(&self, name: &str) -> bool {
        if let Some(allow) = &self.allow {
            if !allow.contains(name) {
                return false;
            }
        }
        if let Some(deny) = &self.deny {
            if deny.contains(name) {
                return false;
            }
        }
        true
    }

    /// 逐项（`deny` 并集）展开：把 `deny` 并入本限制。用于「先按预设 allow，再按模式 deny」。
    pub fn and_deny<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let extra: BTreeSet<String> = names.into_iter().map(Into::into).collect();
        match &mut self.deny {
            Some(d) => d.extend(extra),
            None => self.deny = Some(extra),
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 不限制时放行一切() {
        let r = ToolRestriction::open();
        assert!(r.permits("write_file"));
        assert!(r.permits("mcp__x__y"));
    }

    #[test]
    fn 白名单只放行名单内且空集表示全拒() {
        let r = ToolRestriction::allow_only(["read_file", "list_dir"]);
        assert!(r.permits("read_file"));
        assert!(!r.permits("write_file"));
        // 关键区分：空白名单 = 一个都不许（与 `None` 不等价）
        let none = ToolRestriction::allow_only(Vec::<String>::new());
        assert!(!none.permits("read_file"), "空白名单必须全拒");
        assert!(ToolRestriction::open().permits("read_file"));
    }

    #[test]
    fn 黑名单移除指定名字其余放行() {
        let r = ToolRestriction::deny_only(["write_file"]);
        assert!(!r.permits("write_file"));
        assert!(r.permits("read_file"));
    }

    #[test]
    fn deny并入后压过allow() {
        // 预设的白名单 + 只读追加的 deny：deny 必须压过 allow。
        let r = ToolRestriction::allow_only(["read_file", "write_file", "list_dir"])
            .and_deny(["write_file"]);
        assert!(r.permits("read_file"));
        assert!(r.permits("list_dir"));
        assert!(!r.permits("write_file"), "deny 必须压过 allow");
        assert!(!r.permits("run_command"), "allow 名单外仍拒");
    }
}
