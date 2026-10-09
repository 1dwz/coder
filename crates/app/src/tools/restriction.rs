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
//!   两者本是同一件事的两侧；用同一个类型表达，交集语义（预设 ∩ 只读）才
//!   有唯一实现，不会出现「两道闸门各自算一遍、算得不一样」的旁路。
//! - `allow = Some(空集)` 必须能表达「一个都不许」，且与 `allow = None`（不限制）
//!   **不可混为一谈**——预设名解析失败时正是靠这个区分做到「全拒」而不是「全放行」。

use std::collections::BTreeSet;

/// 通配后缀：规则项以它结尾时表示**前缀匹配**。
///
/// 为什么需要它：MCP / 插件工具的全名由外部程序决定（`mcp__<server>__<tool>`），且会随对端
/// 升级增删。若白名单只能逐个精确列出，「本模式只许用 `github` 这个 server」就得在每次对端
/// 新增工具后重新配置一次；而 roster 是**绝对白名单**，漏列的后果是工具**静默消失**——
/// 用户看到的现象只是「模型说它没有那个工具」，无从归因。
///
/// `mcp__github__*` 让这条限制成为一份**静态**配置：server 里来多少工具都自动覆盖。
pub const WILDCARD_SUFFIX: char = '*';

/// 规则项是否覆盖 `name`：精确相等，或以 [`WILDCARD_SUFFIX`] 结尾时的**前缀**匹配。
///
/// 只支持**末尾单个** `*`，不支持 `*` 出现在中间或出现多次：中间通配
/// （`mcp__*__get_issue`）没有已知用例，而它要引入「多条规则谁更优先」的判定——一条只能靠
/// 读实现才能预测的规则，比没有这条规则更糟。
///
/// **空前缀（纯 `*`）不匹配任何东西**：`*` 表达的不是「更精确地限制」而是「取消白名单」，
/// 那用 `tools` 键缺失表达即可（界面上的「不限制」）。让它生效会让「白名单 1 项」与实际
/// 「全放行」静默分叉；这里的收敛方向是**更严**（全拒），与 [`crate::run_mode::RunMode`]
/// 「解析不到就少给能力」同一取向。
pub fn pattern_matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix(WILDCARD_SUFFIX) {
        Some(prefix) => !prefix.is_empty() && name.starts_with(prefix),
        None => pattern == name,
    }
}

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
    ///
    /// 项可以是精确名，也可以是以 [`WILDCARD_SUFFIX`] 结尾的**前缀规则**（如 `mcp__github__*`），
    /// 判定见 [`pattern_matches`]。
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
    ///
    /// 两侧都按 [`pattern_matches`] 判定：`allow` 里任一项覆盖即通过，`deny` 里任一项覆盖即拒绝
    /// （deny 压过 allow）。通配在两侧语法相同，因为「只许 `mcp__github__*`」与
    /// 「禁掉 `mcp__github__*`」是同一件事的两面。
    pub fn permits(&self, name: &str) -> bool {
        if let Some(allow) = &self.allow {
            if !allow.iter().any(|p| pattern_matches(p, name)) {
                return false;
            }
        }
        if let Some(deny) = &self.deny {
            if deny.iter().any(|p| pattern_matches(p, name)) {
                return false;
            }
        }
        true
    }

    /// 逐项（`deny` 并集）展开：把 `deny` 并入本限制。用于「先按预设 allow，再按模式 deny」。
    /// 项同样支持 [`pattern_matches`] 的前缀规则（只读模式按精确内置名 deny，通配留给模式自定义）。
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

    /// 前缀通配：`mcp__github__*` 覆盖该 server 的**全部**工具（含尚未存在的），
    /// 且**不**越界到别的 server 或别的来源——这是「静态配置 MCP 可用工具」的核心语义。
    #[test]
    fn 前缀通配覆盖同server全部工具() {
        let r = ToolRestriction::allow_only(["mcp__github__"]);
        // 上面的写法**不带** `*`，是精确名，因此一个也不放行（防止「忘了写星号」被静默容忍）
        assert!(
            !r.permits("mcp__github__list_issues"),
            "缺 `*` 的项是精确名，不得被当成前缀"
        );

        let r = ToolRestriction::allow_only(["mcp__github__*"]);
        for ok in [
            "mcp__github__list_issues",      // 已存在形态
            "mcp__github__brand_new_tool",   // 对端将来新增的工具
            "mcp__github__nested__deepName", // tool 名自身含分隔符（split_full_name 允许）
        ] {
            assert!(r.permits(ok), "`mcp__github__*` 必须覆盖 {ok}");
        }
        // 边界：别的 server、别的来源、内置工具一律不放行
        for banned in [
            "mcp__gitlab__list_issues",
            "mcp__githubx__list_issues", // 前缀相同但不是 server 边界
            "ex__github__list_issues",
            "read_file",
            "",
        ] {
            assert!(!r.permits(banned), "`mcp__github__*` 不得覆盖 {banned:?}");
        }
        // `mcp__githubx__*` 之类的长前缀同样遵守字符边界（此处确认 server 名整体匹配）
        let r2 = ToolRestriction::allow_only(["mcp__git"]);
        assert!(
            !r2.permits("mcp__github__x"),
            "短前缀不带 `*` 只是精确名，不得当成前缀"
        );
    }

    /// 纯 `*` **不匹配任何东西**：它表达的是「取消白名单」，那要用 `allow: None` 表达。
    /// 若让它生效，「白名单 1 项」会静默变成「全放行」——收敛方向必须是更严。
    #[test]
    fn 纯星号不匹配任何工具() {
        let r = ToolRestriction::allow_only(["*"]);
        for name in ["read_file", "mcp__x__y", "ex__p__t", ""] {
            assert!(!r.permits(name), "纯 `*` 不得放行 {name:?}");
        }
        // 对照：真正的不限制是 `allow: None`（`open()`）
        assert!(ToolRestriction::open().permits("read_file"));
    }

    /// deny 侧通配同样生效，且压过 allow 侧的通配（`*` 与精确名在两侧语法一致）。
    #[test]
    fn deny侧通配压过allow侧通配() {
        let r = ToolRestriction::allow_only(["mcp__github__*", "read_file"])
            .and_deny(["mcp__github__delete_repo"]);
        assert!(r.permits("mcp__github__list_issues"));
        assert!(
            !r.permits("mcp__github__delete_repo"),
            "精确 deny 必须压过通配 allow"
        );
        let r = ToolRestriction::allow_only(["read_file", "run_command"]).and_deny(["run_*"]);
        assert!(r.permits("read_file"));
        assert!(!r.permits("run_command"), "通配 deny 必须生效");
        assert!(
            !r.permits("run_background"),
            "通配 deny 覆盖未列名的同类工具"
        );
    }

    /// 只读模式的 deny 是**精确内置名**，不得把 `mcp__*` 这类外部工具一并误伤——
    /// 边界已在 `run_mode` 如实声明（宿主判不了远端只读性），实现必须与声明的边界一致。
    #[test]
    fn 只读deny精确名不误伤外部工具() {
        let r = ToolRestriction::open().and_deny(crate::run_mode::MUTATING_TOOLS.to_vec());
        assert!(!r.permits("write_file"));
        assert!(!r.permits("run_command"));
        assert!(
            r.permits("mcp__github__create_issue"),
            "只读模式的 deny 只按内置规范名匹配"
        );
        assert!(r.permits("ex__plugin__do_it"));
    }
}
