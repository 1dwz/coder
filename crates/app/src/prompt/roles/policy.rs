//! 给定角色，这个工具能不能用：能力组裁剪、MCP server 白名单、`fileRegex` 与宿主内在工具。
//!
//! 为什么单独一个文件：`roles.rs` 回答「角色从哪来、怎么选」，本节回答「这份角色允许
//! 模型做什么」。两者的改动理由完全不同——那边随文件格式与选择链调整，这边随能力语义
//! 与拒绝文案调整；混在一起时，改一句拒绝文案要先读完整个装载流程。
//!
//! 搬出来**语义一行未改**：判据、文案、语句顺序全部照搬（只把 `super::` 前缀调过来）。

use super::{FileRestriction, Role, ToolGroup};

/// 角色能力策略：把 `groups` 翻译成「这个工具能不能用」。
///
/// **只有工作区能力与提问受组约束**。宿主内在工具（结单 / 待办 / 目标 / 队友）永不裁剪：
/// 一个 `groups: read` 的审查员如果连 `finish_task` 都拿不到，任务只能跑到超时；而它
/// 本来也不会写文件。两者不是同一种权限，不能共用一张白名单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicy {
    /// 生效角色 id（只用于拒绝文案，让模型知道「是谁的契约」拒绝了它）。
    role: String,
    /// `groups` 是否被显式声明；false = 旧角色兼容（不限制）。
    groups_declared: bool,
    /// 声明的工作区能力组。
    groups: Vec<ToolGroup>,
    /// Zoo-Code `fileRegex` 限制；空 = 不限制路径。
    file_restrictions: Vec<FileRestriction>,
    /// Zoo-Code `allowedMcpServers`；None = 全部，Some([]) = 一个都不允许。
    allowed_mcp_servers: Option<Vec<String>>,
}

impl ToolPolicy {
    /// 不限制（没有角色上下文 / 角色不存在时的回落）。
    pub fn unrestricted() -> Self {
        Self {
            role: String::new(),
            groups_declared: false,
            groups: Vec::new(),
            file_restrictions: Vec::new(),
            allowed_mcp_servers: None,
        }
    }

    pub fn for_role(role: &Role) -> Self {
        Self {
            role: role.id.clone(),
            groups_declared: role.groups_declared,
            groups: role.groups.clone(),
            file_restrictions: role.file_restrictions.clone(),
            allowed_mcp_servers: role.allowed_mcp_servers.clone(),
        }
    }

    /// Zoo-Code `allowedMcpServers` 的单 server 判定（`None` = 全部；`Some([])` = 全禁）。
    pub fn allows_mcp_server(&self, server: &str) -> bool {
        match &self.allowed_mcp_servers {
            // `*` = 刷新当前已连接的全部 server；只在不限制 MCP 时允许。
            // 有白名单时刷新全部会碰到模式不允许的 server，不能放行。
            None => true,
            Some(_) if server == "*" => false,
            Some(list) => list.iter().any(|s| s.eq_ignore_ascii_case(server)),
        }
    }

    pub fn allows(&self, tool: &str) -> bool {
        if HOST_INTRINSIC.contains(&tool) {
            return true;
        }
        // 旧 `.md` 角色没有 groups 键：保持「不限制」，不能把兼容层变成静默的能力回收。
        if !self.groups_declared {
            return true;
        }
        let Some(group) = tool_group(tool) else {
            // 动态注册工具没有组语义：它们不是工作区能力，默认放行。
            return true;
        };
        if !self.groups.contains(&group) {
            return false;
        }
        if group == ToolGroup::Mcp {
            if let Some(server) = mcp_server_of(tool) {
                return self.allows_mcp_server(&server);
            }
        }
        true
    }

    /// `None` = 放行；`Some(reason)` = 拒绝及人读原因（装配期与执行期共用）。
    pub fn check(&self, tool: &str) -> Option<String> {
        if self.allows(tool) {
            return None;
        }
        // 组已放行、但 `allowedMcpServers` 排除了这个 server：原因必须说清是哪条限制，
        // 不能回报成「缺少 mcp 组」（那会让模型去改一个根本不缺的组）。
        if let Some(server) = mcp_server_of(tool) {
            if self.groups_declared && self.groups.contains(&ToolGroup::Mcp) {
                let allowed = self
                    .allowed_mcp_servers
                    .as_ref()
                    .map(|list| {
                        if list.is_empty() {
                            "（空）".to_string()
                        } else {
                            list.join(", ")
                        }
                    })
                    .unwrap_or_else(|| "全部".to_string());
                return Some(format!(
                    "角色 `{}` 的 `allowedMcpServers` 只允许 [{}]，不包含 server `{}`，因此拒绝调用 `{tool}`。这是角色契约的硬限制；需要该 server 请让操作者换角色。",
                    self.role, allowed, server
                ));
            }
        }
        let group = tool_group(tool)?;
        let allowed = self
            .groups
            .iter()
            .map(|g| g.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "角色 `{}` 的能力组是 [{allowed}]，不含 `{}` 组，因此拒绝调用 `{tool}`。             这是角色契约的硬限制；需要该能力时请让操作者换一个包含 `{}` 的角色，             或把任务拆给具备该能力的队友。",
            self.role,
            group.as_str(),
            group.as_str()
        ))
    }

    /// 路径级限制：`write_file` / `edit_file` 的每个目标路径都要过 `fileRegex`。
    ///
    /// 装配期只能裁到「组」这一层（模型要等参数生成后才知道写哪个文件），因此这里
    /// **执行期必须再判一次**。判定对象是**会话 cwd 相对路径**（绝对路径落在 cwd 下时
    /// 先剥前缀），与 Zoo-Code 把 `fileRegex` 应用在工作区相对路径上的口径一致。
    pub fn check_call(&self, tool: &str, args: &serde_json::Value, cwd: &str) -> Option<String> {
        if let Some(reason) = self.check(tool) {
            return Some(reason);
        }
        // `mcp_reconnect` 是 Mcp 组的宿主入口：组放行后还要看目标 server 是否在
        // `allowedMcpServers` 里。否则模式可以拉起一个它根本不允许使用的 server
        // （工具仍然会被过滤，但子进程/网络副作用已经发生）。
        if tool == "mcp_reconnect" {
            if let Some(server) = args.get("server").and_then(serde_json::Value::as_str) {
                if !self.allows_mcp_server(server.trim()) {
                    let allowed = self
                        .allowed_mcp_servers
                        .as_ref()
                        .map(|list| {
                            if list.is_empty() {
                                "（空）".to_string()
                            } else {
                                list.join(", ")
                            }
                        })
                        .unwrap_or_else(|| "全部".to_string());
                    return Some(format!(
                        "角色 `{}` 的 `allowedMcpServers` 只允许 [{}]，不包含 server `{}`，因此拒绝 `mcp_reconnect`。",
                        self.role, allowed, server.trim()
                    ));
                }
            }
        }
        if self.file_restrictions.is_empty() {
            return None;
        }
        let paths = tool_paths(tool, args);
        if paths.is_empty() {
            return None;
        }
        let bad: Vec<String> = paths
            .into_iter()
            .filter(|p| {
                let Some(rel) = normalize_rel(p, cwd) else {
                    // 越出工作区 / 无法归一的路径按不匹配处理（fail-closed）。
                    return true;
                };
                !self
                    .file_restrictions
                    .iter()
                    .filter(|r| r.group == ToolGroup::Edit)
                    .any(|r| regex_matches(&r.regex, &rel))
            })
            .collect();
        if bad.is_empty() {
            return None;
        }
        let rules = self
            .file_restrictions
            .iter()
            .filter(|r| r.group == ToolGroup::Edit)
            .map(|r| {
                if r.description.trim().is_empty() {
                    format!("`{}`", r.regex)
                } else {
                    format!("`{}`（{}）", r.regex, r.description)
                }
            })
            .collect::<Vec<_>>()
            .join("、");
        Some(format!(
            "角色 `{}` 的 `edit` 能力允许修改的文件正则是 {rules}；这些路径不匹配：{}。             这是角色契约的硬限制；需要编辑其它文件请让操作者换角色，或把该写域派给别的队友。",
            self.role,
            bad.join("、")
        ))
    }
}

/// 从 MCP 工具全名 `mcp__<server>__<tool>` 取出 server 名；非 MCP 工具返回 None。
fn mcp_server_of(tool: &str) -> Option<String> {
    crate::tools::catalog::split_external_full_name(
        tool,
        crate::integrations::mcp::TOOL_PREFIX,
        crate::integrations::mcp::TOOL_SEPARATOR,
    )
    .map(|(server, _)| server)
}

/// 取 `write_file` / `edit_file` 的目标路径（`edit_file` 支持 `path` 与 `files[]` 两种形态）。
///
/// `@` 前缀是 `edit_file` 的显式相对路径写法，和路径本身一起归一；不是路径的字段不猜。
fn tool_paths(tool: &str, args: &serde_json::Value) -> Vec<String> {
    match tool {
        "write_file" | "edit_file" => {}
        _ => return Vec::new(),
    }
    let mut out = Vec::new();
    if let Some(p) = args.get("path").and_then(serde_json::Value::as_str) {
        out.push(p.trim().trim_start_matches('@').to_string());
    }
    if let Some(files) = args.get("files").and_then(serde_json::Value::as_array) {
        for f in files {
            if let Some(p) = f.get("path").and_then(serde_json::Value::as_str) {
                out.push(p.trim().trim_start_matches('@').to_string());
            }
        }
    }
    out
}

/// 把绝对路径词法归一为 `(根前缀, 分量)`；`..` 越出根返回 `None`。
fn normalize_abs_parts(path: &str) -> Option<(String, Vec<String>)> {
    let p = path.trim().replace('\\', "/");
    let (root, rest) = if let Some(stripped) = p.strip_prefix("//") {
        let mut parts = stripped.split('/');
        let server = parts.next().filter(|s| !s.is_empty())?;
        let share = parts.next().filter(|s| !s.is_empty())?;
        (
            format!("//{server}/{share}"),
            parts.collect::<Vec<_>>().join("/"),
        )
    } else if p.len() >= 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':' {
        (
            p[..2].to_ascii_lowercase(),
            p[2..].trim_start_matches('/').to_string(),
        )
    } else if p.starts_with('/') {
        ("/".to_string(), p.trim_start_matches('/').to_string())
    } else {
        return None;
    };
    let mut parts: Vec<String> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s.to_string()),
        }
    }
    Some((root, parts))
}

/// 取工作区相对路径（供角色 `fileRegex` 匹配）。
///
/// 必须**词法消解 `.`/`..` 并按分量比较根前缀**：只做字符串 `strip_prefix` 时
/// `docs/../secret.md` 会以 `^docs/` 通过匹配却实际写到工作区根，`D:/repo2/x` 也会被
/// `D:/repo` 误剥前缀——两条都是角色「硬限制」的绕过口子。解析不出工作区内的路径
/// （越界 / 别的前缀）返回 `None`，调用方按不匹配处理。
fn normalize_rel(path: &str, cwd: &str) -> Option<String> {
    let p = path.trim().replace('\\', "/");
    if let Some((proot, pparts)) = normalize_abs_parts(&p) {
        let (broot, bparts) = normalize_abs_parts(cwd)?;
        let root_same = if cfg!(windows) {
            proot.eq_ignore_ascii_case(&broot)
        } else {
            proot == broot
        };
        if !root_same || pparts.len() < bparts.len() {
            return None;
        }
        for (a, b) in pparts.iter().zip(&bparts) {
            let same = if cfg!(windows) {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            };
            if !same {
                return None;
            }
        }
        return Some(pparts[bparts.len()..].join("/"));
    }
    // 相对路径：从工作区根起算，`..` 不得逃出工作区。
    let mut parts: Vec<String> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s.to_string()),
        }
    }
    Some(parts.join("/"))
}

fn regex_matches(pattern: &str, path: &str) -> bool {
    match regex::Regex::new(pattern) {
        Ok(re) => re.is_match(path),
        Err(e) => {
            tracing::warn!(pattern, "角色 fileRegex 无效，按不匹配处理: {e}");
            false
        }
    }
}

/// 宿主内在工具：与「改工作区」无关，任何角色都必须保留。
///
/// 名单是**白名单**：新增内置工具默认按工作区能力归类，`pipeline::MUTATING_TOOLS` 与
/// `roles::tests` 的两条清单用例会把「新工具忘了归类」变成红色。
const HOST_INTRINSIC: &[&str] = &[
    "todo_write",
    "finish_task",
    "get_goal",
    "create_goal",
    "update_goal",
    "request_teammate",
    "assign_task",
    "wait_teammate",
    "list_teammates",
    "get_teammate_transcript",
    "dismiss_teammate",
];

/// 工具 → 能力组。`None` = 不是工作区能力（动态工具 / 未知名字）。
fn tool_group(tool: &str) -> Option<ToolGroup> {
    if tool.starts_with(crate::integrations::mcp::TOOL_PREFIX)
        || tool.starts_with(crate::integrations::plugins::TOOL_PREFIX)
        || tool == "mcp_reconnect"
    {
        return Some(ToolGroup::Mcp);
    }
    match tool {
        "read_file" | "list_dir" | "search_code" | "ahk_diagnostics" | "use_skill"
        | "use_command" => Some(ToolGroup::Read),
        "ask_user_question" => Some(ToolGroup::Ask),
        "write_file" | "edit_file" => Some(ToolGroup::Edit),
        "run_command" | "run_background" | "wait_task" | "get_task_output" | "kill_task" => {
            Some(ToolGroup::Command)
        }
        _ => None,
    }
}
