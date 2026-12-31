//! 给定角色，这个工具能不能用：能力组裁剪、MCP server 白名单、队友工具开关与宿主内在工具。
//!
//! 为什么单独一个文件：`roles.rs` 回答「角色从哪来、怎么选」，本节回答「这份角色允许
//! 模型做什么」。两者的改动理由完全不同——那边随文件格式与选择链调整，这边随能力语义
//! 与拒绝文案调整；混在一起时，改一句拒绝文案要先读完整个装载流程。
//!
//! 搬出来**语义一行未改**：判据、文案、语句顺序全部照搬（只把 `super::` 前缀调过来）。

use super::{Role, ToolGroup};

/// 角色能力策略：把 `tools` / `team_tools` / MCP 白名单翻译成「这个工具能不能用」。
///
/// **只有工作区能力与提问受 `tools` 约束**；宿主内在工具（结单 / 待办 / 目标）永不裁剪；
/// 队友六工具（[`TEAM_TOOLS`]）由 `team_tools` 单独开关（缺省 false）。三者不是同一种权限，
/// 不能共用一张白名单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicy {
    /// 生效角色 id（只用于拒绝文案，让模型知道「是谁的契约」拒绝了它）。
    role: String,
    /// `tools` 是否被显式声明；false = 未写这个键（不限制工作区能力）。
    tools_declared: bool,
    /// 声明的工作区能力组。
    tools: Vec<ToolGroup>,
    /// MCP server 白名单；None = 全部，Some([]) = 一个都不允许。
    allowed_mcp_servers: Option<Vec<String>>,
    /// 是否允许队友六工具（角色 `team_tools`，缺省 false）。
    team_tools: bool,
}

impl ToolPolicy {
    /// 不限制（没有角色上下文 / 角色不存在时的回落）。
    pub fn unrestricted() -> Self {
        Self {
            role: String::new(),
            tools_declared: false,
            tools: Vec::new(),
            allowed_mcp_servers: None,
            // 没有角色上下文 = 不做角色契约限制（与 tools 的「未声明」同一取向）。
            team_tools: true,
        }
    }

    pub fn for_role(role: &Role) -> Self {
        Self {
            role: role.id.clone(),
            tools_declared: role.tools_declared,
            tools: role.tools.clone(),
            allowed_mcp_servers: role.allowed_mcp_servers.clone(),
            team_tools: role.team_tools,
        }
    }

    /// MCP server 白名单的单 server 判定（`None` = 全部；`Some([])` = 全禁）。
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
        // 队友六工具由 `team_tools` 单独开关（缺省 false）：它们不是宿主内在工具，
        // 一个不负责派活的角色（包括子代理）拿不到它们。
        if TEAM_TOOLS.contains(&tool) {
            return self.team_tools;
        }
        if HOST_INTRINSIC.contains(&tool) {
            return true;
        }
        // 未写 `tools` 键的角色：不限制工作区能力（不把可选键变成静默的能力回收）。
        if !self.tools_declared {
            return true;
        }
        let Some(group) = tool_group(tool) else {
            // 动态注册工具没有组语义：它们不是工作区能力，默认放行。
            return true;
        };
        if !self.tools.contains(&group) {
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
        // 队友工具被角色契约关掉时，原因必须点名 team_tools（而不是说缺某个能力组——
        // 那会让模型去改一个根本无关的字段）。
        if TEAM_TOOLS.contains(&tool) {
            return Some(format!(
                "角色 `{}` 未开启 `team_tools`（缺省关闭），因此拒绝调用队友工具 `{tool}`。这是角色契约的硬限制；需要派队友请让操作者换一个开启 `team_tools` 的角色。",
                self.role
            ));
        }
        // 组已放行、但 `allowedMcpServers` 排除了这个 server：原因必须说清是哪条限制，
        // 不能回报成「缺少 mcp 组」（那会让模型去改一个根本不缺的组）。
        if let Some(server) = mcp_server_of(tool) {
            if self.tools_declared && self.tools.contains(&ToolGroup::Mcp) {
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
            .tools
            .iter()
            .map(|g| g.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "角色 `{}` 的 `tools` 是 [{allowed}]，不含 `{}` 组，因此拒绝调用 `{tool}`。这是角色契约的硬限制；需要该能力时请让操作者换一个包含 `{}` 的角色，或把任务拆给具备该能力的队友。",
            self.role,
            group.as_str(),
            group.as_str()
        ))
    }

    /// 执行期再判一次（参数级）：组放行后，`mcp_reconnect` 的目标 server 还要过白名单。
    ///
    /// 装配期只能裁到「组」这一层（模型要等参数生成后才知道连哪个 server），因此这里
    /// **执行期必须再判一次**；否则角色可以拉起一个它根本不允许使用的 server
    /// （工具仍然会被过滤，但子进程/网络副作用已经发生）。
    pub fn check_call(&self, tool: &str, args: &serde_json::Value) -> Option<String> {
        if let Some(reason) = self.check(tool) {
            return Some(reason);
        }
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
        None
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

/// 宿主内在工具：与「改工作区」无关，任何角色都必须保留（队友工具**不在**此列，
/// 它们由 `team_tools` 单独开关）。
///
/// 名单是**白名单**：新增内置工具时人工确认它归 `HOST_INTRINSIC`、`tool_group` 还是
/// `TEAM_TOOLS`（当前没有「新工具忘了归类」的自动门禁）；队友六工具另有
/// `roles::tests::队友工具名单与tool_defs一致` 对拍 `subagent::tool_defs()` 与
/// `TEAM_TOOLS`，漏项或改名会红。
const HOST_INTRINSIC: &[&str] = &[
    "todo_write",
    "finish_task",
    "get_goal",
    "propose_goal",
    "update_goal",
];

/// 队友六工具：与宿主内在工具分开，由角色的 `team_tools` 单独开关（缺省 false）。
///
/// 子代理会话因深度上限从来不会拿到它们（下发侧由 `can_dispatch` 判），角色层的这六个
/// 开关回答的是「这个角色是否负责派队友」——入口角色 `coder` 开启，子代理 `general-purpose` 关闭。
pub(super) const TEAM_TOOLS: &[&str] = &[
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
        // Tavily 网络查询：只读类（webs 检索 / 提取正文），归 read 组——
        // 具 read 组的角色可用，显式空 tools 仍拿不到。
        "tavily_search" | "tavily_extract" | "tavily_crawl" | "tavily_map" | "tavily_research"
        | "tavily_usage" | "tavily_feedback" | "tavily_keys_status" => Some(ToolGroup::Read),
        "ask_user_question" => Some(ToolGroup::Ask),
        "write_file" | "edit_file" => Some(ToolGroup::Edit),
        "run_command" | "background_run" | "background_wait" | "background_output"
        | "background_kill" => Some(ToolGroup::Command),
        _ => None,
    }
}
