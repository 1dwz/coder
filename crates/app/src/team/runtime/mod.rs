//! Orchestrator 协作运行时（绑定 / 成员子会话 / 委派 / 收尾 / 结论回注）。
//!
//! 与 [`super::def`] 的分工：`def` 只给内置名册；本模块认 `sessions` / `team_tasks`
//! / `RunManager`。两者都**不**依赖 `agent`：启动成员 run 经 `RunManager::spawn_run` 回调，
//! 成员 run 的收尾由 `agent::finalize_run` 调 [`finish_member_run`]（方向：`agent → team`）。

use crate::db::TeamTask;
use crate::state::SharedState;

use super::def::{self, Team};

/// 回注给队长的成员结论在 `messages.kind` 里的标记。
///
/// **不复用 `input` / `background_task`**：`input` 是「用户中途纠偏」，`background_task` 是
/// 「后台命令结束」。成员结论是「队友公开发布的消息」，前端据此渲染成成员卡片，
/// 而不是让用户以为那是自己说的。
pub const TEAM_REPORT_MESSAGE_KIND: &str = "team_report";

// ---------------------------------------------------------------- 绑定 ----

/// 该会话**生效**的协作名册 id（`None` = 普通单代理会话）。
///
/// 角色是唯一真源：首领会话只有在当前角色是 Orchestrator 时才拥有协作名册；
/// 成员子会话沿用父会话写入的 `team_id`。不再有独立的团队选择器或 `team_default`。
pub fn effective_team(db: &crate::db::Db, session_id: &str) -> Option<String> {
    let s = db.get_session(session_id).ok().flatten()?;
    if s.parent_session_id.is_some() {
        return s
            .team_id
            .filter(|t| def::load(t).is_some())
            .or_else(|| Some(def::ORCHESTRATOR_ID.to_string()));
    }
    let role = crate::session_presets::effective(db, session_id)
        .unwrap_or_else(|| crate::roles::selected_id(db));
    crate::roles::is_orchestrator(&role).then(|| def::ORCHESTRATOR_ID.to_string())
}

/// 首条 user 消息落库时：根据已锁定的角色写入/清除 `sessions.team_id`。
///
/// 调用点紧随 `session_presets::bind_on_first_message`；角色快照先落库，本函数只做派生。
pub fn bind_on_first_message(db: &crate::db::Db, session_id: &str) {
    // 成员子会话的父列是**它自己的事实**，不能被这里覆盖成 NULL：`identity` 用
    // `parent_session_id` 区分「队长」与「成员」，`list_member_sessions` 也靠它取名册。
    // 只有首领/普通会话才在这里同步协作标记。
    if db
        .get_session(session_id)
        .ok()
        .flatten()
        .is_some_and(|s| s.parent_session_id.is_some())
    {
        return;
    }
    let team = effective_team(db, session_id);
    if let Err(e) = db.set_session_team(session_id, None, team.as_deref()) {
        tracing::warn!(session = %session_id, "写入会话协作标记失败: {e:#}");
    }
}

/// 角色切换后同步列值；只用于尚未开始的会话（锁定判断在路由层）。
pub fn sync_role_binding(db: &crate::db::Db, session_id: &str) -> anyhow::Result<()> {
    let team = effective_team(db, session_id);
    db.set_session_team(session_id, None, team.as_deref())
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
    s.push_str("- 用 `team_delegate_task` 把**有边界的目标**派给成员：一次可以派一个或多个（互相独立的任务放在同一次调用里，成员**并行**执行），它**阻塞到这一批全部结束**才返回，返回里带每位成员的结论与它实际调用过的工具。\n");
    s.push_str("- 成员只看得到你给它的任务正文和它自己的工作区，**看不到你的对话历史**——任务正文要自足（目标、验收标准、相关文件）。\n");
    s.push_str("- 成员的结论会随委派结果回到你这里；**只有公开发布的结论才是全队共享的**，藏在某位成员中间过程里的判断不会传下去。\n");
    s.push_str("- 返回 `timed_out: true` 表示这批没在时限内全部结束：**这不是失败、也没有取消任何任务**。仍在执行的成员会继续工作，它们的结论作为公开消息送到下一轮；这时可以先做别的，不要原地重派。\n");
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

/// 同一个 scope 最多允许的返工轮次（验收不通过的次数）。
///
/// 取 3：一次「实现 → 验收不通过 → 修复 → 再验收」循环已经耗掉两整次成员执行；
/// 三轮之后还没通过，问题通常不在执行质量（需求没对齐、验收标准本身有歧义、
/// 或者这个目标根本做不动），继续重派只是把同一笔开销再付一次。
///
/// **按 scope 独立计数、不重置**：别的目标用不完的轮次挪不过来，某次「通过」也不把
/// 用掉的轮次还回来（见 `crate::db::Db::bump_acceptance_rounds`）。
pub const MAX_ACCEPTANCE_ROUNDS: i64 = 3;

/// 某个 scope 的返工预算已用尽时 `delegate` 返回的错误（调用方据此 409 / 结构化提示，
/// 不是 500——它是「按规则拒绝」，不是故障）。
#[derive(Debug, thiserror::Error)]
#[error(
    "目标 `{scope}` 已经返工 {rounds} 轮（上限 {MAX_ACCEPTANCE_ROUNDS}），不再接受新的委派。\
     请把当前状态如实交付给用户（status=blocked 或 partial + 说明卡在哪），\
     而不是第 {next} 次重派同一个目标",
    next = rounds + 1
)]
pub struct AcceptanceExhausted {
    pub scope: String,
    pub rounds: i64,
}

/// 委派一项任务给某位成员：建 `team_tasks` 行 → 建成员子会话 → 立即返回任务。
///
/// `scope` = 返工预算的作用域名（同一个交付物的所有任务用同一个名字）。
/// `None` 表示这次委派不进任何返工链——**每个任务各自独立**，不共享预算。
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
    scope: Option<&str>,
) -> anyhow::Result<TeamTask> {
    let Some(team) = def::load(team_id) else {
        anyhow::bail!("团队 {team_id} 不存在或不可用");
    };
    let Some(member) = team.members.iter().find(|m| m.id == member_id) else {
        let ids: Vec<&str> = team.members.iter().map(|m| m.id.as_str()).collect();
        anyhow::bail!("团队里没有成员 `{member_id}`；可用：{}", ids.join("、"));
    };
    // 委派给自己会造出一个「次生编排者」子会话：它的正文说「你不亲自实现、要派成员」，
    // 而工具集是成员那套（没有 `team_delegate_task`），于是必然空转并白白吃掉一条任务额度。
    //
    // 文案里的可派目标**按名册现算**，不写死名单：名册由角色派生（`def::built_in`），
    // 写死一份「worker / task-acceptance」会在新增成员那天变成假话，而模型只有看到
    // 真实可派项才会改做法。
    if member.id == team.lead {
        let others: Vec<&str> = team
            .members
            .iter()
            .map(|m| m.id.as_str())
            .filter(|id| *id != team.lead)
            .collect();
        anyhow::bail!(
            "不能把任务派给自己（`{member_id}` 是本会话的编排者身份）；可派给：{}",
            if others.is_empty() {
                "（名册里没有其它成员）".to_string()
            } else {
                others.join("、")
            }
        );
    }
    if crate::roles::find(&member.id).is_none() {
        anyhow::bail!("成员 `{member_id}` 的角色不存在");
    }
    // 角色的**可委派白名单**（`can-delegate-to`，空 = 名册全员）。判据住角色元数据，
    // 不写在提示词里：写在提示词里的话，模型换一种说法就能绕过去。
    if let Err(reason) = crate::roles::can_delegate_to(&team.lead, &member.id) {
        anyhow::bail!("{reason}");
    }
    // 返工预算：达上限的目标不再接受新委派。判据读库（不是读内存计数），
    // 因此跨重启仍然生效——本仓每次部署都会重启进程，而任务会续跑。
    let scope_name = scope.map(str::trim).filter(|s| !s.is_empty());
    let scope_id = scope_name.map(|s| format!("{leader_session}:{s}"));
    if let Some(sid) = scope_id.as_deref() {
        let rounds = state.db.acceptance_rounds(sid)?;
        if rounds >= MAX_ACCEPTANCE_ROUNDS {
            return Err(AcceptanceExhausted {
                scope: scope_name.unwrap_or_default().to_string(),
                rounds,
            }
            .into());
        }
    }
    // 成员子会话：每成员一条、跨任务复用（它有自己的历史，后续任务能看到自己之前做过什么）。
    let member_session = ensure_member_session(state, leader_session, team_id, &member.id)?;
    let t = state.db.create_team_task(
        leader_session,
        &member.id,
        Some(&member_session),
        task,
        scope_id.as_deref(),
    )?;
    tracing::info!(task = %t.id, member = %member.id, scope = ?scope_id, "已委派团队任务");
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
    // 一次写两列（父会话 + 协作标记）：分两次写时第二次会把第一次写的父列清掉。
    // 成员子会话不进侧栏，靠这一列找回来。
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
///
/// 返回被启动的 run id（没启动任何东西时为 `None`）。返回值不是装饰：重启恢复要
/// 立刻把新 run 调度起来（`agent::spawn_run`），而**不能**只建一条 `pending` 行——
/// 那样任务会停在 `running`、run 停在 `pending`，谁也不会去跑它。
pub fn start_next_for_member(
    state: &SharedState,
    leader_session: &str,
    member_id: &str,
) -> Option<String> {
    let member_session = member_session_of(&state.db, leader_session, member_id)?;
    // 「车道忙」= 该成员**正在执行**（有活跃 run，或有 running 的任务）。
    // 不能用「有活跃任务」判：刚委派的 queued 任务本身就是活跃的，那会把启动拦成死锁
    // （实测：任务永远停在 queued、没有 run 被建出来）。
    if state.runs.active_run_for_session(&member_session).is_some() {
        return None;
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
        return None;
    }
    let next = state
        .db
        .list_team_tasks(leader_session)
        .ok()
        .and_then(|v| {
            v.into_iter()
                .find(|t| t.status == crate::db::TEAM_TASK_QUEUED && t.member_id == member_id)
        })?;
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
            return None;
        }
    };
    if !state.db.claim_team_task(&next.id, &run.id).unwrap_or(false) {
        // 没认领到：要么刚被取消，要么另一个调度者先认领了。run 已建但不该跑——
        // 取消它，不留一个「跑了但没人认账」的孤儿执行。
        state.runs.request_cancel(&run.id);
        tracing::info!(task = %next.id, run = %run.id, "任务未被认领到（已取消或已被他人认领），放弃本次执行");
        return None;
    }
    if !state.runs.spawn_run(&run.id) {
        // 认领已经成功（任务= running、run 已建），但执行器回调没登记 → 这条 run
        // 永远不会有人跑。若只打日志就返回，任务会永久占着车道：后续委派全堆在
        // `queued`，`team_delegate_task` 一直等到超时/取消——又是一种「调用子代理卡死」。
        // 这里把 run 落成 error、任务落成 failed，让委派立即拿到可解释的失败。
        let reason = "成员 run 启动回调未登记（装配不完整）";
        tracing::error!(run = %run.id, task = %next.id, "{reason}");
        state.db.finish_run_or_log(&run.id, "error", Some(reason));
        if state.db.fail_team_task(&next.id, reason).unwrap_or(false) {
            deliver_report(
                state,
                leader_session,
                std::slice::from_ref(&next.id),
                &format!(
                    "[团队成员 `{member_id}` 的任务未能启动] 任务 {}：{reason}",
                    next.id
                ),
            );
        }
        return None;
    }
    // 这里**不再补写** `run_id` / `running`：认领（`claim_team_task`）在 `spawn_run`
    // 之前就完成了，状态与 run 归属已经是权威值。
    //
    // 旧实现在 `spawn_run` 之后补写一次，须靠「仍是 queued 才写」来避开「mock 成员同步
    // 跑完后覆盖终态」的坑；认领前移之后这个坑整体消失——补写本身就没有存在的理由了。
    Some(run.id)
}

// ---------------------------------------------------------- 工具流水快照 ----

/// 正在 `team_delegate_task` 里等待的队长 run。
///
/// 为什么需要它：等待期间成员结论会**同时**有两条送达通路——工具结果（delegate 自己
/// 收集并返回）与对话流注入（`deliver_report` 的 `request_input`）。两条都走的话，
/// 同一份结论在界面上会多一张 `[团队成员 x 发布了结论]` 卡片、在模型上下文里多读一遍。
/// 等待窗口内只保留前者：那是用户正在看的卡片，也是模型这一轮真正要读的那一份。
///
/// 有界与自愈：一个活跃 run 至多一条，随 guard 的 `Drop` 摘除（含取消与 panic）；
/// 进程重启后整份表自然清空——它只是「此刻有谁在等」的瞬时读数，不是持久事实。
static WAITING_RUNS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// 登记「这个 run 正在等待成员」，返回的 guard 掉出作用域即摘除。
pub struct WaitGuard(String);

impl Drop for WaitGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = WAITING_RUNS.lock() {
            g.retain(|x| x != &self.0);
        }
    }
}

pub fn register_wait(run_id: &str) -> WaitGuard {
    if let Ok(mut g) = WAITING_RUNS.lock() {
        if !g.iter().any(|x| x == run_id) {
            g.push(run_id.to_string());
        }
    }
    WaitGuard(run_id.to_string())
}

/// 该 run 是否正在等待成员结论（见 [`WAITING_RUNS`]）。
pub fn is_waiting(run_id: &str) -> bool {
    WAITING_RUNS
        .lock()
        .map(|g| g.iter().any(|x| x == run_id))
        .unwrap_or(false)
}

/// 成员 run 收尾**之前**把「这次执行调用过哪些工具」落进 `team_tasks.tools_json`。
///
/// 调用点只有一个：`agent::finalize_run` 里、`finish_run` 之前。那个顺序是全部意义所在——
/// 终态事务会把该 run 的 `run_events` 收敛成一条摘要，工具块事件随之消失，之后再想回答
/// 「这个成员到底读了哪些文件、跑了什么命令」就只剩猜。
///
/// 按 `run_id` 找任务，且**不受任务状态限制**：成员正常回报时任务早已是 `completed`，
/// 若只在活跃任务里找，最常见的成功路径反而拿不到流水。
///
/// 失败只告警：它是面板的一段读数，不该拦住收尾（结论与状态才是主事实）。
pub fn capture_member_tool_calls(state: &SharedState, run_id: &str) {
    let task = match state.db.team_task_of_run_any(run_id) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(run = %run_id, "读取本次执行对应的团队任务失败（工具流水未落库）: {e:#}");
            return;
        }
    };
    let Some(task) = task else {
        return;
    };
    let calls = match state.db.recent_tool_calls(run_id) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(run = %run_id, task = %task.id, "读取成员工具流水失败（面板将为空）: {e:#}");
            return;
        }
    };
    if calls.is_empty() {
        return; // 这个成员一次工具都没调：不写空数组，读取侧会回落到事件日志
    }
    let Ok(json) = serde_json::to_string(&calls) else {
        tracing::warn!(task = %task.id, "序列化成员工具流水失败（面板将为空）");
        return;
    };
    if let Err(e) = state.db.set_team_task_tools(&task.id, &json) {
        tracing::warn!(task = %task.id, "写入成员工具流水失败: {e:#}");
    }
}

// ---------------------------------------------------------- 结论回注 ----

/// 把一条成员结论作为**公开消息**送回队长的 inbox（与后台任务回注同一机制）。
///
/// 队长有活跃 run → 并入本轮上下文，并**立刻标已投递**；
/// 没有 → 不另开一轮（队长没在等就是用户没在用，悄悄开一轮会凭空烧 token），
/// 结论留在 `team_tasks` 里且 `delivered_at` 仍为 `NULL`。
///
/// 例外：队长**正在 `team_delegate_task` 里等**时只落库不注入（见 [`is_waiting`]）——
/// 那条结论会随该工具的结果送达，同一份事实不该有两条通路。
///
/// # 为什么「没注入」不等于「不标记就完了」
///
/// 旧实现两条路都只推不存：队长那一刻不在活跃 run 里，结论就再也没人读到。
/// 现在「未投递」是一个持久事实：轮首注入按
/// [`crate::db::Db::undelivered_team_reports`] 把它们补上，读完才标已投递。
pub fn deliver_report(state: &SharedState, leader_session: &str, task_ids: &[String], text: &str) {
    let Some(run_id) = state.runs.active_run_for_session(leader_session) else {
        tracing::info!(
            leader = %leader_session,
            "队长当前无活跃任务，成员结论标为未投递（下一轮 / 轮首注入补齐）"
        );
        return;
    };
    // 队长正在 `team_delegate_task` 里等：结论会作为**工具结果**直接返回（同一份数据，
    // 还带着成员的工具流水）。此刻再注入一遍就是同一事实两条通路——界面上多一张卡片、
    // 模型上下文里多读一遍。不标投递：由等待路径在返回结果时标。
    if is_waiting(&run_id) {
        tracing::debug!(run = %run_id, "队长正在等待成员，结论由工具结果送达（不注入对话流）");
        return;
    }
    match state
        .runs
        .request_input(&run_id, text, None, Some(TEAM_REPORT_MESSAGE_KIND))
    {
        Ok(Some(_)) => {
            if let Err(e) = state.db.mark_team_reports_delivered(task_ids) {
                // 投递已成功，标记失败只会导致下一轮重复读到一条——如实告警，不改判据。
                tracing::warn!(run = %run_id, "结论已注入但投递标记写入失败（下轮会重复提醒）: {e:#}");
            }
        }
        Ok(None) => {
            // 取到 active_run 之后、注入之前 run 恰好结束：等同「队长不在」，保持未投递。
            tracing::info!(run = %run_id, "队长 run 刚结束，成员结论保持未投递");
        }
        Err(e) => {
            tracing::warn!(run = %run_id, "回注成员结论失败（结论仍在 team_tasks 里，下轮会补）: {e:#}");
        }
    }
}

/// 队长**轮首**把还没读过的成员结论并进本轮上下文（由 `agent` 在装配首轮输入时调用）。
///
/// 为什么需要它：`deliver_report` 的推送只在队长有活跃 run 时生效，且**等待窗口内不注入**
/// （结论随委派结果走）。队长本轮结束时到达的结论必须在下一次开口时**主动**补上，
/// 否则它会一直停在「未投递」——而委派结果只带它自己那一批任务。
pub fn take_undelivered_reports(state: &SharedState, leader_session: &str) -> Option<String> {
    let tasks = match state.db.undelivered_completed_reports(leader_session) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(leader = %leader_session, "读取未投递的成员结论失败: {e:#}");
            return None;
        }
    };
    if tasks.is_empty() {
        return None;
    }
    let mut s =
        String::from("## 上一段工作期间已完成的成员任务（你当时不在本轮，因此结论现在才送到）\n");
    for t in &tasks {
        let body = t
            .result
            .as_deref()
            .or(t.error.as_deref())
            .unwrap_or("（没有结论）");
        s.push_str(&format!(
            "### 任务 {} · 成员 `{}` · {}\n{}\n\n",
            t.id, t.member_id, t.status, body
        ));
    }
    let ids: Vec<String> = tasks.into_iter().map(|t| t.id).collect();
    if let Err(e) = state.db.mark_team_reports_delivered(&ids) {
        tracing::warn!("标记成员结论已投递失败: {e:#}");
    }
    Some(s)
}

/// 成员任务收尾（由 `agent::finalize_run` 在终态落库之后调用，panic 兜底也走
/// [`finish_member_run`]）。`runner::recover_one` **不**调用它：成员 run 被收成
/// `interrupted` 后，任务保持 `running`，由 [`recover_after_restart`] 就地续跑。
///
/// 三种情形：
/// - 成员已 `team_report` → 任务已 `completed`，这里无事；
/// - run 以 `done` 结束却没回报 → `failed`（原因写明「没发布结论」）；
/// - run 以 `error` / `cancelled` / `interrupted` 结束 → `failed`，带上错误原因。
///
/// # 为什么必须带 `run_id`
///
/// 一条成员 run 只对应**一条**任务，而「这个成员当前活跃任务」可能有多条（车道忙时新委派
/// 的停在 `queued`）。旧实现在这里用「当前活跃任务」反推收尾对象，于是存在排队任务时
/// 必然认错：排队那条被判 failed（理由「没发布结论」，而它根本没跑），真正跑完的那条
/// 留在 `running`——此后 `start_next_for_member` 的「有 running 任务」判据恒为真，
/// **该成员的车道永久卡死**，后续委派全堆在 `queued` 直到进程重启。
///
/// 判据因此只有一个：这条 run 当初登记在哪个任务上（`team_tasks.run_id`）。
///
/// 每种失败都如实回注队长（结论先落库、标未投递，队长在不在活跃 run 里都不会丢）。
///
/// # 它**不**推进车道
///
/// 推进在 [`finish_member_run`] 里、释放活跃 entry **之后**做。这里推进会被
/// `start_next_for_member` 的「有活跃 run 就让位」判据静默挡掉——2026-11-28 真机
/// 就是这条顺序让同一成员的第二条任务永远停在 `queued`。
pub fn on_member_run_finished(
    state: &SharedState,
    member_session: &str,
    run_id: &str,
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
    // 判据是 run_id：排队中的那条任务不属于这次执行，绝不能被这条路径收尾。
    let task = match state.db.team_task_of_run(run_id) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(run = %run_id, "读取本次执行对应的团队任务失败: {e:#}");
            None
        }
    };
    // 该 run 没有对应的活跃任务（已被回报收尾 / 已被取消）时无事可做；
    // 车道推进统一由 `finish_member_run` 在 entry 释放后完成。
    let Some(task) = task else {
        return;
    };
    let reason = match status {
        "done" => Some("成员结束了执行但没有用 team_report 发布结论".to_string()),
        "cancelled" => Some("成员任务被取消".to_string()),
        "interrupted" => Some(format!(
            "宿主重启，成员执行被中断：{}",
            error.unwrap_or("（未记录原因）")
        )),
        _ => Some(format!(
            "成员执行出错：{}",
            error.unwrap_or("（未记录原因）")
        )),
    };
    if let Some(reason) = reason {
        let failed = state.db.fail_team_task(&task.id, &reason).unwrap_or(false);
        if failed {
            deliver_report(
                state,
                leader,
                std::slice::from_ref(&task.id),
                &format!(
                    "[团队成员 `{member_id}` 的任务未完成] 任务 {id}：{reason}",
                    id = task.id
                ),
            );
        }
    }
}

/// 成员 run 收尾的**完整顺序**：任务终态 / 结论回注 → 释放本 run 的活跃 entry →
/// 推进该成员车道的下一条 `queued` 任务。
///
/// # 为什么三条必须在这个函数里
///
/// 顺序是判据本身，散在两个调用点就会再次写反：
/// - 先落任务终态，`team_task_of_run` 才能按 `run_id` 找对收尾对象；
/// - 再释放 entry：`start_next_for_member` 的「车道忙」读的是内存 entry（不是 DB
///   状态），entry 未释放时它必然让位；
/// - 最后推进：此时 `create_with_images` 与 `ensure_active` 都不会被旧 entry 挡住。
///
/// 2026-11-28 真机缺陷：旧顺序把「成员收尾」放在 `state.runs.finish` 之前，同一成员
/// 的第二条任务从 18:51 一直停在 `queued`，编排者在 `team_delegate_task` 里等到用户
/// 取消——看起来就是「调用子代理卡死」。
pub fn finish_member_run(
    state: &SharedState,
    member_session: &str,
    run_id: &str,
    status: &str,
    error: Option<&str>,
) {
    on_member_run_finished(state, member_session, run_id, status, error);
    state.runs.finish(run_id);
    // 释放 entry 之后再推进。成员可能已被删除（没有父会话）：那时没有车道可推。
    if let Ok(Some(member)) = state.db.get_session(member_session) {
        if let Some(leader) = member.parent_session_id.as_deref() {
            start_next_for_member(state, leader, &member.title);
        }
    }
}

/// 重启恢复入口（`boot::recover_after_restart` 调用一次）。
///
/// # 语义：**就地续跑，不丢任务**
///
/// 旧实现把还停在 `running` 的任务一律标 `failed`（理由「成员 run 已不在内存」），
/// 由队长看到「任务未完成」后自己再派一次。代价是：一次 `build.ps1` 部署就会把
/// 正在执行的成员任务全部作废——队长那一轮白等 120 秒，用户看到的是「重启后任务失败」，
/// 然后重新委派、成员从头再跑一遍（此前已经做的工作全部重来）。
///
/// 现在的形状：
/// 1. `running` 的任务**保留 `running`**，重新起一个成员 run 在同一个子会话里续跑。
///    成员子会话的历史还在（`messages` 没动），所以续跑是「接着做」，不是「从头做」。
/// 2. `queued` 的任务照旧重新拉起。
/// 3. 只有**确实起不动**的（成员角色已不存在、子会话已不在）才标 failed，并如实回注队长。
///
/// 幂等：恢复只在启动时跑一次，此时内存里没有任何活跃 run，因此不存在「双开」。
pub fn recover_after_restart(state: &SharedState) {
    // ① 先按成员车道收拢：`running` 的续跑、`queued` 的拉起。
    //    这里**不再**批量标 failed——那是旧语义，与「不丢任务」直接冲突。
    if let Err(e) = resume_running_and_queued(state) {
        tracing::warn!("恢复团队任务失败（任务保持 running，下次启动再试）: {e:#}");
    }
}

/// 逐队长会话恢复成员任务：`running` 就地续跑、`queued` 依次拉起。
///
/// 每个会话独立成败：一个会话读库失败不该让其余会话的恢复整轮中止
/// （7x24 要求维护循环「逐项独立成败，最后汇总」）。
fn resume_running_and_queued(state: &SharedState) -> anyhow::Result<()> {
    let leaders = state.db.list_sessions_with_runs()?;
    let mut resumed = 0usize;
    let mut failed = 0usize;
    for (s, _) in leaders {
        if effective_team(&state.db, &s.id).is_none() {
            continue;
        }
        let tasks = match state.db.list_team_tasks(&s.id) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(leader = %s.id, "恢复团队任务时读任务失败: {e:#}");
                continue;
            }
        };
        // 正在执行的那批：**续跑**（同一个成员子会话，历史还在）。
        let mut members: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for t in &tasks {
            if t.status == crate::db::TEAM_TASK_RUNNING {
                match resume_running_task(state, &s.id, t) {
                    Ok(true) => resumed += 1,
                    Ok(false) => {}
                    Err(e) => {
                        failed += 1;
                        tracing::warn!(task = %t.id, "续跑成员任务失败: {e:#}");
                    }
                }
            }
            if matches!(
                t.status.as_str(),
                crate::db::TEAM_TASK_RUNNING | crate::db::TEAM_TASK_QUEUED
            ) {
                members.insert(t.member_id.clone());
            }
        }
        // 排队的那批：车道空出来就拉起（`running` 的那些已在上面续跑，此时车道是忙的）。
        for m in members {
            start_next_for_member(state, &s.id, &m);
        }
    }
    if resumed > 0 || failed > 0 {
        tracing::info!(
            resumed,
            failed,
            "团队任务恢复完成（running 就地续跑、queued 重新拉起）"
        );
    }
    Ok(())
}

/// 周期维护入口：把**所有还有排队任务的成员车道**推一次（孤儿 `queued` 任务的自愈）。
///
/// # 为什么必须有它
///
/// 排队任务的推进只有三个触发点：委派尾部、成员 run 收尾、取消。三者都只在**事件发生的
/// 那一刻**推开车道。于是「建行成功但启动没发生」——进程在两行之间被杀、`spawn_run`
/// 回调返回 false、或启动路径上任何一次提前 `return`——该任务就永久停在 `queued`，
/// 用户看到「派了任务没反应」，直到下一次无关事件或重启才偶然被推进
/// （2026-11-28 实机抓到：建行 12 分钟后另一条任务被取消才触发推进）。
///
/// 这不是「再加一道检查」，而是补上「没有人负责的那一刻」：维护轮是唯一按时间推进的地方。
///
/// # 三条硬要求（7x24 标准的同一套）
///
/// - **逐项独立成败**：某个成员启动失败只累加计数并 `warn`，不影响其余成员，也不用 `?`
///   让整轮中止——维护里任何一处 `?` 都是「一项坏了、什么都不做」。
/// - **有界**：查询只取 `status='queued'` 且对 `(队长会话, 成员)` 去重（
///   [`crate::db::Db::queued_team_members`]），排队的成员数天然不超过名册规模；
///   终态与 `running` 不在射程内，因此不会重复启动已在跑的任务。
/// - **幂等**：车道忙时 [`start_next_for_member`] 自己 `return None`（有活跃 run 或
///   `running` 任务），所以重复调用不会双开。
///
/// 返回 `(启动数, 失败数)`，供调用方汇总。
pub fn heal_queued_tasks(state: &SharedState) -> (usize, usize) {
    let members = match state.db.queued_team_members() {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("维护：读取排队中的团队任务失败（下轮重试）: {e:#}");
            return (0, 1);
        }
    };
    let mut started = 0usize;
    let mut failed = 0usize;
    for (leader, member) in members {
        // 每个成员独立成败：一个启动失败不能让其余车道跟着停摆。
        if start_next_for_member(state, &leader, &member).is_some() {
            started += 1;
            continue;
        }
        // 没启动：**先判是不是「车道忙」**（正常，占绝大多数），再判失败。
        // 判据只有一处——`start_next_for_member` 让位的两条理由（有活跃 run / 有 running 任务）
        // 在这里原样重算一次，而不是另发明一个近似（近似必然与它分叉）。
        let Some(sess) = member_session_of(&state.db, &leader, &member) else {
            // 没有成员子会话：`start_next_for_member` 第一行就返回了 None。
            // 这是委派路径留下的残缺行（建行与建子会话之间被杀），不是「车道忙」——
            // 如实计数，让「维护每轮都在报这条」可见，而不是把它混进正常让位里静默。
            failed += 1;
            tracing::warn!(leader = %leader, member = %member, "维护：成员子会话不存在，排队任务无法启动");
            continue;
        };
        let busy = state.runs.active_run_for_session(&sess).is_some()
            || state
                .db
                .list_team_tasks(&leader)
                .map(|v| {
                    v.iter()
                        .any(|t| t.member_id == member && t.status == crate::db::TEAM_TASK_RUNNING)
                })
                .unwrap_or(false);
        if !busy {
            failed += 1;
            tracing::warn!(
                leader = %leader,
                member = %member,
                "维护：车道空闲却没能启动排队任务（下轮重试）"
            );
        }
    }
    if started > 0 || failed > 0 {
        tracing::info!(
            started,
            failed,
            "维护：团队排队任务自愈（逐成员推进，车道忙时自动让位）"
        );
    }
    (started, failed)
}

/// 一条**已登记 run 的** `running` 任务在重启后的续跑。
///
/// 三种情况必须分开，混同会让任务永久停在 `running`（无人执行却占着车道）：
/// - 成员子会话/角色不在了 → 标 failed 并回注（起不动，如实说）；
/// - 该子会话已有活跃 run（同一进程内的调用） → 什么都不做，它在跑；
/// - 其余 → 用**同一段任务正文**新建一个 run 接着跑，并把任务的 `run_id` 换成新 run。
///
/// 「同一段任务正文」不是偷懒：成员子会话里已有上次执行的完整历史，重发一次任务书
/// 让模型知道「还是这件事、接着做」，比编一段「请继续」更明确。
fn resume_running_task(
    state: &SharedState,
    leader_session: &str,
    task: &crate::db::TeamTask,
) -> anyhow::Result<bool> {
    let Some(member_session) = task.member_session_id.as_deref() else {
        // 没建出子会话就进了 running：形状不该出现，如实标失败而不是留一条僵尸任务。
        state.db.fail_team_task(
            &task.id,
            "任务停在执行中但从未建立成员子会话（宿主重启）；请重新委派",
        )?;
        deliver_report(
            state,
            leader_session,
            std::slice::from_ref(&task.id),
            &format!(
                "[团队成员 `{}` 的任务未完成] 任务 {}：宿主重启时没有可续跑的子会话",
                task.member_id, task.id
            ),
        );
        return Ok(false);
    };
    if crate::roles::find(&task.member_id).is_none() {
        state.db.fail_team_task(
            &task.id,
            &format!(
                "成员 `{}` 的角色已不存在（Agents 文件被删？），无法续跑",
                task.member_id
            ),
        )?;
        deliver_report(
            state,
            leader_session,
            std::slice::from_ref(&task.id),
            &format!(
                "[团队成员 `{}` 的任务未完成] 任务 {}：角色已不存在，无法续跑",
                task.member_id, task.id
            ),
        );
        return Ok(false);
    }
    if state.runs.active_run_for_session(member_session).is_some() {
        return Ok(false); // 已经在跑（同进程内的调用）
    }
    let prompt = format!(
        "## 接着做刚才的任务（id: {}；宿主刚重启过，上一次执行被中断）\n{}\n\n\
         你之前的工作已经在上面这段历史里，**不要从头重做**：先复述已完成的进度，再接着做没做完的部分。\n\
         完成后用 `team_report` 发布结论（任务 id 填 `{}`）。",
        task.id, task.task, task.id
    );
    let run = state
        .runs
        .create_with_images(member_session, &prompt, None)?;
    // 任务仍是 running，换绑到新 run：收尾判据（`team_task_of_run`）与服务端的
    // 「这次执行对应哪条任务」都以这一列为准。
    if let Err(e) = state.db.rebind_team_task_run(&task.id, &run.id) {
        tracing::warn!(task = %task.id, "续跑时换绑 run 失败（收尾会按旧 run 找不到任务）: {e:#}");
    }
    if !state.runs.spawn_run(&run.id) {
        // 换绑已经发生（任务 → 新 run），但执行器回调没登记：再 `bail!` 只会让任务
        // 永久停在 `running`，维护轮又把它当「车道忙」跳过。这里按「起不动」如实收尾，
        // 让队长立刻拿到可解释的失败，车道也能继续推进。
        let reason = "成员 run 启动回调未登记（装配不完整）";
        tracing::error!(run = %run.id, task = %task.id, "{reason}");
        state.db.finish_run_or_log(&run.id, "error", Some(reason));
        match state.db.fail_team_task(&task.id, reason) {
            Ok(true) => deliver_report(
                state,
                leader_session,
                std::slice::from_ref(&task.id),
                &format!(
                    "[团队成员 `{}` 的任务未能续跑] 任务 {}：{reason}",
                    task.member_id, task.id
                ),
            ),
            Ok(false) => tracing::warn!(
                task = %task.id,
                "续跑启动失败，但任务已不在可失败状态（可能已被取消/收尾）"
            ),
            Err(e) => {
                tracing::warn!(task = %task.id, "续跑启动失败，标记任务 failed 也失败: {e:#}")
            }
        }
        return Ok(false);
    }
    tracing::info!(
        task = %task.id,
        run = %run.id,
        member = %task.member_id,
        "宿主重启：成员任务就地续跑"
    );
    Ok(true)
}

#[cfg(test)]
mod tests;
