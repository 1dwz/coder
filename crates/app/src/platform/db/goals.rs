//! 目标持久层：**qwen Goal 状态记录（journal）** 的读写。
//!
//! # 口径（v4 起）：transcript journal
//!
//! qwen-code 的 Goal 状态是一段**只追加**的记录流（`goal_state_records` 表）：每条记录带
//! 预生成的 `uuid`（= 证据游标 `recordId` 的锚点）、`payload`（`GoalStateRecordPayloadV2`
//! JSON，`snapshot.activity` 恒为 `idle`）与 `after_message_id`（写这条时该会话 messages 的
//! 最大 id）。「目标现在是什么状态」不在库里存快照——由 `crate::engine::goal` 的归约层按
//! `seq` 升序重放记录得到；恢复 = 从后往前找**最新可解析**的一条 `goal_state` 记录
//! （新记录解析失败回退更旧并 warn，全不可解析 → 持久化不可用；无记录 → `none`）。
//!
//! 本文件只负责落库与读回：
//! - [`Db::append_goal_state_record`]：追加一条记录（会话已删时静默丢弃，防孤儿行）；
//! - [`Db::goal_state_records`]：某会话全部记录，按 `seq` 升序；
//! - [`Db::latest_goal_state_record`]：最新一条（`seq` 最大），无记录返回 `None`；
//! - 会话内消息最大 id 直接用 [`Db::max_message_id`]（定义在 `messages.rs`，同一判据只此一处）。
//!
//! 清理面：会话删除（`delete_session_rows`）与历史回退（`truncate_from_message`）都按会话删
//! `goal_state_records`。有界性：记录数随目标转换次数增长，但随会话/回退清除，不存在
//! 只增不删的路径。
//!
//! 旧 Qoder `session_goals` 单行表的状态机（`SessionGoal` / `replace_session_goal` /
//! `update_session_goal` / `account_session_goal` / …）已在 v4 随旧 Goal 实现一并删除：
//! 表本身也在 v4 迁移里 `DROP TABLE`。

use super::*;

/// 一条 goal 状态记录（`goal_state_records` 的一行；只挑调用方需要的列，不含 `session_id`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalStateRecordRow {
    /// 自增序号：记录流的写入顺序（归约与 `ORDER BY seq` 的依据）。
    pub seq: i64,
    /// 写方预生成的记录 id（同时是证据游标 `evidenceCursor.recordId`）。
    pub uuid: String,
    /// 触发这条记录的 run（可空）。
    pub run_id: Option<String>,
    /// `GoalStateRecordPayloadV2` JSON 原文。
    pub payload: String,
    /// 写这条时该会话 messages 的最大 id（证据窗 = `messages.id > after_message_id`）。
    pub after_message_id: i64,
    pub created_at: String,
}

/// 列清单与外层 `GoalStateRecordRow` 的字段顺序一致（`row_to_goal_record` 取值下标）。
const GOAL_RECORD_COLUMNS: &str = "seq, uuid, run_id, payload, after_message_id, created_at";

fn row_to_goal_record(r: &rusqlite::Row<'_>) -> rusqlite::Result<GoalStateRecordRow> {
    Ok(GoalStateRecordRow {
        seq: r.get(0)?,
        uuid: r.get(1)?,
        run_id: r.get(2)?,
        payload: r.get(3)?,
        after_message_id: r.get(4)?,
        created_at: r.get(5)?,
    })
}

impl Db {
    /// 追加一条 goal 状态记录（transcript journal）。
    ///
    /// `uuid` 由调用方预生成（= 记录 id，同时是证据游标锚点；`UNIQUE` 约束拒绝重复写入）；
    /// `after_message_id` 是写这条时该会话 messages 的最大 id（见 [`Db::max_message_id`]）。
    /// `created_at` 由本函数落库时生成。
    ///
    /// **`WHERE EXISTS(sessions)` 自保**（与 `session_todos` / `run_inputs` 同口径）：删会话后
    /// 执行器要到下一个协作点才停，中间仍可能写记录；本库没开 `PRAGMA foreign_keys`，这类写
    /// 不拦就会留下没有会话的孤儿行（而它没有任何回收项）。会话已删时静默丢弃（`Ok(())`）。
    pub fn append_goal_state_record(
        &self,
        session_id: &str,
        uuid: &str,
        run_id: Option<&str>,
        payload: &str,
        after_message_id: i64,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO goal_state_records(uuid, session_id, run_id, payload, after_message_id, created_at)
             SELECT ?1,?2,?3,?4,?5,?6
              WHERE EXISTS(SELECT 1 FROM sessions WHERE id=?2)",
            rusqlite::params![
                uuid,
                session_id,
                run_id,
                payload,
                after_message_id,
                crate::platform::clock::now_rfc3339()
            ],
        )?;
        Ok(())
    }

    /// 某会话的全部 goal 状态记录（按 `seq` 升序——即写入顺序 / 归约顺序）。
    ///
    /// 无记录返回空表（不是错误）；读库失败才是 `Err`。
    pub fn goal_state_records(&self, session_id: &str) -> anyhow::Result<Vec<GoalStateRecordRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {GOAL_RECORD_COLUMNS} FROM goal_state_records WHERE session_id=?1 ORDER BY seq ASC"
        ))?;
        let rows = stmt.query_map([session_id], row_to_goal_record)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 有 goal_state 记录的会话 id（去重；启动恢复用：逐个恢复并判断最新快照是否 active）。
    ///
    /// 规模 = 有过 Goal 记录的会话数（不是全部会话，也不是记录条数）。
    pub fn goal_state_record_sessions(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT DISTINCT session_id FROM goal_state_records ORDER BY session_id")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 某会话最新的一条 goal 状态记录（`seq` 最大）；无记录返回 `None`（事实，不是故障）。
    pub fn latest_goal_state_record(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Option<GoalStateRecordRow>> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                &format!(
                    "SELECT {GOAL_RECORD_COLUMNS} FROM goal_state_records
                     WHERE session_id=?1 ORDER BY seq DESC LIMIT 1"
                ),
                [session_id],
                row_to_goal_record,
            )
            .optional()?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    /// 追加与读回：按 `seq` 升序（写入顺序）、最新一条 = `seq` 最大、字段逐字往返。
    ///
    /// 守的失败模式：`GOAL_RECORD_COLUMNS` 与 `row_to_goal_record` 下标错位（静默串列）、
    /// `latest_goal_state_record` 误取最旧一条（恢复读到第一版状态）。
    /// 反向对照：把 `latest` 的 `ORDER BY seq DESC` 改成 `ASC`（或去掉 `LIMIT 1`）→ 本用例红。
    #[test]
    fn 目标状态记录按序追加且最新一条取seq最大() {
        let (db, dir) = crate::test_support::db("goal-records-journal");
        let s = db.create_session("D:/ws").unwrap();
        assert!(
            db.goal_state_records(&s.id).unwrap().is_empty(),
            "新会话没有记录（空表）"
        );
        assert!(db.latest_goal_state_record(&s.id).unwrap().is_none());

        db.append_goal_state_record(&s.id, "u-1", Some("run-1"), r#"{"state":"active"}"#, 0)
            .unwrap();
        db.append_goal_state_record(&s.id, "u-2", None, r#"{"state":"paused"}"#, 7)
            .unwrap();

        let rows = db.goal_state_records(&s.id).unwrap();
        assert_eq!(rows.len(), 2, "两条记录都要读回");
        assert_eq!(rows[0].uuid, "u-1", "seq 升序：先写的在前");
        assert_eq!(rows[0].run_id.as_deref(), Some("run-1"));
        assert_eq!(rows[0].payload, r#"{"state":"active"}"#);
        assert_eq!(rows[0].after_message_id, 0);
        assert!(!rows[0].created_at.is_empty(), "created_at 必须落库");
        assert_eq!(rows[1].uuid, "u-2");
        assert_eq!(rows[1].run_id, None, "run_id 可空");
        assert_eq!(rows[1].after_message_id, 7);
        assert!(rows[0].seq < rows[1].seq, "seq 必须单调递增");

        let latest = db
            .latest_goal_state_record(&s.id)
            .unwrap()
            .expect("应有最新记录");
        assert_eq!(
            latest.uuid, "u-2",
            "最新一条 = seq 最大（不是最后一条碰巧的）"
        );
        assert_eq!(latest.seq, rows[1].seq);

        // 别的会话读不到这两条（session 分桶判据）
        let other = db.create_session("D:/other").unwrap();
        assert!(db.goal_state_records(&other.id).unwrap().is_empty());
        assert!(db.latest_goal_state_record(&other.id).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 重复 uuid 必须被 UNIQUE 约束拒写（`uuid` 是证据游标锚点，相同锚点两条记录 = 游标歧义）。
    ///
    /// 反向对照：把 DDL 的 `uuid TEXT NOT NULL UNIQUE` 去掉 UNIQUE → 本用例红。
    #[test]
    fn 目标状态记录uuid不得重复() {
        let (db, dir) = crate::test_support::db("goal-records-unique");
        let s = db.create_session("D:/ws").unwrap();
        db.append_goal_state_record(&s.id, "same-uuid", None, "{}", 0)
            .expect("首次写入应成功");
        let err = db
            .append_goal_state_record(&s.id, "same-uuid", None, "{}", 0)
            .expect_err("同一 uuid 的第二次写入必须被 UNIQUE 拒绝，而不是静默多出一行");
        assert!(
            format!("{err:#}").to_lowercase().contains("unique")
                || format!("{err:#}").to_lowercase().contains("constraint"),
            "拒写原因必须是 UNIQUE 约束: {err:#}"
        );
        assert_eq!(db.goal_state_records(&s.id).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删除会话必须连带删掉它的目标状态记录（`delete_session_rows` 的级联面）。
    ///
    /// 反向对照：把 `delete_session_rows` 里那条 `DELETE FROM goal_state_records` 去掉 → 本用例红。
    /// 守的是「只增不删」这个最容易静默发生的形态（孤儿行不带外键，库只涨不缩）。
    #[test]
    fn 删除会话时目标状态记录一并回收() {
        let (db, dir) = crate::test_support::db("goal-records-cascade");
        let s = db.create_session("D:/ws").unwrap();
        db.append_goal_state_record(&s.id, "u-1", None, "{}", 0)
            .unwrap();
        assert_eq!(db.goal_state_records(&s.id).unwrap().len(), 1);

        db.delete_session(&s.id).unwrap();
        assert!(
            db.goal_state_records(&s.id).unwrap().is_empty(),
            "会话已删，目标状态记录必须一起走"
        );
        let left: i64 = db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM goal_state_records", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "整表都不得残留孤儿记录");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 写记录到已删会话不得留下孤儿行（删会话与执行器停下之间的窗口）。
    ///
    /// 本仓未开 `PRAGMA foreign_keys`，这类写不拦也不能被回收（`goal_state_records` 没有
    /// 孤儿回收项）——判据与 `save_session_todos` / `run_inputs` 同口径：`WHERE EXISTS(sessions)`。
    ///
    /// 反向对照：把 `append_goal_state_record` 换回裸 `INSERT … VALUES` → 第二条断言红。
    #[test]
    fn 目标状态记录不得写到已删会话() {
        let (db, dir) = crate::test_support::db("goal-records-orphan");
        let s = db.create_session("D:/ws").unwrap();
        db.append_goal_state_record(&s.id, "u-1", None, "{}", 0)
            .expect("会话存在时追加应成功");
        let before: i64 = db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM goal_state_records", [], |r| r.get(0))
            .unwrap();
        assert_eq!(before, 1, "会话存在时必须真的落库（否则本用例没测到东西）");

        db.delete_session(&s.id).expect("删会话应成功");
        // 执行器在下一个协作点之前仍可能写一次——这正是孤儿行的来源
        db.append_goal_state_record(&s.id, "u-2", None, "{}", 0)
            .expect("写已删会话不该报错（静默丢弃即可）");
        let left: i64 = db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM goal_state_records", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "会话已删时不得留下孤儿记录");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
