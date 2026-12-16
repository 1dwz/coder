//! `run_execs` 表：本 run 里**执行过**的执行类工具调用（v12；v14 加 `ok`）。
//!
//! # 为什么独立成表，而不是让模型在 `finish_task` 里自述「我已经跑过测试了」
//!
//! 「改动有没有被实际跑过」是可查的事实：工具真的执行了、结果 `ok:true`。模型的自述
//! 不是事实——它可以改完三个文件、一次都没跑，然后在交付里写「`cargo test` 全绿」。
//! 结论卡上一切正常、用户看不出区别。判据住服务端、住这张表，才不是一句提示词。
//!
//! # 两种行：成功与**尝试**
//!
//! `ok=1` = 这条命令跑通了（`done` / `partial` 交付的唯一证据）；
//! `ok=0` = 执行过但没成功。失败**也记**，因为它是 `blocked` 逃生口的**第二判据**：
//! 真的做不动时，模型至少得试过一次——「零次尝试」不是阻塞，是没做。
//! 在此之前 `blocked` 只看模型自己填的 `status`，改完文件一次命令都不跑也能绕过整条门禁。
//!
//! # 键与去重
//!
//! 主键 `(run_id, tool, detail)`：同一条命令在一次 run 里只留一行。失败后重跑成功会把
//! `ok` 抬到 1（`ON CONFLICT … DO UPDATE … WHERE excluded.ok > ok`），不会多出一行。
//! 去重不只是省空间——它让行数天然有界（≤ 一次 run 里不同命令的条数），
//! 而门禁只问「有没有」，不问「几次」。
//!
//! `detail` 只存命令的**前缀**（[`MAX_DETAIL_CHARS`]）：它的作用是人读「跑的是什么」，
//! 不是复现命令。整段命令行可能有几 KB（内联脚本），存进去等于给表引入无界字段。
//!
//! 交付范围只认**本 run** 自己的行；会话里别的 run 的执行记录不属于本次交付。
//!
//! # 有界性
//!
//! 回收走 [`prune_run_execs_on`]：孤儿行（run 已不存在）+ 超过保留窗口的行，挂在
//! 周期维护（`Db::maintain_storage`）里，**不只挂启动期**。窗口必须长过一次任务的生命
//! 周期，否则正在跑的任务会在交付前丢掉记录，症状是「明明跑过却被判没跑」。

use super::*;

/// `detail` 保留的字符数上限。
///
/// 取 200：足够读懂「跑的是 cargo test 还是 npm run build」，又让这一列有硬上界。
pub const MAX_DETAIL_CHARS: usize = 200;

impl Db {
    /// 记一次执行类工具调用（**成功与失败都记**，`ok` 区分）。
    ///
    /// 调用方是 `crate::engine::verification::record`（工具轮里唯一的记账点）。
    /// 两种行各有读者：`ok=1` 证明「跑过并跑通」（`done` / `partial` 放行依据），
    /// `ok=0` 证明「真的试过」（`blocked` 放行的第二判据）。
    ///
    /// 返回实际写入的行数（0 = 这条命令本 run 里已记过且不需要改）。返回值不构成判据。
    pub fn record_exec(
        &self,
        run_id: &str,
        session_id: &str,
        tool: &str,
        detail: &str,
        ok: bool,
    ) -> anyhow::Result<usize> {
        let detail: String = detail.trim().chars().take(MAX_DETAIL_CHARS).collect();
        let ts = crate::platform::clock::now_rfc3339();
        // `ON CONFLICT DO UPDATE … WHERE excluded.ok > run_execs.ok`：
        // - 同一命令**成功后再成功**不产生新行也不刷新 `created_at`（那一刻属于第一次跑通）；
        // - 先失败后跑通则把该行抬到 `ok=1`（它现在是真实证据）；
        // - 先成功后失败保持 `ok=1`（跑通过就是跑通过）。
        let n = self.lock()?.execute(
            "INSERT INTO run_execs(run_id, session_id, tool, detail, created_at, ok)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(run_id, tool, detail)
             DO UPDATE SET ok = excluded.ok WHERE excluded.ok > run_execs.ok",
            rusqlite::params![run_id, session_id, tool, detail, ts, ok as i64],
        )?;
        Ok(n)
    }

    /// 一次交付（`run_id`）范围内的**成功**执行条数。
    ///
    /// 范围与 `Db::file_edits_for_delivery` **逐字同口径**（两处必须一起改）：
    /// 只认本 run 自己的行，别的 run 的执行记录不算本次交付的验证证据。
    pub fn exec_count_for_delivery(&self, _session_id: &str, run_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM run_execs WHERE run_id = ?1 AND ok = 1",
            [run_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 一次交付（`run_id`）范围内**试过但没成功**的执行条数（`ok=0`）。
    ///
    /// 唯一读者是验证门禁的 `blocked` 分支：它要区分「真的被环境挡住」与「一次都没试」。
    /// 与 [`Self::exec_count_for_delivery`] 同口径（只认本 run）。
    pub fn failed_exec_count_for_delivery(
        &self,
        _session_id: &str,
        run_id: &str,
    ) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM run_execs WHERE run_id = ?1 AND ok = 0",
            [run_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }
}

/// 维护：清掉孤儿行与超过保留窗口的行（返回删除行数）。
///
/// 两条判据都必须有（与 [`super::prune_file_edits_on`] 同形）：
/// - **孤儿行**：run 被删后留下的记录，永远无人读；
/// - **过期行**：交付早已发生，但它会随任务数单调增长。
///
/// 持有连接而不是 `Db` 方法：唯一调用方 `Db::maintain_storage` 已经拿着连接，
/// 再 `lock()` 一次就是同一把非重入锁的二重加锁——进程当场卡死。
pub(crate) fn prune_run_execs_on(conn: &Connection, keep_secs: u64) -> anyhow::Result<u64> {
    let cutoff = crate::platform::clock::now_rfc3339_before_secs(keep_secs);
    let orphans = conn.execute(
        "DELETE FROM run_execs WHERE run_id NOT IN (SELECT id FROM runs)",
        [],
    )?;
    let stale = conn.execute(
        "DELETE FROM run_execs WHERE created_at < ?1",
        rusqlite::params![cutoff],
    )?;
    Ok((orphans + stale) as u64)
}

#[cfg(test)]
mod tests;
