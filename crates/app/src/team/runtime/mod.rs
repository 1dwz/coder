//! 多角色团队：**运行时**（会话绑定 / 成员子会话 / 委派 / 成员 run 收尾 / 结论回注）。
//!
//! 与 [`super::def`] 的分工：`def` 只认磁盘上的 `team.json`；本模块认 `sessions` / `team_tasks`
//! / `RunManager`。两者都**不**依赖 `agent`：启动成员 run 经 `RunManager::spawn_run` 回调，
//! 成员 run 的收尾由 `agent::finalize_run` 调 [`on_member_run_finished`]（方向：`agent → team`）。

use crate::db::TeamTask;
use crate::state::SharedState;

use super::def::{self, Team};

/// settings 里记录「新会话默认用哪支团队」的键。空/不存在 = 单 agent。
const SELECTED_KEY: &str = "team_default";

/// 会话级团队绑定的 settings 键（JSON `{sid: team_id}`，与 `session_presets` 同一套路）。
const SESSION_KEY: &str = "session_teams";

/// 回注给队长的成员结论在 `messages.kind` 里的标记。
///
/// **不复用 `input` / `background_task`**：`input` 是「用户中途纠偏」，`background_task` 是
/// 「后台命令结束」。成员结论是「队友公开发布的消息」，前端据此渲染成成员卡片，
/// 而不是让用户以为那是自己说的。
pub const TEAM_REPORT_MESSAGE_KIND: &str = "team_report";

// ---------------------------------------------------------------- 绑定 ----

/// 全局默认团队（`None` = 单 agent）。不校验存在性；要「确实能用的」用 [`effective_team`]。
pub fn stored_default(db: &crate::db::Db) -> Option<String> {
    // 读失败**只告警、按「没选」处理**（与 `models::stored` 同一取舍）：它只影响某一次
    // system 装配，不该让整个请求失败；但不得静默——`.ok().flatten()` 会把「库挂了」
    // 说成「用户没选过团队」，排查时两者不可区分。
    match db.get_setting(SELECTED_KEY) {
        Ok(Some(v)) => {
            let v = v.trim().to_string();
            (!v.is_empty()).then_some(v)
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!("读取团队默认值失败，按单 agent 处理: {e:#}");
            None
        }
    }
}

/// 切换新会话的默认团队。`id` 为空 = 回到单 agent。**必须校验存在性**（与 `models::select` 同纪律）。
pub fn select_default(db: &crate::db::Db, id: &str) -> anyhow::Result<Option<String>> {
    let id = id.trim();
    if id.is_empty() {
        db.set_setting(SELECTED_KEY, "")?;
        return Ok(None);
    }
    if def::load(id).is_none() {
        anyhow::bail!("团队 {id} 不存在或不可用（缺或坏了 {}）", def::TEAM_FILE);
    }
    db.set_setting(SELECTED_KEY, id)?;
    Ok(Some(id.to_string()))
}

fn session_map(db: &crate::db::Db) -> std::collections::BTreeMap<String, String> {
    crate::settings::kv::map_load(db, SESSION_KEY).unwrap_or_default()
}

/// 该会话**生效**的团队 id（`None` = 单 agent）。
///
/// 存储与角色绑定同样三分：无绑定行 → 跟全局默认；空串 → 明确选了单 agent；某个 id → 用它
/// （目录被删时回落全局并告警，不让一次装配失败）。
pub fn effective_team(db: &crate::db::Db, session_id: &str) -> Option<String> {
    // `sessions.team_id` 是快照事实，**优先**：它随会话行走、删会话即消失，也是 `identity`
    // 与工具下发历来读的那一列。没有列值（还没选过 / 老会话）才看 settings 绑定。
    // 两个来源必须收敛到这一处判定——各读一个必然分叉（实测：直接写列的用例被 settings 判成「没绑」）。
    if let Ok(Some(s)) = db.get_session(session_id) {
        if let Some(t) = s.team_id.clone().filter(|t| def::load(t).is_some()) {
            return Some(t);
        }
    }
    let bound = session_map(db).get(session_id).cloned();
    let candidate = match bound {
        None => stored_default(db),
        Some(v) if v.trim().is_empty() => None,
        Some(v) => Some(v),
    };
    let id = candidate?;
    if def::load(&id).is_some() {
        Some(id)
    } else {
        tracing::warn!(team = %id, session = %session_id, "绑定的团队已不存在，按单 agent 处理");
        None
    }
}

/// 显式给某个**未开始**的会话选团队（空 = 单 agent）。已开始的会话返回 `Err`（调用方 409）。
pub fn select_team(
    state: &SharedState,
    session_id: Option<&str>,
    id: &str,
) -> anyhow::Result<Option<String>> {
    let id = id.trim();
    if !id.is_empty() && def::load(id).is_none() {
        anyhow::bail!("团队 {id} 不存在或不可用");
    }
    // 先改全局默认（它同时是新会话的起点），再把未锁定的会话同步到它。
    let selected = select_default(&state.db, id)?;
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        if state.db.get_session(sid)?.is_none() {
            anyhow::bail!("会话不存在");
        }
        if crate::session_presets::is_locked(&state.db, sid)? {
            anyhow::bail!("本会话已开始，团队已锁定；换团队请新建会话");
        }
        set_session_team(&state.db, sid, selected.as_deref())?;
        // **立即兑现到 `sessions.team_id`**：`identity::team_layer` / `append_team_defs` 看的是这一列。
        // 只写 settings 绑定的话，「选好团队还没开口」这个窗口里预览与首轮装配都看不到团队，
        // 而 `bind_on_first_message` 是幂等的（已有绑定行就不动）——那条绑定永远不会被兑现。
        // 空串（单 agent）同样要落：用户从团队切回单 agent 时必须把列清掉。
        let team_col = selected.as_deref().filter(|t| def::load(t).is_some());
        state.db.set_session_team(sid, None, team_col)?;
    }
    Ok(selected)
}

fn set_session_team(
    db: &crate::db::Db,
    session_id: &str,
    team: Option<&str>,
) -> anyhow::Result<()> {
    let mut map = crate::settings::kv::map_load(db, SESSION_KEY)?;
    map.insert(
        session_id.to_string(),
        team.unwrap_or("").trim().to_string(),
    );
    crate::settings::kv::map_save(db, SESSION_KEY, &map)
}

/// 首条 user 消息落库时：把全局默认团队快照进本会话（幂等），并把团队 id 写进 `sessions.team_id`。
///
/// 调用点紧随 `session_presets::bind_on_first_message`——两者是同一个锁点。
/// 队长会话的 `team_id` 一旦写入，`identity::load` 就会按队长身份装配 system。
pub fn bind_on_first_message(db: &crate::db::Db, session_id: &str) {
    if session_map(db).contains_key(session_id) {
        return;
    }
    let team = stored_default(db);
    if let Err(e) = set_session_team(db, session_id, team.as_deref()) {
        tracing::warn!(session = %session_id, "快照会话团队失败: {e:#}");
    }
    if let Some(t) = team.as_deref().filter(|t| def::load(t).is_some()) {
        if let Err(e) = db.set_session_team(session_id, None, Some(t)) {
            tracing::warn!(session = %session_id, "写入会话团队标记失败: {e:#}");
        }
    }
}

/// 这个会话是不是团队成员的子会话（`parent_session_id` 有值）。读库失败按「不是」处理并告警。
pub fn is_member_session(db: &crate::db::Db, session_id: &str) -> bool {
    match db.get_session(session_id) {
        Ok(Some(s)) => s.parent_session_id.is_some(),
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(session = %session_id, "读取会话归属失败，按非成员处理: {e:#}");
            false
        }
    }
}

// ------------------------------------------------------------ system 装配 ----

/// 队长会话追加在 system 末尾的「团队协作纪律 + 全队名册 + 队长任务书」。
///
/// 它进 `append` 变量（与 `.coder/append_system.md` 同一语义：「还要额外遵守什么」），
/// 不替换队长的角色正文——队长的人设仍由它自己角色的 `system.md` 决定。
/// **流程写在队长的 `instructions` 里**，不写死在这里：改流程就是改 `team.json`。
pub fn leader_prompt_append(team: &Team) -> String {
    let mut s = String::new();
    s.push_str("<team>\n你是这支团队的**负责人**（队长）。用户只对你说话；你负责拆解目标、把每一步派给合适的成员、验收结果，并对最终交付负责。\n\n");
    s.push_str("## 全队名册（按 `id` 委派）\n");
    for m in &team.members {
        let who = if m.id == team.lead {
            "（队长，即你）"
        } else {
            ""
        };
        s.push_str(&format!("- `{}`：{}{who}\n", m.id, def::effective_role(m)));
    }
    s.push_str("\n## 协作纪律\n");
    s.push_str("- 用 `team_delegate_task` 把一项**有边界的目标**派给某位成员：它立刻返回任务 id，不等它做完；互相独立的任务可以一次全派出去，再用 `team_wait_tasks` 统一等。\n");
    s.push_str("- 成员只看得到你给它的任务正文和它自己的工作区，**看不到你的对话历史**——任务正文要自足（目标、验收标准、相关文件）。\n");
    s.push_str("- 成员的结论会作为公开消息回到这里；**只有公开发布的结论才是全队共享的**，藏在某位成员中间过程里的判断不会传下去。\n");
    s.push_str("- 成员失败或超时：看失败原因再决定重派、换人还是放弃；不要盲目重试同一个任务。\n");
    s.push_str("- 你**不**亲自执行成员的专业工作；你做拆解、分派、验收与最终交付。\n");
    if !team.description.trim().is_empty() {
        s.push_str(&format!("\n## 团队说明\n{}\n", team.description.trim()));
    }
    if let Some(lead) = team.members.iter().find(|m| m.id == team.lead) {
        if !lead.instructions.trim().is_empty() {
            s.push_str("\n## 你的工作流（团队任务书）\n");
            s.push_str(lead.instructions.trim());
            s.push('\n');
        }
    }
    s.push_str("</team>\n");
    s
}

/// 成员子会话追加在 system 末尾的「你是团队成员 X + 你的任务书」。
pub fn member_prompt_append(team: &Team, member_id: &str) -> Option<String> {
    let m = team.members.iter().find(|m| m.id == member_id)?;
    let mut s = String::new();
    s.push_str("<team>\n你是团队里的一名**成员**。负责人（队长）会把有边界的目标派给你；你只对队长回报，不把任务转手给别人。\n");
    s.push_str(&format!("你在本团队里的职责：{}\n", def::effective_role(m)));
    s.push_str("信息不足时用 `team_report` 如实说明缺什么、需要队长补什么；做完后**必须**用 `team_report` 发布你的结论——没发布的结论队长收不到，任务也就不会完成。\n");
    s.push_str("你与队友共享同一个工作目录：文件是真正的共享工作台，但你看不到他们的对话。\n");
    if !m.instructions.trim().is_empty() {
        s.push_str("\n## 队长给你的团队内交待\n");
        s.push_str(m.instructions.trim());
        s.push('\n');
    }
    s.push_str("</team>\n");
    Some(s)
}

// ---------------------------------------------------------------- 委派 ----

/// 队长委派一项任务给某位成员：建 `team_tasks` 行 → 建成员子会话 → 立即返回任务。
///
/// **异步**：这里不启动成员 run（启动由 [`start_next_for_member`] 在队长本轮工具结果
/// 落库后统一做——成员 run 需要队长 run 已注册活跃位，而 `spawn_run` 回调在同一时刻可用）。
/// 之所以仍在这里启动：委派是队长的工具调用，它返回时队长的工具轮还没结束，
/// 成员 run 与队长 run 并行正是设计意图（上游「派发是异步的，所以能并行」）。
pub fn delegate(
    state: &SharedState,
    leader_session: &str,
    team_id: &str,
    member_id: &str,
    task: &str,
) -> anyhow::Result<TeamTask> {
    let Some(team) = def::load(team_id) else {
        anyhow::bail!("团队 {team_id} 不存在或不可用");
    };
    let Some(member) = team.members.iter().find(|m| m.id == member_id) else {
        let ids: Vec<&str> = team.members.iter().map(|m| m.id.as_str()).collect();
        anyhow::bail!("团队里没有成员 `{member_id}`；可用：{}", ids.join("、"));
    };
    if !crate::models::preset_dir(&member.id)
        .join(crate::models::SYSTEM_FILE)
        .is_file()
    {
        anyhow::bail!("成员 `{member_id}` 的角色目录不存在（缺 system.md）");
    }
    // 成员子会话：每成员一条、跨任务复用（它有自己的历史，后续任务能看到自己之前做过什么）。
    let member_session = ensure_member_session(state, leader_session, team_id, &member.id)?;
    let t = state
        .db
        .create_team_task(leader_session, &member.id, Some(&member_session), task)?;
    tracing::info!(task = %t.id, member = %member.id, "已委派团队任务");
    start_next_for_member(state, leader_session, &member.id);
    Ok(t)
}

/// 取或建某成员在队长会话下的子会话（幂等）。cwd 与队长会话相同：成员在同一个工作目录里干活。
fn ensure_member_session(
    state: &SharedState,
    leader_session: &str,
    team_id: &str,
    member_id: &str,
) -> anyhow::Result<String> {
    let leader = state
        .db
        .get_session(leader_session)?
        .ok_or_else(|| anyhow::anyhow!("队长会话不存在"))?;
    for s in state.db.list_member_sessions(leader_session)? {
        // 用 `title` 存成员 id：子会话的标题对用户无意义，而这个字段恰好是「这条子会话属于谁」。
        if s.title == member_id {
            return Ok(s.id);
        }
    }
    let s = state.db.create_session(&leader.cwd)?;
    state
        .db
        .set_session_team(&s.id, Some(leader_session), Some(team_id))?;
    // 子会话的成员 id 寻址：重命名会话会改 title，所以另存一份到 settings 不可取——
    // 改为在 `team_tasks` 里找（每次委派都带 member_id）。这里只在首次建时写 title。
    state.db.rename_session(&s.id, member_id)?;
    Ok(s.id)
}

/// 成员 id → 它在队长会话下的子会话 id（按 `title` 找；找不到 → `None`）。
pub fn member_session_of(
    db: &crate::db::Db,
    leader_session: &str,
    member_id: &str,
) -> Option<String> {
    db.list_member_sessions(leader_session)
        .ok()?
        .into_iter()
        .find(|s| s.title == member_id)
        .map(|s| s.id)
}

/// 若该成员的车道空闲（无活跃任务、子会话无活跃 run），把最早的一条 `queued` 任务启动起来。
///
/// 「同一成员的任务按顺序来」在这里兑现：有活跃任务就直接返回，不抢占。
pub fn start_next_for_member(state: &SharedState, leader_session: &str, member_id: &str) {
    let Some(member_session) = member_session_of(&state.db, leader_session, member_id) else {
        return;
    };
    // 「车道忙」= 该成员**正在执行**（有活跃 run，或有 running 的任务）。
    // 不能用「有活跃任务」判：刚委派的 queued 任务本身就是活跃的，那会把启动拦成死锁
    // （实测：任务永远停在 queued、没有 run 被建出来）。
    if state.runs.active_run_for_session(&member_session).is_some() {
        return;
    }
    let has_running = state
        .db
        .list_team_tasks(leader_session)
        .map(|v| {
            v.iter()
                .any(|t| t.member_id == member_id && t.status == crate::db::TEAM_TASK_RUNNING)
        })
        .unwrap_or(false);
    if has_running {
        return;
    }
    let Some(next) = state.db.list_team_tasks(leader_session).ok().and_then(|v| {
        v.into_iter()
            .find(|t| t.status == crate::db::TEAM_TASK_QUEUED && t.member_id == member_id)
    }) else {
        return;
    };
    // 任务正文自足：成员看不到队长的对话历史，正文必须说清目标与验收。
    // 成员的 system（角色 + 任务书）由 `identity::load` 按子会话的 `team_id` / `title` 装配，
    // 这里只写本轮的任务正文。
    let prompt = format!(
        "## 队长派给你的任务（id: {}）\n{}\n\n完成后用 `team_report` 发布结论（任务 id 填 `{}`）。",
        next.id, next.task, next.id
    );
    let run = match state
        .runs
        .create_with_images(&member_session, &prompt, None)
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(task = %next.id, "建成员 run 失败: {e:#}");
            return;
        }
    };
    if !state.db.start_team_task(&next.id, &run.id).unwrap_or(false) {
        // 刚被取消：run 已建但不该跑。取消它，不留孤儿。
        state.runs.request_cancel(&run.id);
        return;
    }
    if !state.runs.spawn_run(&run.id) {
        tracing::error!(run = %run.id, "成员 run 启动回调未登记（装配不完整）");
    }
}

// ---------------------------------------------------------- 结论回注 ----

/// 把一条成员结论作为**公开消息**送回队长的 inbox（与后台任务回注同一机制）。
///
/// 队长有活跃 run → 并入本轮上下文（它正等着 `team_wait_tasks`）；没有 → 不另开一轮
/// （队长没在等就是用户没在用，悄悄开一轮会凭空烧 token）。
pub fn deliver_report(state: &SharedState, leader_session: &str, text: &str) {
    let Some(run_id) = state.runs.active_run_for_session(leader_session) else {
        tracing::info!(leader = %leader_session, "队长当前无活跃任务，成员结论只落任务表不另开轮");
        return;
    };
    if let Err(e) = state
        .runs
        .request_input(&run_id, text, None, Some(TEAM_REPORT_MESSAGE_KIND))
    {
        tracing::warn!(run = %run_id, "回注成员结论失败（结论仍在 team_tasks 里）: {e:#}");
    }
}

/// 成员 run 收尾（由 `agent::finalize_run` 在终态落库前调用）。
///
/// 三种情形：
/// - 成员已 `team_report` → 任务已 `completed`，这里无事；
/// - run 以 `done` 结束却没回报 → `failed`（原因写明「没发布结论」）；
/// - run 以 `error` / `cancelled` 结束 → `failed`，带上错误原因。
///
/// 每种都如实回注队长，并把该成员车道上的下一条 `queued` 任务启动起来。
pub fn on_member_run_finished(
    state: &SharedState,
    member_session: &str,
    status: &str,
    error: Option<&str>,
) {
    let Ok(Some(member)) = state.db.get_session(member_session) else {
        return;
    };
    let Some(leader) = member.parent_session_id.as_deref() else {
        return;
    };
    let member_id = member.title.clone();
    let Some(task) = state
        .db
        .active_team_task_for_member(member_session)
        .ok()
        .flatten()
    else {
        return;
    };
    let reason = match status {
        "done" => Some("成员结束了执行但没有用 team_report 发布结论".to_string()),
        "cancelled" => Some("成员任务被取消".to_string()),
        _ => Some(format!(
            "成员执行出错：{}",
            error.unwrap_or("（未记录原因）")
        )),
    };
    if let Some(reason) = reason {
        if state.db.fail_team_task(&task.id, &reason).unwrap_or(false) {
            deliver_report(
                state,
                leader,
                &format!(
                    "[团队成员 `{member_id}` 的任务未完成] 任务 {id}：{reason}",
                    id = task.id
                ),
            );
        }
    }
    start_next_for_member(state, leader, &member_id);
}

/// 重启恢复入口（`boot::recover_after_restart` 调用一次）：
/// ① `running` 的任务其成员 run 已不在内存 → 标 failed；② `queued` 的重新拉起。
pub fn recover_after_restart(state: &SharedState) {
    {
        let conn = match state.db.lock() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    "恢复团队任务时读库失败（下轮不管，队长会看到任务停在 running）: {e:#}"
                );
                return;
            }
        };
        match crate::db::fail_orphan_running_team_tasks(&conn) {
            Ok(0) => {}
            Ok(n) => tracing::info!(count = n, "恢复：宿主重启前仍在执行的团队任务已标 failed"),
            Err(e) => tracing::warn!("恢复：标记孤儿团队任务失败: {e:#}"),
        }
    }
    resume_queued(state);
}

/// 启动恢复：把所有队长会话里还 `queued` 的成员任务重新拉起（`running` 的已由
/// `fail_orphan_running_team_tasks` 标 failed，队长会被告知）。
pub fn resume_queued(state: &SharedState) {
    let Ok(leaders) = state.db.list_sessions_with_runs() else {
        return;
    };
    for (s, _) in leaders {
        if s.team_id.is_none() {
            continue;
        }
        let Ok(tasks) = state.db.list_team_tasks(&s.id) else {
            continue;
        };
        let members: std::collections::BTreeSet<String> = tasks
            .into_iter()
            .filter(|t| t.status == crate::db::TEAM_TASK_QUEUED)
            .map(|t| t.member_id)
            .collect();
        for m in members {
            start_next_for_member(state, &s.id, &m);
        }
    }
}

#[cfg(test)]
mod tests;
