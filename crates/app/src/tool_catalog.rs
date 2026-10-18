use std::sync::{Arc, Mutex};

use crate::llm::ToolSchema;

/// 「恒开、不可配置」的协议工具：它们不表达对外部世界的能力，只表达本轮的协议动作。
///
/// - `finish_task`：模型显式声明本轮可以收尾。关掉它任务不会更安全，只会让每次运行都
///   多一轮追问后仍以正文结束（见 `agent::run_exec` 的 `finish_nudge_retried` 分支）。
/// - `update_plan`：结构化任务计划，只写库不写盘。
///
/// 判据用**工具定义本身**而不是字面量，改名不会让这里失配。
///
/// 与 [`goal_tool_names`] 的分工：本函数是**恒开**的协议工具（不受任何白名单约束）；
/// goal 工具是**注入**的（只在目标轮由 [`inject_goal_defs`] 放进工具集，普通对话根本不存在）。
/// 两者不能合并：合并后「普通对话不该有 finish_goal」这条就会被恒开名单默默带回来。
///
/// 历史：本函数原先住在 `tool_policy`（项目级工具开关）。该子系统已整份删除，
/// 但它表达的是「内置工具集合」这一事实，与开关无关，故迁到本模块——
/// 它现在被两处共用：模式的 `tools` 白名单校验（`routes::modes_admin`）与前端目录分组。
pub fn protocol_names() -> Vec<String> {
    vec![
        crate::plan::tool_def_def().name,
        crate::finish::tool_def_def().name,
    ]
}

/// 「本 run 没有任何注入工具」——普通对话（非目标轮）的注入集合。
///
/// 存在的唯一理由是让调用点**显式**表达「这里没有注入项」，而不是写一个看起来像布尔开关的
/// `false`：注入项的类型是 `&[String]`，字面量 `false` 编译不过正是这条重构想要的保护。
pub const NO_INJECTED: &[String] = &[];

/// **长期目标（goal）注入工具**的唯一名单：`finish_goal` + `get_goal_status`。
///
/// 与 [`catalog_names`] 的区别是**完全不参与工具列表控制**（2026-10-19 重构）：
/// 它们**不在**模式 `tools` 白名单的合法名集合里、不出现在 `GET /api/tools`、设置页也选不到；
/// 目标轮的工具集由 [`inject_goal_defs`] 在**白名单过滤之后**直接注入。
///
/// 为什么改成注入而不是「追加 + 豁免」（旧实现）：
/// - 旧实现是「先追加进 `defs`，再让 `Pipeline::check` 早退豁免」——两条互相对立的判据
///   同时存在（追加说「这是目标工具」、豁免说「别裁它」），而它们**都在白名单语义里**，
///   于是「工具列表控制」实际上被一个特例捅穿：模式 roster 写着 `tools: [...]` 却挡不住它。
///   用户报的缺陷正是这一形态：「minimal 模式处于 goal 状态会无法结束目标」——
///   修一次豁免只是把漏洞补上，结构上的病根还在。
/// - 注入只有一个判据：**本 run 是不是目标轮**。是则把定义直接放进下发集合与执行判据；
///   否则它们根本不存在。白名单（模式 roster / 子代理类型 `tools`）**原样生效、不再有例外**。
///
/// 名字从各工具定义取，不写死字面量：改名时这里自动跟随，不会两边漂移。
pub fn goal_tool_names() -> Vec<String> {
    vec![
        crate::goal::TOOL_NAME.to_string(),
        crate::goal::STATUS_TOOL_NAME.to_string(),
    ]
}

/// 本 run **注入**的工具名：按目标阶段给出（普通对话为空）。
///
/// 这是「注入」的唯一判据——装配（[`inject_goal_defs`]）与执行（`Pipeline::new` 的
/// `injected` 入参）都问它，因此不存在「下发时注入、执行时拒绝」的分裂。
///
/// 两个阶段注入的是**不同**工具（草稿轮不能有 `finish_goal`、执行轮不能有
/// `submit_goal_draft`）：给错阶段会让模型在错的时间做错的事，而且不报错。
pub fn injected_names(round: crate::goal::GoalRound) -> Vec<String> {
    match round {
        crate::goal::GoalRound::None => Vec::new(),
        crate::goal::GoalRound::Draft => vec![crate::goal::draft::TOOL_NAME.to_string()],
        crate::goal::GoalRound::Execute => goal_tool_names(),
    }
}

/// 把本阶段的目标工具**注入**进本 run 的工具集（普通对话什么都不做）。
///
/// **必须在白名单过滤之后调用**（`agent::build_tool_defs` 里的 `apply_pipeline` 之后）：
/// 注入项的定义不参与 roster 判定，它们的存在只由目标阶段决定。放在过滤之前就会
/// 退回旧实现——定义进了 `defs`，随后被模式 roster 静默裁掉。
///
/// 去重沿用追加项的同一手法：某 MCP server / 插件恰好注册了同名工具时，`defs` 里只能有一份
/// （上游对重复工具名以 400 拒收整个请求）。
pub fn inject_goal_defs(defs: &mut Vec<common::ToolDef>, round: crate::goal::GoalRound) {
    use crate::goal::GoalRound;
    let extras: Vec<common::ToolDef> = match round {
        GoalRound::None => return,
        GoalRound::Draft => vec![crate::goal::draft::tool_def()],
        GoalRound::Execute => vec![crate::goal::status_tool_def(), crate::goal::tool_def_def()],
    };
    let has = |defs: &Vec<common::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    for d in extras {
        if !has(defs, &d.name) {
            defs.push(d);
        }
    }
}

/// 该名是不是协议工具（[`protocol_names`] 的逐个判据）。
///
/// 存在理由：协议工具**不受子代理类型白名单管辖**——它的白名单回答「这个类型能对外部世界
/// 做什么」，而 `finish_task` / `update_plan` 只是本轮的协议动作，不碰任何外部资源。
/// 把它们交给类型白名单裁，会让「只读类型」永远无法正常收尾：实测 `explore`
/// （`tools: [read_file, list_dir, search_code]`）拿不到 `finish_task`，只能跑满
/// 「追问一次 → 以正文收尾」那条降级路径，而子代理的指令又要求它用 `finish_task` 交付
/// ——提示词与下发的 `tools` 自相矛盾。
///
/// 名单唯一来源（[`protocol_names`]）：动态注册不得顶掉它们（`tools::registry::validate_name`）
/// 与类型白名单不得裁掉它们（`tools::pipeline::Pipeline::check`）都问本函数，
/// 两处各自写一份字面量迟早只改一处。
pub fn is_protocol(name: &str) -> bool {
    protocol_names().iter().any(|p| p == name)
}

/// 可被模式 `tools` 白名单列出的内置工具名（fs/shell 工具集 + 条件性内置）。
///
/// 同样从工具定义取，不写死清单：新增一个内置工具会自动进入名单，设置页与校验都会
/// 认得它——避免「新工具因为没登记而写不进白名单」这种只有真正使用时才暴露的缺口。
///
/// 历史：原名 `tool_policy::gated_names`（当时含义是「受项目开关管辖」）。
/// 项目级工具开关已删除，名单本身仍需要（写模式定义时要校验名字），故迁至此。
pub fn catalog_names() -> Vec<String> {
    let mut names = crate::tools::BuiltinTools::builtin_tool_names();
    names.push(crate::skills::tool_def_def().name);
    names.push(crate::commands::tool_def_def().name);
    names.push(crate::subagent::tool_def_def().name);
    names.push(crate::agent::mcp_reconnect_tool_def_def().name);
    // 目标工具（`finish_goal` / `get_goal_status`）**刻意不在这里**：它们不是可选能力，
    // 由 [`inject_goal_defs`] 只在目标轮注入（见 [`goal_tool_names`] 的长注释）。
    // 曾经把它们列进本名单，于是用户能在模式 `tools` 里勾选「结束目标」——一个普通对话里
    // 永远调不通的名字。写进名单 = 承诺「这项可配置」，而它们实际不可配置。
    names.sort();
    names.dedup();
    names
}

/// 白名单里**通配项**的形态判定：合法则返回前缀（`*` 之前的部分），非法返回 `None`。
///
/// 合法形态只有一种：**末尾一个 `*`，且 `*` 之前的段是外部工具前缀**
/// （`mcp__` 打头或 `ex__` 打头，且前缀部分非空）。三条收紧各有理由：
///
/// - **不许 `*` 在中间**（`mcp__*__get_issue`）：没有已知用例，而它要引入「多条规则谁优先」
///   的判定——一条只能靠读实现才能预测的规则，比没有这条规则更糟；
/// - **不许出现多个 `*`**：同上，且 `mcp__a__*b*` 这类写法没有唯一的直白语义；
/// - **不许给内置工具开通配**（`read_*`）：内置名是一个**封闭的固定集合**，界面把它逐项列出，
///   通配在这里不增加表达力，只增加「以为是 1 个工具、实际放行 3 个」这类静默面。
///
/// 纯 `*` 在此处被拒（前缀为空），与 [`crate::tools::restriction::pattern_matches`] 里
/// 「纯 `*` 不匹配任何东西」同向：表达「不限制」要用 `tools: null`（界面上的「不限制」），
/// 不是白名单里写一个星号。
///
/// **唯一实现**：原先 `routes/modes_admin.rs` 与 `routes/agents_admin.rs` 各有一份
/// （`wildcard_prefix` / `is_external_wildcard`），注释里靠「两处必须同时改」维系——
/// 那正是判据分叉的温床：分叉后同一个字符串会在模式里能存、在子代理里 400。
pub fn wildcard_prefix(name: &str) -> Option<&str> {
    let star = crate::tools::restriction::WILDCARD_SUFFIX;
    let prefix = name.strip_suffix(star)?;
    if prefix.is_empty() || prefix.contains(star) {
        return None;
    }
    let external = prefix.starts_with(crate::mcp::TOOL_PREFIX)
        || prefix.starts_with(crate::plugins::TOOL_PREFIX);
    // `mcp__*` 的前缀是 `mcp__`（非空即合法：「这个来源的全部工具」）。
    if external {
        Some(prefix)
    } else {
        None
    }
}

/// 工具名白名单（模式的 `tools` / 子代理类型的 `tools`）的**唯一校验实现**。
///
/// 一条白名单项有三种合法形态：
/// 1. **内置名**（含协议工具）：必须精确命中 `catalog_names() ∪ protocol_names()`；
/// 2. **外部工具全名**：`mcp__<server>__<tool>` / `ex__<plugin>__<tool>` 前缀，只校验前缀即放行；
/// 3. **外部工具前缀通配**：`mcp__<server>__*` / `ex__<plugin>__*` / `mcp__*`——见 [`wildcard_prefix`]。
///
/// 为什么外部工具只校验前缀、不查「是否已连接」：已连接的集合是**运行时**事实，server 断开
/// 时它就不在了；若按「当前可用」校验，用户在一次断连期间保存模式定义就会把自己写好的
/// `mcp__github__x` 静默抹掉。前缀已经足够回答「这个名字是不是外部工具」。
///
/// 为什么合法名集合是 `catalog_names() ∪ protocol_names()`：`preset::MINIMAL_TOOLS` 等内置
/// roster 里**显式列了** `update_plan` / `finish_task`，而它们不在 `catalog_names()` 里
/// （那不是「工具集」，是「工具集 + 条件性内置」）。只取前者会导致「把极简的 roster
/// 原样 PUT 回去」被 400 拒——用户什么都没改却保存失败。
///
/// **唯一实现**：模式写入（`routes/modes_admin.rs`）与子代理写入（`routes/agents_admin.rs`）
/// 共用本函数。两份副本曾在拒绝文案上已经漂移（一处列了 4 个条件性内置工具与 `mcp__*`
/// 示例、另一处只列 2 个），而它们的测试都只断言「含非法名」——这类漂移不会变红。
pub fn validate_whitelist(tools: &[String]) -> Result<(), String> {
    let mut known = catalog_names();
    known.extend(protocol_names());
    let mut bad: Vec<&str> = Vec::new();
    for t in tools {
        let name = t.trim();
        if name.is_empty() {
            bad.push(t);
            continue;
        }
        // 通配项：只认「外部工具前缀 + 末尾一个 `*`」，其余写法一律拒（见 wildcard_prefix）。
        if name.contains(crate::tools::restriction::WILDCARD_SUFFIX) {
            if wildcard_prefix(name).is_none() {
                bad.push(t);
            }
            continue;
        }
        if name.starts_with(crate::mcp::TOOL_PREFIX)
            || name.starts_with(crate::plugins::TOOL_PREFIX)
        {
            continue;
        }
        if !known.iter().any(|k| k == name) {
            bad.push(t);
        }
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(format!(
        "含未知工具名: {}。内置工具只允许列内置与条件性内置工具（如 read_file / run_command / \
         spawn_subagent / use_skill / update_plan / finish_task）；外部工具接受 \
         mcp__<server>__<tool> 与 ex__<plugin>__<tool> 前缀，也接受在其后写 `*` 表示整个 server / \
         整个插件（如 mcp__github__* 或 mcp__*）",
        bad.join("、")
    ))
}

/// 拆开**外部工具的命名空间全名**：`<prefix><来源>__<工具>` → `(来源, 工具)`。
///
/// 只认传入的前缀（不认前缀一律 `None`，交由调用方回落内置分发）。
/// 按**首个**分隔符切分，因此来源名自身不可含 `__`（含则会被切短而找不到该来源），
/// 而工具名可以含 `__`（`ahk__ahk_check_syntax` 这类真实形态靠它成立）。
///
/// **唯一实现**：`mcp` 与 `plugins` 原先各持一份逐字相同的实现（只差前缀常量与
/// `server` / `plugin` 这个变量名）。抽出来的理由与 `validate_whitelist` 同：
/// 这是「外部工具全名怎么解析」的同一件事，两处各写一份时，改一处漏一处**不会报错**
/// ——表现为某一个来源的工具静默解析不出来（回落成内置名，最终「工具不存在」）。
pub fn split_external_full_name(
    full: &str,
    prefix: &str,
    separator: &str,
) -> Option<(String, String)> {
    let rest = full.strip_prefix(prefix)?;
    let idx = rest.find(separator)?;
    let source = rest[..idx].to_string();
    let tool = rest[idx + separator.len()..].to_string();
    if source.is_empty() || tool.is_empty() {
        return None;
    }
    Some((source, tool))
}

/// 工具所属类别（设置页分组展示用）。
pub fn group_of(name: &str) -> &'static str {
    match name {
        "read_file" | "write_file" | "edit_file" | "list_dir" | "search_code" => "文件",
        "run_command" | "run_background" | "wait_task" | "get_task_output" | "kill_task" => "命令",
        // 与人交互的工具单独成组：它不改变本机任何状态，能力属性与「文件 / 命令」都不同，
        // 混进「扩展能力」会让用户以为它和 MCP / 技能是一类东西（要不要让它提问，
        // 是一个关于「我是否愿意被打断」的偏好决定）。
        "ask_user_question" => "交互",
        _ => "扩展能力",
    }
}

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
        commands: &[String],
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
            "commands": commands,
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

/// 统一下发侧闸门：按**任务的运行模式**（[`crate::run_mode::RunMode`]）与**额外的工具白名单**
/// 裁剪 `defs`。
///
/// 判据与执行期 [`crate::tools::pipeline::Pipeline`] 是**同一实现**：这里不再各写一份
/// mode 判定（旧版是 `apply_run_mode` + `apply_tool_policy` 两个函数，执行期再写第三份）。
///
/// 项目级工具开关（`.coder/tools.json`）已于 2026-10-08 整份删除，因此本函数**只剩两条轴**：
/// ① 模式的 roster 与只读性；② `tool_limit`（可选，**子代理类型自己的 `tools`**）。
/// 两条轴都是**白名单求交**语义，且共用 `Pipeline::check`，所以不会出现「一层放行、一层拦住」
/// 的分裂判据。
///
/// 必须在**追加条件项之后、进缓存之前**调用：此时 `defs` 才是完整集合（内置 + MCP +
/// 插件 + 条件性内置），一处过滤就覆盖全部来源；放进 `get_or_build` 内部会让缓存键
/// 与实际下发集合脱节（同一个缓存槽会被两种集合来回覆盖）。
///
/// `injected` 是本 run **注入**的工具名（目标轮 = `finish_goal` / `get_goal_status`）：
/// 它们**不过本闸门**，原样保留。改为「注入」而不是旧实现的「追加 + 豁免」之后，
/// 白名单不再有任何例外——注入项与白名单管辖的工具是两个集合，交集为空。
/// 定义本身由调用方经 [`inject_goal_defs`] 放进 `defs`（**在本函数之后**），
/// 因此这里只需保留它们不被剔除。
///
/// 对模型而言被剔除的工具**完全不可见**：下发一个只会报错的工具，等于诱使模型反复试错、
/// 白烧轮次与上下文。执行期由同一个 `Pipeline` 再拒一次，兜住模型幻觉出的同名调用。
pub fn apply_pipeline(
    defs: &mut Vec<common::ToolDef>,
    cwd: &str,
    mode: &crate::run_mode::RunMode,
    // 本 run 注入的工具名（普通对话为空；目标轮为 `goal_tool_names()`）。
    //
    // 做成**必填参数**而不是 `Pipeline` 的默认值：漏传的后果是「目标轮里 finish_goal 被
    // 名单裁掉」——正是本函数存在的那次缺陷，且它不报错，只表现为「模型说它没有那个工具」。
    injected: &[String],
    tool_limit: Option<&[String]>,
) {
    let pipeline = crate::tools::pipeline::Pipeline::new(cwd, mode, injected, tool_limit);
    let before = defs.len();
    defs.retain(|d| pipeline.check(&d.name, &d.name).allowed());
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            restrictive = mode.readonly_at(cwd),
            limited = tool_limit.is_some(),
            "下发闸门：已从下发集合中剔除不允许的工具"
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
/// - `use_command`：命令清单非空时才追加（同上；极简模式 `external = false` 时清单已为空，
///   于是模型看不到它，也就不会去试一个注定被拒的调用）。
/// - `spawn_subagent`：主代理且子代理 runner 已注册时追加（子代理不能再派生，限深 1）。
/// - `mcp_reconnect`：恒追加（用于开发/调试 MCP 时自救）。
/// - `update_plan`：恒追加，负责结构化任务计划。
/// - `finish_task`：恒追加，模型必须显式调用才能结束任务。
///
/// **目标工具（`finish_goal` / `get_goal_status`）不在这里**：它们由 [`inject_goal_defs`]
/// 在**白名单过滤之后**注入。放在本函数里（旧实现）时，它们进了 `defs` 就必然经过
/// `apply_pipeline`，于是只能靠 `Pipeline::check` 里的一个特例豁免来保命——
/// 「工具列表控制」被那个特例捅穿，模式 roster 写着收窄却挡不住它们。
pub fn append_conditional_defs(
    defs: &mut Vec<common::ToolDef>,
    skills: &[String],
    commands: &[String],
    allow_subagents: bool,
    subagents_available: bool,
) {
    let has = |defs: &Vec<common::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    // 追加项也可能已被前面的 defs 占用（某 MCP server 或插件恰好注册了同名工具），
    // 此处先去重避免下发两份同定义（上游会以 400 拒收）。
    if !skills.is_empty() && !has(defs, "use_skill") {
        defs.push(crate::skills::tool_def_def());
    }
    if !commands.is_empty() && !has(defs, crate::commands::TOOL_NAME) {
        defs.push(crate::commands::tool_def_def());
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
        let a = cache.get_or_build(vec![def("b"), def("a")], &[], &[], false, false);
        let b = cache.get_or_build(vec![def("a"), def("b")], &[], &[], false, false);
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn 工具定义变化时刷新快照() {
        let cache = ToolSchemaCache::new();
        let a = cache.get_or_build(vec![def("a")], &[], &[], false, false);
        let b = cache.get_or_build(vec![def("a"), def("b")], &[], &[], false, false);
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
        let s = cache.get_or_build(defs, &["s1".to_string()], &[], true, true);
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
        let s = cache.get_or_build(defs, &[], &[], false, false);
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
        let s = cache.get_or_build(defs, &[], &[], false, false);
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
        apply_pipeline(
            &mut base,
            "",
            &crate::run_mode::RunMode::Default,
            NO_INJECTED,
            None,
        );
        assert_eq!(names(&base), expect, "默认模式不得改动工具集合");

        let mut d = defs();
        apply_pipeline(
            &mut d,
            "",
            &crate::run_mode::RunMode::Plan,
            NO_INJECTED,
            None,
        );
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

    /// 模式 roster（下发侧）：白名单外的一切被剔除（内置与外部一视同仁），
    /// 名单内的保留。这是「工具限制只在模式下」这条新契约的唯一执行点。
    ///
    /// 与只读模式分开测的理由：本函数负责「按模式 roster 收窄」，只读模式负责
    /// 「在 roster 内再抽掉写类」。两种收窄在 `Pipeline` 里串联，任一处写错都会让另一处
    /// 看起来「没生效」。
    #[test]
    fn 模式白名单收窄后只留名单内工具() {
        use std::sync::Arc;
        let dir = crate::test_support::fresh_temp_dir("catalog-ws-roster");
        let cwd = dir.to_str().unwrap();
        let p = dir
            .join(crate::modes::MODES_DIR)
            .join("narrow")
            .join(crate::modes::MODE_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            "---\ndescription: 窄\ntools: [read_file, write_file, list_dir]\n---\n",
        )
        .unwrap();
        let mode = crate::run_mode::RunMode::Mode(Arc::from("narrow"));
        let mut d = vec![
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
        ];
        apply_pipeline(&mut d, cwd, &mode, NO_INJECTED, None);
        let kept: Vec<String> = d.into_iter().map(|x| x.name).collect();
        let has = |n: &str| kept.iter().any(|x| x == n);
        // roster 是**绝对白名单**：名单内保留，其余（含协议工具与外部工具）全剔
        for must in ["read_file", "write_file", "list_dir"] {
            assert!(has(must), "白名单内必须保留 {must}: {kept:?}");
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
            "update_plan",
            "finish_task",
            "mcp__github__search_code",
            "ex__plugin__do_it",
        ] {
            assert!(!has(banned), "白名单外应剔除 {banned}: {kept:?}");
        }
        assert_eq!(kept.len(), 3, "留下的应当恰好是名单里那 3 个: {kept:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 通配白名单的下发侧闸门：`mcp__github__*` 必须放行该 server 的**全部**工具（含合成出的
    /// 「对端将来新增」那些），同时不越界到别的 server / 插件 / 内置。
    ///
    /// 为什么这条必须存在（它是本特性的**唯一功能证据**）：`restriction.rs` 里的用例只证明
    /// `permits` 的判定对，`modes_admin` 的用例只证明**写入**收下了这条规则——两者都通的情况下，
    /// 仍可能因为 `apply_pipeline` 走了另一条判据（或上游把名字改成了未归一形态）而让工具
    /// **实际不被放行**，症状是「配置写了、界面显示已放行、模型却说没有那个工具」。
    ///
    /// 反向对照：把 `ToolRestriction::permits` 里的 `pattern_matches` 换回 `contains` 即红。
    #[test]
    fn 通配白名单在下发侧放行整组且不越界() {
        use std::sync::Arc;
        let dir = crate::test_support::fresh_temp_dir("catalog-wildcard");
        let cwd = dir.to_str().unwrap();
        let p = dir
            .join(crate::modes::MODES_DIR)
            .join("gh")
            .join(crate::modes::MODE_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            "---\ndescription: 只放 github\ntools: [read_file, mcp__github__*, ex__*\n---\n",
        )
        .unwrap();
        let mode = crate::run_mode::RunMode::Mode(Arc::from("gh"));
        let mut d = vec![
            def("read_file"),
            def("write_file"),
            def("mcp__github__list_issues"),
            def("mcp__github__create_issue"),
            // 合成一条「对端以后新增」的工具：通配必须自动覆盖它，这才是静态配置的意义
            def("mcp__github__brand_new_tool"),
            def("mcp__gitlab__list_issues"),
            def("ex__demo__echo"),
            def("finish_task"),
        ];
        apply_pipeline(&mut d, cwd, &mode, NO_INJECTED, None);
        let kept: Vec<String> = d.into_iter().map(|x| x.name).collect();
        let has = |n: &str| kept.iter().any(|x| x == n);

        assert!(has("read_file"), "白名单内的内置工具必须保留: {kept:?}");
        assert!(
            has("mcp__github__list_issues") && has("mcp__github__create_issue"),
            "`mcp__github__*` 必须放行该 server 的现有工具: {kept:?}"
        );
        assert!(
            has("mcp__github__brand_new_tool"),
            "`mcp__github__*` 必须覆盖对端将来新增的工具（静态配置的核心价值）: {kept:?}"
        );
        assert!(has("ex__demo__echo"), "`ex__*` 必须放行插件工具: {kept:?}");
        for banned in [
            "write_file",               // 白名单外的内置
            "mcp__gitlab__list_issues", // 别的 server
            "finish_task",              // 协议工具也是名单的普通成员
        ] {
            assert!(!has(banned), "应当剔除 {banned}: {kept:?}");
        }
        assert_eq!(kept.len(), 5, "留下的应当恰好是这 5 个: {kept:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **goal 工具的名单只有一处来源**（`goal_tool_names`）：它必须与注入函数
    /// [`inject_goal_defs`] 实际放进 `defs` 的那两个定义逐字一致。
    ///
    /// 为什么需要这条：`goal_tool_names` 里写错一个字，注入放进去的名字就与执行期认的名字
    /// 不同，于是目标轮里的 `finish_goal` 被 `Pipeline` 拒——退回用户报的那个缺陷。
    /// 而下游所有断言都只断言「finish_goal 在不在」，写得守它的是同一批字面量。
    ///
    /// 反向对照：把 `goal_tool_names` 里的 `STATUS_TOOL_NAME` 换成 `"get_goal"` 即红。
    #[test]
    fn goal工具名单与实际注入的定义一致() {
        let mut defs = vec![];
        inject_goal_defs(&mut defs, crate::goal::GoalRound::Execute);
        let mut injected: Vec<String> = defs.into_iter().map(|d| d.name).collect();
        injected.sort();
        let mut declared = crate::tool_catalog::injected_names(crate::goal::GoalRound::Execute);
        declared.sort();
        assert_eq!(
            injected, declared,
            "注入集合与执行期判据必须同源（名字对不上会被 Pipeline 拒）"
        );
        // 与恒开协议工具**不重叠**：重叠会让「普通对话不得下发 goal 工具」失效。
        for n in crate::tool_catalog::goal_tool_names() {
            assert!(
                !crate::tool_catalog::is_protocol(&n),
                "{n} 不得同时是恒开协议工具"
            );
        }
    }

    /// **goal 工具不参与工具列表控制**（2026-10-19 重构的核心口径）。
    ///
    /// 三条都不能松：
    /// ① 不在 `catalog_names()`（模式 `tools` 白名单的合法名集合）——用户写进去要 400；
    /// ② 不在 `protocol_names()`（恒开协议工具）；
    /// ③ 普通对话注入集合为空。
    ///
    /// 为什么会漂移：把名字补回 `catalog_names()` 是很自然的「顺手修正」（清单看起来更全），
    /// 而后果是设置页多出两个勾选项，用户勾上后在普通对话里永远调不通——不报错。
    ///
    /// 反向对照：把 `crate::goal::tool_def_def().name` 补回 `catalog_names()`，本用例即红。
    #[test]
    fn goal工具不参与工具列表控制() {
        let catalog = crate::tool_catalog::catalog_names();
        let protocols = crate::tool_catalog::protocol_names();
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                !catalog.contains(&name),
                "{name} 不得出现在 catalog_names()（它是注入项，不是可配置能力）"
            );
            assert!(
                !protocols.contains(&name),
                "{name} 不得是恒开协议工具（普通对话不得有它）"
            );
            assert!(
                crate::tool_catalog::validate_whitelist(std::slice::from_ref(&name)).is_err(),
                "{name} 写成模式 tools 必须被拒（4xx），否则用户会勾上一个永远调不通的名字"
            );
        }
        assert!(
            crate::tool_catalog::injected_names(crate::goal::GoalRound::None).is_empty(),
            "普通对话的注入集合必须为空"
        );
    }

    /// 默认模式**集合逐字不变**：不得因为存在门禁就少发工具。
    #[test]
    fn 默认模式下集合不变() {
        let mut d = vec![
            def("read_file"),
            def("run_command"),
            def("use_skill"),
            def("finish_task"),
            def("mcp__github__search_code"),
        ];
        let expect: Vec<String> = d.iter().map(|x| x.name.clone()).collect();
        apply_pipeline(
            &mut d,
            "",
            &crate::run_mode::RunMode::Default,
            NO_INJECTED,
            None,
        );
        assert_eq!(d.into_iter().map(|x| x.name).collect::<Vec<_>>(), expect);
    }

    /// 工具目录名单必须覆盖每个内置工具：`catalog_names()` 若漏登记某个内置工具，
    /// 它就无法被写进任何模式的 `tools` 白名单（用户想启用也存不下），
    /// 而设置页上根本看不见它。
    #[test]
    fn 工具目录覆盖每个内置工具() {
        for name in crate::tools::BuiltinTools::builtin_tool_names() {
            assert!(
                crate::tool_catalog::catalog_names().contains(&name),
                "内置工具 {name} 未登记进工具目录，将无法写进任何模式白名单"
            );
        }
        // 默认模式下一个都不删：登记漏项或名字打错时集合会变小，这里就红。
        let mut d: Vec<common::ToolDef> = crate::tools::BuiltinTools::builtin_tool_names()
            .into_iter()
            .map(|name| def(&name))
            .collect();
        apply_pipeline(
            &mut d,
            "",
            &crate::run_mode::RunMode::Default,
            NO_INJECTED,
            None,
        );
        let mut kept: Vec<String> = d.into_iter().map(|x| x.name).collect();
        kept.sort();
        let mut want = crate::tools::BuiltinTools::builtin_tool_names();
        want.sort();
        want.dedup();
        assert_eq!(kept, want, "默认模式不裁剪时全部内置工具都应保留");
    }

    /// 分组必须覆盖全部工具名（新增工具漏归类会落到兜底分组，而不是从界面消失）。
    #[test]
    fn 分组覆盖全部工具名() {
        for name in crate::tool_catalog::catalog_names() {
            assert!(
                !crate::tool_catalog::group_of(&name).is_empty(),
                "{name} 没有分组"
            );
        }
        assert_eq!(crate::tool_catalog::group_of("read_file"), "文件");
        assert_eq!(crate::tool_catalog::group_of("run_command"), "命令");
        assert_eq!(crate::tool_catalog::group_of("ask_user_question"), "交互");
        assert_eq!(crate::tool_catalog::group_of("use_skill"), "扩展能力");
        // 动态注册的任意名字走兜底分组（不得空）
        assert_eq!(crate::tool_catalog::group_of("my_dynamic_tool"), "扩展能力");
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
        let (mcp, sep) = (crate::mcp::TOOL_PREFIX, crate::mcp::TOOL_SEPARATOR);
        let (ex, _) = (crate::plugins::TOOL_PREFIX, crate::plugins::TOOL_SEPARATOR);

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

    /// 白名单的**形态判据**（唯一实现处）。
    ///
    /// 合法：内置名、外部工具全名、**外部来源前缀通配**（整个 server / 整个插件 / 整个来源）；
    /// 非法：内置开通配、纯 `*`、`*` 在中间、多个 `*`、未知名、空名。
    ///
    /// 反向对照：把 [`wildcard_prefix`] 的 `external` 判定改成恒 `Some(prefix)`，
    /// 「给内置开通配必须拒」那组断言即红（`read_*` 会被当成合法）；
    /// 把 `prefix.is_empty()` 那条去掉，纯 `*` 会被放行。
    #[test]
    fn 白名单形态判据() {
        // 合法：外部工具只校验前缀（断连期间也能保存）
        for ok in [
            "read_file",
            "search_code",
            "update_plan",
            "finish_task",
            "mcp__github__list_issues",
            "ex__foo__bar",
            "mcp__github__*",
            "ex__demo__*",
            "mcp__*",
            "ex__*",
        ] {
            assert!(
                validate_whitelist(&[ok.to_string()]).is_ok(),
                "应当接受的工具名被拒: {ok}"
            );
        }
        assert!(
            validate_whitelist(&["mcp__".into()]).is_ok(),
            "前缀本身即合法形状"
        );
        // 通配项：每一处合法形态都必须能被 wildcard_prefix 认出前缀
        for ok in ["mcp__github__*", "ex__demo__*", "mcp__*", "ex__*"] {
            assert!(wildcard_prefix(ok).is_some(), "{ok}");
        }

        // 非法：内置开通配 / 纯星号 / 中间星号 / 多星号 / 非外部前缀 / 未知内置名 / 空名
        for bad in [
            "read_*",            // 内置是封闭集合，不需要通配
            "*",                 // 表达「不限制」要用 tools 缺省
            "mcp__*__get_issue", // `*` 在中间：语义不唯一
            "mcp__a__*b*",       // 多个 `*`
            "read_file*",        // 内置名 + 通配
            "unknown__*",        // 既不是内置名，也不是外部前缀
            "no_such_tool",      // 未知内置名
            "",                  // 空名字
        ] {
            assert!(
                validate_whitelist(&[bad.to_string()]).is_err(),
                "应当拒绝的工具名被放行: {bad}"
            );
        }
        for bad in ["read_*", "mcp__*__get_issue", "mcp__a__*b*", "unknown__*"] {
            assert!(wildcard_prefix(bad).is_none(), "{bad}");
        }

        // 拒绝文案必须点名具体名字（否则用户不知道该改哪一个）
        let e = validate_whitelist(&["no_such_tool".into()]).unwrap_err();
        assert!(e.contains("no_such_tool"), "{e}");

        // 跨模块不变式：`preset::MINIMAL_TOOLS` 是内置 roster，必须原样合法
        let minimal: Vec<String> = crate::preset::MINIMAL_TOOLS
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(
            validate_whitelist(&minimal).is_ok(),
            "内置 roster 必须能原样通过校验: {minimal:?}"
        );
    }

    /// 副本不得长回来：两个路由模块曾各持一份白名单校验与通配判定，
    /// 拒绝文案已在两处漂移（一处列 4 个条件性内置工具与 `mcp__*` 示例、另一处只列 2 个），
    /// 而它们的测试都只断言「含非法名”——这类漂移不会变红。
    ///
    /// 判据只能是「实现只许有一处”，不能指望体积扫描：
    /// 两份实现各 ~30 行，短于 `dupfind -MinLines 12` 的窗口也照旧能躲过（实测两处副本
    /// 长期共存）。
    ///
    /// 反向对照：把 `fn wildcard_prefix(` 塞回任一路由文件——本用例即红。
    #[test]
    fn 白名单校验与通配判定不得再长出副本() {
        for (path, src) in [
            (
                "routes/modes_admin.rs",
                include_str!("routes/modes_admin.rs"),
            ),
            (
                "routes/agents_admin.rs",
                include_str!("routes/agents_admin.rs"),
            ),
        ] {
            for local in [
                "fn validate_tools(",
                "fn wildcard_prefix(",
                "fn is_external_wildcard(",
            ] {
                assert!(
                    !src.contains(local),
                    "{path} 里又出现了本地方案 {local}——判据已收敛到 tool_catalog，请改调它"
                );
            }
        }
        // 正面对照：共享实现就在本模块（否则上面的断言在“到处都没有”时也会绿）
        let here = include_str!("tool_catalog.rs");
        assert!(here.contains("pub fn validate_whitelist("));
        assert!(here.contains("pub fn wildcard_prefix("));
    }

    /// 协议工具名由工具定义推出，且不得与工具目录重叠（重叠会让白名单校验的并集失真）。
    #[test]
    fn 协议工具与工具目录不重叠() {
        let proto = crate::tool_catalog::protocol_names();
        assert_eq!(
            proto.len(),
            2,
            "协议工具就是 update_plan / finish_task: {proto:?}"
        );
        let cat = crate::tool_catalog::catalog_names();
        for p in &proto {
            assert!(
                !cat.iter().any(|c| c == p),
                "{p} 同时在协议名单与工具目录里，两处含义会打架"
            );
        }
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
        append_conditional_defs(&mut defs, &["s1".to_string()], &[], true, true);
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

    /// 注入函数按**阶段**放工具，普通对话一个都不加，草稿轮只放草稿工具。
    ///
    /// 一个注定失败的协议工具只会诱导模型误用；反过来目标轮缺它就是目标无法收尾。
    /// 两个阶段注入的集合**不相交**（草稿轮不得有 `finish_goal`、执行轮不得有
    /// `submit_goal_draft`）：给错阶段会让模型在错的时间做错的事，而且不报错。
    ///
    /// 反向对照：把 `inject_goal_defs` 的 `GoalRound::None => return` 删掉，
    /// 普通对话那半条即红；把 Draft/Execute 两支对调，「草稿轮只有草稿工具」即红。
    #[test]
    fn 目标工具按阶段注入() {
        let mut plain = vec![def("read_file")];
        inject_goal_defs(&mut plain, crate::goal::GoalRound::None);
        assert_eq!(
            plain.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            vec!["read_file"],
            "普通对话不得注入任何目标工具"
        );
        let mut goal_round = vec![def("read_file")];
        inject_goal_defs(&mut goal_round, crate::goal::GoalRound::Execute);
        for name in crate::tool_catalog::goal_tool_names() {
            assert_eq!(
                goal_round.iter().filter(|d| d.name == name).count(),
                1,
                "执行轮必须恰好注入一份 {name}"
            );
        }
        // 执行轮**不得**有草稿工具：草稿工具是调查阶段的入口，执行轮里它只会让模型重新开始写草稿。
        assert!(
            !goal_round
                .iter()
                .any(|d| d.name == crate::goal::draft::TOOL_NAME),
            "执行轮不得注入草稿工具: {goal_round:?}"
        );
        // 草稿轮：只有草稿工具，没有 finish_goal / get_goal_status。
        let mut draft_round = vec![def("read_file")];
        inject_goal_defs(&mut draft_round, crate::goal::GoalRound::Draft);
        let names: Vec<&str> = draft_round.iter().map(|d| d.name.as_str()).collect();
        assert!(
            names.contains(&crate::goal::draft::TOOL_NAME),
            "草稿轮必须注入草稿工具: {names:?}"
        );
        for banned in crate::tool_catalog::goal_tool_names() {
            assert!(
                !names.contains(&banned.as_str()),
                "草稿轮不得注入执行轮工具 {banned}: {names:?}"
            );
        }
        // 已被外部工具占用同名时同样不重复注入（上游 400 duplicated 的防护）。
        let mut dup = vec![def(crate::goal::TOOL_NAME)];
        inject_goal_defs(&mut dup, crate::goal::GoalRound::Execute);
        assert_eq!(
            dup.iter()
                .filter(|d| d.name == crate::goal::TOOL_NAME)
                .count(),
            1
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
        let schemas =
            cache.get_or_build(vec![def("read_file")], &["s1".to_string()], &[], true, true);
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
