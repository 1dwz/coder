//! 会话**当前待办清单**的持久层（`session_todos` 表）。
//!
//! # 为什么不直接从 `messages` 里捞最近一条 `todo_write` 工具结果
//!
//! 两个真实原因，缺一条都不足以否决那个方案：
//!
//! 1. **压缩会把工具行藏起来**。压缩采用替换语义（`superseded_by`），一条较早的
//!    `todo_write` 结果行被折叠后，`list_messages_filtered(.., false)` 就再也看不到它
//!    ——右栏会显示「本会话还没建清单」，而模型手上明明有一份清单在推进。
//! 2. **拿不到「这是哪次任务的清单」**。`messages` 没有 `run_id` 列，而「清单是否
//!    还属于当前这次任务」正是界面要不要标「上次任务」的依据。反查最新 run 再比时间
//!    是猜：会话里跑过 A（有清单）、B（没清单）时，猜法会把 A 的清单标成 B 的。
//!
//! 一行一个会话（主键 `session_id`），因此**天然有界**：规模上限就是会话数，
//! 且随 [`crate::platform::db::delete_session_rows`] 与会话级联删除——不存在只增不删的路径。
//!
//! 「每个会话只留最新一份」而不是追加历史：待办是**覆盖式**清单（`todo_write` 的语义
//! 就是整份替换），存历史只会制造第二份真相。

use super::*;

/// 一条会话的待办读数（`(run_id, payload, updated_at)`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTodosRow {
    /// 写下这份清单的那次 run
    pub run_id: String,
    /// `todo::execute` 的完整 JSON 原文（形状的唯一出处是那个函数）
    pub payload: String,
    pub updated_at: String,
}

impl Db {
    /// 保存（整份替换）某会话的待办清单。
    ///
    /// 用 `INSERT OR REPLACE` 而不是「先删后插」：两步之间崩溃会留下「有会话没有清单」
    /// 的空窗，而那是**看起来正常**的形态（界面只是显示「还没有清单」）。
    ///
    /// **`WHERE EXISTS(sessions)` 自保**（与 `run_inputs` 同口径）：删会话会级联删 `sessions`
    /// 行，而执行器要到下一个协作点才停——中间仍会写清单，于是留下没有会话的孤儿行。
    /// 本仓未开 `PRAGMA foreign_keys`，这种写不报错也不回收。
    pub fn save_session_todos(
        &self,
        session_id: &str,
        run_id: &str,
        payload: &str,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO session_todos(session_id, run_id, payload, updated_at)
             SELECT ?1,?2,?3,?4
              WHERE EXISTS(SELECT 1 FROM sessions WHERE id=?1)
             ON CONFLICT(session_id) DO UPDATE SET
                run_id=excluded.run_id,
                payload=excluded.payload,
                updated_at=excluded.updated_at",
            rusqlite::params![
                session_id,
                run_id,
                payload,
                crate::platform::clock::now_rfc3339()
            ],
        )?;
        Ok(())
    }

    /// 读某会话的待办清单（没有则 `None`）。
    ///
    /// `None` 的语义是**事实**（这个会话还没写过清单），与「读失败」（`Err`）必须分开：
    /// 前端据此显示「还没建清单」而不是一条错误，而把故障说成事实是本仓明令禁止的。
    pub fn session_todos(&self, session_id: &str) -> anyhow::Result<Option<SessionTodosRow>> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT run_id, payload, updated_at FROM session_todos WHERE session_id=?1",
                [session_id],
                |r| {
                    Ok(SessionTodosRow {
                        run_id: r.get(0)?,
                        payload: r.get(1)?,
                        updated_at: r.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    /// 覆盖式写：第二次写必须整份替换第一次（表里永远只有一行）。
    #[test]
    fn 待办清单按会话覆盖式保存() {
        let (db, dir) = crate::test_support::db("session-todos");
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

        assert!(db.session_todos(&sid).unwrap().is_none(), "新会话没有清单");

        db.save_session_todos(&sid, "run-a", r#"{"ok":true,"total":2}"#)
            .unwrap();
        let a = db.session_todos(&sid).unwrap().expect("应有清单");
        assert_eq!(a.run_id, "run-a");
        assert_eq!(a.payload, r#"{"ok":true,"total":2}"#);

        db.save_session_todos(&sid, "run-b", r#"{"ok":true,"total":1}"#)
            .unwrap();
        let b = db.session_todos(&sid).unwrap().expect("应有清单");
        assert_eq!(b.run_id, "run-b", "覆盖式语义：run_id 也必须换掉");
        assert_eq!(b.payload, r#"{"ok":true,"total":1}"#);

        // 另一会话互不影响（这是 session 分桶的判据）
        let sid2 = db.create_session(&dir.to_string_lossy()).unwrap().id;
        assert!(db.session_todos(&sid2).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删除会话必须连带删掉清单行。
    ///
    /// 反向对照：把 `delete_session_rows` 里那条 DELETE 去掉 → 本用例红。
    /// 这条守的是「只增不删」这个最容易静默发生的形态（孤儿行不带外键，库只涨不缩）。
    #[test]
    fn 删除会话时清单一并回收() {
        let (db, dir) = crate::test_support::db("session-todos-cascade");
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
        db.save_session_todos(&sid, "run-a", "{}").unwrap();
        assert!(db.session_todos(&sid).unwrap().is_some());

        db.delete_session(&sid).unwrap();
        assert!(
            db.session_todos(&sid).unwrap().is_none(),
            "会话已删，清单行必须一起走"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
