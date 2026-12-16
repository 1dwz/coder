//! `tools::assembly` 的契约测试：条件性工具的追加与去重。

use super::*;

fn def(name: &str) -> crate::contracts::ToolDef {
    crate::contracts::ToolDef {
        name: name.into(),
        description: "d".into(),
        parameters: serde_json::json!({"type":"object"}),
    }
}

/// 追加项不得重复：某 MCP server 恰好注册了同名工具时，`defs` 里只能有一份，
/// 否则上游以 400 `the tool name is invalid or duplicated` 拒收整个请求。
#[test]
fn 追加项不与已有defs重复() {
    let mut defs = vec![def("use_skill"), def("todo_write"), def("mcp_reconnect")];
    append_conditional_defs(&mut defs, &["s1".to_string()], &["cmd1".to_string()]);
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    // 全部**无条件**条件项都应在场。
    for want in [
        "use_skill",
        crate::prompt::commands::TOOL_NAME,
        "mcp_reconnect",
        crate::engine::todo::TOOL_NAME,
        crate::engine::finish::TOOL_NAME,
    ] {
        assert!(
            names.contains(&want),
            "{want} 应在追加后的集合里: {names:?}"
        );
    }
    for n in ["use_skill", "todo_write", "mcp_reconnect"] {
        assert_eq!(
            names.iter().filter(|x| **x == n).count(),
            1,
            "同名项不得重复: {names:?}"
        );
    }
    // 已有三项 + use_command + finish_task。
    assert_eq!(defs.len(), 5, "追加结果: {names:?}");
}
