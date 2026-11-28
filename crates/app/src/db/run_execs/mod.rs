//! `run_execs` 表：本 run 里**成功执行过**的执行类工具调用（v12）。
//!
//! # 为什么独立成表，而不是让模型在 `finish_task` 里自述「我已经跑过测试了」
//!
//! 「改动有没有被实际跑过」是可查的事实：工具真的执行了、结果 `ok:true`。模型的自述
//! 不是事实——它可以改完三个文件、一次都没跑，然后在交付里写「`cargo test` 全绿」。
//! 结论卡上一切正常、用户看不出区别。判据住服务端、住这张表，才不是一句提示词。
//!
//! # 键与去重
//!
//! 主键 `(run_id, tool, detail)`：同一条命令在一次 run 里重复执行只留一行。
//! 去重不只是省空间——它让行数天然有界（≤ 一次 run 里不同命令的条数），
//! 而门禁只问「有没有」，不问「几次」。
//!
//! `detail` 只存命令的**前缀**（[`MAX_DETAIL_CHARS`]）：它的作用是人读「跑的是什么」，
//! 不是复现命令。整段命令行可能有几 KB（内联脚本），存进去等于给表引入无界字段。
//!
//! # 交付范围的聚合（编排模式）
//!
//! 与 [`crate::db::FileEdit`] 同一条口径：本 run 自己的行 + 本会话全部成员子会话里
//! `created_at` 不早于本 run 创建时刻的行。成员在另一个会话的另一个 run 里干活，
//! 它的验证对队长的交付同样算数——否则队长一交付就被判「没跑过」。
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
    /// 记一次**成功**的执行类工具调用。
    ///
    /// 调用方只在结果 `ok:true` 时调用（判据在 `crate::verification::record`）：
    /// 失败的调用不证明任何事，记进来只会让门禁对一个从没跑通的命令放行。
    ///
    /// 返回实际写入的行数（0 = 这条命令本 run 里已经记过）。返回值不构成判据。
    pub fn record_exec(
        &self,
        run_id: &str,
        session_id: &str,
        tool: &str,
        detail: &str,
    ) -> anyhow::Result<usize> {
        let detail: String = detail.trim().chars().take(MAX_DETAIL_CHARS).collect();
        let ts = crate::clock::now_rfc3339();
        // `ON CONFLICT DO NOTHING`：重复执行同一命令不产生新行，也不刷新 created_at
        // （那一刻属于**第一次**跑通，用于交付聚合的时间窗比对）。
        let n = self.lock()?.execute(
            "INSERT INTO run_execs(run_id, session_id, tool, detail, created_at)
             VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(run_id, tool, detail) DO NOTHING",
            rusqlite::params![run_id, session_id, tool, detail, ts],
        )?;
        Ok(n)
    }

    /// 一次交付（`run_id`）范围内的成功执行条数。
    ///
    /// 范围与 `Db::file_edits_for_delivery` **逐字同口径**（两处必须一起改）：
    /// ①本 run 自己的行 + ②本会话全部成员子会话里、`created_at` 不早于本 run 创建时刻的行。
    /// 本 run 不存在时子查询为 `NULL`，②恒不匹配——宁可少算，也不把上一件任务的验证
    /// 算进这次的交付。
    pub fn exec_count_for_delivery(&self, session_id: &str, run_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM run_execs
              WHERE run_id = ?2
                 OR (session_id IN (SELECT id FROM sessions WHERE parent_session_id = ?1)
                     AND created_at >= (SELECT created_at FROM runs WHERE id = ?2))",
            rusqlite::params![session_id, run_id],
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
    let cutoff = crate::clock::now_rfc3339_before_secs(keep_secs);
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
