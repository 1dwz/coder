//! `tool_assembly` 的契约测试：条件性工具的追加与去重。

use super::*;

fn def(name: &str) -> common::ToolDef {
    common::ToolDef {
        name: name.into(),
        description: "d".into(),
        parameters: serde_json::json!({"type":"object"}),
    }
}

/// 追加项不得重复：某 MCP server 恰好注册了同名工具时，`defs` 里只能有一份，
/// 否则上游以 400 `the tool name is invalid or duplicated` 拒收整个请求。
/// 角色白名单裁剪下发集合，但**收尾工具与团队工具不受约束**。
///
/// 反向对照（两条，各自单独红）：
/// ① 去掉 `d.name == crate::finish::TOOL_NAME` → 模型拿到一个永远无法收尾的工具集；
/// ② 去掉 `crate::team::tool::is_team_tool` → 成员的 `team_report` 被裁掉，
///    任务永远无法完成（成员看不到回报工具）。
#[test]
fn 角色白名单裁剪但保留收尾与团队工具() {
    use crate::test_support::{fresh_temp_dir, open_db};
    let data = fresh_temp_dir("assembly-whitelist");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    std::fs::create_dir_all(crate::roles::root()).unwrap();
    std::fs::write(
        crate::roles::root().join("limited.md"),
        "---\nname: Limited\ntools: read_file\n---\n\n只读角色。\n",
    )
    .unwrap();
    let db = open_db(&fresh_temp_dir("assembly-whitelist-db"));
    let s = db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&db, &s.id, Some("limited")).unwrap();

    let mut defs = vec![
        def("read_file"),
        def("write_file"),
        def("run_command"),
        def(crate::finish::TOOL_NAME),
        def(crate::team::tool::REPORT),
    ];
    apply_role_tools(&mut defs, &db, "D:/ws", Some(&s.id));
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert!(
        names.contains(&"read_file"),
        "白名单内的工具必须保留: {names:?}"
    );
    assert!(
        !names.contains(&"write_file") && !names.contains(&"run_command"),
        "白名单外的工具必须被裁掉: {names:?}"
    );
    assert!(
        names.contains(&crate::finish::TOOL_NAME),
        "收尾工具不得被裁（否则该角色永远交不了货）: {names:?}"
    );
    assert!(
        names.contains(&crate::team::tool::REPORT),
        "团队工具由身份决定，不受角色白名单约束: {names:?}"
    );

    // 没声明白名单的角色：一个都不裁（与引入白名单之前完全一致）。
    let s2 = db.create_session("D:/ws").unwrap();
    let mut all = vec![def("read_file"), def("write_file")];
    apply_role_tools(&mut all, &db, "D:/ws", Some(&s2.id));
    assert_eq!(all.len(), 2, "默认 Worker 不设白名单，不得裁剪");
}

#[test]
fn 追加项不与已有defs重复() {
    let mut defs = vec![def("use_skill"), def("todo_write"), def("mcp_reconnect")];
    append_conditional_defs(&mut defs, &["s1".to_string()], &["cmd1".to_string()]);
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    // 全部**无条件**条件项都应在场。
    for want in [
        "use_skill",
        crate::commands::TOOL_NAME,
        "mcp_reconnect",
        crate::todo::TOOL_NAME,
        crate::finish::TOOL_NAME,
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
