//! 队友名字：别名净化、自动号判据与自动编号。
//!
//! 从 `subagent.rs` 按关心点切出（2026-12，单文件已到 1150 行的搬运线）。**只搬位置、
//! 语义未改**：`super::*` 取到 `subagent` 的常量，`dispatch.rs` 直接 `use super::name::{…}`
//! 取要用的几个名字；测试经父模块的 `cfg(test) use name::is_auto_name` 取用。

use super::*;

/// 别名净化：转小写 + 只留 `[a-z0-9_-]`（其余字符直接丢弃，不做替换）。
pub(super) fn sanitize_alias(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect::<String>()
        .to_ascii_lowercase()
}

/// 是否自动号形状：`^[a-z0-9_-]+-\d{4}$`。
///
/// 用手写扫描而不是引正则：仓库没有 regex 依赖上的统一入口，而这条判据只有一处。
///
/// `head` **必须允许 `-`**：自动号的 `head` 就是 [`role_prefix`]，而它保留 `-`
/// （自定义角色 `rust-reviewer` 的自动号是 `rust-reviewer-0001`）。不允许 `-` 时它会被
/// 当成「不是自动号」，别名因此能占用它——之后同名两个会话，
/// [`super::resolve_teammate`] 走到「名字对应多个队友」那条 `bail!`，四个工具对这个名字
/// 全部报错。
pub(super) fn is_auto_name(name: &str) -> bool {
    let Some((head, tail)) = name.rsplit_once('-') else {
        return false;
    };
    !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && tail.len() == 4
        && tail.chars().all(|c| c.is_ascii_digit())
}

/// 下一个队友名字：`<role>-0001`、`<role>-0002`。
///
/// 序号按父会话 + 角色单调递增（存在 settings），删除后不复用：父会话上下文里旧的
/// `coder-0001` 不会突然指向一个新队友。
pub(super) fn next_teammate_name(
    state: &SharedState,
    parent_session: &str,
    role: &str,
) -> anyhow::Result<String> {
    let seq = state.db.next_team_seq(parent_session, role)?;
    Ok(format!("{}-{seq:04}", role_prefix(role)))
}

fn role_prefix(role: &str) -> String {
    let mut p: String = role
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if p.is_empty() {
        p.push_str("agent");
    }
    p.truncate(NAME_MAX_CHARS - 5); // 留出 "-0001"
    p.to_ascii_lowercase()
}
