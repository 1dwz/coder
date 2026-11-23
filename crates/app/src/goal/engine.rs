//! 目标的生命周期推进：记账、终态迁移、自动续跑、启动恢复、用户命令。
//!
//! 所有函数都以**库里的那一行**为准（不缓存目标状态）：工具、用户命令与宿主判定会
//! 从三个方向改同一行，任何一份内存副本都会在并发下变成第二事实。
//!
//! # 一次目标回合的时序
//!
//! ```text
//! 用户 /goal X ──▶ replace_session_goal(active) ──▶ 建 run(X) ──▶ 模型干活
//!                                                    │ 每轮 llm usage
//!                                                    ▼
//!                                         account_round_usage（可能 → budget_limited）
//!                                                    │ run 终态
//!                                                    ▼
//!                                         after_run：记账 + cancelled→paused / error→blocked
//!                                                    │ done 且仍 active
//!                                                    ▼
//!                                         continue_if_idle：建下一轮续跑 run
//! ```
//!
//! 队列优先：`finalize_run` 先推进用户排队的任务，只有队列为空时才续跑目标
//! （用户的显式提交比自动续跑更需要立刻执行）。

use crate::db::{GoalUpdate, SessionGoal};
use crate::llm::TokenUsage;
use crate::runs::RunSink;
use crate::state::SharedState;

/// 把一轮真实 usage 记到目标头上，返回「本次记账刚好撞上预算」时的提示。
///
/// token 口径与 codex 一致：`输入 - 缓存读 + 输出`（缓存写仍计入——它确实被计费；
/// 缓存读是复用，不算新消耗）。这与界面上的「实收」不同，后者减掉了缓存写。
pub fn account_round_usage(
    state: &SharedState,
    session_id: &str,
    usage: &TokenUsage,
    sink: &RunSink,
) -> Option<String> {
    if !super::enabled(&state.db) {
        return None;
    }
    // 读失败必须留痕（2026-11-24）：把 `Err` 塌成 `None` 会让本轮 token **不计账**，
    // 于是 `tokens_used` 不再增长、`budget_limited` 永不触发 —— 目标是 7x24 自动续跑，
    // 这就是无上限烧钱。调用方只看 `None` 分不出「没有目标」与「库读不出来」。
    let before = match state.db.session_goal(session_id) {
        Ok(Some(g)) => g,
        Ok(None) => return None,
        Err(e) => {
            tracing::error!(session = %session_id, "目标记账前读取目标失败，本轮 token 未计入预算: {e:#}");
            return None;
        }
    };
    if !before.is_active() {
        return None;
    }
    let delta = goal_token_delta(usage);
    if delta <= 0 {
        return None;
    }
    let updated = match state.db.account_session_goal(
        session_id,
        /*time_delta_seconds*/ 0,
        delta,
        Some(&before.goal_id),
    ) {
        Ok(Some(u)) => u,
        Ok(None) => return None,
        Err(e) => {
            tracing::error!(session = %session_id, "目标 token 记账落库失败: {e:#}");
            return None;
        }
    };
    let crossed = updated.status == crate::db::GOAL_STATUS_BUDGET_LIMITED;
    super::emit_updated(sink, Some(&updated));
    tracing::info!(
        session = %session_id,
        goal = %updated.goal_id,
        delta,
        used = updated.tokens_used,
        budget = ?updated.token_budget,
        "目标用量已记账"
    );
    crossed.then(|| super::prompt::budget_limit(&updated))
}

/// 目标的 token 口径（与 codex `goal_token_delta_for_usage` 同式）。
pub fn goal_token_delta(usage: &TokenUsage) -> i64 {
    let input = i64::try_from(usage.prompt_tokens).unwrap_or(i64::MAX);
    let cached = i64::try_from(usage.cache_read_tokens).unwrap_or(i64::MAX);
    let output = i64::try_from(usage.completion_tokens).unwrap_or(i64::MAX);
    input.saturating_sub(cached).saturating_add(output.max(0))
}

/// 一轮结束时的处置：先记账（耗时），再按终态迁移状态。
///
/// 返回 `true` = 目标仍 `active`，调用方（`finalize_run`）应在队列为空时续跑。
///
/// 三条终态迁移（与 codex 的 `on_turn_error` / `on_turn_abort` 同精神，宿主差异见
/// `mod.rs` 模块文档）：
/// - `cancelled`（用户点了停止）→ `paused`；
/// - `error`（不可重试/重试耗尽）→ `blocked`；
/// - `done` → 不动状态，交给续跑判定。
pub async fn after_run(
    state: &SharedState,
    session_id: &str,
    run_status: &str,
    error_kind: Option<&str>,
    elapsed_secs: u64,
    sink: &RunSink,
) -> bool {
    if !super::enabled(&state.db) {
        return false;
    }
    // 读失败必须留痕（2026-11-24）：这段是目标**唯一的终态迁移入口**（cancelled→paused、
    // error→blocked）。静默返回 `false` 会让目标停在 active、下一轮继续自动续跑，
    // 而日志里没有任何记录说明这一轮为什么没迁移。
    let goal = match state.db.session_goal(session_id) {
        Ok(Some(g)) => g,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(session = %session_id, "目标终态迁移前读取目标失败，跳过迁移: {e:#}");
            return false;
        }
    };
    let elapsed = i64::try_from(elapsed_secs).unwrap_or(i64::MAX);
    if let Some(updated) = state
        .db
        .account_session_goal(
            session_id,
            elapsed,
            /*token_delta*/ 0,
            Some(&goal.goal_id),
        )
        .ok()
        .flatten()
    {
        super::emit_updated(sink, Some(&updated));
    }
    // 记账后重新取：状态可能刚被预算判定改写。
    //
    // 读失败不塌成「没有目标」：本函数对 `run` 终态的迁移（cancelled→paused、
    // error→blocked）是**唯一**让目标离开 active 的路径，读失败静默返回会让目标
    // 停在 active，而调用方无从区分「本来就没有目标」与「读不出来」。
    let goal = match state.db.session_goal(session_id) {
        Ok(Some(g)) => g,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(session = %session_id, "目标终态迁移前读取目标失败，跳过迁移: {e:#}");
            return false;
        }
    };
    if goal.status != crate::db::GOAL_STATUS_ACTIVE {
        return false;
    }
    let next = match run_status {
        "cancelled" => Some(crate::db::GOAL_STATUS_PAUSED),
        // 上游额度/限流耗尽与普通失败分开：前者是「等一等还能继续」，
        // 后者要人看。判据用重试事件里的结构化 kind，不解析文案。
        "error" if error_kind == Some("rate_limit") => Some(crate::db::GOAL_STATUS_USAGE_LIMITED),
        "error" => Some(crate::db::GOAL_STATUS_BLOCKED),
        _ => None,
    };
    if let Some(status) = next {
        if let Ok(Some(updated)) = state.db.update_session_goal(
            session_id,
            GoalUpdate {
                objective: None,
                status: Some(status.to_string()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id.clone()),
            },
        ) {
            tracing::info!(
                session = %session_id,
                status = %updated.status,
                run_status,
                "目标因本轮终态而停下"
            );
            super::emit_updated(sink, Some(&updated));
        }
        return false;
    }
    true
}

/// 目标仍会自动续跑吗（供通知静音等旁路判据）。
///
/// 只回答「状态是 active 且预算没耗尽」；不清状态、不建 run。
pub fn will_continue(db: &crate::db::Db, session_id: &str) -> bool {
    if !super::enabled(db) {
        return false;
    }
    let Ok(Some(goal)) = db.session_goal(session_id) else {
        return false;
    };
    goal.is_active()
        && goal
            .token_budget
            .is_none_or(|budget| goal.tokens_used < budget)
}

/// 若会话空闲且目标 `active`，开一轮自动续跑。
///
/// 返回是否真的建了 run。所有「不续」的路径都是**正常落空**（有活跃 run、有排队任务、
/// 目标不在 active、预算已耗尽、开关关闭），只有 DB 故障与建 run 失败会留日志。
pub fn continue_if_idle(state: &SharedState, session_id: &str) -> bool {
    if !super::enabled(&state.db) {
        return false;
    }
    // 内存与库两边都要看：内存 entry 是「正在执行」，库里的 pending 是「已建行未开跑」
    // （启动恢复的窗口里两者会短暂不一致）。
    if state.runs.active_run_for_session(session_id).is_some() {
        return false;
    }
    match state.db.session_has_active_run(session_id) {
        Ok(true) => return false,
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(session = %session_id, "续跑前检查活跃任务失败，跳过本轮续跑: {e:#}");
            return false;
        }
    }
    // 排队任务优先：用户显式提交的任务先跑，跑完仍 active 再续目标。
    match state.db.list_queued_runs(session_id) {
        Ok(q) if !q.is_empty() => return false,
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(session = %session_id, "续跑前读取任务队列失败，跳过本轮续跑: {e:#}");
            return false;
        }
    }
    // 不把读库失败塌成「没有目标」（2026-11-24）：本函数文档承诺「只有 DB 故障与
    // 建 run 失败会留日志」，而同函数前两处读（活跃 run / 队列）确实都记了 —— 这一处
    // 漏了。塌成 `false` 与「目标不在 active」在调用方看来完全一样，表现为「目标
    // 本该续跑却停着」，而日志里查不到原因。
    let goal = match state.db.session_goal(session_id) {
        Ok(Some(g)) => g,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(session = %session_id, "续跑前读取目标失败，跳过本轮续跑: {e:#}");
            return false;
        }
    };
    if goal.status != crate::db::GOAL_STATUS_ACTIVE {
        return false;
    }
    // 预算在这里再判一次：token 记账已会翻状态，但「预算恰好等于已用」的边界
    // （例如用户把预算调到已用量）不会经过记账路径。
    if goal
        .token_budget
        .is_some_and(|budget| goal.tokens_used >= budget)
    {
        if let Ok(Some(updated)) = state.db.update_session_goal(
            session_id,
            GoalUpdate {
                objective: None,
                status: Some(crate::db::GOAL_STATUS_BUDGET_LIMITED.to_string()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id),
            },
        ) {
            tracing::info!(session = %session_id, "目标预算已耗尽，不再续跑");
            if let Some(sink) = state.runs.sink_for_session(session_id) {
                super::emit_updated(&sink, Some(&updated));
            }
        }
        return false;
    }
    match state.db.get_session(session_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::warn!(session = %session_id, "目标所属会话不存在，跳过续跑");
            return false;
        }
        Err(e) => {
            tracing::warn!(session = %session_id, "续跑前读取会话失败: {e:#}");
            return false;
        }
    }
    // 没有可用模型时**不续跑**：`run_exec` 会走 mock 分支、返回一句「未配置 LLM」并按
    // 正常完成收尾，于是 `after_run` 又判「目标仍 active」→ 无限 mock 循环（每轮都往
    // 会话里写一条消息）。把目标标成 blocked 并留可读原因，比静默空转诚实。
    if crate::settings::active_model_for_session(&state.db, Some(session_id)).is_none() {
        // 落库失败必须留痕（`let _ =` 已删，2026-11-24）：这一行是**打断无限 mock 循环**
        // 的唯一动作。上面那段注释说明了循环是怎么来的——「没模型 → run_exec 走 mock →
        // 正常完成 → after_run 又判 active → 再续跑」。若这条状态迁移静默失败，目标会停在
        // `active`，而调用方只看返回值、看不到失败，于是循环照样成立，且**没有任何读数**
        // 说明原因。`.coder/rules/长期维护规程.md` 三明确禁止 `let _ = db.xxx(...)`。
        //
        // 记 `error` 而非 `warn`：这是「静默空转」的成因，恢复动作是人工处理这条日志。
        if let Err(e) = state.db.update_session_goal(
            session_id,
            GoalUpdate {
                objective: None,
                status: Some(crate::db::GOAL_STATUS_BLOCKED.to_string()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id),
            },
        ) {
            tracing::error!(
                session = %session_id,
                "没有可用模型，但把目标标成 blocked 失败：目标会停在 active，续跑可能无限空转: {e:#}"
            );
        }
        return false;
    }
    let prompt = super::continuation_prompt(&goal);
    let run = match state
        .runs
        .create_with_images(session_id, &prompt, /*images*/ None)
    {
        Ok(run) => run,
        Err(e) => {
            // 并发抢活跃位是正常竞态（用户恰好提交了一条），不当故障；
            // 其它错误要能回答「目标为什么停着」。
            tracing::info!(session = %session_id, "本轮未能创建续跑 run: {e}");
            return false;
        }
    };
    let spawned = state.runs.spawn_run(&run.id);
    if !spawned {
        state.db.finish_run_or_log(
            &run.id,
            "error",
            Some("目标续跑的启动回调未登记（宿主装配不完整），本轮未执行"),
        );
        state.runs.finish(&run.id);
        if let Ok(Some(updated)) = state.db.update_session_goal(
            session_id,
            GoalUpdate {
                objective: None,
                status: Some(crate::db::GOAL_STATUS_BLOCKED.to_string()),
                token_budget: None,
                expected_goal_id: Some(goal.goal_id),
            },
        ) {
            if let Some(sink) = state.runs.sink_for_session(session_id) {
                super::emit_updated(&sink, Some(&updated));
            }
        }
        return false;
    }
    tracing::info!(
        session = %session_id,
        run = %run.id,
        goal = %goal.goal_id,
        used = goal.tokens_used,
        "目标自动续跑已开始"
    );
    true
}

/// 启动恢复：把所有 `active` 目标续上。
///
/// 在 `recover_runs` **之后**调用：被中断的 run 已经重新排队，`continue_if_idle` 会因为
/// 活跃 run / 排队任务而让位；真正需要续的是「上一轮已正常结束、但进程随即重启」的目标。
pub fn resume_active_goals(state: &SharedState) {
    if !super::enabled(&state.db) {
        return;
    }
    let goals = match state.db.list_active_session_goals() {
        Ok(goals) => goals,
        Err(e) => {
            tracing::error!("读取待恢复目标失败: {e:#}");
            return;
        }
    };
    if goals.is_empty() {
        return;
    }
    tracing::info!(count = goals.len(), "启动恢复：续跑活跃目标");
    for goal in goals {
        continue_if_idle(state, &goal.session_id);
    }
}

/// 用户命令的执行结果（`routes::goal` 组 HTTP 响应）。
pub struct CommandOutcome {
    pub goal: Option<SessionGoal>,
    /// `Set` 与 `Resume` 可能建出 run（`Set` 建的是目标那一轮，`Resume` 在空闲时立即续跑）。
    pub run: Option<crate::db::Run>,
}

/// 命令失败的两类：用户能自己纠正的（400）与宿主故障（500）。
///
/// 不合成一个 `String`：把「没有目标可暂停」与「读库失败」都回 400，会让用户去改一个
/// 根本没写错的东西（本仓 `代码质量基线` 的既有判据）。
#[derive(Debug, Clone)]
pub enum CommandError {
    Invalid(String),
    Internal(String),
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::Internal(m) => f.write_str(m),
        }
    }
}

impl CommandError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
    fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }
}

/// 执行一条已解析的 `/goal` 命令。
pub fn run_command(
    state: &SharedState,
    session_id: &str,
    command: super::Command,
    token_budget: Option<i64>,
) -> Result<CommandOutcome, CommandError> {
    // 会话不存在 → 与其它会话级端点同口径（404 由路由层判；这里返回可读错误）。
    match state.db.get_session(session_id) {
        Ok(Some(_)) => {}
        Ok(None) => return Err(CommandError::invalid(format!("会话不存在: {session_id}"))),
        Err(e) => return Err(CommandError::internal(format!("读取会话失败: {e}"))),
    }
    match command {
        super::Command::View => Ok(CommandOutcome {
            goal: state
                .db
                .session_goal(session_id)
                .map_err(|e| CommandError::internal(format!("读取目标失败: {e}")))?,
            run: None,
        }),
        super::Command::Pause => {
            let Some(goal) = state
                .db
                .session_goal(session_id)
                .map_err(|e| CommandError::internal(format!("读取目标失败: {e}")))?
            else {
                return Err(CommandError::invalid("当前没有目标可暂停"));
            };
            let updated = state
                .db
                .update_session_goal(
                    session_id,
                    GoalUpdate {
                        objective: None,
                        status: Some(crate::db::GOAL_STATUS_PAUSED.to_string()),
                        token_budget: None,
                        expected_goal_id: Some(goal.goal_id),
                    },
                )
                .map_err(|e| CommandError::internal(format!("暂停目标失败: {e}")))?;
            if let Some(sink) = state.runs.sink_for_session(session_id) {
                super::emit_updated(&sink, updated.as_ref());
            }
            Ok(CommandOutcome {
                goal: updated,
                run: None,
            })
        }
        super::Command::Resume => {
            // 恢复会重新开启自动续跑，必须受总开关约束；**暂停/清除不受**——功能被
            // 关闭后仍要能把已有目标停下来（codex 同一条：停必须始终可行）。
            if !super::enabled(&state.db) {
                return Err(CommandError::invalid(format!(
                    "目标功能已关闭（设置项 {}）；打开后再恢复",
                    super::ENABLED_KEY
                )));
            }
            let Some(goal) = state
                .db
                .session_goal(session_id)
                .map_err(|e| CommandError::internal(format!("读取目标失败: {e}")))?
            else {
                return Err(CommandError::invalid("当前没有目标可恢复"));
            };
            // 恢复时允许覆盖 token 预算（`/goal resume` 没带预算；API 可以带）。
            let budget_update = token_budget.map(|b| if b <= 0 { None } else { Some(b) });
            let updated = state
                .db
                .update_session_goal(
                    session_id,
                    GoalUpdate {
                        objective: None,
                        status: Some(crate::db::GOAL_STATUS_ACTIVE.to_string()),
                        token_budget: if token_budget.is_some() {
                            Some(budget_update.flatten())
                        } else {
                            None
                        },
                        expected_goal_id: Some(goal.goal_id),
                    },
                )
                .map_err(|e| CommandError::internal(format!("恢复目标失败: {e}")))?;
            if let Some(sink) = state.runs.sink_for_session(session_id) {
                super::emit_updated(&sink, updated.as_ref());
            }
            // 空闲时立即续跑；有活跃 run 时它结束后的 `after_run` 会接着判。
            continue_if_idle(state, session_id);
            Ok(CommandOutcome {
                goal: updated,
                run: None,
            })
        }
        super::Command::Clear => {
            state
                .db
                .delete_session_goal(session_id)
                .map_err(|e| CommandError::internal(format!("清除目标失败: {e}")))?;
            if let Some(sink) = state.runs.sink_for_session(session_id) {
                super::emit_updated(&sink, None);
            }
            Ok(CommandOutcome {
                goal: None,
                run: None,
            })
        }
        super::Command::Set { objective } => {
            set_goal_and_start(state, session_id, &objective, token_budget, None)
        }
        // 裸 `/goal`：工作区里有规格书就按它开跑，没有就退化成「查看」。
        //
        // 判据必须在**这里**（而不是 `parse_command`）：解析层拿不到会话 cwd，
        // 而单测要在纯文本上跑。
        super::Command::SetFromFile => {
            let cwd = match state.db.get_session(session_id) {
                Ok(Some(s)) => s.cwd,
                Ok(None) => return Err(CommandError::invalid(format!("会话不存在: {session_id}"))),
                Err(e) => return Err(CommandError::internal(format!("读取会话失败: {e}"))),
            };
            match super::read_goal_file(&cwd) {
                Some((objective, path)) => {
                    tracing::info!(
                        session = %session_id,
                        file = %path.display(),
                        chars = objective.chars().count(),
                        "裸 /goal 读到工作区规格书，按它设置目标"
                    );
                    set_goal_and_start(state, session_id, &objective, token_budget, None)
                }
                None => {
                    tracing::info!(
                        session = %session_id,
                        cwd = %cwd,
                        tried = ?super::GOAL_FILES,
                        "裸 /goal 没找到工作区规格书，退化为查看当前目标"
                    );
                    Ok(CommandOutcome {
                        goal: state
                            .db
                            .session_goal(session_id)
                            .map_err(|e| CommandError::internal(format!("读取目标失败: {e}")))?,
                        run: None,
                    })
                }
            }
        }
    }
}

/// 设置/替换目标并立即开一轮（`/goal <目标>` 的唯一落点，`/api/chat` 与目标端点共用）。
///
/// 会话忙时目标仍然生效、本轮不建 run：当前任务结束后的 `after_run` 会接着续跑。
/// 这不是错误——所以返回 `Ok` 且 `run: None`，由调用方决定怎么呈现。
pub fn set_goal_and_start(
    state: &SharedState,
    session_id: &str,
    objective: &str,
    token_budget: Option<i64>,
    images: Option<&str>,
) -> Result<CommandOutcome, CommandError> {
    if !super::enabled(&state.db) {
        return Err(CommandError::invalid(format!(
            "目标功能已关闭（设置项 {}）；打开后再设置",
            super::ENABLED_KEY
        )));
    }
    let objective = objective.trim().to_string();
    super::validate_objective(&objective).map_err(CommandError::invalid)?;
    let max = super::max_token_budget(&state.db);
    super::validate_budget(token_budget, max).map_err(CommandError::invalid)?;
    let goal = state
        .db
        .replace_session_goal(session_id, &objective, token_budget)
        .map_err(|e| CommandError::internal(format!("设置目标失败: {e}")))?;
    // 目标这一轮的用户消息**就是目标正文**：用户看到的与模型看到的是同一句话。
    let run = match state
        .runs
        .create_with_images(session_id, &objective, images)
    {
        Ok(run) => Some(run),
        Err(e) => {
            tracing::info!(
                session = %session_id,
                "目标已设置，但本轮未能立即开跑: {e}"
            );
            // 会话正在跑：把「目标已更新」作为**运行中补入**送到那个 run 的轮边界。
            // 不送的话，当前这一轮会继续按旧目标烧 token，用户却已经看到目标条变了。
            // 用既有的补入通道（而不是另造一条隐藏通道）：它本来就会在轮边界注入、
            // 落库并让前端给出「已插入」回执。
            if let Some(run_id) = state.runs.active_run_for_session(session_id) {
                // 与 codex 同一份 `objective_updated` 模板：目标正文 + 预算读数 +
                // 「避免继续只服务旧目标」的指令。`kind` 让前端折叠成 notice，
                // 而不是把一段宿主指令渲染成用户说的话。
                let note = super::prompt::objective_updated(&goal);
                match state
                    .runs
                    .request_input(&run_id, &note, None, Some(super::OBJECTIVE_KIND))
                {
                    Ok(Some(_)) => tracing::info!(
                        session = %session_id,
                        run = %run_id,
                        "目标更新已补入正在执行的任务"
                    ),
                    Ok(None) => tracing::warn!(
                        session = %session_id,
                        run = %run_id,
                        "目标更新未能补入（活跃入口已消失）"
                    ),
                    Err(err) => tracing::warn!(
                        session = %session_id,
                        run = %run_id,
                        "目标更新补入失败: {err:#}"
                    ),
                }
            }
            None
        }
    };
    if let Some(run) = &run {
        if !state.runs.spawn_run(&run.id) {
            state.db.finish_run_or_log(
                &run.id,
                "error",
                Some("目标轮的启动回调未登记（宿主装配不完整），本轮未执行"),
            );
            state.runs.finish(&run.id);
        }
    }
    Ok(CommandOutcome {
        goal: Some(goal),
        run,
    })
}
