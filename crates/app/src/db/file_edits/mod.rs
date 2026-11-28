//! `run_file_edits` 表：写类工具（`write_file` / `edit_file`）每次落盘带来的增删行数（v11）。
//!
//! # 为什么独立成表，而不是让模型在 `finish_task` 里自己报
//!
//! 模型报的数字是**估算**：它看不到真实的行数变化，只能凭印象写「add: 40, del: 3」。
//! 改动量是**可测量的事实**——工具入参、执行前后的文件内容都在宿主手里，让模型估算
//! 等于把一份可测的读数降级成猜测。因此由宿主在工具执行处记账（`crate::file_edits::record`），
//! 交付时自动装配成 `files` 块。
//!
//! # 键与累加口径
//!
//! 主键 `(run_id, path)`：同一 run 里同一文件的多次编辑**累加**。一次任务里改了同一个
//! 文件三处，用户要看的是这条文件的总量，而不是最后一次调用的 diff。
//! 用 `(run_id, path)` 而不是只 `(session_id, path)`：一个会话跑很多次任务，
//! 交付只看**本次**任务的改动。
//!
//! # 交付范围的聚合（编排模式）
//!
//! 成员的改动发生在**成员子会话**、另一个 run 里。队长的交付要把它们算进来，判据是
//! 「本会话的全部成员子会话（`parent_session_id`）+ 不早于本 run 创建时刻的记账行」——
//! 见 [`Db::file_edits_for_delivery`]。时间窗而不是 `owner_run_id` 列：成员 run 的重启
//! 续跑会换 run id，而「成员为本次任务所做的一切」这件事本身没有 id，只有时间。
//!
//! # 有界性
//!
//! 行数 = 每个 run 改过的文件数（随任务增长，由任务本身的规模决定）。回收走
//! [`prune_file_edits_on`]：孤儿行（run 已不存在）+ 超过保留窗口的行，挂在周期维护
//! （`Db::maintain_storage`）里，**不只挂启动期**。
//!
//! # 列名为什么是 `add_lines` / `del_lines` 而不是 `add` / `del`
//!
//! `ADD` 是 SQLite 的关键字（`ALTER TABLE … ADD COLUMN`），拿它当列名建表直接
//! `near "add": syntax error`（2026-11-29 实测：整库建表失败 = 进程起不来）。
//! 对外交付的 JSON 字段仍是 `add` / `del`（前端 `files` 块的契约），只有在库里才改名。

use super::*;

/// 一条交付用的文件改动读数（`finish_task` 的 `files` 块条目，按路径聚合后）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdit {
    /// 报告里展示的路径：相对会话 cwd、正斜杠分隔（绝对路径则原样展示）。
    pub path: String,
    /// 新增行数。
    pub add: i64,
    /// 删除行数。
    pub del: i64,
}

impl Db {
    /// 记一次工具调用的文件改动（同一 run 同一路径累加）。
    ///
    /// `add` / `del` 都为 0 的条目直接跳过：那意味着文件内容没变（`dryRun`、编辑未命中、
    /// 写入被拒），**不产生记录**——失败调用绝不能伪造出「改动」。
    ///
    /// 返回实际写入的条目数（调用方只用于日志，语义上不构成判据）。
    pub fn record_file_edits(
        &self,
        run_id: &str,
        session_id: &str,
        edits: &[(String, i64, i64)],
    ) -> anyhow::Result<usize> {
        if edits.is_empty() {
            return Ok(0);
        }
        let ts = crate::clock::now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let mut written = 0usize;
        for (path, add, del) in edits {
            if *add == 0 && *del == 0 {
                continue;
            }
            // `ON CONFLICT … DO UPDATE` 而不是 `INSERT OR REPLACE`：后者会**覆盖**计数，
            // 同一文件第二次被编辑时第一次的读数凭空消失（症状是「改动比实际少」，
            // 没有任何报错）。
            tx.execute(
                "INSERT INTO run_file_edits(run_id, session_id, path, add_lines, del_lines, created_at, updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?6)
                 ON CONFLICT(run_id, path) DO UPDATE SET
                     add_lines = run_file_edits.add_lines + excluded.add_lines,
                     del_lines = run_file_edits.del_lines + excluded.del_lines,
                     updated_at = excluded.updated_at",
                rusqlite::params![run_id, session_id, path, add, del, ts],
            )?;
            written += 1;
        }
        tx.commit()?;
        Ok(written)
    }

    /// 一次交付（`run_id`）应当展示的全部改动，按「改动量降序、路径升序」。
    ///
    /// 范围 = ①本 run 自己的记账行 + ②本会话全部成员子会话里、`created_at` 不早于本 run
    /// 创建时刻的记账行。②是编排模式的「主 agent + 下发任务 agent」：成员在另一个会话的
    /// 另一个 run 里干活，只有时间窗能把「本次任务期间」与「这个成员上一件活」分开
    /// （成员子会话跨任务复用）。
    ///
    /// 本 run 不存在时 `(SELECT created_at FROM runs WHERE id=?)` 为 `NULL`，
    /// ②恒不匹配——**宁可少算，也不把上一个任务的改动算进本次交付**。
    pub fn file_edits_for_delivery(
        &self,
        session_id: &str,
        run_id: &str,
    ) -> anyhow::Result<Vec<FileEdit>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT path, SUM(add_lines), SUM(del_lines) FROM (
                 SELECT path, add_lines, del_lines FROM run_file_edits WHERE run_id = ?2
                 UNION ALL
                 SELECT path, add_lines, del_lines FROM run_file_edits
                  WHERE session_id IN (SELECT id FROM sessions WHERE parent_session_id = ?1)
                    AND created_at >= (SELECT created_at FROM runs WHERE id = ?2)
             )
             GROUP BY path
             ORDER BY SUM(add_lines) + SUM(del_lines) DESC, path ASC",
        )?;
        let rows = stmt.query_map(rusqlite::params![session_id, run_id], |r| {
            Ok(FileEdit {
                path: r.get(0)?,
                add: r.get(1)?,
                del: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// 维护：清掉孤儿行与超过保留窗口的行（返回删除行数）。
///
/// 两条判据都必须有：
/// - **孤儿行**：run / 会话被删（级联删漏的历史残留）后留下的记账，永远无人读；
/// - **过期行**：交付早已发生，读数不再有人问，但它会随任务数单调增长。
///
/// 保留窗口由调用方给（与落盘文件同窗口，见 [`Db::maintain_storage`]）：
/// 它必须长过一次任务的生命周期，否则正在跑的任务会在交付前被删掉读数。
///
/// # 为什么是「持有连接」的形态而不是 `Db` 上的方法
///
/// 唯一调用方 `Db::maintain_storage` 已经拿着连接了（`let conn = self.lock()`），
/// 再调一个自己 `lock()` 的方法就是**同一把非重入锁的二重加锁**——进程当场卡死在维护轮里，
/// 而看门狗只会看到「维护不心跳」，原因要翻很久才找得到。与 `prune_tool_images_on` 同形。
pub(crate) fn prune_file_edits_on(conn: &Connection, keep_secs: u64) -> anyhow::Result<u64> {
    let cutoff = crate::clock::now_rfc3339_before_secs(keep_secs);
    let orphans = conn.execute(
        "DELETE FROM run_file_edits WHERE run_id NOT IN (SELECT id FROM runs)",
        [],
    )?;
    let stale = conn.execute(
        "DELETE FROM run_file_edits WHERE updated_at < ?1",
        rusqlite::params![cutoff],
    )?;
    Ok((orphans + stale) as u64)
}

#[cfg(test)]
mod tests;
