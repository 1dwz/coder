//! `acceptance_rounds` 表：按 scope 的**验收返工轮次**（v12）。
//!
//! # 为什么返工需要一个按 scope 的计数器
//!
//! 「验收不通过 → 派修复 → 再验收」这个环没有上界时，队长可以无限重派同一个目标：
//! 每一轮都看起来有进展、每一轮都花掉一整次成员执行，而用户在界面上看到的永远是
//! 「还在返工」。`task-acceptance` 判不通过是它的职责，**停下来**只能由服务端判。
//!
//! # 三条判据（缺一条这个计数器就会变成摆设）
//!
//! 1. **按 scope 独立**：一个目标一份预算。不同目标之间互不资助——同一个目标失败的次
//!    数不会被别的目标的成功「抵消」，别的目标用不完的轮次也挪不过来。
//! 2. **非重置**：`rounds` 只增不减（`bump` 只做 `+1`）。一次「通过」不把用掉的轮次
//!    还回来——否则「反复打回、偶尔放过」可以无限续命。
//! 3. **达上限即拒绝委派**：判据在 `team::runtime::delegate`，拒绝文案必须说清是哪个
//!    scope、用了几轮，让队长据此向用户交付阻塞而不是第 N 次重派。
//!
//! # 有界性
//!
//! 行数 = 队长会话数 × 用过的 scope 数（随任务增长，由任务规模决定）。回收走
//! [`prune_acceptance_rounds_on`]：按队长会话级联删（`delete_session_rows`）+ 过期行，
//! 挂周期维护。

use super::*;

/// 累加一轮返工（**唯一实现**，`Db::bump_acceptance_rounds` 与 `fail_team_task` 共用）。
///
/// 收 `&Connection` 而不是 `&Db`：两个调用方都已经持着锁（那把锁不可重入），
/// 再 `lock()` 一次就是死锁。返回累加后的轮次。
pub(crate) fn bump_rounds_on(
    conn: &Connection,
    scope_id: &str,
    team_session_id: &str,
    ts: &str,
) -> anyhow::Result<i64> {
    conn.execute(
        "INSERT INTO acceptance_rounds(scope_id, team_session_id, rounds, updated_at)
         VALUES(?1, ?2, 1, ?3)
         ON CONFLICT(scope_id) DO UPDATE SET
             rounds = acceptance_rounds.rounds + 1,
             updated_at = excluded.updated_at",
        rusqlite::params![scope_id, team_session_id, ts],
    )?;
    let n: i64 = conn.query_row(
        "SELECT rounds FROM acceptance_rounds WHERE scope_id=?1",
        [scope_id],
        |r| r.get(0),
    )?;
    Ok(n)
}

impl Db {
    /// 该 scope 已经用掉的返工轮次（没有行 = 0）。
    pub fn acceptance_rounds(&self, scope_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let n: i64 = conn
            .query_row(
                "SELECT rounds FROM acceptance_rounds WHERE scope_id=?1",
                [scope_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        Ok(n)
    }
}

/// 维护：清掉过期行（返回删除行数）。
///
/// 只删「过期」一类：孤儿行的判据是「队长会话已不存在」，而会话删除路径
/// （`delete_session_rows`）已在同一事务里清了这一列，孤儿只可能来自历史残留。
pub(crate) fn prune_acceptance_rounds_on(conn: &Connection, keep_secs: u64) -> anyhow::Result<u64> {
    let cutoff = crate::clock::now_rfc3339_before_secs(keep_secs);
    let orphans = conn.execute(
        "DELETE FROM acceptance_rounds
          WHERE team_session_id NOT IN (SELECT id FROM sessions)",
        [],
    )?;
    let stale = conn.execute(
        "DELETE FROM acceptance_rounds WHERE updated_at < ?1",
        rusqlite::params![cutoff],
    )?;
    Ok((orphans + stale) as u64)
}

#[cfg(test)]
mod tests;
