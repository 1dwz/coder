//! 工具集合的**装配**：把内置 / 条件性 / 外部工具拼成一份待下发的清单，并过能力门禁。
//!
//! 为什么单独成模块（2026-11）：这些函数必须认识每一个工具定义所在的领域模块
//! （`skills` / `commands` / `todo` / `finish` / `tools::mcp_reconnect`），
//! 而它们原先住在 `tool_catalog` 里——于是「工具目录」背着六个反向依赖，并与 `tools`
//! 成环。装配是**编排层**的职责（谁被装进来由产品决定），目录只管「工具叫什么、
//! 属于哪个分组、schema 怎么缓存」。
//!
//! 与 [`crate::tools::pipeline`] 的关系：本模块的 [`apply_pipeline`] 是装配期的调用点，
//! 判据本身在 `pipeline`——两处必须同源，否则会出现「不下发但照样执行」的旁路。

use crate::tools::pipeline::Pipeline;

/// 装配期的下发闸门：按**工作区只读回退**裁剪 `defs`。
///
/// 判据与执行期 [`crate::tools::pipeline::Pipeline`] 是**同一实现**。
///
/// 必须在**追加条件项之后、进缓存之前**调用：此时 `defs` 才是完整集合（内置 + MCP +
/// 插件 + 条件性内置），一处过滤就覆盖全部来源；放进 `get_or_build` 内部会让缓存键
/// 与实际下发集合脱节（同一个缓存槽会被两种集合来回覆盖）。
///
/// 对模型而言被剔除的工具**完全不可见**：下发一个只会报错的工具，等于诱使模型反复试错、
/// 白烧轮次与上下文。执行期由同一个 `Pipeline` 再拒一次，兜住模型幻觉出的同名调用。
pub fn apply_pipeline(defs: &mut Vec<crate::contracts::ToolDef>, cwd: &str) {
    let pipeline = Pipeline::new(cwd);
    let before = defs.len();
    defs.retain(|d| pipeline.check(&d.name, &d.name).allowed());
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            read_only = !crate::workspace::workspaces::dir_exists(cwd),
            "下发闸门：已从下发集合中剔除不允许的工具"
        );
    }
}

/// 按角色的 `groups` 裁剪工作区能力与提问。
///
/// 与 [`apply_pipeline`] 同一位置：**必须在追加完条件项之后、进缓存之前**。两者分开是
/// 因为判据来源不同（工作区是否存在 vs 角色契约），但都只能在这一个窗口里发生——放进
/// `get_or_build` 内部会让缓存键与实际下发集合脱节。
///
/// 宿主内在工具（结单 / 待办 / 提问 / 目标 / 队友）不受影响，判据在
/// [`crate::prompt::roles::ToolPolicy::allows`]。
pub fn apply_role_policy(
    defs: &mut Vec<crate::contracts::ToolDef>,
    policy: &crate::prompt::roles::ToolPolicy,
) {
    let before = defs.len();
    defs.retain(|d| policy.allows(&d.name));
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            "角色能力组：已从下发集合中剔除不允许的工具"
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
    defs: &mut Vec<crate::contracts::ToolDef>,
    skills: &[String],
    commands: &[String],
) {
    let has = |defs: &Vec<crate::contracts::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    // 追加项也可能已被前面的 defs 占用（某 MCP server 或插件恰好注册了同名工具），
    // 此处先去重避免下发两份同定义（上游会以 400 拒收）。
    if !skills.is_empty() && !has(defs, "use_skill") {
        defs.push(crate::prompt::skills::tool_def_def());
    }
    if !commands.is_empty() && !has(defs, crate::prompt::commands::TOOL_NAME) {
        defs.push(crate::prompt::commands::tool_def_def());
    }
    if !has(defs, "mcp_reconnect") {
        defs.push(crate::tools::mcp_reconnect::mcp_reconnect_tool_def_def());
    }
    if !has(defs, crate::engine::todo::TOOL_NAME) {
        defs.push(crate::engine::todo::tool_def_def());
    }
    if !has(defs, crate::engine::finish::TOOL_NAME) {
        defs.push(crate::engine::finish::tool_def_def());
    }
}

/// 追加目标工具（`get_goal` / `update_goal` / 可选 `propose_goal`）的定义。
///
/// 判据由调用方算好传入：`enabled` = 总开关 `settings::goal_enabled` 且本会话不是
/// 子代理 / 队友会话；`model_proposed_allowed` = `settings::model_proposed_allowed`
/// （`disabled` 时连 `propose_goal` 的定义都不下发）。开关关闭时工具**完全不可见**——
/// 下发一个注定被拒的工具，只会诱使模型反复试一个不可能成功的调用。
pub fn append_goal_defs(
    defs: &mut Vec<crate::contracts::ToolDef>,
    enabled: bool,
    model_proposed_allowed: bool,
) {
    if !enabled {
        return;
    }
    let has = |defs: &Vec<crate::contracts::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    for d in crate::engine::goal::tools::tool_defs(model_proposed_allowed) {
        if !has(defs, &d.name) {
            defs.push(d);
        }
    }
}

/// 追加 `locate_code` 的定义（主会话专有）。
///
/// 判据与队友工具同一处（`subagent::can_dispatch` → 本会话不是子代理会话）：
/// 子代理会话不得再起定位子循环（同 `subagent::MAX_DEPTH` 的取向），不
/// 下发一个注定被拒的工具。
pub fn append_locate_defs(defs: &mut Vec<crate::contracts::ToolDef>, allowed: bool) {
    if !allowed {
        return;
    }
    let has = |defs: &Vec<crate::contracts::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    for d in crate::engine::locate::tool_defs() {
        if !has(defs, &d.name) {
            defs.push(d);
        }
    }
}

/// 追加队友工具（申请 / 派活 / 等待 / 名册 / 删除）的定义。
///
/// 判据是「**本会话不是子代理会话**」——队友不得再带队（`subagent::MAX_DEPTH`）。
/// 与 [`append_goal_defs`] 同一取向：不下发一个注定被拒的工具。区别只在判据来源：
/// 目标的开关是用户设置，这里由会话归属（`sessions.parent_session_id`）决定，
/// 调用方用 [`crate::engine::subagent::can_dispatch`] 算出布尔值。
pub fn append_subagent_defs(defs: &mut Vec<crate::contracts::ToolDef>, allowed: bool) {
    if !allowed {
        return;
    }
    let has = |defs: &Vec<crate::contracts::ToolDef>, n: &str| defs.iter().any(|d| d.name == n);
    for d in crate::engine::subagent::tool_defs() {
        if !has(defs, &d.name) {
            defs.push(d);
        }
    }
}

/// 队友会话**不下发** `ask_user_question`。
///
/// 判据是「本会话不是队友会话」的反面（调用方用 [`crate::engine::subagent::can_dispatch`] 算）。
/// 为什么在**下发侧**再摘一次，而不是只靠执行期拒绝（`ask::execute` 的 `None` 分支）：
///
/// - 下发一个注定失败的工具有直接代价——模型会照描述调它，白付一轮 token 换一句拒绝；
///   而这个工具的描述还写着「只在需要用户拍板时用」，它会让模型以为这条路是通的。
/// - 队友的问题卡片落在**它自己的**会话里，而那个会话不进侧栏：用户在主视图根本
///   看不到，只能挂到超时才收场（`subagent/tests.rs::子代理会话不挂提问通道` 记的正是这个形态）。
///
/// 两道都要留（防御纵深）：下发侧摘掉是「不诱发」，执行期拒绝是「幻觉也要拦住」——
/// 模型仍可能凭历史记忆直接发一个同名调用。
///
/// `session` 为 `None`（工具清单 / `GET /api/tools`）时调用方不调本函数：
/// 那份清单回答「有哪些能力」，与「这个会话给不给它」是两件事。
pub fn drop_ask_def_for_subagent(defs: &mut Vec<crate::contracts::ToolDef>, is_subagent: bool) {
    if !is_subagent {
        return;
    }
    let before = defs.len();
    defs.retain(|d| d.name != crate::engine::ask::TOOL_NAME);
    if defs.len() != before {
        tracing::debug!(
            removed = before - defs.len(),
            "下发闸门：队友会话不下发 ask_user_question"
        );
    }
}

#[cfg(test)]
mod tests;
