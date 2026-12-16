//! 外部能力来源：MCP、插件、生命周期 hooks。
//!
//! 三条轴各自独立解析、独立热重载；写错一条不影响另一条。

pub(crate) mod hooks;
pub(crate) mod mcp;
pub(crate) mod plugins;
