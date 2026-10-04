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
    /// 为何必须如此：本缓存以 `defs` 为键；若在函数内部追加，调用方就无法在
    /// 「追加之后、缓存之前」插入自定义的集合变换（如按项目配置裁剪）。
    /// 把追加上移到调用方，工具集合的装配顺序才成为一条直线：
    /// 收集（内置+MCP+插件）→ 追加条件项 → 去重 → 缓存。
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

/// 按运行模式把「本模式不允许的工具」从 `defs` 里剔除。
///
/// 必须在**追加条件项之后、进缓存之前**调用：此时 `defs` 才是完整集合（内置 + MCP +
/// 插件 + 条件性内置），一处过滤就覆盖全部来源；放进 `get_or_build` 内部会让缓存键
/// 与实际下发集合脱节（同一个缓存槽会被两种模式来回覆盖）。
///
/// 只读模式下这些工具对模型**完全不可见**：下发一个只会报错的工具，等于诱使模型反复试错、
/// 白烧轮次与上下文。
/// 执行期另有第二道拒绝（`agent::execute_tool_round`），兜住模型幻觉出的同名调用。
pub fn apply_run_mode(defs: &mut Vec<common::ToolDef>, mode: crate::run_mode::RunMode) {
    if !mode.readonly() {
        return; // 默认模式：集合原样不动
    }
    let before = defs.len();
    defs.retain(|d| !mode.blocked(&d.name));
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            "只读模式：已从下发集合中剔除写类工具"
        );
    }
}

/// 把「本工作区已收窄掉的内置工具」从 `defs` 里剔掉（项目级 `.coder/tools.json` 的可选收窄）。
///
/// 与 [`apply_run_mode`] 同样是**下发侧**的第一道闸门，判据来自
/// [`crate::tool_policy::ToolPolicy::is_allowed`]：
/// - **未声明收窄**（无文件 / 无 `tools` 字段）时本函数直接返回，集合逐字不变；
/// - 外部工具（`mcp__*` / `ex__*`）与协议工具（`finish_task` / `update_plan`）恒放行，
///   它们的启停各由 `mcp.json` / `plugins.json` 与协议本身决定，本清单管不着也不该管；
/// - 其余内置工具只有在启用清单里才可见。
///
/// 位置与 `apply_run_mode` 一致：**追加条件项之后、进缓存之前**。两道闸门顺序无关
/// （都是 retain），但都必须早于缓存，否则缓存键会与实际下发集合脱节。
///
/// 执行期另有第二道拒绝（`agent::execute_tool_round` 里的 `deny_reason`），
/// 兜住模型幻觉出的同名调用。
pub fn apply_tool_policy(defs: &mut Vec<common::ToolDef>, policy: &crate::tool_policy::ToolPolicy) {
    if !policy.is_restrictive() {
        return; // 未裁剪：集合原样不动，全量启用时不该有任何额外开销
    }
    let before = defs.len();
    defs.retain(|d| policy.is_allowed(&d.name));
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            cwd_policy = %policy
                .config_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "不裁剪".into()),
            "项目工具开关：已从下发集合中剔除未启用的内置工具"
        );
    }
}

/// 把计划工具与条件性内置工具追加进 `defs`。
///
/// **从 `get_or_build` 内部提到公开函数**，使调用方（`agent.rs::run_exec`）能在统一位置
/// 组装完整工具集合，而不是让追加逻辑藏在缓存内部。
///
/// 追加条件：
/// - `use_skill`：技能清单非空时才追加（无技能可加载则无意义）。
/// - `spawn_subagent`：主代理且子代理 runner 已注册时追加（子代理不能再派生，限深 1）。
/// - `mcp_reconnect`：恒追加（用于开发/调试 MCP 时自救）。
/// - `update_plan`：恒追加，负责结构化任务计划。
/// - `finish_task`：恒追加，模型必须显式调用才能结束任务。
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
    if !has(defs, crate::finish::TOOL_NAME) {
        defs.push(crate::finish::tool_def_def());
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
    /// 只读模式过滤：写类工具被剔除、读类与外部工具保留、默认模式一字不动。
    ///
    /// 为什么单独测这一处：E2E（`agent::tests::只读模式不下发也不可执行写类工具`）
    /// 断言的是最终下发集合，一旦失败看不出是「过滤没生效」还是「装配顺序错了」。
    /// 这条把责任收窄到本函数。
    #[test]
    fn 只读模式过滤写类工具() {
        use crate::run_mode::RunMode;
        let defs = || {
            vec![
                def("read_file"),
                def("list_dir"),
                def("write_file"),
                def("edit_file"),
                def("run_command"),
                def("run_background"),
                def("kill_task"),
                def("mcp_reconnect"),
                def("update_plan"),
                def("finish_task"),
                def("spawn_subagent"),
                def("mcp__github__search_code"),
            ]
        };
        let names = |d: &Vec<common::ToolDef>| -> Vec<String> {
            d.iter().map(|x| x.name.clone()).collect()
        };
        let has = |v: &Vec<String>, n: &str| v.iter().any(|x| x == n);

        // 默认模式：集合必须逐字不变（不得因为新增门禁而少发任何一个工具）
        let mut base = defs();
        let expect = names(&base);
        apply_run_mode(&mut base, RunMode::Default);
        assert_eq!(names(&base), expect, "默认模式不得改动工具集合");

        let mut d = defs();
        apply_run_mode(&mut d, RunMode::Plan);
        let kept = names(&d);
        for banned in [
            "write_file",
            "edit_file",
            "run_command",
            "run_background",
            "kill_task",
            "mcp_reconnect",
        ] {
            assert!(!has(&kept, banned), "只读模式必须剔除 {banned}: {kept:?}");
        }
        for must in [
            "read_file",
            "list_dir",
            "update_plan",
            "finish_task",
            "spawn_subagent",
            // 外部工具带命名空间前缀，宿主判不了读写属性 → 不受限（边界已如实声明）
            "mcp__github__search_code",
        ] {
            assert!(has(&kept, must), "只读模式不得误伤 {must}: {kept:?}");
        }
    }

    /// 项目工具开关（下发侧）：收窄后只留清单内的内置工具，
    /// 协议工具与插件工具不受影响；**MCP 工具在静态空清单下同样被剔掉**。
    ///
    /// 与只读模式分开测的理由同上：本函数负责「按项目收窄能力」，只读模式负责「按任务收窄」。
    /// 两道闸门在 `build_tool_defs` 里串联，任一处写错都会让另一处看起来「没生效」。
    #[test]
    fn 收窄后只放行清单内的内置工具() {
        let defs = || {
            vec![
                def("read_file"),
                def("write_file"),
                def("list_dir"),
                def("edit_file"),
                def("search_code"),
                def("run_command"),
                def("run_background"),
                def("wait_task"),
                def("get_task_output"),
                def("kill_task"),
                def("use_skill"),
                def("spawn_subagent"),
                def("mcp_reconnect"),
                def("update_plan"),
                def("finish_task"),
                def("mcp__github__search_code"),
                def("ex__plugin__do_it"),
            ]
        };
        let names = |d: &Vec<common::ToolDef>| -> Vec<String> {
            d.iter().map(|x| x.name.clone()).collect()
        };
        let mut d = defs();
        apply_tool_policy(
            &mut d,
            &crate::tool_policy::ToolPolicy::restricted_to(&[
                "read_file",
                "write_file",
                "list_dir",
            ]),
        );
        let kept = names(&d);
        let has = |n: &str| kept.iter().any(|x| x == n);
        // 清单里的三个内置工具 + 恒开的协议工具 + 不受约束的插件工具
        for must in [
            "read_file",
            "write_file",
            "list_dir",
            "update_plan",
            "finish_task",
            "ex__plugin__do_it",
        ] {
            assert!(has(must), "收窄后必须保留 {must}: {kept:?}");
        }
        for banned in [
            "edit_file",
            "search_code",
            "run_command",
            "run_background",
            "wait_task",
            "get_task_output",
            "kill_task",
            "use_skill",
            "spawn_subagent",
            "mcp_reconnect",
            // MCP 收窄为静态 + 空清单：一条都不留
            "mcp__github__search_code",
        ] {
            assert!(!has(banned), "收窄后应剔除 {banned}: {kept:?}");
        }
        assert_eq!(kept.len(), 6, "留下的应当恰好是上面 6 个: {kept:?}");
    }

    /// 下发侧按 MCP 白名单过滤（静态模式的两种取值）。
    ///
    /// 这条把「MCP 轴的过滤是否真的接上了」收窄到本函数：漏接的症状是模型视野里**仍然有**
    /// 未启用的 MCP 工具（它会去试、会被拒、白烧轮次），而不是任何报错。
    #[test]
    fn 白名单按mcp静态开关过滤mcp工具() {
        let defs = || {
            vec![
                def("read_file"),
                def("mcp__github__search_code"),
                def("mcp__browser__navigate"),
                def("ex__plugin__do_it"),
            ]
        };
        let names = |d: &Vec<common::ToolDef>| -> Vec<String> {
            d.iter().map(|x| x.name.clone()).collect()
        };

        // 静态 + 只勾一个 → 只留那一个（插件不受影响）
        let dir = std::env::temp_dir().join(format!("coder-catalog-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::tool_policy::save(
            dir.to_str().unwrap(),
            &crate::tool_policy::gated_names(),
            &crate::tool_policy::McpSelection::new(true, vec!["mcp__github__search_code".into()]),
        )
        .unwrap();
        let policy = crate::tool_policy::resolve(dir.to_str().unwrap());
        let mut d = defs();
        apply_tool_policy(&mut d, &policy);
        let kept = names(&d);
        assert!(
            kept.contains(&"mcp__github__search_code".to_string()),
            "{kept:?}"
        );
        assert!(
            !kept.contains(&"mcp__browser__navigate".to_string()),
            "{kept:?}"
        );
        assert!(kept.contains(&"ex__plugin__do_it".to_string()), "{kept:?}");
        assert!(kept.contains(&"read_file".to_string()), "{kept:?}");

        // 静态关闭 → MCP 全留
        crate::tool_policy::save(
            dir.to_str().unwrap(),
            &crate::tool_policy::gated_names(),
            &crate::tool_policy::McpSelection::new(false, Vec::new()),
        )
        .unwrap();
        let policy = crate::tool_policy::resolve(dir.to_str().unwrap());
        let mut d = defs();
        apply_tool_policy(&mut d, &policy);
        let kept = names(&d);
        for must in [
            "mcp__github__search_code",
            "mcp__browser__navigate",
            "ex__plugin__do_it",
        ] {
            assert!(
                kept.contains(&must.to_string()),
                "静态关闭后必须保留 {must}: {kept:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 未裁剪时**集合逐字不变**：不得因为新增门禁就少发工具（全量启用的项目不该感到存在过开关）。
    #[test]
    fn 白名单未裁剪时集合不变() {
        let mut d = vec![
            def("read_file"),
            def("run_command"),
            def("use_skill"),
            def("finish_task"),
            def("mcp__github__search_code"),
        ];
        let expect: Vec<String> = d.iter().map(|x| x.name.clone()).collect();
        apply_tool_policy(&mut d, &crate::tool_policy::ToolPolicy::default_open());
        assert_eq!(d.into_iter().map(|x| x.name).collect::<Vec<_>>(), expect);
    }

    /// 真实工具定义也要被开关面覆盖到：`gated_names()` 若漏登记某个内置工具，
    /// 那个工具会在所有项目里被静默剔掉，而设置页上根本看不见它。
    #[test]
    fn 开关面覆盖每个内置工具且默认不删任何一个() {
        for name in crate::tools::BuiltinTools::builtin_tool_names() {
            assert!(
                crate::tool_policy::gated_names().contains(&name),
                "内置工具 {name} 未登记进开关面，会被清单永久剔除"
            );
        }
        // 未裁剪（默认）下必须**一个都不删**：登记漏项或名字打错时集合会变小，这里就红。
        let mut d: Vec<common::ToolDef> = crate::tools::BuiltinTools::builtin_tool_names()
            .into_iter()
            .map(|name| def(&name))
            .collect();
        apply_tool_policy(&mut d, &crate::tool_policy::ToolPolicy::default_open());
        let mut kept: Vec<String> = d.into_iter().map(|x| x.name).collect();
        kept.sort();
        let mut want = crate::tools::BuiltinTools::builtin_tool_names();
        want.sort();
        want.dedup();
        assert_eq!(kept, want, "未裁剪时全部内置工具都应保留");
    }

    /// 追加项不得重复：某 MCP server 恰好注册了同名工具时，`defs` 里只能有一份，
    /// 否则上游以 400 `the tool name is invalid or duplicated` 拒收整个请求。
    #[test]
    fn 追加项不与已有defs重复() {
        let mut defs = vec![
            def("use_skill"),
            def("spawn_subagent"),
            def("mcp_reconnect"),
        ];
        append_conditional_defs(&mut defs, &["s1".to_string()], true, true);
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert!(
            names.contains(&"update_plan") && names.contains(&"finish_task"),
            "已有同名项时应追加 update_plan 与 finish_task: {names:?}"
        );
        assert_eq!(
            names.iter().filter(|n| **n == "use_skill").count(),
            1,
            "同名项不得重复: {names:?}"
        );
        assert_eq!(
            defs.len(),
            5,
            "三项已有 + update_plan + finish_task: {names:?}"
        );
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
