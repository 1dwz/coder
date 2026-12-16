//! 轮次预算提醒的**注入点**（Qoder `Yfo` 在 agent loop 里的调用侧）。
//!
//! 判据本身（`Jfo` / `getSnapshot` / `Yfo` 的三种输出）在 [`crate::engine::goal::prompt`]，
//! 本文件只做三件事，且每件都对应原文的一行：
//!
//! 1. **何时有预算**：`Yfo` 只在主 agent、`purpose === "main"`、且服务端给该模型下发了
//!    `dynamic_turn_budget` 档位表时才注入。Coder 没有服务端下发渠道，档位表落在
//!    模型配置 `ModelCfg::turn_budget_limits`（`None` = 原文的「无配置」）；purpose 在
//!    Coder 里只有主对话一种（`model_purposes` 只有 `chat`），因此 `purpose === "main"`
//!    恒成立、**没有**子 agent 入口。
//! 2. **`turnCount` 怎么数**：Qoder 传的是 agent loop 已完成的轮数（一次模型回答 + 它发起的
//!    工具调用算一轮）。Coder 的循环同构，所以本模块在内存里按 run 计数：`run_exec` 每次
//!    进入时把该 run 归零（每个请求一条新 run），每完成一次模型回答加一（结果未知的那一轮
//!    **不**加，见 [`note_completed`]）。
//! 3. **注入到哪**：`[Zne | Wne | Xne+Kne]` 拼成一条 `user` 临时消息，与 `goal_state`
//!    附件、补入输入同处轮边界（`run_loop` 的轮边界注入块），不落库（`msg_ids` 记 `None`）
//!    ——刷新后由时间线重建，不该被当成「用户说过的话」。
//!
//! 计数表挂在 `crate::platform::state::AppState::turn_counts` 上（键含会话与 run id）：并行的两个
//! 会话各数各的，同一 run 的连续调用也对得上；run 结束（[`finish`]）即删，不留增长面。

use crate::platform::state::SharedState;

/// 当前 run 的 `turnCount`（Qoder `Yfo` 的入参）：本 run 已完成的模型回答数。
///
/// 键是 `(session_id, run_id)`：同一会话先后两个 run 之间不会串数（`run_exec` 每次进入
/// 都从 0 起算），并发会话之间也不共享。**读**它（而不是「回答完再加」）才是原文的用法：
/// Qoder 在**发请求之前**用当前 `turnCount` 调 `Yfo`——所以第一轮（0）拿到 `Zne`，
/// 第二轮（1）拿到 `Kne`。
pub fn turn_count(state: &SharedState, session_id: &str, run_id: &str) -> u64 {
    let mut inner = state.turn_counts.lock().unwrap_or_else(|e| e.into_inner());
    *inner
        .entry((session_id.to_string(), run_id.to_string()))
        .or_insert(0)
}

/// 一次模型回答完成：`turnCount += 1`（Qoder 在每轮请求返回后 `turnCount: CA`）。
pub fn note_completed(state: &SharedState, session_id: &str, run_id: &str) {
    let mut inner = state.turn_counts.lock().unwrap_or_else(|e| e.into_inner());
    let slot = inner
        .entry((session_id.to_string(), run_id.to_string()))
        .or_insert(0);
    *slot = slot.saturating_add(1);
}

/// `run_exec` 进入：本 run 的 `turnCount` 归 0（原文 `Yfo` 每次 run 都从 `turnCount === 0` 起）。
///
/// 用 `remove` 而不是「已存在就跳过」：同一 run id 被重新调度（重启恢复）时也必须从 0 起，
/// 否则第一轮的 `Zne` 会被上一进程的计数吃掉。
pub fn reset(state: &SharedState, session_id: &str, run_id: &str) {
    let mut inner = state.turn_counts.lock().unwrap_or_else(|e| e.into_inner());
    inner.remove(&(session_id.to_string(), run_id.to_string()));
}

/// run 结束：删掉计数（下次同 id 的 run 从 0 起算；正常情况下 run id 也永不复用）。
pub fn finish(state: &SharedState, session_id: &str, run_id: &str) {
    let mut inner = state.turn_counts.lock().unwrap_or_else(|e| e.into_inner());
    inner.remove(&(session_id.to_string(), run_id.to_string()));
}

/// 本轮要注入的提醒（Qoder `Yfo` 返回值展开后逐条 `toUserMessages` 拼成一条）。
///
/// `None` = 不注入。两处不注入：子 agent / 非主用途（Coder 恒不成立，仍按原文判）、
/// 模型配置没有档位表（原文 `VCi` 无 `dynamic_turn_budget` 配置）。
pub fn reminder_messages(cfg: &crate::config::settings::ModelCfg, turn: u64) -> Option<String> {
    if !crate::engine::goal::prompt::turn_budget_applies(false, true) {
        return None;
    }
    let limits = cfg.turn_budget_limits.as_deref()?;
    let budget = crate::engine::goal::prompt::TurnBudget::new(limits, RUN_TURN_LIMIT)?;
    // 原文 `Yfo` 返回的是一组提醒，逐条 `toUserMessages()` 各成为一条 user 消息；本仓把它们
    // 拼成**一条**（同一段正文前几轮，分开反而切断上下文），内容与顺序逐字不变。
    Some(crate::engine::goal::prompt::turn_budget_messages(&budget, turn).join("\n\n"))
}

/// Qoder `mainLoop` 传给 `Yfo` 的 `maxTurns`：**run 级**「Max Turns Per Run」设置
/// （`runnerConfig.maxTurns`，缺省 150；用户选 `unlimited` 时为 `undefined`）。
///
/// 它不是 Goal 的 `maxTurns`——原文里两套独立：Goal 的轮次由 Stop hook 的 `recordTurn` 计，
/// turn budget 走 agent loop 的 `turnCount`。Coder 没有 run 级硬上限（已刻意删掉，见
/// `docs/DESIGN-goal.md` §6），因此恒为 `None`，等价原文的「未设置」（不截断档位表）。
const RUN_TURN_LIMIT: Option<i64> = None;

#[cfg(test)]
mod tests {
    use super::*;

    /// 「模型没有档位表 → 不注入」（原文 `VCi` undefined），有表则逐字给出 `Zne` / `Kne`。
    ///
    /// 反向对照：把 `reminder_messages` 里的 `?` 去掉（缺表时按缺省表硬注入）→ 第一条断言红。
    #[test]
    fn 没有档位表就一条都不注入() {
        let mut cfg = crate::config::settings::ModelCfg {
            name: "m".into(),
            ..crate::config::settings::ModelCfg::default()
        };
        assert_eq!(reminder_messages(&cfg, 0), None);
        cfg.turn_budget_limits =
            Some(crate::engine::goal::prompt::DEFAULT_TURN_BUDGET_LIMITS.to_vec());
        let first = reminder_messages(&cfg, 0).expect("有档位表就必须注入");
        assert_eq!(first, crate::engine::goal::prompt::TURN_BUDGET_GUIDANCE);
        assert_eq!(
            reminder_messages(&cfg, 1).as_deref(),
            Some(crate::engine::goal::prompt::remaining_turns_reminder(23).as_str())
        );
        // 空表按缺省表处理（不静默不注入）。
        cfg.turn_budget_limits = Some(Vec::new());
        assert!(reminder_messages(&cfg, 0).is_some());
    }

    /// 计数按 `(会话, run)` 隔离：另一个 run 的计数不影响本 run；`finish` 后从 0 起。
    #[test]
    fn 轮次计数按会话与run隔离() {
        let (state, dir) = crate::test_support::state("turn-budget-count");
        assert_eq!(turn_count(&state, "s1", "r1"), 0, "未回答过就是 0");
        note_completed(&state, "s1", "r1");
        note_completed(&state, "s1", "r1");
        assert_eq!(turn_count(&state, "s1", "r1"), 2);
        assert_eq!(turn_count(&state, "s1", "r2"), 0, "别的 run 从 0 起");
        assert_eq!(turn_count(&state, "s2", "r1"), 0, "别的会话从 0 起");
        finish(&state, "s1", "r1");
        assert_eq!(turn_count(&state, "s1", "r1"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
