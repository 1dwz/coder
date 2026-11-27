//! 重启后的任务恢复（recover_runs）
//!
//! **这里用 `use crate::*` 而不是 `use super::*`**：本模块声明在 `lib.rs`
//! （library crate 根）下，`crate::` 直接可达根上的条目，与子模块的私有绑定无关。

use crate::*;

/// 同一个 run 最多被「因进程重启而**没有进展**地重新调度」几次；超过即转 `interrupted` 终态。
///
/// # 为什么是「没有进展」而不是「总次数」（2026-11-27 修正）
///
/// 旧实现无条件按总次数累计：同一个 run 只要跨过 4 次进程重启就转 `error`，
/// **不管它在两次重启之间做了多少活**。实测（本机 2026-11-26 19:34–19:51）：
/// 两次 `build.ps1` 部署之间，任务各自落了 10+ 条 assistant/tool 消息（正常推进），
/// 仍被记成「累计恢复 4 次」并强杀——用户看到的就是「任务运行中自动中断」。
///
/// 现在的判据是：**两次重启之间是否产生了新的持久化消息行**（`messages.id` 增长）。
/// - 有进展 → 计数清零（构建/看门狗重启是预期行为，长任务应当活下来）；
/// - 没有进展 → 计数 +1，连续 4 次才放弃（真正的崩溃循环在启动后立刻死，攒得很快）。
///
/// 上界仍为 3 次（第 4 次放弃）：够覆盖正常构建重启，又能让「启动即崩」的循环及时止损。
const MAX_RECOVERIES: u32 = 3;

/// 恢复计数的持久形态。
///
/// `attempt` = **连续**无进展的重启次数；`progress` = 上次恢复时该会话的最大消息 id。
/// 旧库只存过纯整数（`"1"`），解析失败时按 `attempt` 兼容、`progress` 记 0。
#[derive(Debug, Default, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct RecoveryState {
    attempt: u32,
    #[serde(default)]
    progress: i64,
}

fn recovery_key(run_id: &str) -> String {
    format!("{}{run_id}", crate::db::RECOVERY_KEY_PREFIX)
}

fn cancel_key(run_id: &str) -> String {
    format!("{}{run_id}", crate::db::CANCEL_REQUESTED_KEY_PREFIX)
}

fn parse_recovery_state(raw: Option<&str>) -> RecoveryState {
    let Some(raw) = raw else {
        return RecoveryState::default();
    };
    if let Ok(state) = serde_json::from_str::<RecoveryState>(raw) {
        return state;
    }
    // 兼容旧库的纯整数形态；坏值按 0（不知情）处理，至少不会误判成已触顶。
    RecoveryState {
        attempt: raw.trim().parse().unwrap_or(0),
        progress: 0,
    }
}

/// 单条 run 的恢复裁定（真实副作用在 [`recover_one`] 内完成）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recovery {
    /// 继续重新调度；`attempt` 是**本轮连续计数**（用于日志）。
    Resume { attempt: u32 },
    /// 连续无进展超过上限，已落 `interrupted` 终态。
    GiveUp { attempt: u32 },
    /// 重启前用户已请求停止，已落 `cancelled` 终态。
    Cancelled,
    /// 团队成员子会话的 run：已落 `interrupted`，任务由 `team::runtime` 统一标 failed 并恢复车道。
    ///
    /// 不能像普通 run 那样重新调度：成员任务在重启时按设计「running 标 failed」，
    /// 若仍把它 spawn 起来，成员会带着一个已 failed 的任务继续烧 token，且车道被占住，
    /// 同成员后面的 `queued` 任务永远轮不到。
    MemberInterrupted,
    /// 读库失败等：本轮不恢复（也不计数），下次启动再试。
    Skip,
}

/// 对一条未完成 run 做恢复裁定，并完成必要的终态/计数落库。
///
/// 同步实现：只做 DB 读写，不 spawn。这样「超过上限」「有进展清零」「停止优先」
/// 三条判据都能在单测里直接驱动，不必让后台 agent 任务与用例抢同一个库。
fn recover_one(state: &SharedState, run: &crate::db::Run) -> Recovery {
    // ① 重启前已请求停止：用户决定优先于自动续跑。否则「点停止 → 进程恰好被杀」
    //    会让任务在重启后自己跑回来（写终态失败时更是如此）。
    match state.db.get_setting(&cancel_key(&run.id)) {
        Ok(Some(_)) => {
            tracing::info!(run = %run.id, "重启前已请求停止，恢复时终态落库为 cancelled");
            state.db.finish_run_or_log(&run.id, "cancelled", None);
            return Recovery::Cancelled;
        }
        Ok(None) => {}
        Err(e) => {
            tracing::error!(run = %run.id, "读取停止标记失败，本轮不恢复该任务: {e:#}");
            return Recovery::Skip;
        }
    }
    // ①-b 团队成员子会话不重新调度：`team::runtime::recover_after_restart` 会把
    //     running 的团队任务统一标 failed（设计如此），这里必须先把这个 run 收成
    //     `interrupted` 释放成员车道；否则「任务已 failed、run 还在跑、queued 永不启动」。
    if crate::team::runtime::is_member_session(&state.db, &run.session_id) {
        tracing::info!(
            run = %run.id,
            session = %run.session_id,
            "团队成员 run 在宿主重启时中断，终态落库为 interrupted（任务由团队恢复标 failed）"
        );
        state.db.finish_run_or_log(
            &run.id,
            "interrupted",
            Some(
                "团队成员 run 在宿主重启时中断；团队任务已由恢复流程标记失败，队长会收到说明。\
                 同一成员的下一条排队任务会继续执行。",
            ),
        );
        // 走与 `finalize_run` 相同的成员收尾：标 failed 并回注队长。
        // `team::runtime::recover_after_restart` 只批量标 failed、**不通知队长**，
        // 若在这里省掉，队长会一直卡在 `team_wait_tasks` 等一条永远不会到的结论。
        crate::team::runtime::on_member_run_finished(
            state,
            &run.session_id,
            "interrupted",
            Some("宿主重启，成员执行被中断"),
        );
        return Recovery::MemberInterrupted;
    }
    // ② 取本会话的持久化进度边界。读不出来就不恢复：把故障当成「0 进度」
    //    会让一次 DB 抖动把恢复次数白白推高一格。
    let progress = match state.db.max_message_id(&run.session_id) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(run = %run.id, "读取会话消息进度失败，本轮不恢复该任务: {e:#}");
            return Recovery::Skip;
        }
    };
    // ③ 读上一次的恢复状态。
    let key = recovery_key(&run.id);
    let prior = match state.db.get_setting(&key) {
        Ok(raw) => parse_recovery_state(raw.as_deref()),
        Err(e) => {
            tracing::error!(run = %run.id, "读取恢复次数失败，本轮不恢复该任务: {e:#}");
            return Recovery::Skip;
        }
    };
    // ④ 两次重启之间真的落过新消息 → 清零。这是与旧实现的唯一行为差异：
    //    「跑过活的重启」不再累计成崩溃次数。
    let mut attempt = prior.attempt;
    if prior.attempt > 0 && progress > prior.progress {
        tracing::info!(
            run = %run.id,
            prior_attempt = prior.attempt,
            prior_progress = prior.progress,
            progress,
            "两次重启之间任务已推进（有新消息落库），连续恢复次数清零"
        );
        attempt = 0;
    }
    attempt = attempt.saturating_add(1);
    // ⑤ 先记一次再判上限——**顺序不可颠倒**：若先判后记，第一次恢复时计数仍是 0，
    //    永远达不到上界。记不上就不恢复（宁可这一个 run 停着，也不要绕过上界）。
    let encoded = serde_json::json!({
        "attempt": attempt,
        "progress": progress,
    })
    .to_string();
    if let Err(e) = state.db.set_setting(&key, &encoded) {
        tracing::error!(run = %run.id, "记录恢复次数失败，本轮不恢复该任务: {e:#}");
        return Recovery::Skip;
    }
    if attempt > MAX_RECOVERIES {
        tracing::error!(
            run = %run.id,
            attempt,
            limit = MAX_RECOVERIES,
            "同一任务连续 {attempt} 次因进程重启被恢复且没有新消息进度，超过上限，转为 interrupted 终态"
        );
        state.db.finish_run_or_log(
            &run.id,
            "interrupted",
            Some(&format!(
                "任务连续 {attempt} 次因进程重启被重新调度，且两次重启之间没有产生新的消息进度（上限 {MAX_RECOVERIES}）。\
                 这通常意味着任务启动后立刻失败/崩溃，而不是正常的构建重启（后者只要任务有推进就会清零计数）。\
                 请检查最近的日志，修好之后重新提交任务。"
            )),
        );
        return Recovery::GiveUp { attempt };
    }
    Recovery::Resume { attempt }
}

/// 启动自动恢复：上次进程中断遗留的 running/pending 任务重新调度执行。
/// 任务上下文由 DB 消息重建（user 消息幂等插入，工具循环缺口由 heal_orphan_tool_calls 自愈），
/// 因此“继续执行”从最后一个完整边界恢复，不重复已完成的工具结果。
pub(crate) async fn recover_runs(state: SharedState) {
    // 先清掉不属于活跃 run 的历史键（本次修复前累积的、以及并发窗口里漏删的）。
    match state.db.prune_run_control_keys() {
        Ok(0) => {}
        Ok(n) => tracing::info!(count = n, "重启恢复：清理不属于活跃任务的恢复/停止标记"),
        Err(e) => tracing::warn!("重启恢复：清理恢复/停止标记失败（不影响本轮恢复）: {e:#}"),
    }
    let pending = match state.db.list_recoverable_runs() {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("读取待恢复任务失败: {e:#}");
            return;
        }
    };
    if pending.is_empty() {
        return;
    }
    tracing::warn!(
        "检测到 {} 个未完成任务（进程重启中断），自动恢复执行",
        pending.len()
    );
    let mut given_up = 0usize;
    for run in pending {
        match recover_one(&state, &run) {
            Recovery::Resume { attempt } => {
                tracing::info!(run = %run.id, attempt, "恢复未完成任务（第 {attempt} 次）");
                agent::spawn_run(state.clone(), run.id);
            }
            Recovery::GiveUp { .. } => given_up += 1,
            Recovery::Cancelled | Recovery::MemberInterrupted => {}
            Recovery::Skip => {}
        }
    }
    if given_up > 0 {
        tracing::warn!(given_up, "本轮有任务因连续无进展超过恢复上限被放弃");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tag: &str) -> (SharedState, crate::db::Run, std::path::PathBuf) {
        let (state, dir) = crate::test_support::state(tag);
        let dirs = dir.to_string_lossy().to_string();
        let s = state.db.create_session(&dirs).unwrap();
        let run = state.db.create_run(&s.id, "任务", None).unwrap();
        (state, run, dir)
    }

    fn current(state: &SharedState, run: &crate::db::Run) -> crate::db::Run {
        state.db.get_run(&run.id).unwrap().expect("run 应存在")
    }

    /// **回归护栏（「任务运行中自动中断」的根因）**：连续两次重启之间**没有新消息**时，
    /// 第 `MAX_RECOVERIES + 1` 次必须转 `interrupted`。
    ///
    /// 反向对照：去掉 `attempt > MAX_RECOVERIES` 检查 → 本用例红，run 会一直停在 running。
    #[test]
    fn 连续无进展的反复重启超过上限即转interrupted() {
        let (state, run, dir) = setup("runner-recover-limit");

        for _ in 0..MAX_RECOVERIES {
            state.db.update_run_status(&run.id, "running").unwrap();
            let r = recover_one(&state, &current(&state, &run));
            assert!(
                matches!(r, Recovery::Resume { .. }),
                "上限内的恢复应继续执行，实际: {r:?}"
            );
            assert_eq!(
                current(&state, &run).status,
                "running",
                "上限内的恢复应保持 running"
            );
        }

        state.db.update_run_status(&run.id, "running").unwrap();
        let r = recover_one(&state, &current(&state, &run));
        assert!(
            matches!(r, Recovery::GiveUp { attempt: 4 }),
            "第 4 次必须放弃，实际: {r:?}"
        );
        let got = current(&state, &run);
        assert_eq!(
            got.status, "interrupted",
            "连续无进展的重启必须如实标为 interrupted（而不是 error）"
        );
        let err = got.error.unwrap_or_default();
        assert!(
            err.contains(&MAX_RECOVERIES.to_string()),
            "error 文案必须写明上限，用户才能判断是「进程在反复重启」: {err}"
        );
        assert!(
            err.contains("没有产生新的消息进度"),
            "文案必须说明判据是「没有进展」，避免用户误以为所有重启都会被杀: {err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **回归护栏（本次真实事故）**：两次重启之间只要有**新消息落库**，恢复次数就清零。
    ///
    /// 实测场景：用户在自迭代构建，`build.ps1` 每 6 分钟重启一次进程；任务每轮都在落
    /// assistant/tool 消息，却因为旧实现按总次数累计，在第 4 次构建时被强杀。
    ///
    /// 反向对照：去掉 `progress > prior.progress` 的清零分支 → 本用例在「清零后仍为 1」
    /// 的断言处红（会得到 2）。
    #[test]
    fn 两次重启之间有新消息则恢复次数清零() {
        let (state, run, dir) = setup("runner-recover-progress");

        state.db.update_run_status(&run.id, "running").unwrap();
        assert_eq!(
            recover_one(&state, &current(&state, &run)),
            Recovery::Resume { attempt: 1 }
        );

        // 模拟任务在两次构建之间完成了一轮：落一条 assistant 消息。
        state
            .db
            .insert_message(
                &run.session_id,
                crate::db::NewMessage::assistant("中间进度"),
            )
            .unwrap();

        state.db.update_run_status(&run.id, "running").unwrap();
        assert_eq!(
            recover_one(&state, &current(&state, &run)),
            Recovery::Resume { attempt: 1 },
            "有进度时必须清零后重新计数（实际旧实现会得到 2）"
        );

        // 之后不再有任何新消息：连续 2、3、4 次 → 放弃。
        for expected in [2, 3] {
            state.db.update_run_status(&run.id, "running").unwrap();
            assert_eq!(
                recover_one(&state, &current(&state, &run)),
                Recovery::Resume { attempt: expected }
            );
        }
        state.db.update_run_status(&run.id, "running").unwrap();
        assert_eq!(
            recover_one(&state, &current(&state, &run)),
            Recovery::GiveUp { attempt: 4 }
        );
        assert_eq!(current(&state, &run).status, "interrupted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **回归护栏**：用户已经点过停止、进程在终态落库前被杀时，重启恢复必须落
    /// `cancelled`，而不是把任务重新跑起来。
    ///
    /// 反向对照：去掉 `recover_one` 的停止标记分支 → 本用例会走到 `Resume`，断言红。
    #[test]
    fn 重启前已请求停止的任务恢复为取消而不是续跑() {
        let (state, run, dir) = setup("runner-recover-cancel");
        let _sink = state
            .runs
            .ensure_active(&run.id, &run.session_id)
            .expect("注册活跃 entry");

        assert!(state.runs.request_cancel(&run.id), "活跃 entry 应可发信号");
        // 模拟进程在 finalize 之前被杀：内存 entry 消失，DB 仍是 running。
        state.runs.finish(&run.id);
        state.db.update_run_status(&run.id, "running").unwrap();

        assert_eq!(
            recover_one(&state, &current(&state, &run)),
            Recovery::Cancelled,
            "持久化的停止请求必须优先于自动续跑"
        );
        assert_eq!(current(&state, &run).status, "cancelled");
        assert!(
            state
                .db
                .get_setting(&cancel_key(&run.id))
                .unwrap()
                .is_none(),
            "终态落库必须清掉停止标记"
        );
        assert!(
            state
                .db
                .get_setting(&recovery_key(&run.id))
                .unwrap()
                .is_none(),
            "终态落库必须清掉恢复计数"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **团队重启一致性**：成员子会话的 run 不得重新调度，必须收成 `interrupted`，
    /// 让团队恢复把任务标 failed、回注队长并释放车道
    /// （否则「任务 failed、run 还在跑、queued 永不启动」，或「任务 failed、队长永远等不到结论」）。
    ///
    /// 反向对照：删掉 `recover_one` 的 `is_member_session` 分支 → 本用例会落到 `Resume`，红。
    #[test]
    fn 团队成员run重启时落interrupted由团队恢复接管() {
        let (state, dir) = crate::test_support::state("runner-recover-member");
        let dirs = dir.to_string_lossy().to_string();
        let leader = state.db.create_session(&dirs).unwrap();
        let member = state.db.create_session(&dirs).unwrap();
        state
            .db
            .set_session_team(&member.id, Some(&leader.id), Some("dev-team"))
            .unwrap();
        let run = state.db.create_run(&member.id, "成员任务", None).unwrap();
        state.db.update_run_status(&run.id, "running").unwrap();

        let r = recover_one(&state, &current(&state, &run));
        assert_eq!(
            r,
            Recovery::MemberInterrupted,
            "成员 run 必须交给团队恢复统一处理，而不是重新调度"
        );
        let got = current(&state, &run);
        assert_eq!(got.status, "interrupted");
        assert!(
            got.error.unwrap_or_default().contains("团队成员"),
            "原因必须说明这是团队成员 run"
        );
        assert!(
            state
                .db
                .get_setting(&recovery_key(&run.id))
                .unwrap()
                .is_none(),
            "成员 run 不应消耗普通恢复计数"
        );

        // 队长正在等结论（有活跃 entry）时，必须收到「任务未完成」回注。
        // `team::runtime::recover_after_restart` 只批量标 failed、**不通知队长**，
        // 所以这条回注只能由 `recover_one` 的成员收尾发出。
        let leader_run = state.db.create_run(&leader.id, "队长在等", None).unwrap();
        let _leader_sink = state
            .runs
            .ensure_active(&leader_run.id, &leader.id)
            .expect("注册队长活跃 entry");
        let task = state
            .db
            .create_team_task(&leader.id, "dev-member", Some(&member.id), "做事")
            .unwrap();
        assert!(state.db.start_team_task(&task.id, &run.id).unwrap());
        // 让 run 回到 running，再走一遍同一条恢复路径（模拟重启时它正被执行着）。
        state.db.update_run_status(&run.id, "running").unwrap();
        assert_eq!(
            recover_one(&state, &current(&state, &run)),
            Recovery::MemberInterrupted
        );
        assert_eq!(
            state.db.get_team_task(&task.id).unwrap().unwrap().status,
            "failed",
            "成员 run 中断后任务必须 failed（与 recover_after_restart 同一终态）"
        );
        let inbox = state.db.list_run_inputs(&leader_run.id).unwrap();
        assert!(
            inbox.iter().any(|i| i.content.contains("[团队成员")),
            "队长必须收到「任务未完成」回注，否则会一直等 team_wait_tasks: {inbox:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `finish_run` 必须在同一终态事务里清掉两个控制键；历史残留由
    /// `prune_run_control_keys` 兜底（7x24：settings 不得无界增长）。
    #[test]
    fn 终态与周期维护都会清理恢复和停止标记() {
        let (state, run, dir) = setup("runner-recover-cleanup");

        state.db.set_setting(&recovery_key(&run.id), "2").unwrap();
        state.db.set_setting(&cancel_key(&run.id), "1").unwrap();
        state.db.finish_run(&run.id, "done", None).unwrap();
        assert!(
            state
                .db
                .get_setting(&recovery_key(&run.id))
                .unwrap()
                .is_none(),
            "finish_run 必须删掉恢复计数"
        );
        assert!(
            state
                .db
                .get_setting(&cancel_key(&run.id))
                .unwrap()
                .is_none(),
            "finish_run 必须删掉停止标记"
        );

        // 历史残留：run 已不存在（或被删）的键由维护清扫删掉。
        let stale = format!("{}run-已不存在", crate::db::RECOVERY_KEY_PREFIX);
        state.db.set_setting(&stale, "1").unwrap();
        let n = state.db.prune_run_control_keys().unwrap();
        assert!(n >= 1, "维护清扫必须删掉不属于活跃 run 的键");
        assert!(state.db.get_setting(&stale).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
