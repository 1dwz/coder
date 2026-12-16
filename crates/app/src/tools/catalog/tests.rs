use super::*;

fn def(name: &str) -> crate::contracts::ToolDef {
    crate::contracts::ToolDef {
        name: name.into(),
        description: "d".into(),
        parameters: serde_json::json!({"type":"object"}),
    }
}
#[test]
fn 工具定义不变时复用同一快照() {
    let cache = ToolSchemaCache::new();
    let a = cache.get_or_build(vec![def("b"), def("a")], &[], &[]);
    let b = cache.get_or_build(vec![def("a"), def("b")], &[], &[]);
    assert!(Arc::ptr_eq(&a, &b));
}

#[test]
fn 工具定义变化时刷新快照() {
    let cache = ToolSchemaCache::new();
    let a = cache.get_or_build(vec![def("a")], &[], &[]);
    let b = cache.get_or_build(vec![def("a"), def("b")], &[], &[]);
    assert!(!Arc::ptr_eq(&a, &b));
}

/// 回归：外部工具与内置/追加项同名时，下发的 tools **不得出现重复 name**。
///
/// 上游（实测 deepseek 渠道）对重复工具名直接以 400
/// `the tool name is invalid or duplicated` 拒收**整个请求**——即一个插件或
/// MCP server 只要注册了与 `use_skill` / `todo_write` / `finish_task` / `mcp_reconnect`
/// 同名的工具，就会让**所有**对话全部失败，且报错指向模型侧、极难归因。
///
/// `defs` 来自内置 + MCP + 插件，完全可能已含同名项。
#[test]
fn 工具名不重复_外部与追加项撞名也去重() {
    let defs = vec![def("mcp_reconnect"), def("use_skill"), def("todo_write")];
    let cache = ToolSchemaCache::new();
    // skills 非空 → 会尝试追加 use_skill；mcp_reconnect / todo_write 恒追加。
    // 三者都必须被去重挡掉。
    let s = cache.get_or_build(defs, &["s1".to_string()], &[]);
    let names: Vec<String> = s
        .iter()
        .map(|t| t.function["name"].as_str().unwrap_or("").to_string())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    let unique = {
        let mut u = sorted.clone();
        u.dedup();
        u.len()
    };
    assert_eq!(
        sorted.len(),
        unique,
        "下发 tools 存在重复 name（上游会 400 拒收）: {names:?}"
    );
    // 三个名字都应恰好各出现一次
    for n in ["mcp_reconnect", "use_skill", "todo_write"] {
        assert_eq!(
            names.iter().filter(|x| *x == n).count(),
            1,
            "`{n}` 应恰好一次: {names:?}"
        );
    }
}

/// 回归：`defs` 自身含重复 name 时也必须去重（MCP 与插件各自命名空间隔离，
/// 但内置工具与外部工具同名、或两个来源产出同一全名时仍可能出现重复）。
#[test]
fn 工具名不重复_defs内部重复也去重() {
    let defs = vec![def("read_file"), def("read_file"), def("other")];
    let cache = ToolSchemaCache::new();
    let s = cache.get_or_build(defs, &[], &[]);
    let names: Vec<String> = s
        .iter()
        .map(|t| t.function["name"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(
        names.iter().filter(|x| *x == "read_file").count(),
        1,
        "defs 内部重复必须去重: {names:?}"
    );
}

/// 去重后仍应保留「外部工具优先于内置定义」的语义：`defs` 中先出现的那份保留。
/// （排序出去重会让同名项相邻，`dedup_by` 保留首个即可。）
#[test]
fn 去重保留首个定义() {
    let mut external = def("read_file");
    external.description = "来自外部工具的 read_file".into();
    let defs = vec![external, def("read_file")];
    let cache = ToolSchemaCache::new();
    let s = cache.get_or_build(defs, &[], &[]);
    let rf = s
        .iter()
        .find(|t| t.function["name"] == "read_file")
        .expect("read_file 应存在");
    assert_eq!(
        rf.function["description"], "来自外部工具的 read_file",
        "应保留首个出现的定义"
    );
}

/// 回归护栏：MCP server 与插件同名（都叫 `github`）且暴露同名工具时，全名必须不同。
///
/// 修复前二者都用 `<name>__<tool>`，会产出完全相同的 `github__search_code`，
/// 使下发给模型的 `tools` 出现重复 name，上游以 400
/// `the tool name is invalid or duplicated` 拒收（实测 deepseek 渠道）。
/// 现在 MCP 用 `mcp__` 前缀、插件用 `ex__` 前缀，命名空间隔离。
#[test]
fn 同名mcp与插件工具全名不冲突() {
    let mcp = crate::integrations::mcp::full_tool_name("github", "search_code");
    let plugin = crate::integrations::plugins::full_tool_name("github", "search_code");
    assert_ne!(mcp, plugin, "同名 MCP/插件工具全名不得相同");
    assert_eq!(mcp, "mcp__github__search_code");
    assert_eq!(plugin, "ex__github__search_code");
}
/// 外部工具全名的解析（唯一实现）——两个命名空间共用同一套规则。
///
/// 反向对照（已实测会红）：
/// - 把 `rest.find(separator)` 改成 `rest.rfind(separator)` → 「工具名自身含分隔符」
///   那条即红（`mcp__a__b__c` 会被切成 `a__b` + `c`，正确答案是 `a` + `b__c`）；
/// - 去掉任一段非空检查 → `mcp__server__` 那条即红；
/// - 前缀不匹配时回落成「整体当来源」 → 串台那几条即红。
///
/// ⚠ **选样例的教训**：最初只写了 `mcp__ahk__ahk_check_syntax`，它**区分不出** find 与 rfind
/// （那段里 `__` 只出现一次，两种实现同果）——反向对照因此**假绿**过一次。
/// 要钉住「按首个切」，样例必须让**工具名自身含分隔符**。
#[test]
fn 外部工具全名按首个分隔符切分() {
    let (mcp, sep) = (
        crate::integrations::mcp::TOOL_PREFIX,
        crate::integrations::mcp::TOOL_SEPARATOR,
    );
    let (ex, _) = (
        crate::integrations::plugins::TOOL_PREFIX,
        crate::integrations::plugins::TOOL_SEPARATOR,
    );

    assert_eq!(
        split_external_full_name("mcp__github__get_me", mcp, sep),
        Some(("github".into(), "get_me".into()))
    );
    // **关键样例**：工具名自身含分隔符 → 只能按首个切（唯一能区分 find / rfind 的形态）
    assert_eq!(
        split_external_full_name("mcp__a__b__c", mcp, sep),
        Some(("a".into(), "b__c".into()))
    );
    // 真实形态（工具名带下划线，来源名是短英文）
    assert_eq!(
        split_external_full_name("mcp__ahk__ahk_check_syntax", mcp, sep),
        Some(("ahk".into(), "ahk_check_syntax".into()))
    );
    // 插件侧同一套规则，只是前缀不同
    assert_eq!(
        split_external_full_name("ex__demo__do_thing", ex, sep),
        Some(("demo".into(), "do_thing".into()))
    );

    // 前缀不匹配（含「拿 MCP 的前缀去解插件名」这种串台）一律 None
    assert_eq!(split_external_full_name("github__get_me", mcp, sep), None);
    assert_eq!(
        split_external_full_name("ex__github__get_me", mcp, sep),
        None
    );
    assert_eq!(
        split_external_full_name("mcp__github__get_me", ex, sep),
        None
    );
    // 缺分隔符 / 任一段为空
    assert_eq!(
        split_external_full_name("mcp__no_separator", mcp, sep),
        None
    );
    assert_eq!(split_external_full_name("mcp__server__", mcp, sep), None);
    assert_eq!(split_external_full_name("mcp____tool", mcp, sep), None);
    assert_eq!(split_external_full_name("", mcp, sep), None);
}

/// 协议工具名由工具定义推出（改名时这里自动跟随，不写死字面量）。
#[test]
fn 协议工具名来自工具定义() {
    let proto = crate::tools::protocol::protocol_names();
    assert_eq!(
        proto.len(),
        2,
        "协议工具就是 todo_write / finish_task: {proto:?}"
    );
    assert!(proto.contains(&crate::engine::todo::TOOL_NAME.to_string()));
    assert!(proto.contains(&crate::engine::finish::TOOL_NAME.to_string()));
}

/// 契约护栏：`get_or_build` **不得**自行追加条件性工具。
///
/// 这是「过滤后再被追加回来」这个缺陷的根因所在：只要 `get_or_build` 内部还留着
/// 任何追加逻辑，调用方的策略过滤就会被架空，且症状是「配置生效了但工具还在」，
/// 极难归因。本测试用「只传 read_file、却带非空 skills」验证：
/// 产出的 schema 里必须**只有** read_file。
#[test]
fn get_or_build不自行追加条件工具() {
    let cache = ToolSchemaCache::new();
    let schemas = cache.get_or_build(vec![def("read_file")], &["s1".to_string()], &[]);
    let names: Vec<String> = schemas
        .iter()
        .map(|t| t.function["name"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(
        names,
        vec!["read_file".to_string()],
        "get_or_build 只应转换传入的 defs，不得自行追加（追加是调用方职责）: {names:?}"
    );
}
