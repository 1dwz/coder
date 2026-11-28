//! 工具集合的**装配**：把内置 / 条件性 / 外部工具拼成一份待下发的清单，并过能力门禁。
//!
//! 为什么单独成模块（2026-11）：这些函数必须认识每一个工具定义所在的领域模块
//! （`skills` / `commands` / `todo` / `finish` / `tools::mcp_reconnect`），
//! 而它们原先住在 `tool_catalog` 里——于是「工具目录」背着六个反向依赖，并与 `tools`
//! 成环。装配是**编排层**的职责（谁被装进来由产品决定），目录只管「工具叫什么、
//! 属于哪个分组、schema 怎么缓存」。
//!
//! 与 [`crate::pipeline`] 的关系：本模块的 [`apply_pipeline`] 是装配期的调用点，
//! 判据本身在 `pipeline`——两处必须同源，否则会出现「不下发但照样执行」的旁路。

use crate::pipeline::Pipeline;

/// 装配期的下发闸门：按**工作区只读回退**裁剪 `defs`。
///
/// 判据与执行期 [`crate::pipeline::Pipeline`] 是**同一实现**。
///
/// 必须在**追加条件项之后、进缓存之前**调用：此时 `defs` 才是完整集合（内置 + MCP +
/// 插件 + 条件性内置），一处过滤就覆盖全部来源；放进 `get_or_build` 内部会让缓存键
/// 与实际下发集合脱节（同一个缓存槽会被两种集合来回覆盖）。
///
/// 对模型而言被剔除的工具**完全不可见**：下发一个只会报错的工具，等于诱使模型反复试错、
/// 白烧轮次与上下文。执行期由同一个 `Pipeline` 再拒一次，兜住模型幻觉出的同名调用。
pub fn apply_pipeline(defs: &mut Vec<common::ToolDef>, cwd: &str) {
    let pipeline = Pipeline::new(cwd);
    let before = defs.len();
    defs.retain(|d| pipeline.check(&d.name, &d.name).allowed());
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            read_only = !crate::workspaces::dir_exists(cwd),
            "下发闸门：已从下发集合中剔除不允许的工具"
        );
    }
}

/// 按**角色白名单**（`Agents/*.md` 的 `tools:` 字段）裁剪下发集合。
///
/// 判据由 [`crate::identity::tool_whitelist`] 给出（`None` = 不裁剪）。这不是「提示词里的
/// 一句请求」：裁掉之后模型完全看不到那个工具，也就不存在「换一种说法绕过去」。
///
/// # 两类工具不受白名单约束
///
/// - `finish_task`：裁掉它等于让这个角色永远无法交付——它会一直干下去；
/// - 团队工具（`team_delegate_task` / `team_wait_tasks` / `team_report` …）：由**身份**
///   （队长 / 成员）决定，不由角色声明决定，两者是不同维度。
///
/// 白名单只写工具名、不写通配：`tools: read_file, search_code` 就是这两个。写成通配
/// （`*`）会让「声明了等于没声明」，那是这个字段最不需要的一种能力。
pub fn apply_role_tools(
    defs: &mut Vec<common::ToolDef>,
    db: &crate::db::Db,
    cwd: &str,
    session: Option<&str>,
) {
    let Some(allow) = crate::identity::tool_whitelist(db, cwd, session) else {
        return;
    };
    let before = defs.len();
    defs.retain(|d| {
        allow.iter().any(|a| a == &d.name)
            || d.name == crate::finish::TOOL_NAME
            || crate::team::tool::is_team_tool(&d.name)
    });
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            role_allowed = allow.len(),
            "下发闸门：已按角色工具白名单剔除工具"
        );
    }
}

/// 追加条件性内置工具。
///
/// 追加条件：
/// - `use_skill`：技能清单非空时才追加（无技能可加载则无意义）。
/// - `use_command`：命令清单非空时才追加（同上；极简模式 `external = false` 时清单已为空，
///   于是模型看不到它，也就不会去试一个注定被拒的调用）。
/// - `mcp_reconnect`：恒追加（用于开发/调试 MCP 时自救）。
/// - `todo_write`：恒追加，负责结构化任务计划。
/// - `finish_task`：恒追加，模型必须显式调用才能结束任务。
pub fn append_conditional_defs(
    defs: &mut Vec<common::ToolDef>,
    skills: &[String],
    commands: &[String],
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
    if !has(defs, "mcp_reconnect") {
        defs.push(crate::tools::mcp_reconnect::mcp_reconnect_tool_def_def());
    }
    if !has(defs, crate::todo::TOOL_NAME) {
        defs.push(crate::todo::tool_def_def());
    }
    if !has(defs, crate::finish::TOOL_NAME) {
        defs.push(crate::finish::tool_def_def());
    }
}

/// 追加目标工具（`get_goal` / `create_goal` / `update_goal`）的定义。
///
/// 只有「真正下发工具」的路径才需要问开关，其余调用点一字不改。
/// 开关关闭时三个工具**完全不可见**——下发一个注定报「目标功能已关闭」的工具，
/// 只会诱使模型反复试一个不可能成功的调用。
pub fn append_goal_defs(defs: &mut Vec<common::ToolDef>, enabled: bool) {
    if !enabled {
        return;
    }
    let has = |defs: &Vec<common::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    for d in crate::goal::tool::tool_defs() {
        if !has(defs, &d.name) {
            defs.push(d);
        }
    }
}

#[cfg(test)]
mod tests;
