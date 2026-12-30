//! 会话级「上下文压缩进行中」闸门（进程内）。
//!
//! # 为什么需要它
//!
//! 手动压缩（`POST /api/sessions/:id/compact`）是一次**跨秒级**的动作（摘要调用 + 落库，
//! 硬墙见 `manual_compaction::COMPACT_DEADLINE_SECS`）。压缩期间这个会话必须没有新任务：
//! 落库前的活跃复检（`manual_compaction.rs`）与 `Db::apply_compaction` 的事务闸门都会
//! 拒绝「会话里有别的 run 在跑」的压缩——那是对的（内存历史与库会分叉）。
//!
//! 但在这之前，用户在压缩进行中发一条消息（`/api/chat`）会**立刻**建出 run，于是那次
//! 压缩在落库前被放弃（「本次压缩已放弃（历史未被改动）」）。用户看到的是
//! 「点了压缩、随手发一句，压缩就没了」。
//!
//! 现在改成：压缩在飞时该会话处于 `compacting`，新消息**等它压完再发**
//! （`/api/chat` 在 `CompactionGate::wait_until_idle` 上等，压缩结束才建 run），
//! 排队任务则延后到压缩结束再出队（`promote_queued_run` 认这个闸门）。
//!
//! # 为什么住进程内、不进库
//!
//! 压缩是一次在飞的 HTTP 请求，进程重启即消失——它不是需要跨重启的事实（`runs` 那种
//! 有库行的事实不在这一档）。与 `RunManager::active` 同一口径：内存里记「谁正在干什么」，
//! `Db` 仍是持久事实的唯一作者。
//!
//! # 有界性
//!
//! 集合里只有**正在压缩**的会话，凭据 [`CompactionGuard`] 是 RAII 的：正常返回、提前
//! `?`、panic 展开、以及客户端断开导致 handler future 被丢弃，都会经 `Drop` 移除条目并
//! 唤醒等待者。因此条数上界 = 同时在飞的压缩请求数，长期运行不增长。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

/// 会话级压缩闸门：谁在压（集合）+ 压完时唤醒等待者。
#[derive(Default)]
pub struct CompactionGate {
    sessions: Mutex<HashSet<String>>,
    /// **全体等待者共用**一条通知：压缩是低频动作（用户点一下按钮），
    /// 多唤几个等待者多查一次集合的代价可以忽略；分会话建通知反而多一份要清理的表。
    notify: Notify,
}

/// [`CompactionGate::try_enter`] 的凭据：**Drop 即离开**（含 panic 与 future 被丢弃）。
pub struct CompactionGuard {
    gate: Arc<CompactionGate>,
    session_id: String,
}

impl CompactionGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 进入压缩。该会话已在压缩中 → `None`（同一会话不会同时压两份）。
    pub fn try_enter(self: &Arc<Self>, session_id: &str) -> Option<CompactionGuard> {
        let mut set = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if !set.insert(session_id.to_string()) {
            return None;
        }
        Some(CompactionGuard {
            gate: Arc::clone(self),
            session_id: session_id.to_string(),
        })
    }

    /// 该会话此刻是否在压缩。
    pub fn is_compacting(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(session_id)
    }

    /// 等到该会话不在压缩（`true` = 现在可以继续）或等满 `limit`（`false`）。
    ///
    /// 不在压缩中时**立刻**返回 `true`——调用方可以无条件调它，不必先自查。
    pub async fn wait_until_idle(&self, session_id: &str, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            if !self.is_compacting(session_id) {
                return true;
            }
            // **先登记再复查**（`enable()`）：否则「查到在压缩 → 对方 Drop 里
            // `notify_waiters()` → 我们才 await」会漏掉那次唤醒，一直白等到 `limit`。
            let mut notified = std::pin::pin!(self.notify.notified());
            notified.as_mut().enable();
            if !self.is_compacting(session_id) {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                // 到点了再读一次集合：通知与超时同时到达时以集合为准。
                return !self.is_compacting(session_id);
            }
        }
    }
}

impl Drop for CompactionGuard {
    fn drop(&mut self) {
        {
            let mut set = self.gate.sessions.lock().unwrap_or_else(|e| e.into_inner());
            set.remove(&self.session_id);
        }
        // 释放锁之后再唤醒：被唤起的等待者一回来就要读这个集合。
        self.gate.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 进入 / 离开与「同一会话不并发压两份」。
    ///
    /// 反向对照：把 `try_enter` 的 `if !set.insert(..)` 判据去掉（恒返回 Some）→
    /// `第二次必须被拒` 红；把 `Drop` 里的 `remove` 删掉 → 离开后仍是 compacting 红。
    #[test]
    fn 进入即置位_离开即清零_第二次被拒() {
        let gate = Arc::new(CompactionGate::new());
        assert!(!gate.is_compacting("s1"), "初始不得在压缩中");
        let g1 = gate.try_enter("s1").expect("首次进入应成功");
        assert!(gate.is_compacting("s1"));
        assert!(
            gate.try_enter("s1").is_none(),
            "同一会话不得同时压两份（第二次必须被拒）"
        );
        // 别的会话不受影响
        assert!(!gate.is_compacting("s2"));
        drop(g1);
        assert!(!gate.is_compacting("s1"), "离开后必须清零");
        assert!(
            gate.try_enter("s1").is_some(),
            "离开后应能再次进入（凭据没有泄漏）"
        );
    }

    /// 等待者在压缩结束时**立刻**被唤醒，而不是等到上限。
    ///
    /// 反向对照：删掉 `Drop` 里的 `notify_waiters()` → 等待者只能等满 5s 超时并返回
    /// `false`，两条断言都红。
    #[tokio::test]
    async fn 压缩结束后立刻唤醒等待者() {
        let gate = Arc::new(CompactionGate::new());
        let guard = gate.try_enter("s1").unwrap();
        let g = Arc::clone(&gate);
        let started = std::time::Instant::now();
        let waiter =
            tokio::spawn(async move { g.wait_until_idle("s1", Duration::from_secs(5)).await });
        // 让等待者先挂上去（不是正确性前提：先登记再复查已经封住了漏唤醒的窗口）。
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(guard);
        let ok = waiter.await.unwrap();
        assert!(ok, "压缩结束后应返回「可以继续」");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "必须被唤醒而不是等到上限：等了 {:?}",
            started.elapsed()
        );
    }

    /// 等满上限仍在压缩 → `false`（调用方据此**不得**建 run，否则会打断压缩）。
    #[tokio::test]
    async fn 超过上限仍在压缩返回false() {
        let gate = Arc::new(CompactionGate::new());
        let _guard = gate.try_enter("s1").unwrap();
        let ok = gate.wait_until_idle("s1", Duration::from_millis(120)).await;
        assert!(!ok, "还在压缩就必须如实返回 false");
    }

    /// 不在压缩时立刻返回 true（无条件调它不会白等）。
    #[tokio::test]
    async fn 未压缩时立刻返回true() {
        let gate = Arc::new(CompactionGate::new());
        let started = std::time::Instant::now();
        let ok = gate.wait_until_idle("s1", Duration::from_secs(5)).await;
        assert!(ok);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "没在压缩就不该等：{:?}",
            started.elapsed()
        );
    }

    /// 别的会话在压缩不影响本会话（闸门按会话隔离）。
    #[tokio::test]
    async fn 闸门按会话隔离() {
        let gate = Arc::new(CompactionGate::new());
        let _g = gate.try_enter("s1").unwrap();
        assert!(gate.wait_until_idle("s2", Duration::from_millis(50)).await);
    }
}
