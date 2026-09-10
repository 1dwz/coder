//! SQLite 持久层：sessions / messages / settings。
//! 连接包在 std Mutex 中，只做同步小操作，不跨 await 持锁。

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use chrono::Local;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// 连接包在 Mutex 中（Arc 包装以便多持有者共享，如 RunManager），只做同步小操作，不跨 await 持锁。
#[derive(Clone)]
pub struct Db(pub Arc<Mutex<Connection>>);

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
    /// LLM 返回的真实 token 用量（assistant 消息附带；旧数据为 None，历史汇总时视为 0）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<i64>,
    /// 缓存命中的输入 tokens（usage 提取；汇总「输入实收」时从 prompt_tokens 扣除）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<i64>,
    /// 新写入缓存的输入 tokens（同上，实收时扣除）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<i64>,
    /// 取代本行的压缩摘要消息 id（NULL = 本行仍可见）。
    ///
    /// 压缩采用**替换语义**：被摘要过的历史行不删除，而是标记 `superseded_by=<summary_id>`，
    /// 使重建模型上下文时（[`Db::load_history`]）自然跳过它们；UI 与审计走 `list_messages` 仍可见全量。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<i64>,
    /// 被取代（压缩）的时间；与 `superseded_by` 同时写入
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compacted_at: Option<String>,
    /// 表层顺序（surface order）：决定消息在会话流中的呈现位置，NULL 表示按 `id` 排。
    ///
    /// 压缩摘要行必须**落在它所取代的那段历史的位置上**，否则 UI 会把检查点卡片渲染到
    /// 对话末尾（id 是自增的，摘要总是最后插入）。取值 = 被取代区间中最小表层序号 - 0.5，
    /// 因此严格小于该区间内任何一条、且大于区间之前的任何一条；层层压缩时序号严格递减，
    /// 天然保持「新检查点取代旧检查点」的相对位置。排序一律 `ORDER BY COALESCE(surface_seq, id)`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_seq: Option<f64>,
    pub created_at: String,
}

/// 一次压缩的记录（审计与统计用；不参与模型上下文重建）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionRecord {
    pub id: i64,
    pub session_id: String,
    /// 生成的摘要消息 id（messages 表中 role="summary" 的行）
    pub summary_message_id: Option<i64>,
    /// 被取代区间（messages.id 闭区间）
    pub start_id: Option<i64>,
    pub end_id: Option<i64>,
    /// 被取代的消息条数
    pub dropped_count: i64,
    /// 压缩前后的估算 token
    pub tokens_before: Option<i64>,
    pub tokens_after: Option<i64>,
    pub created_at: String,
}

/// 任务（Run）：一次从用户输入到最终回答的 agent 执行。
/// 生命周期：pending → running → done | error | cancelled | interrupted（进程重启由恢复逻辑转回 running）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub session_id: String,
    pub user_content: String,
    /// 本次任务扮演的角色名（`.coder/roles/` 中的角色；None = 默认身份）。
    /// 落入 runs 表，因此**恢复/续跑与子代理重试都能保持同一角色**。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// user 消息入库后的消息 id（恢复时幂等判断：已入库则不再重复插入）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_message_id: Option<i64>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// 侧栏运行标记（联查最新 run 的摘要）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunBrief {
    pub id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// 事件日志条目：payload 为展平 JSON（ChatEvent 序列化 + seq 字段），SSE 可直接透传。
#[derive(Debug, Clone)]
pub struct RunEvent {
    pub id: i64,
    pub run_id: String,
    pub payload: String,
    pub created_at: String,
}

/// 任务 id：时间戳 + 进程内单调序号（简单唯一即可，会话 id 已含工作目录哈希）。
pub fn make_run_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "run-{}-{:04x}",
        Local::now().format("%Y%m%d-%H%M%S%3f"),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    )
}

/// 会话 id：工作目录哈希 + 时间戳（含毫秒）+ 进程内单调序号，
/// 同一工作目录的会话天然聚在一起，且同一毫秒并发创建也不冲突（DB 主键唯一）。
pub fn make_session_id(cwd: &str) -> String {
    use std::hash::{Hash, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cwd.hash(&mut h);
    // 截断到 32 位，保证 id 前段恒为 8 位十六进制
    format!(
        "{:08x}-{}-{:04x}",
        h.finish() as u32,
        Local::now().format("%Y%m%d-%H%M%S%3f"),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff,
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
                prompt_tokens INTEGER,
                completion_tokens INTEGER,
                total_tokens INTEGER,
                cache_read_tokens INTEGER,
                cache_write_tokens INTEGER,
                superseded_by INTEGER,
                compacted_at TEXT,
                surface_seq REAL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS compactions(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                summary_message_id INTEGER,
                start_id INTEGER,
                end_id INTEGER,
                dropped_count INTEGER NOT NULL DEFAULT 0,
                tokens_before INTEGER,
                tokens_after INTEGER,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS settings(
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS runs(
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                user_content TEXT NOT NULL,
                role TEXT,
                user_message_id INTEGER,
                status TEXT NOT NULL,
                phase TEXT,
                error TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                finished_at TEXT
            );
            CREATE TABLE IF NOT EXISTS run_events(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL,
                payload TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id);
            CREATE INDEX IF NOT EXISTS idx_compactions_session ON compactions(session_id, id);
            CREATE INDEX IF NOT EXISTS idx_runs_session ON runs(session_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_run_events_run ON run_events(run_id, id);",
        )?;
        migrate_messages(&conn)?;
        migrate_runs(&conn)?;
        Ok(Self(Arc::new(Mutex::new(conn))))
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
        // 级联删除：run_events → runs → messages → sessions
        conn.execute(
            "DELETE FROM run_events WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
            [id],
        )?;
        conn.execute("DELETE FROM runs WHERE session_id=?1", [id])?;
        conn.execute("DELETE FROM messages WHERE session_id=?1", [id])?;
        conn.execute("DELETE FROM compactions WHERE session_id=?1", [id])?;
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

    // ---------------------------------------------------------------------
    // Runs（任务）与 RunEvents（事件日志）
    // ---------------------------------------------------------------------

    /// 插入任务（status=pending，phase=None）。
    pub fn create_run(
        &self,
        session_id: &str,
        user_content: &str,
        role: Option<&str>,
    ) -> anyhow::Result<Run> {
        let id = make_run_id();
        let ts = now();
        let role = role.map(str::trim).filter(|r| !r.is_empty()).map(str::to_string);
        self.lock()?.execute(
            "INSERT INTO runs(id, session_id, user_content, role, user_message_id, status, phase, error, created_at, updated_at, finished_at)
             VALUES(?1,?2,?3,?4,NULL,'pending',NULL,NULL,?5,?5,NULL)",
            rusqlite::params![id, session_id, user_content, role, ts],
        )?;
        Ok(Run {
            id,
            session_id: session_id.into(),
            user_content: user_content.into(),
            role,
            user_message_id: None,
            status: "pending".into(),
            phase: None,
            error: None,
            created_at: ts.clone(),
            updated_at: ts,
            finished_at: None,
        })
    }

    pub fn get_run(&self, id: &str) -> anyhow::Result<Option<Run>> {
        self.lock()
            .and_then(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, user_content, role, user_message_id, status, phase, error, created_at, updated_at, finished_at
                     FROM runs WHERE id=?1",
                )?;
                let mut rows = stmt.query_map([id], row_to_run)?;
                Ok(rows.next().transpose()?)
            })
            .map_err(anyhow::Error::from)
    }

    /// 会话最新一条任务（无论终态；无则 None）。
    pub fn latest_run(&self, session_id: &str) -> anyhow::Result<Option<Run>> {
        self.lock()
            .and_then(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, user_content, role, user_message_id, status, phase, error, created_at, updated_at, finished_at
                     FROM runs WHERE session_id=?1 ORDER BY created_at DESC, id DESC LIMIT 1",
                )?;
                let mut rows = stmt.query_map([session_id], row_to_run)?;
                Ok(rows.next().transpose()?)
            })
            .map_err(anyhow::Error::from)
    }

    /// 会话列表 + 各会话最新任务摘要（侧栏运行标记），按 updated_at 降序。
    pub fn list_sessions_with_runs(&self) -> anyhow::Result<Vec<(Session, Option<RunBrief>)>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT s.id, s.cwd, s.title, s.created_at, s.updated_at,
                    r.id, r.status, r.phase
             FROM sessions s
             LEFT JOIN runs r ON r.id = (
                 SELECT id FROM runs WHERE session_id = s.id
                 ORDER BY created_at DESC, id DESC LIMIT 1
             )
             ORDER BY s.updated_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let s = Session {
                id: r.get(0)?,
                cwd: r.get(1)?,
                title: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
            };
            let brief = match r.get::<_, Option<String>>(5)? {
                Some(id) => Some(RunBrief { id, status: r.get(6)?, phase: r.get(7)? }),
                None => None,
            };
            Ok((s, brief))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 进程重启后需恢复的任务（pending/running）。
    pub fn list_recoverable_runs(&self) -> anyhow::Result<Vec<Run>> {
        self.lock()
            .and_then(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, session_id, user_content, role, user_message_id, status, phase, error, created_at, updated_at, finished_at
                     FROM runs WHERE status IN ('pending','running') ORDER BY created_at",
                )?;
                let rows = stmt.query_map([], row_to_run)?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .map_err(anyhow::Error::from)
    }

    /// 更新任务状态（running/phase 等，不改终态列）。
    pub fn update_run_status(&self, id: &str, status: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET status=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, status, now()],
        )?;
        Ok(())
    }

    /// 更新任务阶段（thinking/tool/subagent，侧栏与恢复用）。
    pub fn update_run_phase(&self, id: &str, phase: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET phase=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, phase, now()],
        )?;
        Ok(())
    }

    /// 回填 user 消息 id（恢复时幂等：有值则跳过插入）。
    pub fn set_run_user_message(&self, id: &str, message_id: i64) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET user_message_id=?2 WHERE id=?1",
            rusqlite::params![id, message_id],
        )?;
        Ok(())
    }

    /// 任务终态（含错误信息与完成时间）。幂等可重复调用。
    pub fn finish_run(&self, id: &str, status: &str, error: Option<&str>) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET status=?2, error=?3, updated_at=?4, finished_at=?4 WHERE id=?1",
            rusqlite::params![id, status, error, now()],
        )?;
        Ok(())
    }

    /// 追加事件日志，返回单调递增 seq。
    pub fn append_run_event(&self, run_id: &str, payload: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run_id, payload, now()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// 事件重放：run_id 且 id > after_id，按 id 升序。
    pub fn list_run_events(&self, run_id: &str, after_id: i64) -> anyhow::Result<Vec<RunEvent>> {
        self.lock()
            .and_then(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, run_id, payload, created_at FROM run_events WHERE run_id=?1 AND id>?2 ORDER BY id",
                )?;
                let rows = stmt.query_map(rusqlite::params![run_id, after_id], |r| {
                    Ok(RunEvent {
                        id: r.get(0)?,
                        run_id: r.get(1)?,
                        payload: r.get(2)?,
                        created_at: r.get(3)?,
                    })
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .map_err(anyhow::Error::from)
    }

    /// 回写事件 payload（调用方在拿到 seq 后注入 seq 字段，保证 DB 中 payload 始终完备，
    /// 重放/断点续传（Last-Event-ID）直接可用）。
    pub fn update_run_event_payload(&self, run_id: &str, id: i64, payload: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE run_events SET payload=?3 WHERE run_id=?1 AND id=?2",
            rusqlite::params![run_id, id, payload],
        )?;
        Ok(())
    }

    /// 任务当前事件计数（订阅起点）。
    pub fn run_event_max_seq(&self, run_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let v = conn
            .query_row(
                "SELECT COALESCE(MAX(id),0) FROM run_events WHERE run_id=?1",
                [run_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0))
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
        prompt_tokens: Option<i64>,
        completion_tokens: Option<i64>,
        total_tokens: Option<i64>,
    ) -> anyhow::Result<Message> {
        let ts = now();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            rusqlite::params![
                session_id,
                role,
                content,
                tool_calls,
                tool_call_id,
                tool_name,
                tool_args,
                tool_result,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                None::<i64>, // cache_read_tokens：insert 时不填，由 set_message_usage 回填
                None::<i64>, // cache_write_tokens：同上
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
            prompt_tokens,
            completion_tokens,
            total_tokens,
            cache_read_tokens: None,
            cache_write_tokens: None,
            superseded_by: None,
            compacted_at: None,
            surface_seq: None,
            created_at: ts,
        })
    }

    pub fn list_messages(&self, session_id: &str) -> anyhow::Result<Vec<Message>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result,
                    prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
                    superseded_by, compacted_at, surface_seq, created_at
             FROM messages WHERE session_id=?1 ORDER BY COALESCE(surface_seq, id) ASC, id ASC",
        )?;
        let rows = stmt.query_map([session_id], row_to_message)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话消息（可按需包含/排除被压缩取代的行）。
    ///
    /// `include_superseded=false`（默认，UI 展示）只返回可见行；
    /// `true` 用于审计/调试，返回全量历史。
    pub fn list_messages_filtered(&self, session_id: &str, include_superseded: bool) -> anyhow::Result<Vec<Message>> {
        if include_superseded {
            return self.list_messages(session_id);
        }
        self.load_history(session_id)
    }

    /// 会话内**可见**消息（未被压缩取代）——模型上下文重建专用。
    ///
    /// 压缩采用替换语义：被摘要过的历史行不删除，而是标记 `superseded_by` 指向摘要行。
    /// 本方法只返回 `superseded_by IS NULL` 的行，因此重启重建得到的自然就是
    /// [摘要行 + 未被取代的尾部]，不会出现「全量历史 + 摘要」双重膨胀。
    pub fn load_history(&self, session_id: &str) -> anyhow::Result<Vec<Message>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result,
                    prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
                    superseded_by, compacted_at, surface_seq, created_at
             FROM messages WHERE session_id=?1 AND superseded_by IS NULL
             ORDER BY COALESCE(surface_seq, id) ASC, id ASC",
        )?;
        let rows = stmt.query_map([session_id], row_to_message)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 压缩落库（单事务）：插入摘要行，并把被取代的历史行标记为 `superseded_by`。
    ///
    /// - `summary_content` 已是 JSON 信封（`{summary, checkpoint, tokens_before, tokens_after, dropped_count}`），
    ///   其中 `checkpoint` 是**逐字**的检查点文本（历史重建时原样回放）、`summary` 是正文（UI 展示）；
    /// - `shadowed_ids` 是被本次摘要取代的 messages.id 列表（可为空，此时仅插摘要行）；
    /// - 同时写入 `compactions` 审计记录。
    ///
    /// 返回摘要行的 id（调用方把它写入内存消息 id 表，保持与 `messages` 等长）。
    pub fn apply_compaction(
        &self,
        session_id: &str,
        summary_content: &str,
        shadowed_ids: &[i64],
        dropped_count: usize,
        tokens_before: u64,
        tokens_after: u64,
    ) -> anyhow::Result<i64> {
        let ts = now();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // 摘要行的表层位置 = 被取代区间中最小的表层序号 - 0.5，使其恰好落在该区间的位置上
        // （而不是追加到会话末尾）。无被取代行时退化为自动 id 排序。
        let mut surface_seq: Option<f64> = None;
        if !shadowed_ids.is_empty() {
            let placeholders = std::iter::repeat("?").take(shadowed_ids.len()).collect::<Vec<_>>().join(",");
            let sql = format!(
                "SELECT MIN(COALESCE(surface_seq, CAST(id AS REAL))) FROM messages WHERE session_id=?1 AND id IN ({placeholders})"
            );
            let mut params: Vec<&dyn rusqlite::ToSql> = vec![&session_id];
            for id in shadowed_ids {
                params.push(id);
            }
            surface_seq = tx.query_row(&sql, params.as_slice(), |r| r.get::<_, Option<f64>>(0))?;
            if let Some(v) = surface_seq {
                surface_seq = Some(v - 0.5);
            }
        }
        tx.execute(
            "INSERT INTO messages(session_id, role, content, prompt_tokens, completion_tokens, total_tokens,
                                  cache_read_tokens, cache_write_tokens, superseded_by, compacted_at, surface_seq, created_at)
             VALUES(?1, 'summary', ?2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, ?3, ?4)",
            rusqlite::params![session_id, summary_content, surface_seq, ts],
        )?;
        let summary_id = tx.last_insert_rowid();

        if !shadowed_ids.is_empty() {
            let placeholders = std::iter::repeat("?").take(shadowed_ids.len()).collect::<Vec<_>>().join(",");
            let sql = format!(
                "UPDATE messages SET superseded_by=?1, compacted_at=?2 WHERE session_id=?3 AND id IN ({placeholders})"
            );
            let mut params: Vec<&dyn rusqlite::ToSql> = vec![&summary_id, &ts, &session_id];
            for id in shadowed_ids {
                params.push(id);
            }
            tx.execute(&sql, params.as_slice())?;
        }

        let start_id = shadowed_ids.first().copied();
        let end_id = shadowed_ids.last().copied();
        tx.execute(
            "INSERT INTO compactions(session_id, summary_message_id, start_id, end_id, dropped_count, tokens_before, tokens_after, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            rusqlite::params![
                session_id,
                summary_id,
                start_id,
                end_id,
                dropped_count as i64,
                tokens_before as i64,
                tokens_after as i64,
                ts
            ],
        )?;
        tx.commit()?;
        Ok(summary_id)
    }

    /// 会话的压缩历史（按时间正序）。
    pub fn list_compactions(&self, session_id: &str) -> anyhow::Result<Vec<CompactionRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, summary_message_id, start_id, end_id, dropped_count, tokens_before, tokens_after, created_at
             FROM compactions WHERE session_id=?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([session_id], |r| {
            Ok(CompactionRecord {
                id: r.get(0)?,
                session_id: r.get(1)?,
                summary_message_id: r.get(2)?,
                start_id: r.get(3)?,
                end_id: r.get(4)?,
                dropped_count: r.get(5)?,
                tokens_before: r.get(6)?,
                tokens_after: r.get(7)?,
                created_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话内全部消息的 token 用量合计（真实 LLM usage 求和，无 usage 的记录计 0）。
    /// 返回 (prompt_tokens, completion_tokens, prompt_实收, cache_read, cache_write)：
    /// prompt 实收 = prompt_tokens - cache_read - cache_write（同 octopus 口径），均不小于 0。
    /// 供前端顶栏「输入总 / 输出总 / 当前上下文」展示。
    pub fn message_token_totals(&self, session_id: &str) -> anyhow::Result<(i64, i64, i64, i64, i64)> {
        let conn = self.lock()?;
        let (prompt, completion, cache_read, cache_write): (i64, i64, i64, i64) = conn.query_row(
            "SELECT COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0), COALESCE(SUM(cache_write_tokens), 0)
             FROM messages WHERE session_id=?1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let billed = (prompt - cache_read - cache_write).max(0);
        Ok((prompt, completion, billed, cache_read, cache_write))
    }

    /// 会话最近一次 LLM 请求的输入 token 数（当前上下文占用，用于顶栏 current/context_window 展示）。
    /// 取值：最近一条带 prompt_tokens 的 assistant 消息；无则返回 0。
    pub fn last_prompt_tokens(&self, session_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let v = conn
            .query_row(
                "SELECT prompt_tokens FROM messages
                 WHERE session_id=?1 AND role='assistant' AND prompt_tokens IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                [session_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0))
    }

    /// 把本轮 LLM 返回的真实 usage 记到最近一条 assistant 消息上（找不到则忽略）。
    /// 用于历史汇总：刷新/重开会话后前端仍能看到会话累计 token。
    pub fn set_message_usage(
        &self,
        message_id: i64,
        prompt_tokens: i64,
        completion_tokens: i64,
        total_tokens: i64,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
    ) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE messages SET prompt_tokens=?2, completion_tokens=?3, total_tokens=?4, cache_read_tokens=?5, cache_write_tokens=?6 WHERE id=?1",
            rusqlite::params![
                message_id,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cache_read_tokens,
                cache_write_tokens
            ],
        )?;
        Ok(())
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

/// messages 行 → Message 结构（列顺序与所有 SELECT 一致）。
fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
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
        prompt_tokens: r.get(9)?,
        completion_tokens: r.get(10)?,
        total_tokens: r.get(11)?,
        cache_read_tokens: r.get(12)?,
        cache_write_tokens: r.get(13)?,
        superseded_by: r.get(14)?,
        compacted_at: r.get(15)?,
        surface_seq: r.get(16)?,
        created_at: r.get(17)?,
    })
}

/// runs 行 → Run 结构（列顺序与所有 SELECT 一致）。
fn row_to_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        session_id: r.get(1)?,
        user_content: r.get(2)?,
        role: r.get(3)?,
        user_message_id: r.get(4)?,
        status: r.get(5)?,
        phase: r.get(6)?,
        error: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
        finished_at: r.get(10)?,
    })
}

/// 轻量迁移：为旧库的 messages 表补齐 token 统计列。
/// SQLite 对「duplicate column name」报错，忽略即可（新库建表时已含这些列）。
/// 轻量迁移：为旧库的 messages 表补齐 token 统计列与压缩替换语义列，
/// 并补建 `compactions` 审计表（新库在建表批中已创建）。
/// SQLite 无「ADD COLUMN IF NOT EXISTS」，用「duplicate column name」错误识别已存在的列。
fn migrate_messages(conn: &Connection) -> anyhow::Result<()> {
    for col in [
        "prompt_tokens",
        "completion_tokens",
        "total_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "superseded_by",
    ] {
        if let Err(e) = conn.execute_batch(&format!("ALTER TABLE messages ADD COLUMN {col} INTEGER;")) {
            if !e.to_string().contains("duplicate column name") {
                return Err(anyhow::anyhow!("迁移 messages.{col} 失败: {e}"));
            }
        }
    }
    if let Err(e) = conn.execute_batch("ALTER TABLE messages ADD COLUMN compacted_at TEXT;") {
        if !e.to_string().contains("duplicate column name") {
            return Err(anyhow::anyhow!("迁移 messages.compacted_at 失败: {e}"));
        }
    }
    // 表层顺序列（REAL）：NULL = 按 id 排；摘要行写入被取代区间位置上的序号
    if let Err(e) = conn.execute_batch("ALTER TABLE messages ADD COLUMN surface_seq REAL;") {
        if !e.to_string().contains("duplicate column name") {
            return Err(anyhow::anyhow!("迁移 messages.surface_seq 失败: {e}"));
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS compactions(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            summary_message_id INTEGER,
            start_id INTEGER,
            end_id INTEGER,
            dropped_count INTEGER NOT NULL DEFAULT 0,
            tokens_before INTEGER,
            tokens_after INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_compactions_session ON compactions(session_id, id);",
    )?;
    Ok(())
}
/// 轻量迁移：为旧库的 runs 表补齐 `role` 列（角色扮演所属）。
fn migrate_runs(conn: &Connection) -> anyhow::Result<()> {
    if let Err(e) = conn.execute_batch("ALTER TABLE runs ADD COLUMN role TEXT;") {
        if !e.to_string().contains("duplicate column name") {
            return Err(anyhow::anyhow!("迁移 runs.role 失败: {e}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 替换语义核心：压缩后 `load_history` 只返回 [摘要 + 未取代尾部]，
    /// 而 `list_messages`（审计/全量）仍能看到被取代的历史行。
    #[test]
    fn compaction_replacement_semantics() {
        let dir = std::env::temp_dir().join("coder-test-compact-db");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let mut ids = Vec::new();
        for (role, text) in [("user", "u1"), ("assistant", "a1"), ("user", "u2"), ("assistant", "a2")] {
            ids.push(
                db.insert_message(&s.id, role, Some(text), None, None, None, None, None, None, None, None)
                    .unwrap()
                    .id,
            );
        }
        // 压缩前 2 条，摘要覆盖它们
        let summary_id = db
            .apply_compaction(&s.id, "<compacted-summary>\n摘要\n</compacted-summary>", &ids[..2], 2, 500, 100)
            .unwrap();

        // 可见历史 = [摘要, u2, a2]（旧的两条被隐藏）
        let visible = db.load_history(&s.id).unwrap();
        assert_eq!(visible.len(), 3);
        assert_eq!(visible[0].id, summary_id);
        assert_eq!(visible[0].role, "summary");
        assert_eq!(visible[1].content.as_deref(), Some("u2"));
        assert_eq!(visible[2].content.as_deref(), Some("a2"));
        assert!(visible.iter().all(|m| m.superseded_by.is_none()));

        // 全量（审计）仍是 5 条：4 条原始 + 1 条摘要
        let all = db.list_messages(&s.id).unwrap();
        assert_eq!(all.len(), 5);
        let shadowed: Vec<_> = all.iter().filter(|m| m.superseded_by == Some(summary_id)).collect();
        assert_eq!(shadowed.len(), 2);
        assert!(shadowed.iter().all(|m| m.compacted_at.is_some()));
        // list_messages_filtered(false) 与 load_history 等值
        assert_eq!(db.list_messages_filtered(&s.id, false).unwrap().len(), 3);

        // 审计记录
        let recs = db.list_compactions(&s.id).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].dropped_count, 2);
        assert_eq!(recs[0].start_id, Some(ids[0]));
        assert_eq!(recs[0].end_id, Some(ids[1]));
        assert_eq!(recs[0].summary_message_id, Some(summary_id));

        // 删会话级联清掉 compactions
        db.delete_session(&s.id).unwrap();
        assert!(db.list_compactions(&s.id).unwrap().is_empty());
        assert!(db.list_messages(&s.id).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 二次压缩：对已有摘要的会话再压一次，旧的摘要可再次被取代（层层替换，不会累积）。
    #[test]
    fn compaction_second_pass_supersedes_prior_summary() {
        let dir = std::env::temp_dir().join("coder-test-compact-2");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let base = db
            .insert_message(&s.id, "user", Some("old"), None, None, None, None, None, None, None, None)
            .unwrap()
            .id;
        let s1 = db.apply_compaction(&s.id, "cp1", &[base], 1, 100, 10).unwrap();
        // 第二次压缩把「摘要1 + base 之后的新消息」一起取代
        let newer = db
            .insert_message(&s.id, "assistant", Some("new"), None, None, None, None, None, None, None, None)
            .unwrap()
            .id;
        let s2 = db.apply_compaction(&s.id, "cp2", &[s1, newer], 2, 90, 8).unwrap();
        let visible = db.load_history(&s.id).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, s2);
        // 历史共 4 行（base, s1, newer, s2），只有 s2 可见 → 其余 3 行均被取代
        let all = db.list_messages(&s.id).unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(all.iter().filter(|m| m.superseded_by.is_some()).count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 表层顺序：检查点行必须落在它取代的那段历史**原位**，而不是追加到会话末尾
    /// （id 自增会让摘要永远排在最后，UI 就会把压缩卡片渲染到最底部）。
    #[test]
    fn compaction_summary_keeps_surface_position() {
        let dir = std::env::temp_dir().join("coder-test-surface-seq");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let mut ids = Vec::new();
        for text in ["m1", "m2", "m3", "m4", "m5"] {
            ids.push(
                db.insert_message(&s.id, "user", Some(text), None, None, None, None, None, None, None, None)
                    .unwrap()
                    .id,
            );
        }
        // 取代前 2 条 → 检查点应出现在 m3 之前
        let summary_id = db.apply_compaction(&s.id, "cp", &ids[..2], 2, 100, 10).unwrap();
        let visible = db.load_history(&s.id).unwrap();
        let order: Vec<&str> = visible.iter().map(|m| m.content.as_deref().unwrap_or("")).collect();
        assert_eq!(order, vec!["cp", "m3", "m4", "m5"], "检查点应原位替换 m1/m2");
        assert_eq!(visible[0].id, summary_id);
        assert!(visible[0].surface_seq.unwrap() < visible[1].surface_seq.unwrap_or(visible[1].id as f64));

        // 二次压缩：取代 [检查点, m3]，新检查点仍应排在 m4 之前且早于旧检查点
        let s2 = db.apply_compaction(&s.id, "cp2", &[summary_id, ids[2]], 2, 90, 8).unwrap();
        let visible2 = db.load_history(&s.id).unwrap();
        let order2: Vec<&str> = visible2.iter().map(|m| m.content.as_deref().unwrap_or("")).collect();
        assert_eq!(order2, vec!["cp2", "m4", "m5"]);
        assert_eq!(visible2[0].id, s2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 迁移幂等：对同一库重复 open 不报错，且新增列可读写。
    #[test]
    fn migration_idempotent_and_columns_present() {
        let dir = std::env::temp_dir().join("coder-test-migrate-idem");
        let _ = std::fs::remove_dir_all(&dir);
        let s_id;
        {
            let db = Db::open(&dir).unwrap();
            let s = db.create_session(r"D:\tmp\demo").unwrap();
            s_id = s.id.clone();
            db.insert_message(&s.id, "user", Some("x"), None, None, None, None, None, None, None, None)
                .unwrap();
        }
        // 第二次 open 触发 migrate_messages（全部列已存在 → 走 duplicate column 分支）
        let db = Db::open(&dir).unwrap();
        let msgs = db.list_messages(&s_id).unwrap();
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].superseded_by.is_none());
        assert_eq!(db.list_compactions(&s_id).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_id_format() {
        let id = make_session_id(r"D:\tmp\demo");
        // 8 位十六进制哈希 + '-' + 毫秒时间戳（含 '-'，共 18 字符）+ '-' + 4 位序号，总长 32
        assert_eq!(id.len(), 32);
        // 按 '-' 拆分：hash、日期(YYYYMMDD)、时间(HHMMSSmmm)、序号
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0].len(), 8);
        assert!(parts[0].chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(parts[1].len(), 8); // %Y%m%d
        assert_eq!(parts[2].len(), 9); // %H%M%S%3f
        assert!(parts[2].chars().next().unwrap().is_ascii_digit());
        assert_eq!(parts[3].len(), 4);
        assert!(parts[3].chars().all(|c| c.is_ascii_hexdigit()));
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
            .insert_message(&s.id, "user", Some("hello"), None, None, None, None, None, None, None, None)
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

    #[test]
    fn token_totals_sum_only_usage_rows() {
        let dir = std::env::temp_dir().join("coder-test-usage");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        // 无 usage 的记录（历史旧数据）不计入
        db.insert_message(&s.id, "user", Some("u"), None, None, None, None, None, None, None, None)
            .unwrap();
        // 有 usage 的记录累加
        let m = db
            .insert_message(
                &s.id, "assistant", Some("a"), None, None, None, None, None,
                Some(100), Some(20), Some(120),
            )
            .unwrap();
        db.insert_message(
            &s.id, "assistant", Some("b"), None, None, None, None, None,
            Some(300), Some(50), Some(350),
        ).unwrap();
        assert_eq!(db.message_token_totals(&s.id).unwrap(), (400, 70, 400, 0, 0));
        // 覆盖写 usage 不影响汇总一致性
        db.set_message_usage(m.id, 50, 10, 60, 0, 0).unwrap();
        assert_eq!(db.message_token_totals(&s.id).unwrap(), (350, 60, 350, 0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 旧库无token列时自动迁移() {
        let dir = std::env::temp_dir().join("coder-test-migrate");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 模拟旧版 schema（无 token 三列）
        {
            let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE messages(
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT,
                    tool_calls TEXT, tool_call_id TEXT, tool_name TEXT,
                    tool_args TEXT, tool_result TEXT, created_at TEXT NOT NULL);",
            )
            .unwrap();
        }
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let m = db
            .insert_message(&s.id, "user", Some("hello"), None, None, None, None, None, None, None, None)
            .unwrap();
        db.set_message_usage(m.id, 10, 5, 15, 0, 0).unwrap();
        assert_eq!(db.message_token_totals(&s.id).unwrap(), (10, 5, 10, 0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_crud_and_events() {
        let dir = std::env::temp_dir().join("coder-test-runs");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        // create_run：pending，user_message_id 未回填
        let run = db.create_run(&s.id, "hello", None).unwrap();
        assert_eq!(run.status, "pending");
        assert!(run.user_message_id.is_none());
        // user 消息回填幂等标志
        let m = db
            .insert_message(&s.id, "user", Some("hello"), None, None, None, None, None, None, None, None)
            .unwrap();
        db.set_run_user_message(&run.id, m.id).unwrap();
        assert_eq!(db.get_run(&run.id).unwrap().unwrap().user_message_id, Some(m.id));
        // 状态推进
        db.update_run_status(&run.id, "running").unwrap();
        db.update_run_phase(&run.id, "tool").unwrap();
        let r = db.get_run(&run.id).unwrap().unwrap();
        assert_eq!(r.status, "running");
        assert_eq!(r.phase.as_deref(), Some("tool"));
        // 事件：追加 3 条，重放 since=0 全量，since=1 只剩 2 条；max_seq=3
        let s1 = db.append_run_event(&run.id, "{\"type\":\"delta\",\"text\":\"a\"}").unwrap();
        let s2 = db.append_run_event(&run.id, "{\"type\":\"tool_start\"}").unwrap();
        let s3 = db.append_run_event(&run.id, "{\"type\":\"done\",\"text\":\"x\"}").unwrap();
        assert!(s3 > s2 && s2 > s1);
        assert_eq!(db.run_event_max_seq(&run.id).unwrap(), s3);
        assert_eq!(db.list_run_events(&run.id, 0).unwrap().len(), 3);
        assert_eq!(db.list_run_events(&run.id, s1).unwrap().len(), 2);
        // 终态 + 可恢复性：running 可恢复，终态不可
        db.finish_run(&run.id, "done", None).unwrap();
        assert_eq!(db.get_run(&run.id).unwrap().unwrap().status, "done");
        assert!(db.get_run(&run.id).unwrap().unwrap().finished_at.is_some());
        assert!(db.list_recoverable_runs().unwrap().is_empty());
        // 第二个 pending run 可恢复
        let run2 = db.create_run(&s.id, "task2", None).unwrap();
        let rec = db.list_recoverable_runs().unwrap();
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].id, run2.id);
        // list_sessions_with_runs：最新 run 是 run2（pending）
        let list = db.list_sessions_with_runs().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].1.as_ref().unwrap().id, run2.id);
        assert_eq!(list[0].1.as_ref().unwrap().status, "pending");
        // 删除会话级联清理 runs/events
        db.delete_session(&s.id).unwrap();
        assert!(db.list_run_events(&run2.id, 0).unwrap().is_empty());
        assert!(db.get_run(&run2.id).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_id_format() {
        let id = make_run_id();
        let id2 = make_run_id();
        assert_ne!(id, id2);
        assert!(id.starts_with("run-"));
    }
}
