//! `GoalSlot` 的**类型表**：把通用小槽里的不透明载荷接到目标自己的类型上。
//!
//! 小槽本体住在仓库根 `crate::session_slot`（进程装配层 `state` 要持有它）；本文件只放在 `goal`：
//! 它解释「`Arc<dyn Any>` 里装的到底是什么」。于是 `state -> session_slot <- goal`，
//! `state` 与 `goal` 之间只剩 `goal -> state` 一条方向（`archAcyclic` 门禁）。
//!
//! 语义与 Qoder 的对应见 `crate::session_slot` 的模块文档。

use std::sync::Arc;

use crate::session_slot::{GoalSlot, Payload};

/// 挂起原因（Qoder `pendingGoalKickoff`）：本轮正在收尾或队列有用户任务，延后到下一次 flush。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kickoff {
    /// 目标设置/替换后立刻开跑：正文 = `/goal <objective>`（Qoder `startGoalAsTurn` 的 prompt）。
    Goal,
    /// 恢复后立刻开跑：正文 = `Goal resumed.`（Qoder `pud` 提交的正文）。
    Resume,
}

/// 请求开头的目标快照（Qoder hook 上下文的 `goalActive` / `goalId`，**每次请求只取一次**）。
///
/// 与「现读目标」分开：`complete` 的 Stop 判定会把目标删掉，收尾时再读就不存在了。
#[derive(Debug, Clone)]
pub struct GoalAtStart {
    /// Qoder `goal_active`：请求开头目标是否为 `active`。
    pub active: bool,
    /// 请求开头目标的状态（无目标时 `None`）。
    pub status: Option<String>,
    /// Qoder hook 上下文的 `goalId`（同一请求内只取一次；遥测关联用）。
    #[allow(dead_code)]
    pub goal_id: Option<String>,
}

/// 最近一次成功建出的 kickoff run id（`routes::goal` 据此回 202 并让前端切到新 run）。
///
/// 记在 [`GoalSlot`] 而不是「事后查会话的活跃 run」：忙碌时命令同样有活跃 run，
/// 事后查会把「没有建 run」误报成「建了 run」（HTTP 202 + 前端跳转），而那条 run 是用户的。
#[derive(Debug, Clone)]
pub struct StartedRun {
    pub id: String,
}

/// 登记挂起（`pendingGoalKickoff = true`）。返回「此前没有挂起」——覆盖写入同值不改变
/// 状态，测试据此区分「真的登记了」与「什么都没做」。
pub fn set_kickoff(slot: &GoalSlot, session_id: &str, kickoff: Kickoff) -> bool {
    slot.set_kickoff(session_id, Arc::new(kickoff) as Payload)
}

pub fn take_kickoff(slot: &GoalSlot, session_id: &str) -> Option<Kickoff> {
    slot.take_kickoff(session_id)?
        .downcast_ref::<Kickoff>()
        .copied()
}

pub fn note_goal_at_start(slot: &GoalSlot, session_id: &str, at_start: GoalAtStart) {
    slot.note_goal_at_start(session_id, Arc::new(at_start) as Payload);
}

pub fn goal_at_start(slot: &GoalSlot, session_id: &str) -> Option<GoalAtStart> {
    slot.goal_at_start(session_id)?
        .downcast_ref::<GoalAtStart>()
        .cloned()
}

pub fn set_started_run(slot: &GoalSlot, session_id: &str, run_id: &str) {
    slot.set_started_run(session_id, run_id);
}

pub fn take_started_run(slot: &GoalSlot, session_id: &str) -> Option<StartedRun> {
    slot.take_started_run(session_id)
        .map(|id| StartedRun { id })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 写入的载荷读回来必须还是同一个值（类型表接错时读到 `None`，而不是静默变成别的）。
    ///
    /// 反向对照：把 `take_kickoff` 的 downcast 改成 `GoalAtStart` → 第一条断言红。
    ///
    /// 「一次性取走」与「清除后读不到」这两条判据**只在这里**断言（原先另有一份在
    /// `crate::session_slot::tests`，与这里判据相同而走的是生产封装之外的直接调用路径，
    /// 属于同一语义两处守护）。改坏 `GoalSlot::take_kickoff` / `clear_goal_at_start` 的
    /// `remove` → 对应断言立刻红。
    #[test]
    fn 类型表往返() {
        let slot = GoalSlot::new();
        assert!(
            set_kickoff(&slot, "s1", Kickoff::Resume),
            "首次登记是「此前没有」"
        );
        assert_eq!(take_kickoff(&slot, "s1"), Some(Kickoff::Resume));
        assert_eq!(take_kickoff(&slot, "s1"), None, "挂起位只能被取走一次");
        // 覆盖写入：同会话再登记一次，返回「此前已有」（调用方可据此区分新登记与重复登记）。
        assert!(set_kickoff(&slot, "s1", Kickoff::Goal));
        assert!(
            !set_kickoff(&slot, "s1", Kickoff::Goal),
            "重复登记不是新登记"
        );
        assert_eq!(take_kickoff(&slot, "s1"), Some(Kickoff::Goal));

        note_goal_at_start(
            &slot,
            "s1",
            GoalAtStart {
                active: true,
                status: Some("active".into()),
                goal_id: Some("g1".into()),
            },
        );
        let got = goal_at_start(&slot, "s1").expect("刚记下");
        assert!(got.active);
        assert_eq!(got.status.as_deref(), Some("active"));
        assert_eq!(got.goal_id.as_deref(), Some("g1"));

        set_started_run(&slot, "s1", "run-1");
        assert_eq!(
            take_started_run(&slot, "s1").map(|r| r.id).as_deref(),
            Some("run-1")
        );
        assert!(take_started_run(&slot, "s1").is_none(), "一次性");

        // 收尾用毕即清：下一条请求重新取时必须读不到（Qoder `qEo` 每请求取一次）。
        // 生产里由 `goal::engine` 的收尾段直接调这个方法（没有薄封装），此处即真实调用路径。
        slot.clear_goal_at_start("s1");
        assert!(
            goal_at_start(&slot, "s1").is_none(),
            "清除后不得再读出旧快照"
        );
    }
}
