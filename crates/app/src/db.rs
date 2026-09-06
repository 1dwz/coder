//! SQLite 持久层：sessions / messages / settings。
//! 连接包在 std Mutex 中，只做同步小操作，不跨 await 持锁。

use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use chrono::Local;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

pub struct Db(pub Mutex<Connection>);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub cwd: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub session_id: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// assistant 消息附带的 tool_calls 原始 JSON
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_args: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<String>,
    pub created_at: String,
}

/// 会话 id：工作目录哈希 + 时间戳，同一工作目录的会话天然聚在一起。
pub fn make_session_id(cwd: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cwd.hash(&mut h);
    // 截断到 32 位，保证 id 前段恒为 8 位十六进制
    format!(
        "{:08x}-{}",
        h.finish() as u32,
        Local::now().format("%Y%m%d-%H%M%S")
    )
}

fn now() -> String {
    Local::now().to_rfc3339()
}

impl Db {
    fn lock(&self) -> anyhow::Result<std::sync::MutexGuard<'_, Connection>> {
        // PoisonError 持有非 Send 的 MutexGuard，不能直接 `?` 进 anyhow，转成纯错误
        self.0.lock().map_err(|_| anyhow::anyhow!("数据库连接锁已中毒"))
    }

    pub fn open(data_dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("创建数据目录失败: {}", data_dir.display()))?;
        let conn = Connection::open(data_dir.join("data.db"))
            .with_context(|| format!("打开数据库失败: {}", data_dir.join("data.db").display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions(
                id TEXT PRIMARY KEY,
                cwd TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS messages(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT,
                tool_calls TEXT,
                tool_call_id TEXT,
                tool_name TEXT,
                tool_args TEXT,
                tool_result TEXT,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS settings(
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id);",
        )?;
        Ok(Self(Mutex::new(conn)))
    }

    pub fn create_session(&self, cwd: &str) -> anyhow::Result<Session> {
        let id = make_session_id(cwd);
        let title: String = cwd
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(cwd)
            .to_string();
        let ts = now();
        self.lock()?.execute(
            "INSERT INTO sessions(id, cwd, title, created_at, updated_at) VALUES(?1,?2,?3,?4,?4)",
            rusqlite::params![id, cwd, title, ts],
        )?;
        Ok(Session { id, cwd: cwd.into(), title, created_at: ts.clone(), updated_at: ts })
    }

    pub fn list_sessions(&self) -> anyhow::Result<Vec<Session>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT id, cwd, title, created_at, updated_at FROM sessions ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok(Session {
                id: r.get(0)?,
                cwd: r.get(1)?,
                title: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn get_session(&self, id: &str) -> anyhow::Result<Option<Session>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT id, cwd, title, created_at, updated_at FROM sessions WHERE id=?1")?;
        let mut rows = stmt.query_map([id], |r| {
            Ok(Session {
                id: r.get(0)?,
                cwd: r.get(1)?,
                title: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    pub fn delete_session(&self, id: &str) -> anyhow::Result<()> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM messages WHERE session_id=?1", [id])?;
        conn.execute("DELETE FROM sessions WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn touch_session(&self, id: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET updated_at=?2 WHERE id=?1",
            rusqlite::params![id, now()],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_message(
        &self,
        session_id: &str,
        role: &str,
        content: Option<&str>,
        tool_calls: Option<&str>,
        tool_call_id: Option<&str>,
        tool_name: Option<&str>,
        tool_args: Option<&str>,
        tool_result: Option<&str>,
    ) -> anyhow::Result<Message> {
        let ts = now();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            rusqlite::params![
                session_id,
                role,
                content,
                tool_calls,
                tool_call_id,
                tool_name,
                tool_args,
                tool_result,
                ts
            ],
        )?;
        Ok(Message {
            id: conn.last_insert_rowid(),
            session_id: session_id.into(),
            role: role.into(),
            content: content.map(String::from),
            tool_calls: tool_calls.map(String::from),
            tool_call_id: tool_call_id.map(String::from),
            tool_name: tool_name.map(String::from),
            tool_args: tool_args.map(String::from),
            tool_result: tool_result.map(String::from),
            created_at: ts,
        })
    }

    pub fn list_messages(&self, session_id: &str) -> anyhow::Result<Vec<Message>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, created_at
             FROM messages WHERE session_id=?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([session_id], |r| {
            Ok(Message {
                id: r.get(0)?,
                session_id: r.get(1)?,
                role: r.get(2)?,
                content: r.get(3)?,
                tool_calls: r.get(4)?,
                tool_call_id: r.get(5)?,
                tool_name: r.get(6)?,
                tool_args: r.get(7)?,
                tool_result: r.get(8)?,
                created_at: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn get_setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT value FROM settings WHERE key=?1")?;
        let mut rows = stmt.query_map([key], |r| r.get::<_, String>(0))?;
        Ok(rows.next().transpose()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "INSERT INTO settings(key, value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
            rusqlite::params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_format() {
        let id = make_session_id(r"D:\tmp\demo");
        // 8 位十六进制哈希 + '-' + 15 位时间戳
        assert_eq!(id.len(), 8 + 1 + 15);
        let (hash, ts) = id.split_once('-').unwrap();
        assert_eq!(hash.len(), 8);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(ts.len(), 15);
        assert!(ts.chars().next().unwrap().is_ascii_digit());
    }

    #[test]
    fn session_crud_roundtrip() {
        let dir = std::env::temp_dir().join("coder-test-db");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        assert_eq!(s.title, "demo");
        assert!(db.get_session(&s.id).unwrap().is_some());
        let m = db
            .insert_message(&s.id, "user", Some("hello"), None, None, None, None, None)
            .unwrap();
        let msgs = db.list_messages(&s.id).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content.as_deref(), Some("hello"));
        db.delete_session(&s.id).unwrap();
        assert!(db.get_session(&s.id).unwrap().is_none());
        assert!(db.list_messages(&s.id).unwrap().is_empty());
        assert_eq!(m.role, "user");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
