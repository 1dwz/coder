//! 本轮下发给模型的工具集合：装配（内置 + MCP + 插件 + 条件性内置）→ 过滤 → 缓存键。
//! 从 `mod.rs` 抽出：这段与 run 生命周期无关，只回答「这一轮给模型哪些工具」。
use super::*;

/// 一个 run 内的「能力边界快照」：只含**能被外部改动**的那两项
/// （工作区目录是否存在、MCP 工具集合代次）。
///
/// 为什么要这个东西：工作区目录的存在性与 MCP 工具集合都是**外部可变状态**——用户随时能
/// 在文件管理器里把目录删掉、或用 `mcp_reconnect` 加载新 server。而「改完立即生效」要求
/// agent 每轮都重新确认边界，每轮重建下发集合的代价
/// （克隆全部 MCP/插件定义 + 序列化缓存键）却不能每轮付一次。
///
/// 判定用（mtime, 大小）+ 一次目录存在性检查：两者都是 `metadata`，**不读盘不解析**，
/// 稳态下每轮的开销可忽略；只有真变了才重建。
///
/// 用指纹而不是「解析后比较策略值」：指纹变化时**多重建一次**只是多一次克隆，
/// 而漏掉变化会让「改开关不生效」（本类正确性优先于那点开销）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CapabilitySnapshot {
    /// 工作区目录是否存在（不存在 ⇒ 写类工具既不下发也不执行，见
    /// [`crate::tools::pipeline::Pipeline`]）。
    pub(super) workspace_exists: bool,
    /// MCP 工具集合代次（`McpManager::revision`）。
    ///
    /// 为什么必须在这里：模型在**本轮**调用 `mcp_reconnect` 加载一个 server 后，它的工具
    /// 必须从**下一轮**就能用。没有这一项，工具集合只有「下一个 run」才会刷新——模型刚
    /// 加载完却看不到自己声明的工具，只能对着结果空转，直到用户再发一条消息。
    /// 代价是一次无锁读；代次不变时不触发任何重建。
    pub(super) mcp_revision: u64,
    /// 插件工具集合代次（`PluginManager::revision`）。
    ///
    /// 与 `mcp_revision` 同因同法：插件热重载 / 设置页启用 / 连接完成，都会改变下发的
    /// 工具清单。此前这一项**缺失**，于是那些动作要等到下一个 run 才生效——模型刚启用
    /// 插件却说「没有那个工具」。补上后与 MCP 维度对齐。
    pub(super) plugins_revision: u64,
}

impl CapabilitySnapshot {
    pub(crate) fn of(cwd: &str, mcp_revision: u64, plugins_revision: u64) -> Self {
        Self {
            workspace_exists: crate::workspace::workspaces::dir_exists(cwd),
            mcp_revision,
            plugins_revision,
        }
    }
}

/// 组装本次请求真正下发的 tools schema（已过工作区只读闸门）。
///
/// 与 [`build_tool_defs`] 拆开只为去掉调用点重复的缓存调用样板：装配与缓存键的
/// 入参（defs / skills / commands）必须处处一致。
pub(super) async fn build_round_tools(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> std::sync::Arc<Vec<crate::model::llm::ToolSchema>> {
    let (defs, skill_names, command_names) = build_tool_defs(state, cwd, session).await;
    state
        .tool_schema_cache
        .get_or_build(defs, &skill_names, &command_names)
}

/// 装配本轮的完整工具定义（内置 + MCP + 插件 + 条件性内置），并返回技能名清单。
///
/// 为什么必须只有一处：工具集合有**两个消费者**——真实下发给模型（`run_exec`）与
/// 只列举名字给人看（`collect_available_tool_names`，mock 回复 / 工具弹窗）。
/// 两者若各自拼装，任一处漏加/多加一类，就会出现「能调用的工具在列表里找不到」
/// 或反之的静默不一致。
///
/// 工具限制的**唯一轴**：工作区目录不存在 ⇒ 写类工具既不下发也不执行
/// （判据在 [`crate::tools::pipeline::Pipeline`]）。
pub(crate) async fn build_tool_defs(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> (Vec<crate::contracts::ToolDef>, Vec<String>, Vec<String>) {
    let (mut defs, skill_names, command_names) = assemble_tool_defs(state, cwd, session).await;
    crate::tools::assembly::apply_pipeline(&mut defs, cwd);
    // 角色能力组：只有**有会话上下文**时才裁剪。`session = None` 的调用点回答的是
    // 「本机有哪些能力」（工具清单 / mock 回复），不该被全局默认角色的契约限死。
    if let Some(sid) = session {
        let policy = crate::config::session_roles::effective_role(&state.db, Some(sid))
            .map(|r| crate::prompt::roles::ToolPolicy::for_role(&r))
            .unwrap_or_else(crate::prompt::roles::ToolPolicy::unrestricted);
        crate::tools::assembly::apply_role_policy(&mut defs, &policy);
        // 一次性定位子会话（`locate_code` 的后端）：**只留最小工具集**（search_code /
        // read_file / list_dir / finish_task）。不是「再裁一遍」——它不走主代理的工具面：
        // 技能 / 命令 / MCP / 插件 / 目标 / 队友 这些定义对「找位置」没有用，只会撑大 schema。
        if crate::engine::locate::is_locate_session(&state.db, sid) {
            defs.retain(|d| crate::engine::locate::CHILD_TOOLS.contains(&d.name.as_str()));
        }
    }
    (defs, skill_names, command_names)
}

/// **装配**本轮的工具定义全集（内置 + MCP + 插件 + 条件性内置），**未过任何闸门**。
///
/// 与 [`build_tool_defs`] 的关系：后者 = 本函数 + [`crate::tools::assembly::apply_pipeline`]。
/// 拆出来只有一个理由：让「装配」与「过滤」两个步骤各自可读、可测。
///
/// 调用方**必须**在拿到结果后自行过滤：本函数不做任何裁剪，直接把全集交给模型等于取消所有门禁。
pub(crate) async fn assemble_tool_defs(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> (Vec<crate::contracts::ToolDef>, Vec<String>, Vec<String>) {
    // 技能作用域：工作区 `.coder/skills` + 全局（`skills_dir` 可覆盖全局那一层）。
    // 会话只作为解析入参透传（同名优先级不变）。
    let scope = crate::prompt::skills::resolve_scope(&state.db, cwd, session);
    let skill_names: Vec<String> = crate::prompt::skills::list_in_dirs(&scope)
        .into_iter()
        .map(|s| s.name)
        .collect();
    // 命令清单：内置命令随版本发布，工作区/全局目录里的命令叠加在它之上。
    let command_names: Vec<String> = crate::prompt::commands::available(cwd)
        .into_iter()
        .map(|c| c.name)
        .collect();
    let mut defs = state.tools.registered_defs();
    defs.extend(state.mcp.tool_defs(cwd).await);
    defs.extend(state.plugins.tool_defs().await);
    // 条件性内置工具（use_skill / mcp_reconnect / todo_write / finish_task）
    // 也并入 defs，使它们与其余工具同处一条流水线，经同一处装配后下发。
    // `use_skill` 的追加判据是「技能清单非空」——工作区与全局都为空时自动不追加
    //（模型看不到 `use_skill`，也就不会去试一个注定失败的调用）。
    crate::tools::assembly::append_conditional_defs(&mut defs, &skill_names, &command_names);
    // 子代理工具：判据「本会话不是子代理会话」（子代理不得再派，深度上限 `MAX_DEPTH`）。
    // `session` 为 `None`（无会话上下文：工具清单 / 预览）时按「允许」处理——那份清单回答
    // 「有哪些能力」，与「本轮给不给它」是两件事（与目标工具同一取向）。
    //
    // 判据**只算一次**：下面三个门用的是同一个值。以前各处分别调 `can_dispatch`，每次
    // 都读一行 `sessions`，而且「这几个门说的是同一件事」只能靠几处都写对来维持。
    let can_dispatch = session.map(|s| crate::engine::subagent::can_dispatch(&state.db, s));
    // 目标工具（get_goal / update_goal / propose_goal）：总开关与提案开关的唯一解析入口
    // 在 `goal::settings`（与续跑、用户命令同一函数）；子代理 / 队友会话**不下发**
    // （qwen `forSubAgent` 直接返回；目标三工具只属于顶层会话）。
    let goal_enabled =
        crate::engine::goal::settings::goal_enabled(&state.db) && can_dispatch.unwrap_or(true);
    let model_proposed_allowed = crate::engine::goal::settings::model_proposed_allowed(&state.db);
    crate::tools::assembly::append_goal_defs(&mut defs, goal_enabled, model_proposed_allowed);
    crate::tools::assembly::append_subagent_defs(&mut defs, can_dispatch.unwrap_or(true));
    // 代码定位（`locate_code`）：与队友工具同一判据（主会话才下发；子代理会话看不见）。
    crate::tools::assembly::append_locate_defs(&mut defs, can_dispatch.unwrap_or(true));
    // 队友会话**不下发**提问工具（判据 = `can_dispatch` 的反面，与上面共用同一个值）。
    // `session` 为 `None` 时整段跳过：无会话上下文的那份清单回答的是「有哪些能力」，
    // 不该因为「没有会话」就被当成队友会话而少列一个工具。
    if let Some(can_dispatch) = can_dispatch {
        crate::tools::assembly::drop_ask_def_for_subagent(&mut defs, !can_dispatch);
    }
    // **不做任何裁剪**：`apply_pipeline` 由调用方（[`build_tool_defs`]）执行。
    (defs, skill_names, command_names)
}

/// 本轮**可用**的工具名清单（去重排序，确定性输出）。
///
/// 与[`build_tool_defs`]同源，只取名字——两者必须同源，否则会出「模型被告知有这个工具、
/// 实际调用被拦」这类自相矛盾。
pub(super) async fn collect_available_tool_names(
    state: &AppState,
    cwd: &str,
    session: Option<&str>,
) -> Vec<String> {
    let (defs, _skills, _commands) = build_tool_defs(state, cwd, session).await;
    let mut names: Vec<String> = defs.into_iter().map(|d| d.name).collect();
    // 外部工具可能同时出现在两条来源里，去重后排序，给出确定性的清单
    names.sort();
    names.dedup();
    names
}
