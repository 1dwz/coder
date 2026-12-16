//! 外部能力来源：MCP、插件、生命周期 hooks。
//!
//! 三条轴各自独立解析、独立热重载；写错一条不影响另一条。

/// 生命周期 hook（claude / codex 兼容）：工具调用前后、提示词、收尾时跑用户脚本。
pub(crate) mod hooks;
pub(crate) mod mcp;
pub(crate) mod plugins;
