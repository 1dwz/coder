//! 重启后的任务恢复（recover_runs）
//!
//! **这里用 `use crate::*` 而不是 `use super::*`**：本模块声明在 `lib.rs`
//! （library crate 根）下，`crate::` 直接可达根上的条目，与子模块的私有绑定无关。

use crate::*;

/// 同一个 run 最多被「因进程重启而重新调度」几次；超过即转 `error` 终态。
///
/// # 为什么必须有这个上界（2026-11-24，对照 goose / OpenHands 之后发现的洞）
///
/// `recover_runs` 原先无条件把 `pending`/`running` 的任务全部重新调度。当进程**反复**
/// 被看门狗拉起（自迭代构建、崩溃循环、机器休眠唤醒）时，同一个 run 会被无限重排队：
/// 每次重启都从最后一个完整边界继续，每次都消耗上游 token，而**没有任何读数**说明
/// 它在循环。用户只看到「这个会话一直在跑」。
///
/// 3 次：够覆盖「构建重启」这类正常中断（本仓实测一次自迭代通常重启 1-2 次），
/// 又能在真正的崩溃循环里及时止损。超限后写 `error` 终态并说明原因——把「反复失败」
/// 变成一条用户看得见的记录，而不是继续烧钱。
const MAX_RECOVERIES: u32 = 3;

/// `settings` 表里记「这个 run 因重启被恢复了几次」的键前缀。
///
/// 为什么住 `settings` 而不是给 `runs` 加列：`runs` 在 `DERIVED_TABLES` 里，
/// `align_columns` 遇到缺列会**DROP 整表重建**——给 `runs` 加列等于让每次升级都丢掉
/// 全部任务历史。`settings` 是 `USER_DATA_TABLES`（只 `ALTER TABLE ADD COLUMN`，
/// 永不丢行），存这种进程级的薄状态正合适，而且它本来就是键值表。
fn recovery_key(run_id: &str) -> String {
    format!("recover_attempt:{run_id}")
}

/// 启动自动恢复：上次进程中断遗留的 running/pending 任务重新调度执行。
/// 任务上下文由 DB 消息重建（user 消息幂等插入，工具循环缺口由 heal_orphan_tool_calls 自愈），
/// 因此“继续执行”从最后一个完整边界恢复，不重复已完成的工具结果。
pub(crate) async fn recover_runs(state: SharedState) {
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
        // 先记一次「恢复尝试」，再判断是否超限——**顺序不可颠倒**：若先判后记，
        // 第一次恢复时计数仍是 0，永远达不到上界。
        let key = recovery_key(&run.id);
        // 「读不出来」与「还没有这一行」必须分流：前者是 DB 故障，把计数当 0 会让
        // 崩溃循环里的次数永远清零、上界形同虚设。所以读失败**直接跳过本次恢复**
        // （下次启动再试），而不是当成第一次。
        let prior: u32 = match state.db.get_setting(&key) {
            Ok(Some(s)) => s.trim().parse().unwrap_or(0),
            Ok(None) => 0,
            Err(e) => {
                tracing::error!(run = %run.id, "读取恢复次数失败，本轮不恢复该任务: {e:#}");
                continue;
            }
        };
        let attempt = prior.saturating_add(1);
        if let Err(e) = state.db.set_setting(&key, &attempt.to_string()) {
            // 记不上就不恢复：宁可这一个 run 停着（下次启动再试），也不要绕过上界。
            tracing::error!(run = %run.id, "记录恢复次数失败，本轮不恢复该任务: {e:#}");
            continue;
        }
        if attempt > MAX_RECOVERIES {
            tracing::error!(
                run = %run.id,
                attempt,
                limit = MAX_RECOVERIES,
                "同一任务已因进程重启被恢复 {attempt} 次，超过上限，转为 error 终态"
            );
            state.db.finish_run_or_log(
                &run.id,
                "error",
                Some(&format!(
                    "任务在启动恢复时已累计被重新调度 {attempt} 次（上限 {MAX_RECOVERIES}）。\
                     这通常意味着进程正在反复重启。请检查最近的日志，修好之后重新提交任务。"
                )),
            );
            given_up += 1;
            continue;
        }
        // 恢复调度同样要兜 panic：重启后自动续跑的任务若 panic，必须留下可解释的
        // error 终态并释放活跃位，否则用户既看不到原因、也无法再提交新任务。
        tracing::info!(run = %run.id, attempt, "恢复未完成任务（第 {attempt} 次）");
        agent::spawn_run(state.clone(), run.id);
    }
    if given_up > 0 {
        tracing::warn!(given_up, "本轮有任务因超过恢复上限被放弃");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同一个 run 因进程重启被反复恢复时，第 `MAX_RECOVERIES + 1` 次必须转 `error` 终态。
    ///
    /// 为什么（2026-11-24，对照 goose / OpenHands 之后发现的洞）：`recover_runs` 原先
    /// 无条件重新调度全部 `pending`/`running`。进程被看门狗反复拉起时，同一个 run 会
    /// 无限重排队——每次消耗上游 token，而**没有任何读数**说明它在循环。
    ///
    /// 判据：连续调 `recover_runs` 超过上限后，该 run 的 `status` 从 `running` 变成
    /// `error`，且 `error` 文案里带次数与上限（用户能据此判断「进程在反复重启」）。
    ///
    /// 反向对照：把 `MAX_RECOVERIES` 的检查去掉（恢复前不判断）→ 本用例红，
    /// run 会一直停在 running。
    #[tokio::test]
    async fn 反复重启恢复超过上限即转error() {
        let (state, dir) = crate::test_support::state("runner-recover-limit");
        let dirs = dir.to_string_lossy().to_string();
        let s = state.db.create_session(&dirs).unwrap();
        let run = state.db.create_run(&s.id, "任务", None).unwrap();

        // 每轮都让它回到 running（模拟「每次启动时它都是未完成任务」）。
        for _ in 0..MAX_RECOVERIES {
            state.db.update_run_status(&run.id, "running").unwrap();
            recover_runs(state.clone()).await;
            let got = state.db.get_run(&run.id).unwrap().unwrap();
            assert_eq!(got.status, "running", "上限内的恢复应保持 running");
        }

        // 第 MAX_RECOVERIES + 1 次：必须被放弃。
        state.db.update_run_status(&run.id, "running").unwrap();
        recover_runs(state.clone()).await;
        let got = state.db.get_run(&run.id).unwrap().unwrap();
        assert_eq!(
            got.status, "error",
            "超过恢复上限必须转 error 终态，否则进程反复重启会无限烧 token"
        );
        let err = got.error.unwrap_or_default();
        assert!(
            err.contains(&MAX_RECOVERIES.to_string()),
            "error 文案必须写明上限，用户才能判断是「进程在反复重启」: {err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
