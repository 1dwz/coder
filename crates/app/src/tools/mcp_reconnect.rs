//! `mcp_reconnect` 工具的定义（**它的家**：工具层）。
//!
//! 为什么从 `agent` 搬到这里（2026-11）：这份定义原先住在执行器里，于是
//! 「内置工具目录」`tool_catalog` 要反向依赖 `agent` 才能拿到它——而那正是
//! 架构债的主体（原 `frontend/gates/archEdges.test.mjs` 的登记表已随 2026-12 前端重写删除，
//! 当前无机械门禁）。工具的定义
//! 属于工具层，执行器只负责分发，不负责声明。
//!
//! **两种用途，同一实现**：
//! 1. **按需加载**（`lazy` server 的主路径）：`lazy` server 的工具不预先下发，系统提示
//!    的 `<capabilities>` 段会列出清单；模型据此主动连接，其工具从**下一轮**起进入可用工具列表。
//! 2. **重连自救**：会话中途某 server 掉线，或改完 server 代码后要重载工具。

use crate::model::llm::ToolSchema;

/// `mcp_reconnect` 工具定义：连接 / 重连某个外部 MCP server。
pub fn mcp_reconnect_tool_def() -> ToolSchema {
    ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": "mcp_reconnect",
            "description": "连接指定的外部 MCP server，返回连接结果与工具清单。\
                             ① 加载按需 server：<capabilities> 段列有「尚未连接」的 server，工具不在列表里；调它连接后其工具从下一轮起可用。\
                             ② 重连：某 server 报错、掉线或怀疑未连接时重连恢复。\
                             连接大 server 会增加每轮请求体积，只加载真正需要的。\
                             传 server=\"*\" 只重连当前已连接的 server（刷新工具），不加载未连接的。",
            "parameters": {
                "type": "object",
                "properties": {
                    "server": {"type": "string", "description": "MCP server 名（<capabilities> 段清单）；\"*\" 重连当前已连接的全部"}
                },
                "required": ["server"]
            }
        }),
    }
}

/// `mcp_reconnect` 的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
///
/// 同一份定义只写一次——委托 [`mcp_reconnect_tool_def`]，不复制 schema 字面量。
pub fn mcp_reconnect_tool_def_def() -> crate::contracts::ToolDef {
    crate::contracts::ToolDef::from_json(&mcp_reconnect_tool_def().function)
}

#[cfg(test)]
mod tests;
