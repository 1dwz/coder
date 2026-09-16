use std::sync::{Arc, Mutex};

use crate::llm::ToolSchema;

/// 跨 run 复用最终 tools schema。
///
/// MCP/插件工具只在工具定义、技能集合或主代理能力发生变化时重建；
/// 每个 run 仍取得自己的 Arc 快照，保证运行期间工具集合不会中途变化。
pub struct ToolSchemaCache {
    entry: Mutex<Option<(String, Arc<Vec<ToolSchema>>)>>,
}

impl ToolSchemaCache {
    pub fn new() -> Self {
        Self {
            entry: Mutex::new(None),
        }
    }

    /// 把 `defs` 转成下发给模型 `tools` 字段的 schema 列表，并按 `key` 缓存。
    ///
    /// **本函数不再追加任何工具**：条件性内置工具（`use_skill` / `spawn_subagent` /
    /// `mcp_reconnect`）由调用方先经 [`append_conditional_defs`] 并入 `defs`。
    ///
    /// 为何必须如此：本缓存以 `defs` 为键。若在函数内部追加，调用方就无法在
    /// 「追加之后、缓存之前」插入项目级工具开关的过滤——过滤结果会被这层追加覆盖
    /// （白名单模式下 `spawn_subagent` 会被重新加回来，限制形同虚设）。
    /// 把追加上移到调用方，工具集合的装配顺序才成为一条直线：
    /// 收集（内置+MCP+插件）→ 追加条件项 → 策略过滤 → 去重 → 缓存。
    pub fn get_or_build(
        &self,
        mut defs: Vec<common::ToolDef>,
        skills: &[String],
        allow_subagents: bool,
        subagents_available: bool,
    ) -> Arc<Vec<ToolSchema>> {
        // 去重（按 name，保留首次出现）：外部工具（MCP / 插件）可能注册与内置或
        // 后续追加项同名的工具，重复 name 会让上游以 400
        // `the tool name is invalid or duplicated` 拒收**整个请求**。
        // 必须先排序再去重，使「保留哪一个」与调用方传入顺序无关（deterministic）。
        defs.sort_by(|a, b| a.name.cmp(&b.name));
        defs.dedup_by(|a, b| a.name == b.name);
        let key = serde_json::to_string(&serde_json::json!({
            "defs": &defs,
            "skills": skills,
            "allow_subagents": allow_subagents,
            "subagents_available": subagents_available,
        }))
        .unwrap_or_default();

        if let Ok(guard) = self.entry.lock() {
            if let Some((cached_key, schemas)) = &*guard {
                if cached_key == &key {
                    return schemas.clone();
                }
            }
        }

        let schemas: Vec<ToolSchema> = defs
            .into_iter()
            .map(|td| ToolSchema {
                r#type: "function".into(),
                function: serde_json::json!({
                    "name": td.name,
                    "description": td.description,
                    "parameters": td.parameters,
                }),
            })
            .collect();

        let schemas = Arc::new(schemas);
        if let Ok(mut guard) = self.entry.lock() {
            *guard = Some((key, schemas.clone()));
        }
        schemas
    }
}

/// 把计划工具与条件性内置工具追加进 `defs`。
///
/// **从 `get_or_build` 内部提到公开函数**，是为了让项目级工具开关能在**统一位置**
/// 过滤整个工具集合：这三个工具也是内置工具，用户理应能用 `.coder/tools.json` 关掉它们
/// （例如白名单模式「只允许读写文件」必须同时禁掉 `spawn_subagent`）。
/// 若继续留在 `get_or_build` 内部追加，它们就会绕过策略过滤。
///
/// 追加条件（与旧实现逐一对应，行为不变）：
/// - `use_skill`：技能清单非空时才追加（无技能可加载则无意义）。
/// - `spawn_subagent`：主代理且子代理 runner 已注册时追加（子代理不能再派生，限深 1）。
/// - `mcp_reconnect`：恒追加（用于开发/调试 MCP 时自救）。
/// - `update_plan`：恒追加，负责短期任务计划；Goal 工具负责长期目标，两者保持独立。
///
/// 全部**条件性内置工具名**（单一来源）。
///
/// 为何必须是单一来源：`tool_policy::disabled_builtin` 需要知道「全部内置工具名」才能
/// 在白名单模式下把未放行的项列全。历史形态是在两处各写一份字面量清单——新增一个内置
/// 工具时漏改其中一处，白名单就会漏禁（用户以为已经禁掉，实际仍可调用）。
/// `append_conditional_defs` 与 `disabled_builtin` 都从这里取名单。
/// 注意：这里只列**不受运行时条件影响的名字**（use_skill 等始终存在），不含
/// `spawn_subagent`（仅在主会话 + runner 已注册时下发）——白名单剔除必须保守取全集，
/// 宁可多禁（用户可显式放行）也不得漏禁。
pub fn conditional_builtin_tool_names() -> Vec<String> {
    let mut names = vec![
        "use_skill".to_string(),
        crate::subagent::TOOL_NAME.to_string(),
        "mcp_reconnect".to_string(),
        crate::plan::TOOL_NAME.to_string(),
    ];
    names.extend(crate::goal::defs().into_iter().map(|d| d.name));
    names.sort();
    names.dedup();
    names
}

pub fn append_conditional_defs(
    defs: &mut Vec<common::ToolDef>,
    skills: &[String],
    allow_subagents: bool,
    subagents_available: bool,
) {
    let has = |defs: &Vec<common::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    // 追加项也可能已被前面的 defs 占用（某 MCP server 或插件恰好注册了同名工具），
    // 此处先去重避免下发两份同定义（上游会以 400 拒收）。
    if !skills.is_empty() && !has(defs, "use_skill") {
        defs.push(crate::skills::tool_def_def());
    }
    if allow_subagents && subagents_available && !has(defs, crate::subagent::TOOL_NAME) {
        defs.push(crate::subagent::tool_def_def());
    }
    if !has(defs, "mcp_reconnect") {
        defs.push(crate::agent::mcp_reconnect_tool_def_def());
    }
    if !has(defs, crate::plan::TOOL_NAME) {
        defs.push(crate::plan::tool_def_def());
    }
    for goal_def in crate::goal::defs() {
        if !has(defs, &goal_def.name) {
            defs.push(goal_def);
        }
    }
}

impl Default for ToolSchemaCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str) -> common::ToolDef {
        common::ToolDef {
            name: name.into(),
            description: "d".into(),
            parameters: serde_json::json!({"type":"object"}),
        }
    }

    /// 护栏：条件性内置工具名必须有**单一来源**且无重复。
    ///
    /// `tool_policy::disabled_builtin`（白名单剔除）与 `append_conditional_defs`
    /// （下发装配）都从这里取名单；若两处再各自硬编码，新增内置工具时会漏禁。
    #[test]
    fn 条件性内置工具名单一来源且无重复() {
        let names = conditional_builtin_tool_names();
        // 固定包含项：这些工具不受运行时条件影响，始终算内置
        for expected in ["use_skill", "spawn_subagent", "mcp_reconnect", "update_plan"] {
            assert!(
                names.iter().any(|n| n == expected),
                "条件性内置工具名单缺少 {expected}: {names:?}"
            );
        }
        // goal 三件套同样计入
        for g in crate::goal::defs() {
            assert!(
                names.contains(&g.name),
                "名单应含 goal 工具 {}: {names:?}",
                g.name
            );
        }
        // 无重复（去重后长度不变）
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "名单不应含重复项: {names:?}");
    }

    /// 护栏：`append_conditional_defs` 追加的每个工具名都必须在
    /// `conditional_builtin_tool_names()` 中——否则白名单会漏禁它（用户以为禁了，实际可用）。
    #[test]
    fn 追加的条件性工具均被白名单名单覆盖() {
        let mut defs = Vec::new();
        append_conditional_defs(&mut defs, &["some-skill".to_string()], true, true);
        let known = conditional_builtin_tool_names();
        for d in &defs {
            assert!(
                known.contains(&d.name),
                "追加工具 {} 不在白名单名单中，新增工具时须同步：{known:?}",
                d.name
            );
        }
    }

    #[test]
    fn 工具定义不变时复用同一快照() {
        let cache = ToolSchemaCache::new();
        let a = cache.get_or_build(vec![def("b"), def("a")], &[], false, false);
        let b = cache.get_or_build(vec![def("a"), def("b")], &[], false, false);
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn 工具定义变化时刷新快照() {
        let cache = ToolSchemaCache::new();
        let a = cache.get_or_build(vec![def("a")], &[], false, false);
        let b = cache.get_or_build(vec![def("a"), def("b")], &[], false, false);
        assert!(!Arc::ptr_eq(&a, &b));
    }

    /// 回归：外部工具与内置/追加项同名时，下发的 tools **不得出现重复 name**。
    ///
    /// 上游（实测 deepseek 渠道）对重复工具名直接以 400
    /// `the tool name is invalid or duplicated` 拒收**整个请求**——即一个插件或
    /// MCP server 只要注册了与 `use_skill` / `spawn_subagent` / `mcp_reconnect`
    /// 同名的工具，就会让**所有**对话全部失败，且报错指向模型侧、极难归因。
    ///
    /// 旧实现的三处追加（`use_skill` / `spawn_subagent` / `mcp_reconnect`）都是无条件的，
    /// 而 `defs` 来自内置 + MCP + 插件，完全可能已含同名项。
    #[test]
    fn 工具名不重复_外部与追加项撞名也去重() {
        let defs = vec![
            def("mcp_reconnect"),
            def("use_skill"),
            def("spawn_subagent"),
        ];
        let cache = ToolSchemaCache::new();
        // skills 非空 → 会尝试追加 use_skill；allow_subagents → 会尝试追加 spawn_subagent；
        // mcp_reconnect 恒追加。三者都必须被去重挡掉。
        let s = cache.get_or_build(defs, &["s1".to_string()], true, true);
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
        for n in ["mcp_reconnect", "use_skill", "spawn_subagent"] {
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
        let s = cache.get_or_build(defs, &[], false, false);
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
        let s = cache.get_or_build(defs, &[], false, false);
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
        let mcp = crate::mcp::full_tool_name("github", "search_code");
        let plugin = crate::plugins::full_tool_name("github", "search_code");
        assert_ne!(mcp, plugin, "同名 MCP/插件工具全名不得相同");
        assert_eq!(mcp, "mcp__github__search_code");
        assert_eq!(plugin, "ex__github__search_code");
    }

    /// 回归护栏（工具开关 × 追加项）：`use_skill` / `spawn_subagent` / `mcp_reconnect`
    /// 这三个追加项必须经 `append_conditional_defs` 进入 `defs`，从而使项目级工具开关
    /// 能过滤它们。
    ///
    /// 旧实现把三者写在 `get_or_build` **内部**追加，任何外部策略都过滤不到——
    /// 白名单模式「只允许 AI 读写文件」下 `spawn_subagent` / `run_command` 仍会被下发，
    /// 限制形同虚设。
    #[test]
    fn 追加项进入defs可被策略过滤() {
        let mut defs = vec![def("read_file"), def("write_file")];
        append_conditional_defs(&mut defs, &["s1".to_string()], true, true);
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        for n in ["use_skill", "spawn_subagent", "mcp_reconnect", "update_plan", "CreateGoal", "GetGoal", "UpdateGoal"] {
            assert!(names.contains(&n), "追加项应进入 defs: {names:?}");
        }

        // 白名单「只允许读写文件」→ 三个追加项与其他内置工具全部被剔除
        let policy = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "whitelist",
            "builtin": { "read_file": true, "write_file": true },
        }))
        .unwrap();
        let kept: Vec<String> = policy
            .filter_defs(defs)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(
            kept,
            vec!["read_file".to_string(), "write_file".to_string()],
            "白名单下只应保留被放行的读写工具"
        );

        // 条件不满足时仍保留恒驻的计划与 Goal 工具（仅 use_skill / spawn_subagent 受条件控制）
        let mut bare = vec![def("read_file")];
        append_conditional_defs(&mut bare, &[], false, false);
        let bare_names: Vec<&str> = bare.iter().map(|d| d.name.as_str()).collect();
        assert!(!bare_names.contains(&"use_skill"), "无技能不应追加: {bare_names:?}");
        assert!(
            !bare_names.contains(&"spawn_subagent"),
            "非主代理不应追加: {bare_names:?}"
        );
        assert!(
            bare_names.contains(&"mcp_reconnect"),
            "mcp_reconnect 恒追加: {bare_names:?}"
        );
    }

    /// 追加项不得重复：某 MCP server 恰好注册了同名工具时，`defs` 里只能有一份，
    /// 否则上游以 400 `the tool name is invalid or duplicated` 拒收整个请求。
    #[test]
    fn 追加项不与已有defs重复() {
        let mut defs = vec![def("use_skill"), def("spawn_subagent"), def("mcp_reconnect")];
        append_conditional_defs(&mut defs, &["s1".to_string()], true, true);
        assert_eq!(defs.len(), 7, "已有同名项时应追加 update_plan 与三个 Goal 工具: {:?}", {
            defs.iter().map(|d| &d.name).collect::<Vec<_>>()
        });
    }

    /// 追加项与策略的组合必须端到端收敛到「下发清单」：白名单下 `get_or_build`
    /// 产出的 schema 里不得出现被禁工具。
    ///
    /// 同时钉住装配顺序契约：**追加必须发生在 `get_or_build` 之外**。
    /// 若把追加放回 `get_or_build` 内部，过滤结果会被覆盖（本测试即会失败）。
    #[test]
    fn 白名单下下发schema不含被禁工具() {
        let policy = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "whitelist",
            "builtin": { "read_file": true, "list_dir": true },
        }))
        .unwrap();
        // 装配顺序（与 agent.rs::run_exec 一致）：
        // 收集内置 → 追加条件项 → 策略过滤 → get_or_build（去重 + 转 schema + 缓存）
        let mut defs = vec![def("read_file"), def("list_dir"), def("run_command")];
        append_conditional_defs(&mut defs, &["s1".to_string()], true, true);
        let defs = policy.filter_defs(defs);

        let cache = ToolSchemaCache::new();
        let schemas = cache.get_or_build(defs, &["s1".to_string()], true, true);
        let names: Vec<String> = schemas
            .iter()
            .map(|t| t.function["name"].as_str().unwrap_or("").to_string())
            .collect();
        for banned in ["run_command", "use_skill", "spawn_subagent", "mcp_reconnect"] {
            assert!(
                !names.contains(&banned.to_string()),
                "被禁工具 {banned} 不得下发: {names:?}"
            );
        }
        assert!(names.contains(&"read_file".to_string()));
        assert!(names.contains(&"list_dir".to_string()));
    }

    /// 契约护栏：`get_or_build` **不得**自行追加条件性工具。
    ///
    /// 这是「过滤后再被追加回来」这个缺陷的根因所在：只要 `get_or_build` 内部还留着
    /// 任何追加逻辑，调用方的策略过滤就会被架空，且症状是「配置生效了但工具还在」，
    /// 极难归因。本测试用「只传 read_file、却带非空 skills + allow_subagents」验证：
    /// 产出的 schema 里必须**只有** read_file。
    #[test]
    fn get_or_build不自行追加条件工具() {
        let cache = ToolSchemaCache::new();
        let schemas = cache.get_or_build(vec![def("read_file")], &["s1".to_string()], true, true);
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
}
