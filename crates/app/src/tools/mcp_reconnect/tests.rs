//! `mcp_reconnect` 工具定义的契约测试。

use super::*;

#[test]
fn mcp_reconnect工具定义完整() {
    let td = mcp_reconnect_tool_def();
    let f = &td.function;
    assert_eq!(
        f.get("name").and_then(|v| v.as_str()),
        Some("mcp_reconnect")
    );
    assert!(f
        .get("description")
        .and_then(|v| v.as_str())
        .map(|d| d.contains("重连"))
        .unwrap_or(false));
    // 必填参数 server
    let params = f.get("parameters").expect("应有 parameters");
    let required = params
        .get("required")
        .and_then(|v| v.as_array())
        .expect("应有 required");
    assert!(required.iter().any(|v| v.as_str() == Some("server")));
}
