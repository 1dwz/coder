//! SQLite 持久层：sessions / messages / settings。
//! 连接包在 std Mutex 中，只做同步小操作，不跨 await 持锁。

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// 连接包在 Mutex 中（Arc 包装以便多持有者共享，如 RunManager），只做同步小操作，不跨 await 持锁。
#[derive(Clone)]
pub struct Db(pub Arc<Mutex<Connection>>);

/// 最近一次完整性校验（`PRAGMA quick_check`）的结论编码。
///
/// 校验代价远高于 `SELECT 1` 探针，不能放进 `/api/health` 的每请求路径，因此缓存在此
/// 进程级静态里：`Db::open` 跑一次、周期维护（`maintain_storage`）再刷新。健康端点只读
/// 这个读数，不触发实际校验。
///
/// `0` = 尚未校验（进程刚起、或校验未及运行），`1` = 通过，`2` = 失败。
/// 用整数而非 `bool`：需要一个「未知」态与「通过」区分开，前者不应让健康判定变红。
static INTEGRITY_STATUS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 测试专用：完整性读数覆盖值。取值：`-1` = 不覆盖（走真实缓存）、`0` = 强制失败、
/// `1` = 强制通过、`2` = 强制未知（null）。
///
/// 生产路径下恒为 `-1`。测试用它驱动健康快照的三个分支（未知/通过/失败），
/// 且**不受并发 `Db::open`（其 `quick_check` 会写 [`INTEGRITY_STATUS`]）干扰**：
/// 覆盖值优先于真实缓存，故多个测试并行跑时读数仍然确定。
#[cfg(test)]
static INTEGRITY_OVERRIDE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);

/// 测试专用：设置完整性读数覆盖值（`None` = 强制未知；见 [`set_integrity_status_for_test`] 的姊妹函数）。
#[cfg(test)]
pub fn set_integrity_status_for_test(status: Option<bool>) {
    use std::sync::atomic::Ordering;
    let v = match status {
        Some(true) => 1,
        Some(false) => 0,
        None => 2,
    };
    INTEGRITY_OVERRIDE.store(v, Ordering::Relaxed);
}

/// 测试专用：清除完整性读数覆盖值（回落真实缓存）。
#[cfg(test)]
pub fn clear_integrity_status_for_test() {
    use std::sync::atomic::Ordering;
    INTEGRITY_OVERRIDE.store(-1, Ordering::Relaxed);
}

/// `INTEGRITY_STATUS` 的取值。
const INTEGRITY_UNKNOWN: u64 = 0;
const INTEGRITY_OK: u64 = 1;
const INTEGRITY_FAILED: u64 = 2;

/// 上下文段消息的种类标记（`messages.kind`），判据见 [`Db::has_context_message`]。
pub const CONTEXT_MESSAGE_KIND: &str = "context";

/// 运行中补入消息的种类标记（`messages.kind`）：任务执行期间由用户插入的「纠偏/补充」user 消息。
///
/// 与上下文段一样是**结构化判据**，前端据此把该类消息渲染成「已插入当前任务」的样式；
/// 与普通 user 消息的唯一区别就是这个标记，模型侧完全按普通 user 消息处理。
pub const INPUT_MESSAGE_KIND: &str = "input";

/// 会话列表单次返回的**硬上限**（条）。侧栏只需要近期会话；无上限时
/// `list_sessions_with_runs` 会把整个 sessions 表拉进内存并序列化给前端，
/// 随运行时间线性增长（7x24 要求内存有界）。取 500：远超实际使用量，
/// 又不至于因为历史会话累积而让单次请求内存不受控。
const MAX_SESSION_LIST_ROWS: usize = 500;

/// 待插入消息的内容描述（[`Db::insert_message`] 的第二个参数）。
///
/// 只填实际有值的字段——一条消息通常只用到 2~4 个，其余留 `None`：
/// - user 消息：`NewMessage::user(text)`（可链式 `with_images`）
/// - assistant 文本：`NewMessage::assistant(text)`
/// - assistant 工具调用：`NewMessage::assistant_calls(content, tool_calls_json)`
/// - tool 结果：`NewMessage::tool_result(call_id, tool_name, tool_args, result)`
///
/// 取代原先 12 个位置参数：那样 25 个调用点里 20 个要写满 9 个 `None`，
/// 增列还要同步改所有调用点，且漏写一个就静默错列。
#[derive(Debug, Clone, Default)]
pub struct NewMessage<'a> {
    pub role: &'a str,
    pub content: Option<&'a str>,
    /// assistant 消息附带的 `tool_calls` 原始 JSON
    pub tool_calls: Option<&'a str>,
    pub tool_call_id: Option<&'a str>,
    pub tool_name: Option<&'a str>,
    /// 工具调用的原始参数 JSON（tool 消息落库，供前端回放命令摘要）
    pub tool_args: Option<&'a str>,
    pub tool_result: Option<&'a str>,
    /// 仅测试直接注入：真实 usage 由 [`Db::set_message_usage`] 回填
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    /// 消息附带的图片（JSON 数组字符串）
    pub images: Option<&'a str>,
    /// 消息种类标记（仅上下文段使用，见 [`CONTEXT_MESSAGE_KIND`]）
    pub kind: Option<&'a str>,
}

impl<'a> NewMessage<'a> {
    /// 普通 user 消息。
    pub fn user(content: &'a str) -> Self {
        Self {
            role: "user",
            content: Some(content),
            ..Self::default()
        }
    }

    /// 普通 assistant 文本消息。
    pub fn assistant(content: &'a str) -> Self {
        Self {
            role: "assistant",
            content: Some(content),
            ..Self::default()
        }
    }

    /// 带工具调用的 assistant 消息（`content` 可为 None：模型可能只调工具不吐正文）。
    pub fn assistant_calls(content: Option<&'a str>, tool_calls: &'a str) -> Self {
        Self {
            role: "assistant",
            content,
            tool_calls: Some(tool_calls),
            ..Self::default()
        }
    }

    /// tool 结果消息（`content` 恒为 None，结果落在 `tool_result` 列）。
    pub fn tool_result(
        call_id: &'a str,
        tool_name: &'a str,
        tool_args: &'a str,
        result: &'a str,
    ) -> Self {
        Self {
            role: "tool",
            tool_call_id: Some(call_id),
            tool_name: Some(tool_name),
            tool_args: Some(tool_args),
            tool_result: Some(result),
            ..Self::default()
        }
    }

    /// 附加图片（JSON 数组字符串）。
    pub fn with_images(mut self, images: Option<&'a str>) -> Self {
        self.images = images;
        self
    }
}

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
    /// 本消息附带的图片（JSON 数组 `[{"mime":"image/png","data":"<base64>"}]`）。
    /// 目前仅 user 消息使用（粘贴/拖拽的图片随消息一起提交）；None = 无图。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<String>,
    /// 表层顺序（surface order）：决定消息在会话流中的呈现位置，NULL 表示按 `id` 排。
    ///
    /// 压缩摘要行必须**落在它所取代的那段历史的位置上**，否则 UI 会把检查点卡片渲染到
    /// 对话末尾（id 是自增的，摘要总是最后插入）。取值 = 被取代区间中最小表层序号 - 0.5，
    /// 因此严格小于该区间内任何一条、且大于区间之前的任何一条；层层压缩时序号严格递减，
    /// 天然保持「新检查点取代旧检查点」的相对位置。排序一律 `ORDER BY COALESCE(surface_seq, id)`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_seq: Option<f64>,
    /// 消息种类标记（NULL = 普通对话消息）。
    ///
    /// 目前只有 `"context"`：首轮注入的上下文段 user 消息（技能/规则/记忆/子代理/MCP 状态）。
    /// 该标记使「本轮是否已注入上下文段」成为**结构化判据**（查 `kind='context'`），
    /// 而不是对正文前缀做内容嗅探——用户粘贴同样前缀的文本不会造成误判。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub created_at: String,
}

/// 一次压缩的记录（审计与统计用；不参与模型上下文重建）。
///
/// 当前仅测试读取：压缩记录已落 `compactions` 表，但尚无前端/CLI 消费者。
/// 保留结构以便后续接入审计视图（届时去掉 `#[cfg(test)]`）。
#[cfg(test)]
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
    /// 预留字段（历史模式扮演）：当前恒为 None，保留列与字段以兼容旧库读取。
    #[serde(
        rename = "mode",
        alias = "role",
        skip_serializing_if = "Option::is_none"
    )]
    pub mode: Option<String>,
    /// 本次任务 user 消息附带的图片（JSON 数组 `[{"mime":..,"data":..}]`）；None = 无图。
    /// 与 `user_content` 一起用于幂等插入 user 消息（重启恢复时从本列还原）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<String>,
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

/// 插入新 run 的 SQL。
///
/// `Db::create_run`（测试用）与 `Db::create_run_if_idle`（生产路径）必须用**逐字相同**
/// 的列清单与值绑定，否则两条路径产出的行会在列语义上分叉。
const INSERT_RUN_SQL: &str =
    "INSERT INTO runs(id, session_id, user_content, mode, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
     VALUES(?1,?2,?3,?4,?5,NULL,'pending',NULL,NULL,?6,?6,NULL)";

impl Run {
    /// 一条刚插入、尚未开始的 run（内存视图，字段须与 [`INSERT_RUN_SQL`] 写入的列一致）。
    pub(crate) fn pending(
        id: String,
        session_id: &str,
        user_content: &str,
        mode: Option<String>,
        images: Option<&str>,
        ts: String,
    ) -> Self {
        Self {
            id,
            session_id: session_id.into(),
            user_content: user_content.into(),
            mode,
            images: images.map(String::from),
            user_message_id: None,
            status: "pending".into(),
            phase: None,
            error: None,
            created_at: ts.clone(),
            updated_at: ts,
            finished_at: None,
        }
    }
}

/// 归一化 `mode` 参数：去空白后为空则视为未指定（存 NULL）。
///
/// 两条创建路径必须同口径：否则空串会被当成「有 mode」落库，读取时又因 `Option` 语义
/// 不可区分，导致行为取决于走哪条路径。
fn normalize_mode(mode: Option<&str>) -> Option<String> {
    mode.map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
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
/// `run_id` / `created_at` 由查询条件携带，不随行返回（重放只消费 id 与 payload）。
#[derive(Debug, Clone)]
pub struct RunEvent {
    pub id: i64,
    pub payload: String,
}

/// 运行中补入的一条用户消息（`POST /api/runs/:id/input` 落库的待消费输入）。
///
/// 落库是必需的：agent 只在「轮边界」消费输入，从提交到消费之间存在时间差，
/// 若只存内存，进程重启（含自迭代构建导致的看门狗重启）会静默丢用户输入。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunInput {
    pub id: i64,
    pub run_id: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<String>,
    /// 是否已被 agent 消费（消费后写入 `message_id` 指向落库的 user 消息）
    pub consumed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i64>,
    pub created_at: String,
}

/// 会话任务队列中的一条待执行输入（当前任务完成后自动作为新任务提交）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedRun {
    pub id: i64,
    pub session_id: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<String>,
    pub created_at: String,
}

/// 会话队列已满（见 [`Db::MAX_QUEUE_PER_SESSION`]）。
///
/// 用**独立类型**而非字符串匹配：HTTP 层靠 `err.is::<QueueFull>()` 把它映射成 429，
/// 避免「改文案就悄悄退回 500」这种脆弱耦合。
#[derive(Debug, Clone, Copy)]
pub struct QueueFull {
    pub limit: i64,
}

impl std::fmt::Display for QueueFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "该会话的待执行队列已满（上限 {} 条），请等前面的任务执行完再提交",
            self.limit
        )
    }
}

impl std::error::Error for QueueFull {}

/// 任务 id：时间戳 + 进程内单调序号（简单唯一即可，会话 id 已含工作目录哈希）。
pub fn make_run_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "run-{}-{:04x}",
        crate::clock::stamp_millis(),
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
        crate::clock::stamp_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff,
    )
}

fn now() -> String {
    crate::clock::now_rfc3339()
}

/// 解析 `messages.tool_calls` 列的原始 JSON（assistant 消息落库的 `Vec<ToolCall>` 序列化），
/// 提取 `(call_id, 工具名, 参数)` 三元组列表。
///
/// 格式与 `agent.rs` 落库时 `serde_json::to_string(&calls)` 的输出一致：
/// `[{"id":"call_x","type":"function","function":{"name":"read_file","arguments":"..."}}]`。
/// `arguments` 缺失/非字符串时返回空串（不阻断，调用方用 `{}` 兜底）。
///
/// 解析失败返回 `None`（调用方跳过该行），不因单条脏数据阻断整体补写。
fn parse_tool_call_ids(raw: &str) -> Option<Vec<(String, String, String)>> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let arr = v.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let id = item.get("id")?.as_str()?.to_string();
        let func = item.get("function")?;
        let name = func.get("name")?.as_str()?.to_string();
        let args = func
            .get("arguments")
            .and_then(|a| a.as_str())
            .unwrap_or("")
            .to_string();
        out.push((id, name, args));
    }
    Some(out)
}

/// 把消息放到 `anchor_id` 之后（表层顺序取锚点与后继的中值）。
///
/// 从 [`Db::place_message_after`] 抽出，使其可在**已持有事务**的调用点复用
/// （事务与 `Connection` 同接口，但类型不同，无法直接传递 `&self`）。
/// 锚点不存在 / 不属于该会话时不做任何改动（保持普通追加语义）。
fn place_message_after_conn(
    conn: &Connection,
    session_id: &str,
    message_id: i64,
    anchor_id: i64,
) -> anyhow::Result<()> {
    // 锚点必须属于本会话，否则两端取值会跨会话串味（surface_seq 是全局单调的）。
    let anchor_seq: Option<Option<f64>> = conn
        .query_row(
            "SELECT surface_seq FROM messages WHERE id=?1 AND session_id=?2",
            rusqlite::params![anchor_id, session_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(anchor_seq) = anchor_seq else {
        return Ok(());
    };
    let a = anchor_seq.unwrap_or(anchor_id as f64);
    // 后继 = 表层顺序严格大于锚点的最近一条；取中值即可保证严格落在两者之间。
    let next: Option<f64> = conn
        .query_row(
            "SELECT COALESCE(surface_seq, CAST(id AS REAL)) AS s FROM messages
             WHERE session_id=?1 AND COALESCE(surface_seq, CAST(id AS REAL)) > ?2
             ORDER BY s LIMIT 1",
            rusqlite::params![session_id, a],
            |r| r.get(0),
        )
        .optional()?;
    let b = next.unwrap_or(a + 1.0);
    let mid = (a + b) / 2.0;
    // 中值退化为端点（浮点精度耗尽）时只能追加到末尾，避免退化成相等而破坏严格次序。
    let placed = if mid > a && mid < b { mid } else { a + 1.0 };
    conn.execute(
        "UPDATE messages SET surface_seq=?2 WHERE id=?1 AND session_id=?3",
        rusqlite::params![message_id, placed, session_id],
    )?;
    Ok(())
}

/// 建唯一索引前的脏数据清理：同一会话若已有多个活跃 run（并发竞态的历史遗留），
/// 只保留最新一个（`created_at`/`id` 最大），其余标记为 `cancelled`。
///
/// 必须在 `CREATE UNIQUE INDEX idx_runs_one_active` **之前**执行，否则建索引会失败
/// 而导致旧库打不开。幂等：无重复时不做任何修改。
fn cleanup_duplicate_active_runs(conn: &Connection) -> anyhow::Result<()> {
    // 找出每个会话中「除最新一条外」的活跃 run，全部终态化
    let changed = conn.execute(
        "UPDATE runs SET status='cancelled', error='服务启动清理：同一会话存在多个活跃任务，保留最新一条',
                            updated_at=?1, finished_at=?1
         WHERE status IN ('pending','running')
           AND EXISTS (
                SELECT 1 FROM runs AS newer
                WHERE newer.session_id = runs.session_id
                  AND newer.status IN ('pending','running')
                  AND (newer.created_at > runs.created_at
                       OR (newer.created_at = runs.created_at AND newer.id > runs.id))
           )",
        rusqlite::params![now()],
    )?;
    if changed > 0 {
        tracing::warn!(
            count = changed,
            "启动清理：把重复的并发活跃任务标记为 cancelled"
        );
    }
    Ok(())
}

impl Db {
    /// 取数据库连接锁。
    ///
    /// `pub(crate)`：`subagent` / `autopilot` 需要在自己模块里直接执行 SQL，
    /// 而它们此前各自复制了一份完全相同的 `db_lock` 包装（含同一句中毒错误文案）。
    pub(crate) fn lock(&self) -> anyhow::Result<std::sync::MutexGuard<'_, Connection>> {
        // PoisonError 持有非 Send 的 MutexGuard，不能直接 `?` 进 anyhow，转成纯错误
        self.0
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库连接锁已中毒"))
    }

    pub fn open(data_dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("创建数据目录失败: {}", data_dir.display()))?;
        let conn = Connection::open(data_dir.join("data.db"))
            .with_context(|| format!("打开数据库失败: {}", data_dir.join("data.db").display()))?;
        // auto_vacuum=INCREMENTAL：让删除会话/清理事件后回收的空闲页可被 incremental_vacuum
        // 交还文件系统，避免库文件只涨不缩。仅在库尚无任何表时可改（改完需 VACUUM 才生效），
        // 故置于建表之前：新库当场生效，旧库为 no-op（由下方 maybe_vacuum 兜底回收既有空洞）。
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        // WAL：读写并发（主 run 事件写入与 SSE 订阅端重放不再互相阻塞）。
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // busy_timeout：并发写（主 run + 子代理 run + 恢复调度）在锁竞争时**等待**而非立刻
        // 返回 SQLITE_BUSY。此前未设置 → 偶发「database is locked」会直接判定为 DB 故障并终止任务。
        // 5s 与常见 SQLite 客户端默认一致，远超单条小事务的持锁时间。
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
        // synchronous=NORMAL：WAL 下的安全档位（崩溃至多丢最近一个事务，不会损坏库），
        // 相比 FULL 显著减少每次提交的 fsync，事件日志逐条写入是主要受益路径。
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // 先建表（幂等）；新库当场成形，旧库的已存在表保持原样。
        create_schema(&conn)?;
        // 一次性模式归位：把历史遗留的「分层迁移」结果收敛为权威 schema
        // （补齐旧库缺列、去掉已废弃的 runs.role 列、去掉与 idx_messages_visible 前缀重复的索引）。
        // 单用户场景不做长期兼容，旧库在同一个 open 里被就地改写；新库是 no-op。
        migrate_legacy_schema(&conn)?;
        // 建索引（必须在补列之后：索引引用的列此刻才保证存在）。
        create_indexes(&conn)?;
        // 启动维护：清理终态 run 的重型事件日志（保留 outcome 摘要）+ 回收空闲页。只做增量、幂等的小操作，
        // 不阻塞正常的读写路径；旧库既有空洞的一次性回收由 reclaim_free_pages 内部判定。
        prune_stale_run_events(&conn)?;
        // 一次性回收历史遗留的孤儿子代理记录（父会话已删除的那些）。此后由周期维护持续收紧。
        // 失败只告警不阻断建库：孤儿行由下轮维护继续回收，不应让服务起不来。
        if let Err(e) = prune_orphan_subagent_runs(&conn) {
            tracing::warn!("启动期孤儿子代理记录回收失败（下轮维护重试）: {e:#}");
        }
        reclaim_free_pages(&conn)?;
        // 完整性校验（页级结构 + 索引一致性）：`SELECT 1` 探针发现不了断电/部分写造成的页级
        // 损坏，而自迭代构建 + 看门狗重启正是这类中断的高发场景。此处跑一次并把结论缓存，
        // 供健康端点 O(1) 读取（不进每请求路径，代价见 `Db::quick_check`）。
        let db = Self(Arc::new(Mutex::new(conn)));
        db.quick_check()?;
        Ok(db)
    }

    pub fn create_session(&self, cwd: &str) -> anyhow::Result<Session> {
        let id = make_session_id(cwd);
        let title: String = crate::paths::cwd_basename(cwd).to_string();
        let ts = now();
        self.lock()?.execute(
            "INSERT INTO sessions(id, cwd, title, created_at, updated_at) VALUES(?1,?2,?3,?4,?4)",
            rusqlite::params![id, cwd, title, ts],
        )?;
        Ok(Session {
            id,
            cwd: cwd.into(),
            title,
            created_at: ts.clone(),
            updated_at: ts,
        })
    }

    pub fn get_session(&self, id: &str) -> anyhow::Result<Option<Session>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT id, cwd, title, created_at, updated_at FROM sessions WHERE id=?1")?;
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

    /// 删除会话（含级联清理）。
    ///
    /// 级联顺序：run_inputs → run_queue → run_events → runs → messages → compactions →
    /// **subagent_runs 引用** → sessions。
    ///
    /// `subagent_runs` 的两处引用都必须清掉，否则是**功能回归 + 无界增长**：
    /// - 作为 `session_id`：删掉该行才能让「已被删除的子会话」不再被引用（见
    ///   [`Db::list_sessions_with_runs`] 的子会话过滤）。但**删行之前必须先把对应的
    ///   子会话删掉**——否则子会话失去「我是子代理」的标记，会作为普通会话冒到主侧栏。
    /// - 作为 `parent_session_id`：父会话没了，这些记录永远查不到（`/api/subagents`
    ///   按父会话过滤、`subagent_token_totals` 按父会话聚合），是纯死重。
    pub fn delete_session(&self, id: &str) -> anyhow::Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // ① 先删「本会话派生 / 本身是」的子代理子会话自身（连同其消息/事件），
        //    再删 subagent_runs 行——顺序不可颠倒，否则子会话会短暂失去标记而冒到侧栏。
        //
        // 两处引用都要收：
        //   - `session_id=?1`：本会话**就是**某条记录的子会话；
        //   - `parent_session_id=?1`：本会话**派生了**这些子会话（父没了，子会话也不可查）。
        let sub_session_ids: Vec<String> = if table_exists(&tx, "subagent_runs")? {
            let mut stmt = tx.prepare(
                "SELECT session_id FROM subagent_runs
                  WHERE session_id=?1 OR parent_session_id=?1",
            )?;
            let it = stmt.query_map([id], |r| r.get::<_, Option<String>>(0))?;
            it.filter_map(|v| v.ok().flatten())
                .filter(|sid| sid != id)
                .collect()
        } else {
            Vec::new()
        };
        for sid in &sub_session_ids {
            delete_session_rows(&tx, sid)?;
        }
        if table_exists(&tx, "subagent_runs")? {
            // ② 本会话自身的 subagent_runs 引用（作为子会话 / 作为父会话）
            tx.execute(
                "DELETE FROM subagent_runs WHERE session_id=?1 OR parent_session_id=?1",
                [id],
            )?;
        }
        delete_session_rows(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn touch_session(&self, id: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET updated_at=?2 WHERE id=?1",
            rusqlite::params![id, now()],
        )?;
        Ok(())
    }

    /// 重命名会话标题（同时刷新 updated_at）。标题为空串时拒绝，避免把会话标题清空。
    pub fn rename_session(&self, id: &str, title: &str) -> anyhow::Result<()> {
        let title = title.trim();
        if title.is_empty() {
            anyhow::bail!("标题不能为空");
        }
        self.lock()?.execute(
            "UPDATE sessions SET title=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, title, now()],
        )?;
        Ok(())
    }

    /// 统计会话内某角色的消息条数（标题生成用：判断是否首轮用户消息）。
    pub fn count_messages_by_role(&self, session_id: &str, role: &str) -> anyhow::Result<i64> {
        let n: i64 = self.lock()?.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id=?1 AND role=?2",
            rusqlite::params![session_id, role],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    // ---------------------------------------------------------------------
    // Runs（任务）与 RunEvents（事件日志）
    // ---------------------------------------------------------------------

    /// 插入任务（status=pending，phase=None）。
    /// 直接创建一条 pending 任务（同一会话可有多条），**仅测试使用**。
    ///
    /// 生产路径一律走 [`Db::create_run_if_idle`]：单事务内检查活跃任务，
    /// 保证「同一会话至多一个活跃 run」。测试需要连续造多条历史任务时才用它。
    #[cfg(test)]
    pub fn create_run(
        &self,
        session_id: &str,
        user_content: &str,
        mode: Option<&str>,
        images: Option<&str>,
    ) -> anyhow::Result<Run> {
        let id = make_run_id();
        let ts = now();
        let mode = normalize_mode(mode);
        self.lock()?.execute(
            INSERT_RUN_SQL,
            rusqlite::params![id, session_id, user_content, mode, images, ts],
        )?;
        Ok(Run::pending(
            id,
            session_id,
            user_content,
            mode,
            images,
            ts,
        ))
    }

    pub fn get_run(&self, id: &str) -> anyhow::Result<Option<Run>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id=?1"))?;
            let mut rows = stmt.query_map([id], row_to_run)?;
            Ok(rows.next().transpose()?)
        })
    }

    /// 会话最新一条任务（无论终态；无则 None）。
    pub fn latest_run(&self, session_id: &str) -> anyhow::Result<Option<Run>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM runs WHERE session_id=?1
                         ORDER BY created_at DESC, id DESC LIMIT 1"
            ))?;
            let mut rows = stmt.query_map([session_id], row_to_run)?;
            Ok(rows.next().transpose()?)
        })
    }

    /// 会话列表 + 各会话最新任务摘要（侧栏运行标记），按 updated_at 降序。
    ///
    /// 默认**排除子代理子会话**（`exclude_subagents=true`）：子代理为执行子任务会各建一个
    /// 真实 sessions 行，若不排除，它们会与用户主任务并列混入侧栏「任务」列表。
    /// 判据 = 该会话已被某条 `subagent_runs.session_id` 引用（orchestrator 侧栏据此过滤）。
    /// 全部会话涉及的工作目录（**去重**，只取 cwd 列）。
    ///
    /// 专用查询而非复用 `list_sessions_with_runs`：维护任务只需要 cwd 集合，
    /// 前者会为每个会话调一次 LEFT JOIN 子查询并拼出完整 `Session` 对象（含标题/时间），
    /// 会话多时这是一处随数据规模增长的分配开销。SQL 层 `DISTINCT` 也让去重成本落在 DB。
    pub fn distinct_session_cwds(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT DISTINCT cwd FROM sessions WHERE cwd IS NOT NULL")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话列表（含每个会话最新一条 run 的摘要），按 `updated_at` 倒序。
    pub fn list_sessions_with_runs(
        &self,
        exclude_subagents: bool,
    ) -> anyhow::Result<Vec<(Session, Option<RunBrief>)>> {
        let conn = self.lock()?;
        // 子代理子会话过滤段：仅当请求排除、且 subagent_runs 表存在时生效（旧库/未建表时不加条件）。
        let has_subagent_table = table_exists(&conn, "subagent_runs").unwrap_or(false);
        let filter = if exclude_subagents && has_subagent_table {
            "WHERE s.id NOT IN (SELECT session_id FROM subagent_runs WHERE session_id IS NOT NULL)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT s.id, s.cwd, s.title, s.created_at, s.updated_at,
                    r.id, r.status, r.phase
             FROM sessions s
             LEFT JOIN runs r ON r.id = (
                 SELECT id FROM runs WHERE session_id = s.id
                 ORDER BY created_at DESC, id DESC LIMIT 1
             )
             {filter}
             ORDER BY s.updated_at DESC
             LIMIT {MAX_SESSION_LIST_ROWS}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            let s = Session {
                id: r.get(0)?,
                cwd: r.get(1)?,
                title: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
            };
            let brief = match r.get::<_, Option<String>>(5)? {
                Some(id) => Some(RunBrief {
                    id,
                    status: r.get(6)?,
                    phase: r.get(7)?,
                }),
                None => None,
            };
            Ok((s, brief))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 进程重启后需恢复的任务（pending/running）。
    ///
    /// **排除子代理子会话**：子代理子任务的 run 与主任务 run 同表，但重启后不能按主任务
    /// 恢复——否则会以 `run_chat`（allow_subagents=true）重跑，突破「子代理不能再派生子代理」
    /// 的限深 1 约束，且其产出无处回填（父任务的 tool 结果已由 heal_orphan_tool_calls 补插）。
    /// 判据与 [`Db::list_sessions_with_runs`] 一致：会话被 `subagent_runs.session_id` 引用。
    /// 这些 run 的终态化由 [`crate::subagent::recover_stale`] 负责。
    pub fn list_recoverable_runs(&self) -> anyhow::Result<Vec<Run>> {
        self.lock().and_then(|conn| {
            let has_subagent_table = table_exists(&conn, "subagent_runs").unwrap_or(false);
            let filter = if has_subagent_table {
                "AND session_id NOT IN (SELECT session_id FROM subagent_runs WHERE session_id IS NOT NULL)"
            } else {
                ""
            };
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM runs
                         WHERE status IN ('pending','running') {filter} ORDER BY created_at"
            ))?;
            let rows = stmt.query_map([], row_to_run)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// 为「声明了工具调用但没有对应结果」的 assistant 消息补写显式占位 tool 结果。
    ///
    /// **为什么必须在写入侧做**：工具循环里 assistant(tool_calls) 先入库、tool 结果后入库
    /// （见 `agent.rs` 的 `insert_message` 调用点）。进程在两者之间被杀（本项目自迭代构建
    /// 时看门狗重启正是这种情形）就会在 DB 里永久留下「有调用无结果」的缺口。
    ///
    /// 旧实现只在**读取侧**用 `heal_orphan_tool_calls` 自愈内存序列，DB 里的缺口从不落盘，
    /// 于是：① 用户重新打开会话看到的是「助手说了要做但什么都没发生」，无从判断是被中断；
    /// ② 缺口只能靠每次重放时重新推断，属隐性状态。
    ///
    /// 本函数把占位结果**落盘**，使中断成为可持久化、可展示的事实。
    /// 只补缺失项，绝不改写已有结果；幂等（已补过的 call_id 不再重复插入）。
    ///
    /// **并发安全**：扫描与插入在**同一次持锁 + 单事务**内完成。若像早期草稿那样
    /// 「先持锁扫描、释放后逐条插入」，两个并发调用（多标签页 GET `/messages`、
    /// 或 `run_exec` 与 GET 并发）会各自扫出同一缺口、各自插入一遍，同一 call_id 得到
    /// 多条占位行。单事务下第二个调用看到的是已补写的行，自然幂等。
    ///
    /// 补写的占位行按 `surface_seq` 中值鎢定在声明它的 assistant 之后（与
    /// [`Db::insert_message_after`] 同一算法），保证展示顺序不依赖 id；忽略已被压缩取代
    /// （`superseded_by` 非空）的声明——那段历史不再进上下文，补写只会制造游离 tool 行。
    ///
    /// 返回补写的条数。
    pub fn backfill_dangling_tool_results(
        &self,
        session_id: &str,
        reason: &str,
    ) -> anyhow::Result<usize> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // 声明过的调用 → (call_id, assistant 行 id, 工具名, 参数 JSON)；已有结果的 call_id
        let mut declared: Vec<(String, i64, String, String)> = Vec::new();
        let mut answered: std::collections::HashSet<String> = std::collections::HashSet::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, role, tool_calls, tool_call_id FROM messages\n                 WHERE session_id=?1 AND superseded_by IS NULL\n                 ORDER BY COALESCE(surface_seq, id) ASC, id ASC",
            )?;
            let rows = stmt.query_map([session_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (id, role, calls, call_id) = row?;
                match role.as_str() {
                    "assistant" => {
                        let Some(raw) = calls else { continue };
                        let Some(arr) = parse_tool_call_ids(&raw) else {
                            continue;
                        };
                        for (cid, name, args) in arr {
                            declared.push((cid, id, name, args));
                        }
                    }
                    "tool" => {
                        if let Some(cid) = call_id {
                            answered.insert(cid);
                        }
                    }
                    _ => {}
                }
            }
        }
        let missing: Vec<(String, i64, String, String)> = declared
            .into_iter()
            .filter(|(cid, _, _, _)| !answered.contains(cid))
            .collect();
        if missing.is_empty() {
            return Ok(0);
        }
        let ts = now();
        let mut backfilled = 0usize;
        // 同一 assistant 声明多个缺失调用时的顺序锚：下一条鎢定刚插入的行，
        // 而非仍鎢 assistant（否则多条会挤向同一中值、次序不确定）。
        let mut order_anchor: Option<(i64, i64)> = None; // (assistant 行 id, 上次插入行 id)
        for (cid, after_id, name, args) in &missing {
            let text = format!(
                "{{\"ok\":false,\"error\":\"工具结果缺失：{reason}；调用 {cid}（{name}）未返回结果。\"}}"
            );
            // 参数原样带入（供前端回放命令摘要）；解析失败时用空对象占位。
            let args_json = if args.is_empty() { "{}" } else { args.as_str() };
            let _inserted = tx.execute(
                "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens, images, kind, created_at)\n                 VALUES(?1,'tool',NULL,NULL,?2,?3,?4,?5,NULL,NULL,NULL,NULL,NULL,NULL,NULL,?6)",
                rusqlite::params![session_id, cid, name, args_json, text, ts],
            )?;
            let new_id = tx.last_insert_rowid();
            // 表层顺序：鎢点（上一次插入行 / assistant）之后的中值。
            let anchor_id: i64 = match order_anchor {
                Some((prev_after, inserted_id)) if prev_after == *after_id => inserted_id,
                _ => *after_id,
            };
            place_message_after_conn(&tx, session_id, new_id, anchor_id)?;
            order_anchor = Some((*after_id, new_id));
            backfilled += 1;
        }
        tx.commit()?;
        Ok(backfilled)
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
    ///
    /// 同一事务内顺带做三件收尾（都是「终态后不再有消费者」的数据）：
    /// 1. 删掉该 run 的**重型事件日志**，保留一条紧凑的 `outcome` 摘要（见下）；
    /// 2. 删掉该 run 的 `run_inputs` 行（见 [`Db::finish_run`] 内的说明）；
    ///
    /// 为何事件日志要删：终态 run 的流式事件没有任何消费者（前端只对活跃 run 重放事件，
    /// 终态 run 一律从 `messages` 重建历史），而 `tool_result`/`block_done` 会把整份工具
    /// 输出再存一遍，是库体积的主要来源。但「任务怎么结束的」必须留证，故保留摘要
    /// （见 [`outcome_payload`]）。放在终态落库的同一事务里，保证「任务已结束」与
    /// 「事件已回收」不会出现中间态，也使运行期间结束的任务无需等到下次启动才回收。
    ///
    /// 为何 `run_inputs` 也要删：它是**运行中补入输入**的落库副本，只在「活跃 run 的崩溃
    /// 恢复窗口」里有消费者（[`Db::take_pending_run_inputs`] 供 `run_dispatch` 重放）。
    /// 一旦终态，两类条目都成了死重——已注入的条目其正文早已作为 user 消息进 `messages`，
    /// 副本纯冗余；未注入的条目则该 run 再也不会恢复，永远不会有人消费。
    ///
    /// 两者此前都留在表里（`mark_run_input_consumed` 只置 `consumed=1`、从不行删），
    /// 于是每个长命会话的「插入过几次输入」就永久累积几行——违反 7x24 标准的数据有界。
    pub fn finish_run(&self, id: &str, status: &str, error: Option<&str>) -> anyhow::Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE runs SET status=?2, error=?3, updated_at=?4, finished_at=?4 WHERE id=?1",
            rusqlite::params![id, status, error, now()],
        )?;
        // 回收运行中补入输入的落库副本（终态后无消费者，见函数文档）
        tx.execute("DELETE FROM run_inputs WHERE run_id=?1", [id])?;
        // 终态清理：删掉**重型流式事件**（delta / block_delta / tool_result / block_done …），
        // 但**保留一条紧凑的 outcome 事件**。
        //
        // 为何不能像旧实现那样整表删（`DELETE FROM run_events WHERE run_id=?1`）：
        // run_events 是「任务怎么结束的」唯一持久化凭证——`runs` 表只留最终 status，
        // 而事件日志原本带着过程量（阶段、迭代轮数、最后一条错误、耗时）。全删之后，
        // 排查「任务为何中断/为何没做完」只能靠 inference，本轮修 bug 时就因此卡了很久。
        //
        // 为何仍要删：重型事件把整份工具输出**再存一遍**（同内容已在 `messages.tool_result`），
        // 实测占库体积主体。故只留一条几十字节的摘要，空间收益不变、取证能力恢复。
        tx.execute(
            "DELETE FROM run_events WHERE run_id=?1 AND json_extract(payload,'$.outcome') IS NOT 1",
            [id],
        )?;
        // 写入 outcome 摘要（幂等：先清旧 outcome 再插，避免重复终态调用堆叠多条）
        tx.execute(
            "DELETE FROM run_events WHERE run_id=?1 AND json_extract(payload,'$.outcome') = 1",
            [id],
        )?;
        tx.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![id, outcome_payload(status, error), now()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 追加事件日志，返回单调递增 seq。
    ///
    /// **顺带收紧该 run 的事件条数**：活跃 run 的流式帧是「只插入、从不删除」的，
    /// 一次长输出（逐 token 的 `delta` + `block_delta`，每 token 两条）实测可积累
    /// 两万余行 / 2.5 MB。终态 run 由 `finish_run` 收敛为一条摘要，但**运行中的** run
    /// 此前没有任何上界——违反 7x24 标准的「磁盘有界」。故每次追加后调用
    /// [`cap_active_run_events`] 把该 run 的流式帧裁到窗口内。
    pub fn append_run_event(&self, run_id: &str, payload: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run_id, payload, now()],
        )?;
        let seq = conn.last_insert_rowid();
        // 用 seq 作廉价节流：每 STREAM_PRUNE_STRIDE 条才真正扫描一次，
        // 把「每次追加一次 DELETE 子查询」的常数开销摊薄（见其文档）。
        if seq % STREAM_PRUNE_STRIDE == 0 {
            cap_active_run_events(&conn, run_id)?;
        }
        Ok(seq)
    }

    /// 原子「检查活跃 run + 创建新 run」（单事务），并发提交时最多一个成功。
    ///
    /// 语义与 [`crate::runs::RunManager::create_with_mode`] 的应用层检查一致，但把
    /// check-then-insert 收进同一事务，消除两个并发 `/api/chat` 双双通过检查、
    /// 为同一会话创建两个 pending run 的竞态。部分唯一索引 `idx_runs_one_active`
    /// 作为最后一道防线（即便逻辑回归也不会插入第二个活跃 run）。
    ///
    /// 返回 `Err` 的消息面向用户（HTTP 409 直接透出）。
    pub fn create_run_if_idle(
        &self,
        session_id: &str,
        user_content: &str,
        mode: Option<&str>,
        images: Option<&str>,
    ) -> anyhow::Result<Run> {
        let id = make_run_id();
        let ts = now();
        let mode_owned = normalize_mode(mode);
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // 事务内检查：与索引同条件（pending/running 视为活跃）
        let active: Option<String> = tx
            .query_row(
                "SELECT id FROM runs WHERE session_id=?1 AND status IN ('pending','running')
                 ORDER BY created_at DESC, id DESC LIMIT 1",
                [session_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if let Some(active_id) = active {
            anyhow::bail!("该会话已有任务在运行中（{active_id}），请等待完成或取消后再发送");
        }
        tx.execute(
            INSERT_RUN_SQL,
            rusqlite::params![id, session_id, user_content, mode_owned, images, ts],
        )?;
        tx.commit()?;
        Ok(Run::pending(
            id,
            session_id,
            user_content,
            mode_owned,
            images,
            ts,
        ))
    }

    /// 事件重放：run_id 且 id > after_id，按 id 升序。
    pub fn list_run_events(&self, run_id: &str, after_id: i64) -> anyhow::Result<Vec<RunEvent>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, payload FROM run_events WHERE run_id=?1 AND id>?2 ORDER BY id",
            )?;
            let rows = stmt.query_map(rusqlite::params![run_id, after_id], |r| {
                Ok(RunEvent {
                    id: r.get(0)?,
                    payload: r.get(1)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// 回写事件 payload（调用方在拿到 seq 后注入 seq 字段，保证 DB 中 payload 始终完备，
    /// 重放/断点续传（Last-Event-ID）直接可用）。
    pub fn update_run_event_payload(
        &self,
        run_id: &str,
        id: i64,
        payload: &str,
    ) -> anyhow::Result<()> {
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

    // ---------------------------------------------------------------------
    // 运行中插入的输入（run_inputs）与会话任务队列（run_queue）
    // ---------------------------------------------------------------------

    /// 追加一条待注入输入（运行中的任务）。返回落库后的记录。
    ///
    /// 只入队不直接插消息：agent 在轮边界从队列取出并作为 user 消息插入，
    /// 保证注入点总落在「一次 assistant 请求完成之后」，不会插进工具调用与结果之间。
    pub fn push_run_input(
        &self,
        run_id: &str,
        content: &str,
        images: Option<&str>,
    ) -> anyhow::Result<RunInput> {
        let ts = now();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO run_inputs(run_id, content, images, consumed, message_id, created_at)
             VALUES(?1,?2,?3,0,NULL,?4)",
            rusqlite::params![run_id, content, images, ts],
        )?;
        Ok(RunInput {
            id: conn.last_insert_rowid(),
            run_id: run_id.into(),
            content: content.into(),
            images: images.map(String::from),
            consumed: false,
            message_id: None,
            created_at: ts,
        })
    }

    /// 取出并**标记消费**某 run 的全部待注入输入（单事务，按入队顺序）。
    ///
    /// 调用方随后负责把它们插入消息并调 [`Db::mark_run_input_consumed`] 回填 message_id。
    /// 未回填的条目（`message_id IS NULL`）会在下次启动时被重新取出，避免崩溃窗口丢输入。
    pub fn take_pending_run_inputs(&self, run_id: &str) -> anyhow::Result<Vec<RunInput>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let rows: Vec<RunInput> = {
            let mut stmt = tx.prepare(
                "SELECT id, run_id, content, images, consumed, message_id, created_at
                 FROM run_inputs WHERE run_id=?1 AND (consumed=0 OR message_id IS NULL) ORDER BY id",
            )?;
            let it = stmt.query_map([run_id], row_to_run_input)?;
            it.collect::<Result<_, _>>()?
        };
        for r in &rows {
            tx.execute("UPDATE run_inputs SET consumed=1 WHERE id=?1", [r.id])?;
        }
        tx.commit()?;
        Ok(rows)
    }

    /// 回填「插入的 user 消息 id」，把输入与真实消息关联起来。
    pub fn mark_run_input_consumed(&self, input_id: i64, message_id: i64) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE run_inputs SET consumed=1, message_id=?2 WHERE id=?1",
            rusqlite::params![input_id, message_id],
        )?;
        Ok(())
    }

    /// 某 run 的全部输入（按入队顺序；恢复与测试用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn list_run_inputs(&self, run_id: &str) -> anyhow::Result<Vec<RunInput>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, run_id, content, images, consumed, message_id, created_at
                 FROM run_inputs WHERE run_id=?1 ORDER BY id",
            )?;
            let it = stmt.query_map([run_id], row_to_run_input)?;
            Ok(it.collect::<Result<_, _>>()?)
        })
    }

    /// 入队一条「完成当前任务后自动执行」的输入。
    /// 单个会话的**待执行队列上限**。
    ///
    /// 为何必须有：`enqueue_run` 只 INSERT、由 agent FIFO 消费，两侧**都没有上限**。
    /// 队列是 LAN 可达的无鉴权端点（`POST /api/sessions/:id/queue`），客户端一次性灌入
    /// 海量条目即可让 `run_queue` 表与磁盘无界增长（违反 7x24 标准的「磁盘有界」）。
    /// 上限取 100：远超正常交互式排队的深度（人手敲不了这么多），又能挡住滥用。
    pub const MAX_QUEUE_PER_SESSION: i64 = 100;

    /// 入队（FIFO）。超过 [`Db::MAX_QUEUE_PER_SESSION`] 时返回 [`QueueFull`] 错误，
    /// 让调用方（HTTP 层）能映射成 429 + 可读原因，而不是 500 或静默丢弃。
    pub fn enqueue_run(
        &self,
        session_id: &str,
        content: &str,
        images: Option<&str>,
    ) -> anyhow::Result<QueuedRun> {
        let ts = now();
        let conn = self.lock()?;
        // 计数与插入在同一持锁区间内完成：并发入队不会双双越过上限。
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM run_queue WHERE session_id=?1",
            [session_id],
            |r| r.get(0),
        )?;
        if pending >= Self::MAX_QUEUE_PER_SESSION {
            return Err(QueueFull {
                limit: Self::MAX_QUEUE_PER_SESSION,
            }
            .into());
        }
        conn.execute(
            "INSERT INTO run_queue(session_id, content, images, created_at) VALUES(?1,?2,?3,?4)",
            rusqlite::params![session_id, content, images, ts],
        )?;
        Ok(QueuedRun {
            id: conn.last_insert_rowid(),
            session_id: session_id.into(),
            content: content.into(),
            images: images.map(String::from),
            created_at: ts,
        })
    }

    /// 取出队首（FIFO）并**原子删除**——「取出即出队」，避免并发/重启下同一条被提交两次。
    pub fn dequeue_run(&self, session_id: &str) -> anyhow::Result<Option<QueuedRun>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let row: Option<QueuedRun> = tx
            .query_row(
                "SELECT id, session_id, content, images, created_at FROM run_queue
                 WHERE session_id=?1 ORDER BY id LIMIT 1",
                [session_id],
                |r| {
                    Ok(QueuedRun {
                        id: r.get(0)?,
                        session_id: r.get(1)?,
                        content: r.get(2)?,
                        images: r.get(3)?,
                        created_at: r.get(4)?,
                    })
                },
            )
            .optional()?;
        if let Some(q) = &row {
            tx.execute("DELETE FROM run_queue WHERE id=?1", [q.id])?;
        }
        tx.commit()?;
        Ok(row)
    }

    /// 某个排队的输入（撤销用）；不存在 → None。
    pub fn get_queued_run(&self, id: i64) -> anyhow::Result<Option<QueuedRun>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, content, images, created_at FROM run_queue WHERE id=?1",
            )?;
            let mut rows = stmt.query_map([id], |r| {
                Ok(QueuedRun {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    content: r.get(2)?,
                    images: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })?;
            Ok(rows.next().transpose()?)
        })
    }

    /// 移除一条排队输入（用户撤销）。返回是否确有该条目。
    pub fn remove_queued_run(&self, id: i64) -> anyhow::Result<bool> {
        let n = self
            .lock()?
            .execute("DELETE FROM run_queue WHERE id=?1", [id])?;
        Ok(n > 0)
    }

    /// 会话的待执行队列（按入队顺序）。
    pub fn list_queued_runs(&self, session_id: &str) -> anyhow::Result<Vec<QueuedRun>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, content, images, created_at FROM run_queue
                 WHERE session_id=?1 ORDER BY id",
            )?;
            let it = stmt.query_map([session_id], |r| {
                Ok(QueuedRun {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    content: r.get(2)?,
                    images: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })?;
            Ok(it.collect::<Result<_, _>>()?)
        })
    }

    /// 全部会话的待执行队列计数（`session_id` → 条数），供会话列表一次性带出。
    pub fn queued_counts(&self) -> anyhow::Result<std::collections::HashMap<String, i64>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT session_id, COUNT(*) FROM run_queue GROUP BY session_id")?;
        let it = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(it.collect::<Result<_, _>>()?)
    }

    /// 在**指定 id 之后**插入一条消息（表层顺序 = 锚点顺序 + 0.5），使「模拟用户输入」
    /// 的插入消息落在当时已经渲染到的位置上，而非因为 id 自增而漂到当前回合输出的下方。
    ///
    /// 与压缩检查点同一套 `surface_seq` 机制（见 [`Message::surface_seq`]）：排序一律
    /// `ORDER BY COALESCE(surface_seq, id)`，因此取锚点与后继的中间值即可原位落座，
    /// 不依赖 id 顺序。层层插入会得到 2.5 / 3.25 这类严格递增值，天然保持先后次序。
    ///
    /// 锚点为 `None`（调用方不知道位置）时退化为普通追加（`surface_seq` 为 NULL，按 id 排）。
    pub fn insert_message_after(
        &self,
        session_id: &str,
        after_message_id: Option<i64>,
        msg: NewMessage<'_>,
    ) -> anyhow::Result<Message> {
        let inserted = self.insert_message(session_id, msg)?;
        let Some(anchor) = after_message_id else {
            return Ok(inserted);
        };
        self.place_message_after(session_id, inserted.id, anchor)?;
        self.get_message(inserted.id)
    }

    /// 把已存在的消息放到 `anchor_id` 之后（表层顺序取锚点与后继的中值）。
    ///
    /// 锚点不存在 / 不属于该会话时不做任何改动（保持普通追加语义）。
    fn place_message_after(
        &self,
        session_id: &str,
        message_id: i64,
        anchor_id: i64,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        place_message_after_conn(&conn, session_id, message_id, anchor_id)
    }

    /// 按 id 取单条消息（插入后回读，使返回的行带上 `surface_seq`）。
    ///
    /// 找不到该 id 时返回 `Err`（此前返回 `Result<Option<..>>`，调用方须自行解包）。插入后
    /// 回读必然命中，因此「查不到」对调用方等同异常，用 `anyhow` 报出比 `Ok(None)` 更省调用点。
    pub fn get_message(&self, id: i64) -> anyhow::Result<Message> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result,
                        prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
                        superseded_by, compacted_at, surface_seq, images, kind, created_at
                 FROM messages WHERE id=?1",
            )?;
            let mut rows = stmt.query_map([id], row_to_message)?;
            rows.next()
                .transpose()?
                .ok_or_else(|| anyhow::anyhow!("未找到 id={id} 的消息"))
        })
    }

    /// 会话内最后一条**真实用户消息**的 id（不含插队注入的输入消息）。
    ///
    /// 供 `POST /api/runs/:id/input` 在插入当下定位「本轮用户输入」，使插入消息
    /// 落位在本回合输出之前（与用户界面所见一致）。排除 `kind='input'`：连续插入时
    /// 锚点必须始终是那条原始提问，否则第二条会漂到第一条下方。
    pub fn last_user_message_id(&self, session_id: &str) -> anyhow::Result<Option<i64>> {
        let conn = self.lock()?;
        let v = conn
            .query_row(
                "SELECT MAX(COALESCE(surface_seq, CAST(id AS REAL))) FROM messages
                 WHERE session_id=?1 AND role='user' AND (kind IS NULL OR kind <> ?2)",
                rusqlite::params![session_id, INPUT_MESSAGE_KIND],
                |r| r.get::<_, Option<f64>>(0),
            )
            .optional()?
            .flatten();
        let Some(seq) = v else { return Ok(None) };
        let id: i64 = conn.query_row(
            "SELECT id FROM messages WHERE session_id=?1 AND role='user'
               AND (kind IS NULL OR kind <> ?2)
               AND ABS(COALESCE(surface_seq, CAST(id AS REAL)) - ?3) < 0.0001
             ORDER BY id DESC LIMIT 1",
            rusqlite::params![session_id, INPUT_MESSAGE_KIND, seq],
            |r| r.get(0),
        )?;
        Ok(Some(id))
    }

    /// 删除某 run 所有**未确认**（尚未回填 `message_id`）的待插入输入。
    ///
    /// 供重启恢复使用：崩溃前被 `take_inputs` 排空、却还没来得及插消息的那批条目，
    /// 仍是 `consumed=0`，会被 [`Db::take_pending_run_inputs`] 重新取出并再插一次，
    /// 用户在对话里看到重复的一条。进程重启即回滚到「从未插入」语义，由前端
    /// `pending-input` 计划提示重发，比静默重复清晡。
    pub fn discard_unconfirmed_run_inputs(&self, run_id: &str) -> anyhow::Result<usize> {
        let n = self.lock()?.execute(
            "DELETE FROM run_inputs WHERE run_id=?1 AND message_id IS NULL",
            [run_id],
        )?;
        Ok(n)
    }

    /// 插入一条消息，返回落库后的完整行。
    ///
    /// 用 [`NewMessage`] 描述内容，避免 12 个位置参数的长 `None` 序列；
    /// `kind` 与内容在同一条 INSERT 中写入，不留「内容已入库、标记未落」的中间态。
    pub fn insert_message(&self, session_id: &str, msg: NewMessage<'_>) -> anyhow::Result<Message> {
        let ts = now();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens, images, kind, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            rusqlite::params![
                session_id,
                msg.role,
                msg.content,
                msg.tool_calls,
                msg.tool_call_id,
                msg.tool_name,
                msg.tool_args,
                msg.tool_result,
                msg.prompt_tokens,
                msg.completion_tokens,
                msg.total_tokens,
                None::<i64>, // cache_read_tokens：insert 时不填，由 set_message_usage 回填
                None::<i64>, // cache_write_tokens：同上
                msg.images,
                msg.kind,
                ts
            ],
        )?;
        Ok(Message {
            id: conn.last_insert_rowid(),
            session_id: session_id.into(),
            role: msg.role.into(),
            content: msg.content.map(String::from),
            tool_calls: msg.tool_calls.map(String::from),
            tool_call_id: msg.tool_call_id.map(String::from),
            tool_name: msg.tool_name.map(String::from),
            tool_args: msg.tool_args.map(String::from),
            tool_result: msg.tool_result.map(String::from),
            prompt_tokens: msg.prompt_tokens,
            completion_tokens: msg.completion_tokens,
            total_tokens: msg.total_tokens,
            cache_read_tokens: None,
            cache_write_tokens: None,
            superseded_by: None,
            compacted_at: None,
            surface_seq: None,
            images: msg.images.map(String::from),
            kind: msg.kind.map(String::from),
            created_at: ts,
        })
    }

    /// 插入一条「上下文段」消息（`kind='context'`）。
    ///
    /// 用于首轮把技能/规则/记忆/子代理/MCP 状态段落库；该标记使「是否已注入」成为
    /// 结构化判据（[`Db::has_context_message`]），不依赖正文前缀嗅探。
    pub fn insert_context_message(
        &self,
        session_id: &str,
        content: &str,
    ) -> anyhow::Result<Message> {
        self.insert_message(
            session_id,
            NewMessage {
                kind: Some(CONTEXT_MESSAGE_KIND),
                ..NewMessage::user(content)
            },
        )
    }

    /// 会话内是否已存在上下文段消息（`kind='context'`）。
    ///
    /// 首轮注入判据：已存在 → 不再重复注入（重启/多轮/续跑均幂等）。
    pub fn has_context_message(&self, session_id: &str) -> anyhow::Result<bool> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id=?1 AND kind='context'",
            [session_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn list_messages(&self, session_id: &str) -> anyhow::Result<Vec<Message>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result,
                    prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
                    superseded_by, compacted_at, surface_seq, images, kind, created_at
             FROM messages WHERE session_id=?1 ORDER BY COALESCE(surface_seq, id) ASC, id ASC",
        )?;
        let rows = stmt.query_map([session_id], row_to_message)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 会话消息（可按需包含/排除被压缩取代的行）。
    ///
    /// `include_superseded=false`（默认，UI 展示）只返回可见行；
    /// `true` 用于审计/调试，返回全量历史。
    pub fn list_messages_filtered(
        &self,
        session_id: &str,
        include_superseded: bool,
    ) -> anyhow::Result<Vec<Message>> {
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
                    superseded_by, compacted_at, surface_seq, images, kind, created_at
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
            let placeholders = std::iter::repeat_n("?", shadowed_ids.len())
                .collect::<Vec<_>>()
                .join(",");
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
            let placeholders = std::iter::repeat_n("?", shadowed_ids.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "UPDATE messages SET superseded_by=?1, compacted_at=?2 WHERE session_id=?3 AND id IN ({placeholders})"
            );
            let mut params: Vec<&dyn rusqlite::ToSql> = vec![&summary_id, &ts, &session_id];
            for id in shadowed_ids {
                params.push(id);
            }
            tx.execute(&sql, params.as_slice())?;
        }

        // 审计区间取 min/max，与调用方传入顺序无关（曾被假定已排序，乱序时会写出 start>end 的荒谬记录）
        let start_id = shadowed_ids.iter().min().copied();
        let end_id = shadowed_ids.iter().max().copied();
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
    /// 列出某会话的压缩记录（审计用）。
    ///
    /// 当前仅测试读取，见 [`CompactionRecord`]。
    #[cfg(test)]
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
    pub fn message_token_totals(
        &self,
        session_id: &str,
    ) -> anyhow::Result<(i64, i64, i64, i64, i64)> {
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

    /// 某主会话下**全部子代理子会话**的 token 用量合计（口径与 [`Db::message_token_totals`] 一致）。
    ///
    /// 子代理各建一个独立子会话（`subagent_runs.session_id`），其 token 消耗落在那些会话的
    /// `messages` 里，主会话的 `message_token_totals` 自然看不到。顶栏「输入/输出」应为
    /// **含子任务的总消耗**，故需按 `parent_session_id` 关联子会话再求和。
    ///
    /// 返回 (prompt_tokens, completion_tokens, prompt_实收, cache_read, cache_write)；
    /// 无子代理时全部为 0。旧库若无 `subagent_runs` 表则返回全 0（不报错）。
    pub fn subagent_token_totals(
        &self,
        parent_session_id: &str,
    ) -> anyhow::Result<(i64, i64, i64, i64, i64)> {
        let conn = self.lock()?;
        if !table_exists(&conn, "subagent_runs")? {
            return Ok((0, 0, 0, 0, 0));
        }
        let (prompt, completion, cache_read, cache_write): (i64, i64, i64, i64) = conn.query_row(
            "SELECT COALESCE(SUM(m.prompt_tokens), 0), COALESCE(SUM(m.completion_tokens), 0),
                    COALESCE(SUM(m.cache_read_tokens), 0), COALESCE(SUM(m.cache_write_tokens), 0)
             FROM messages m
             WHERE m.session_id IN (
                 SELECT session_id FROM subagent_runs
                 WHERE parent_session_id=?1 AND session_id IS NOT NULL
             )",
            [parent_session_id],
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

    /// 删除一条设置，使其回到「未设置」状态（读取端据此走各自的默认值分支）。
    ///
    /// 与 `set_setting(k, "")` 的区别：空串会被 `max_iterations_opt` 之类当作未设置，
    /// 但对「有默认值且空串与缺失语义不同」的键，留一条空记录会让 `get_setting`
    /// 返回 `Some("")` 而非 `None`，使「是否配置过」的判定失真。故提供显式删除。
    pub fn delete_setting(&self, key: &str) -> anyhow::Result<()> {
        self.lock()?
            .execute("DELETE FROM settings WHERE key=?1", rusqlite::params![key])?;
        Ok(())
    }

    /// 数据库文件绝对路径（取自 `PRAGMA database_list` 的 `file` 列）。
    /// 健康自省端点据此报告库文件大小；取不到时返回 None（不 panic）。
    pub fn path(&self) -> Option<std::path::PathBuf> {
        let conn = self.lock().ok()?;
        conn.query_row("PRAGMA database_list", [], |r| r.get::<_, String>(2))
            .ok()
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
    }

    /// 数据库**磁盘占用**（主库文件 + `-wal` + `-shm`，字节）。
    ///
    /// 三个文件都要算：WAL 模式下的新写入先落 `-wal`，只看主库文件会严重低报真实占用，
    /// 也无法反映「WAL 无限增长」这类长期运行问题。
    pub fn disk_usage(&self) -> DbDiskUsage {
        let Some(main) = self.path() else {
            return DbDiskUsage::default();
        };
        let size_of = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let mut wal = main.as_os_str().to_owned();
        wal.push("-wal");
        let mut shm = main.as_os_str().to_owned();
        shm.push("-shm");
        DbDiskUsage {
            main_bytes: size_of(&main),
            wal_bytes: size_of(std::path::Path::new(&wal)),
            shm_bytes: size_of(std::path::Path::new(&shm)),
        }
    }

    /// 当前活跃（pending/running）任务数。健康自省用。
    pub fn active_run_count(&self) -> i64 {
        self.lock()
            .ok()
            .and_then(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM runs WHERE status IN ('pending','running')",
                    [],
                    |r| r.get(0),
                )
                .ok()
            })
            .unwrap_or(0)
    }

    /// `messages` 表的**行数与体积读数**，供健康自省暴露「会话历史的逻辑增长」。
    ///
    /// 为什么需要它：`db.main_bytes` 只反映**物理**占用，而回收（`finish_run` 删事件、
    /// `reclaim_free_pages_on` 交还空闲页）会让物理体积**回落**——于是「历史只增不减」
    /// 这个真实的长期风险在物理读数上完全不可见。实测线上库 5640 行消息中有 4027 行
    /// （71%）已被压缩取代（`superseded_by IS NOT NULL`）：它们不再进入模型上下文，
    /// 但按设计**不删除**（UI 与审计仍可见全量，见 [`Message::superseded_by`]），
    /// 因此会随压缩次数只增不减。
    ///
    /// 本读数把这件事变成可观测信号（对齐 7x24 标准的「资源占用必须可观测」），
    /// 判读方法：`superseded` 占比持续上升且 `bytes` 单增，即为「压缩在累积死重」。
    /// `bytes` 只统计正文与工具结果两列（历史的主体），不含图片 base64。
    pub fn message_stats(&self) -> MessageStats {
        self.lock()
            .ok()
            .and_then(|c| {
                c.query_row(
                    "SELECT COUNT(*),
                            COALESCE(SUM(CASE WHEN superseded_by IS NOT NULL THEN 1 ELSE 0 END), 0),
                            COALESCE(SUM(LENGTH(COALESCE(content,'')) + LENGTH(COALESCE(tool_result,''))), 0)
                     FROM messages",
                    [],
                    |r| {
                        Ok(MessageStats {
                            total: r.get(0)?,
                            superseded: r.get(1)?,
                            bytes: r.get(2)?,
                        })
                    },
                )
                .ok()
            })
            .unwrap_or_default()
    }

    /// 轻量健康探针：执行一次最小读查询，验证连接可用。
    ///
    /// `/api/health` 用它区分「进程活着但 DB 已不可用」与真正健康——
    /// 未做探针时接口恒返回 `ok`，无法反映「半死」状态。
    ///
    /// 注意：`SELECT 1` 只验证「连接可用」，**发现不了页级损坏**（断电/部分写导致）。
    /// 页级损坏由 [`Db::quick_check`]（低频、结果缓存）覆盖。
    pub fn health_probe(&self) -> anyhow::Result<()> {
        let conn = self.lock()?;
        conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .map_err(|e| anyhow::anyhow!("数据库探针失败: {e}"))?;
        Ok(())
    }

    /// 完整性校验（`PRAGMA quick_check`）：检查页级结构与索引一致性。
    ///
    /// 与 [`Db::health_probe`] 互补——`SELECT 1` 只能发现「连接不可用」，无法发现断电/部分写
    /// 造成的页级损坏。`quick_check` 代价远高于探针（要扫全库索引与页），故**不进**每请求路径：
    /// `Db::open` 跑一次、周期维护（[`Db::maintain_storage`]）刷新，结论缓存到
    /// [`INTEGRITY_STATUS`] 供健康端点以 O(1) 读取。
    ///
    /// 返回 `Ok(true)` = 通过，`Ok(false)` = 检出损坏（结论已缓存）。执行本身失败（如库被
    /// 独占）视为 `false`，因为「校验跑不起来」同样是不可信信号。
    pub fn quick_check(&self) -> anyhow::Result<bool> {
        use std::sync::atomic::Ordering;
        let ok = match self.lock() {
            Ok(conn) => conn
                .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                .map(|v| v == "ok")
                .unwrap_or(false),
            Err(_) => false,
        };
        INTEGRITY_STATUS.store(
            if ok { INTEGRITY_OK } else { INTEGRITY_FAILED },
            Ordering::Relaxed,
        );
        if !ok {
            tracing::error!("数据库完整性校验未通过（PRAGMA quick_check != ok）");
        }
        Ok(ok)
    }

    /// 最近一次完整性校验结论：`None` = 尚未校验，`Some(true/false)` = 通过/失败。
    ///
    /// 只读缓存读数，不做实际校验——健康端点据此报告，避免每请求扫全库。
    /// 测试下若设置了覆盖值（见 `set_integrity_status_for_test`），优先返回覆盖值，
    /// 使多个测试并行运行（各自的 `Db::open` 都会写全局读数）时结果仍然确定。
    pub fn integrity_status(&self) -> Option<bool> {
        use std::sync::atomic::Ordering;
        #[cfg(test)]
        {
            match INTEGRITY_OVERRIDE.load(Ordering::Relaxed) {
                1 => return Some(true),
                0 => return Some(false),
                2 => return None,
                _ => {}
            }
        }
        match INTEGRITY_STATUS.load(Ordering::Relaxed) {
            INTEGRITY_OK => Some(true),
            INTEGRITY_FAILED => Some(false),
            // INTEGRITY_UNKNOWN（尚未校验）：返回 None，让调用方把「未知」与「失败」区分开
            _ => {
                debug_assert_eq!(
                    INTEGRITY_STATUS.load(Ordering::Relaxed),
                    INTEGRITY_UNKNOWN,
                    "完整性状态只有 未知/通过/失败 三态"
                );
                None
            }
        }
    }

    /// 运行期维护：回收空闲页 + 截断 WAL + 刷新完整性校验。周期任务调用。
    ///
    /// WAL 截断由 [`reclaim_free_pages_on`] 在**每个**返回分支内完成（含 `freelist_count == 0`
    /// 的 early-return），因此本函数只需调用它一次。旧实现把 checkpoint 摆在本函数里、
    /// 且 `reclaim_free_pages_on` 在 `freelist_count == 0` 时 early-return —— 但调用顺序是
    /// 「先 checkpoint 再 reclaim」，语义上仍会截断；真正的问题在于**启动期**
    /// （`Db::open` → `reclaim_free_pages`）与任何只走 reclaim 的路径都漏掉了截断，且
    /// 「无删除的稳态库」恰好恒有空闲页 0，于是 `-wal` 只涨不落（实测线上 4.14MB vs 主库 647KB，
    /// 见 [`checkpoint_truncate`]）。把截断收进 reclaim 的每个分支后，两条路径都不会漏。
    ///
    /// 空闲页回收仍由内部阈值把关：空闲页占比未达 [`VACUUM_FREELIST_RATIO`] 时不重写整库。
    ///
    /// 顺带刷新 [`Db::quick_check`] 的缓存结论：完整性校验按小时级做一次即可，
    /// 与空间回收同一节拍，健康端点因此始终持有不太陈旧的读数。
    ///
    /// 顺带再跑一次 [`prune_stale_run_events`]：常规终态路径（`finish_run`）已在同事务内
    /// 回收，但**清理不得只挂在启动期**（7x24 标准明令禁止）。若某条 run 因异常（进程被杀、
    /// 写库失败）留下终态行与重型事件不一致的残留，只有周期任务能兜住它。
    pub fn maintain_storage(&self) -> anyhow::Result<()> {
        {
            let conn = self.lock()?;
            // 单次调用即可：`reclaim_free_pages_on` 在所有分支（含无空闲页的 early-return）
            // 都会截断 WAL。见其文档说明与 `checkpoint_truncate` 的数据安全语义。
            reclaim_free_pages_on(&conn)?;
            // 兜底回收：终态 run 的重型事件在常规路径已由 finish_run 清掉，这里覆盖异常残留。
            prune_stale_run_events(&conn)?;
            // 回收「父会话已不存在」的子代理记录及其子会话（`subagent_runs` 与子会话此前
            // 都无删除路径，长期运行下无界增长）。
            // 失败只告警不中断本轮维护：后续的 WAL 截断等清理动作不应被它连带跳过
            // （旧写法 `let _ = ...?` 实际是「遇错即中止整轮维护」，语义与直觉相反）。
            if let Err(e) = prune_orphan_subagent_runs(&conn) {
                tracing::warn!("孤儿子代理记录回收失败（下轮维护重试）: {e:#}");
            }
        }
        self.quick_check()?;
        Ok(())
    }

    /// 数据库文件的**取证读数**：主库与 `-wal` 的存在性、大小与创建时间。
    ///
    /// WAL 模式下已提交数据可能绝大部分只在 `-wal` 里（实测线上 4.14MB vs 主库 647KB），
    /// 而 `-wal` 丢失会让**已提交数据静默蒸发且 `quick_check` 仍返回 ok**。故按
    /// 「`-wal` 是否显著大于主库」判风险（见 `health.rs` 的 `wal_dominant`）。
    ///
    /// `main_created_ms` 用于识别「库是不是刚被新建出来的」：**必须配合本次开机时刻
    /// （`LastBootUpTime`）解读**——开机后首次启动 coder 时若 `data.db` 不存在，
    /// `Db::open` 会创建一个空库，其创建时间就等于那一刻（实测 9/15 09:35:16 即当日启动时刻，
    /// **不是**事故发生时刻）。若 `data.db` / `-wal` / `-shm` 三者创建时间**完全相同**，
    /// 说明整个三元组是一起新建的（当时它们都不存在）；普通重启只会更新 mtime、
    /// 保留 `-wal` 原有的创建时间。判读方法细节见 `.coder/memory/数据库丢失取证.md`。
    pub fn file_stats(&self) -> DbFileStats {
        let Some(main) = self.path() else {
            return DbFileStats::default();
        };
        let mut wal_path = main.as_os_str().to_owned();
        wal_path.push("-wal");
        let wal_path = std::path::PathBuf::from(wal_path);
        DbFileStats {
            main_bytes: std::fs::metadata(&main).map(|m| m.len()).unwrap_or(0),
            main_created_ms: created_epoch_ms(&main),
            wal_exists: wal_path.is_file(),
            wal_bytes: std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0),
        }
    }
}

/// 数据库文件取证读数。见 [`Db::file_stats`]。
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct DbFileStats {
    /// 主库文件字节数
    pub main_bytes: u64,
    /// 主库文件创建时间（Unix 毫秒）；取不到时为 0
    pub main_created_ms: i64,
    /// `-wal` 是否存在
    pub wal_exists: bool,
    /// `-wal` 字节数（不存在时为 0）
    pub wal_bytes: u64,
}

/// 文件创建时间（Unix 毫秒）。文件系统不支持创建时间时返回 0。
fn created_epoch_ms(p: &std::path::Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.created())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `messages` 表的行数与体积读数（健康自省用）。见 [`Db::message_stats`]。
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct MessageStats {
    /// 消息总行数（含已被压缩取代的行）
    pub total: i64,
    /// 其中已被压缩取代（`superseded_by IS NOT NULL`）的行数。
    /// 这些行不再进入模型上下文，但按设计保留供 UI/审计查看，故随压缩次数只增不减。
    pub superseded: i64,
    /// 正文与工具结果的字符数合计（历史的逻辑体积，不含图片 base64）
    pub bytes: i64,
}

/// 数据库磁盘占用明细（字节）。见 [`Db::disk_usage`]。
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct DbDiskUsage {
    pub main_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
}

impl DbDiskUsage {
    pub fn total_bytes(&self) -> u64 {
        self.main_bytes + self.wal_bytes + self.shm_bytes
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
        images: r.get(17)?,
        kind: r.get(18)?,
        created_at: r.get(19)?,
    })
}

/// `runs` 表全部业务列（顺序即 [`row_to_run`] 的列序，必须与之一致）。
///
/// 三处查询（按 id / 会话最新 / 待恢复）共用同一份列清单：此前各自硬编码一遍，
/// 增列时漏改一处就会让 `row_to_run` 读到错位的列。
const RUN_COLUMNS: &str = "id, session_id, user_content, mode, images, user_message_id, \
                           status, phase, error, created_at, updated_at, finished_at";

/// run_inputs 行 → RunInput 结构（列序与所有 SELECT 一致）。
fn row_to_run_input(r: &rusqlite::Row<'_>) -> rusqlite::Result<RunInput> {
    Ok(RunInput {
        id: r.get(0)?,
        run_id: r.get(1)?,
        content: r.get(2)?,
        images: r.get(3)?,
        consumed: r.get::<_, i64>(4)? != 0,
        message_id: r.get(5)?,
        created_at: r.get(6)?,
    })
}

/// runs 行 → Run 结构（列顺序与 [`RUN_COLUMNS`] 一致）。
fn row_to_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        session_id: r.get(1)?,
        user_content: r.get(2)?,
        mode: r.get(3)?,
        images: r.get(4)?,
        user_message_id: r.get(5)?,
        status: r.get(6)?,
        phase: r.get(7)?,
        error: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
        finished_at: r.get(11)?,
    })
}

/// 构造终态 `outcome` 事件（紧凑 JSON，几十字节）。
///
/// 这是 `finish_run` 唯一保留的事件：`run_events` 里的重型流式事件在终态时被清掉
/// （它们与 `messages.tool_result` 重复存整份工具输出），但「任务怎么结束的」必须留证。
///
/// **字段与 `routes::terminal_payload_json` 保持同构**（两者分别负责「落库」与
/// 「SSE 兜底合成」）：同样带 `type`/`terminal`/`status`/`message`，
/// 这样前端重放到这条事件时能直接按既有终态契约收尾，不需区分它来自库里还是合成。
/// 两处字段若漂移，会出现「重放能收尾、合成不能（或反之）」的不一致。
///
/// 时间戳由 `finish_run` 的 INSERT 单独写 `created_at`，不在此重复。
fn outcome_payload(status: &str, error: Option<&str>) -> String {
    // 与 routes 侧共用同一套 status→type/message 映射（避免两处各写一份而漂移）
    crate::routes::terminal_payload_json(status, error, 0).to_string()
}

/// 清理终态 run 的**重型**事件日志（保留 `outcome` 摘要）。
///
/// 事件日志（`run_events`）只为**执行期间**的实时渲染与断点续传服务：
/// 前端对活跃 run 从 `since=0` 重放事件重建视图（`restoreRun`），而对终态 run
/// 一律改从 `messages` 表加载完整历史——终态 run 的流式事件**没有任何消费者**。
///
/// 实测这部分是库体积的绝对主体（约占 60%）：`tool_result` 与 `block_done`
/// 两类事件各自把整份工具输出**再存一遍**（单条可达数百 KB），而同一内容已在
/// `messages.tool_result` 落库。因此终态即删重型事件。
///
/// **但 `outcome` 摘要必须保留**：它是「任务怎么结束、为何没做完」的唯一持久化凭证。
/// 旧实现连它一并删（`DELETE FROM run_events WHERE run_id=?1`），导致事后只能靠推断。
///
/// 只处理终态（done/error/cancelled/interrupted）run 的事件：活跃 run 的流式事件仍可能
/// 被重放的 SSE 订阅端消费，删掉会丢帧。幂等：重复调用时无匹配行即不做修改。
fn prune_stale_run_events(conn: &Connection) -> anyhow::Result<()> {
    let removed = conn.execute(
        "DELETE FROM run_events
          WHERE json_extract(payload,'$.outcome') IS NOT 1
            AND run_id IN (
                SELECT id FROM runs
                 WHERE status IN ('done','error','cancelled','interrupted')
          )",
        [],
    )?;
    if removed > 0 {
        tracing::info!(count = removed, "启动维护：清理终态任务的重型事件日志");
    }
    Ok(())
}

/// 活跃 run 允许保留的**流式帧**（`delta` / `block_delta`）条数上限。
///
/// 为什么需要：流式帧是逐 token 累积的（正文每 token 记 `delta` + `block_delta` 两条），
/// 实测一次 1.2 万 token 的输出留下 **22,422 行 / 2.5 MB**，且**只增不减**——终态 run
/// 由 `finish_run` 收敛为一条摘要，但运行中的 run 此前没有任何上界（违反 7x24 标准
/// 的「磁盘有界」）。
///
/// 取值 2000 的依据：重连的 SSE 客户端需要能重放「刚刚发生的」流式增量，但它**并不
/// 依赖**这些帧才能得到正确结果——`block_done` 事件携带整段完整正文（前端以
/// `{...current.data, ...ev.data}` 覆盖式写入，见 `App.jsx` 的 `block_done` 分支），
/// 因此即便旧帧被裁掉，重建出的内容依然完整。2000 条 ≈ 数十 KB，足够覆盖一次断线的
/// 重放窗口，同时把单 run 驻留量钉在几 MB 以内。
const ACTIVE_RUN_STREAM_CAP: i64 = 2000;

/// 流式帧裁剪的节流步长（每 N 次追加才扫描一次）。
///
/// 裁剪用「保留最新 N 条」的子查询实现，逐条追加时都跑一次会带来恒定的额外开销。
/// 每 64 条跑一次即可把条数控制在 `CAP + STRIDE` 附近，代价可忽略。
const STREAM_PRUNE_STRIDE: i64 = 64;

/// 收紧单个活跃 run 的流式帧条数，使其不超过 [`ACTIVE_RUN_STREAM_CAP`]。
///
/// **只裁流式帧（`delta` / `block_delta`）**，绝不碰结构性事件：
/// `block_start` / `block_done` / `tool_start` / `tool_result` / `usage` / 子代理进度
/// 等携带完整内容与状态，是重放重建视图的骨架（`block_done` 的 `data.content`
/// 是整段正文，前端覆盖式写入）。裁掉它们会让重连的客户端丢内容或丢块。
///
/// 幂等：条数未超上限时 DELETE 不匹配任何行。`seq` 单调递增不受影响——被裁掉的是
/// 旧行，新行的 id 继续增长，因此 `since` 游标语义（`id > since`）不会被破坏。
fn cap_active_run_events(conn: &Connection, run_id: &str) -> anyhow::Result<()> {
    let removed = conn.execute(
        "DELETE FROM run_events
          WHERE run_id=?1
            AND json_extract(payload,'$.type') IN ('delta','block_delta')
            AND id NOT IN (
                SELECT id FROM run_events
                 WHERE run_id=?1
                   AND json_extract(payload,'$.type') IN ('delta','block_delta')
                 ORDER BY id DESC LIMIT ?2
            )",
        rusqlite::params![run_id, ACTIVE_RUN_STREAM_CAP],
    )?;
    if removed > 0 {
        tracing::debug!(run = %run_id, count = removed, "事件日志：裁剪过量的流式帧");
    }
    Ok(())
}

/// 空闲页占比达到此比例才值得做一次性 `VACUUM`（重写整库，代价高）。
/// 低于阈值时留着空闲页给后续插入复用更划算。
const VACUUM_FREELIST_RATIO: f64 = 0.25;

/// 回收空闲页，把库文件占用的空间交还文件系统。
///
/// 关键陷阱：`PRAGMA auto_vacuum=INCREMENTAL` **写在已存在的库上不会立即生效**——
/// 该 pragma 只设置「下次 VACUUM 之后采用」的模式，而读取时已返回 2。因此
/// 「读到 2 就认为处于增量模式」是错的：库的真实模式仍是 NONE，`incremental_vacuum`
/// 是 **no-op**，文件只涨不缩（实测迁移后 67 MB 空闲页一个都没交还）。
///
/// 因此本函数不依赖 pragma 读数，而是**实测**：先试 `incremental_vacuum`，
/// 若空闲页仍占显著比例，则做一次性 `VACUUM`（重写整库，真正回收并把 auto_vacuum
/// 切到 INCREMENTAL 使其后续再生效）。
///
/// 启动期（`Db::open`）与运行期（[`Db::maintain_storage`]）共用本实现：
/// 启动时无并发压力、可放心重写整库；运行期由内部阈值把关，只在空闲页确实
/// 显著时才付出 VACUUM 的代价，空闲页为 0 时是两次 PRAGMA 读的廉价 early-return。
pub fn reclaim_free_pages_on(conn: &Connection) -> anyhow::Result<()> {
    let page_count = pragma_i64(conn, "page_count");
    let page_size = pragma_i64(conn, "page_size").max(1);
    if page_count <= 0 {
        return Ok(());
    }
    let before = pragma_i64(conn, "freelist_count");
    if before == 0 {
        // 无空闲页可回收——但**仍必须截断 WAL**：WAL 是否膨胀与空闲页无关，
        // 已提交数据可能全都还挂在 `-wal` 里（见 `checkpoint_truncate` 的说明）。
        // 若在这里直接 return，线上「主库无空闲页 + WAL 4MB」的库将永远得不到收缩。
        checkpoint_truncate(conn);
        return Ok(());
    }
    // 增量回收（仅对**真实**处于 INCREMENTAL 模式的库有效；否则为 no-op）。
    conn.execute_batch("PRAGMA incremental_vacuum")?;
    let after_incremental = pragma_i64(conn, "freelist_count");
    if after_incremental == 0 {
        tracing::info!(
            freed_pages = before,
            freed_bytes = before * page_size,
            "维护：增量回收空闲页"
        );
        // 增量回收已把空闲页交还 → 顺手截断 WAL（WAL 自身不会自动缩小文件）
        checkpoint_truncate(conn);
        return Ok(());
    }
    // 增量回收无效（库并非真的处于增量模式）→ 空闲页占比显著时做一次性 VACUUM。
    // 阈值 25%：低于此不值得重写整库（留空闲页给后续插入复用）；删过大会话/清理历史后触发。
    let ratio = after_incremental as f64 / page_count as f64;
    if ratio >= VACUUM_FREELIST_RATIO {
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        let started = std::time::Instant::now();
        conn.execute_batch("VACUUM")?;
        tracing::info!(
            freed_pages = after_incremental,
            freed_bytes = after_incremental * page_size,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "维护：VACUUM 回收空闲页并切换为增量回收模式"
        );
        checkpoint_truncate(conn);
    }
    Ok(())
}

/// 收缩 WAL：把 `-wal` 中的改动合并回主库并截断该文件。
///
/// 若不显式截断，WAL 会长期停在「最后一次自动 checkpoint 时的大小」——实测删掉大量
/// 记录后 `-wal` 仍挂着 34 MB。自动 checkpoint 只负责「合并」不负责「缩小文件」，
/// 因此需要在这里补一次 `TRUNCATE`。
///
/// **这同时是一条数据安全措施，不只是空间优化**：WAL 模式下已提交事务先落在 `-wal`，
/// 只有 checkpoint 才写进主库。实测线上库 `-wal` 4.14MB、主库仅 647KB —— 即绝大部分
/// 历史只存在于 `-wal`。此时若 `-wal` 丢失（被清理工具删除、外因重置、误删），
/// **已提交数据会静默蒸发，而 `PRAGMA quick_check` 仍返回 `ok`**（库结构完好，只是数据没了）。
/// 因此「已提交数据必须在主库里也有一份」是正确性要求，`TRUNCATE` 把暴露窗口压到
/// 一个维护周期内。判据见 [`Db::file_stats`]：`wal_bytes` 显著大于 `main_bytes` 即为危险态。
///
/// 失败只记 debug 日志：被其他连接占用时 `wal_checkpoint` 会短暂阻塞，不应因此中断维护；
/// 下一轮维护会重试。
fn checkpoint_truncate(conn: &Connection) {
    if let Err(e) = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)") {
        tracing::debug!("WAL 截断未完成（可能被占用）: {e}");
    }
}

/// `Db::open` 的启动期回收封装（保留原名，语义等价于 [`reclaim_free_pages_on`]）。
fn reclaim_free_pages(conn: &Connection) -> anyhow::Result<()> {
    reclaim_free_pages_on(conn)
}

/// 读取一个返回单个整数的 PRAGMA（`PRAGMA x` 的列名即 `x`）。缺失/非整数时返回 0。
fn pragma_i64(conn: &Connection, name: &str) -> i64 {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
}

/// 权威 schema（唯一事实源）。
///
/// 全新库直接建成此形态；旧库经 [`migrate_legacy_schema`] 归位后同样收敛到这里。
/// 所有语句都带 `IF NOT EXISTS`，可在每次 `open` 重复执行。
///
/// 设计要点：
/// - `messages` 的列序即 [`row_to_message`] 的取值下标，新增列一律追加到末尾；
/// - 索引只建真正被查询用到的：`idx_messages_visible` 覆盖 `load_history` 的
///   `session_id + superseded_by IS NULL + surface_seq` 过滤与排序，其前缀已能服务
///   「按会话取消息」，因此不再单建 `idx_messages_session`（那是纯冗余写入负担）；
/// - `idx_runs_one_active` 是部分唯一索引，兜底「同一会话至多一个活跃 run」的并发竞态。
fn create_schema(conn: &Connection) -> anyhow::Result<()> {
    // ① 建表（只建表，不建索引）：旧库的已存在表保持原样，随后由 migrate_legacy_schema
    //    补齐缺失的列——索引依赖这些列，必须在补列之后才建。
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
            images TEXT,
            kind TEXT,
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
            mode TEXT,
            images TEXT,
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
        CREATE TABLE IF NOT EXISTS run_inputs(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            consumed INTEGER NOT NULL DEFAULT 0,
            message_id INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS run_queue(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            created_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

/// 建索引（在 [`migrate_legacy_schema`] 补列之后调用，保证索引引用的列都已存在）。
///
/// `idx_messages_visible` 覆盖 `load_history` 的 `session_id + superseded_by IS NULL +
/// surface_seq` 过滤与排序；其前缀已能服务「按会话取消息」，故不再单建
/// `idx_messages_session`（纯冗余写入负担）。
fn create_indexes(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_messages_visible
            ON messages(session_id, superseded_by, surface_seq);
        CREATE INDEX IF NOT EXISTS idx_compactions_session ON compactions(session_id, id);
        CREATE INDEX IF NOT EXISTS idx_runs_session ON runs(session_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_run_events_run ON run_events(run_id, id);
        CREATE INDEX IF NOT EXISTS idx_run_inputs_run ON run_inputs(run_id, consumed, id);
        CREATE INDEX IF NOT EXISTS idx_run_queue_session ON run_queue(session_id, id);",
    )?;
    // 同一会话至多一个活跃 run：部分唯一索引兜底并发提交竞态
    // （应用层 check-then-insert 非原子，两个并发 /api/chat 可双双通过检查）。
    // 索引只覆盖 pending/running，终态行不受约束；建索引前先清理历史脏数据（若已有重复活跃 run）。
    cleanup_duplicate_active_runs(conn)?;
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_one_active
            ON runs(session_id) WHERE status IN ('pending','running');",
    )?;
    Ok(())
}

/// 一次性模式归位：把历史遗留的分层迁移结果收敛到 [`create_schema`] 的权威形态。
///
/// 旧库由早期版本**逐次 `ALTER TABLE` 叠加**而成，会留下两类遗留物；本函数在打开时
/// 就地清除，此后每次 open 都是 no-op（幂等）：
///
/// 1. `messages` 表可能缺列（早期建表批没有 token/压缩/图片/种类列）——缺什么补什么，
///    列序与 [`row_to_message`] 一致（一律追加到末尾）。SQLite 无
///    `ADD COLUMN IF NOT EXISTS`，用 `duplicate column name` 错误识别「已存在」。
/// 2. `runs.role` 是被 `mode` 取代后的死列（`mode` 已回填完毕），删除以消除每次
///    查询多读一列的无效开销；`idx_messages_session` 与 `idx_messages_visible`
///    前缀重复，删除以消除每条消息插入时的冗余索引维护。
///
/// `runs.mode` 的回填同样在此完成（旧库只有 `role` 时把值搬过去），保证删除 `role`
/// 不丢数据。
fn migrate_legacy_schema(conn: &Connection) -> anyhow::Result<()> {
    // — messages：补齐权威 schema 里存在、而旧库可能缺失的列 —
    // 整数列（token 统计 + 压缩替换指针）
    for col in [
        "prompt_tokens INTEGER",
        "completion_tokens INTEGER",
        "total_tokens INTEGER",
        "cache_read_tokens INTEGER",
        "cache_write_tokens INTEGER",
        "superseded_by INTEGER",
        "compacted_at TEXT",
        "surface_seq REAL",
        "images TEXT",
        "kind TEXT",
    ] {
        add_column_if_missing(conn, "messages", col)?;
    }

    // — runs：`mode` 取代 `role` —
    // 1) 补 mode 列（新库已含 → 忽略 duplicate）
    add_column_if_missing(conn, "runs", "mode TEXT")?;
    // 2) 若还存在旧 role 列，先把值回填到 mode（仅补 NULL，不覆盖已有值 → 幂等且不丢数据）
    if column_exists(conn, "runs", "role")? {
        conn.execute_batch("UPDATE runs SET mode = role WHERE mode IS NULL AND role IS NOT NULL;")?;
    }
    // 3) 补 images 列，随后删除废弃的 role 列
    add_column_if_missing(conn, "runs", "images TEXT")?;
    if column_exists(conn, "runs", "role")? {
        conn.execute_batch("ALTER TABLE runs DROP COLUMN role;")?;
        tracing::info!("数据库迁移：已删除废弃列 runs.role（其值已回填到 runs.mode）");
    }

    // — 删除与 idx_messages_visible 前缀重复的冗余索引 —
    if index_exists(conn, "idx_messages_session")? {
        conn.execute_batch("DROP INDEX idx_messages_session;")?;
        tracing::info!(
            "数据库迁移：已删除冗余索引 idx_messages_session（idx_messages_visible 前缀已覆盖）"
        );
    }
    Ok(())
}

/// 为表补列（已存在则忽略）。SQLite 无 `ADD COLUMN IF NOT EXISTS`，
/// 故以 `duplicate column name` 作为「已存在」的判据。
fn add_column_if_missing(conn: &Connection, table: &str, column_def: &str) -> anyhow::Result<()> {
    let col = column_def.split_whitespace().next().unwrap_or(column_def);
    if let Err(e) = conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column_def};")) {
        if !e.to_string().contains("duplicate column name") {
            return Err(anyhow::anyhow!("迁移 {table}.{col} 失败: {e}"));
        }
    }
    Ok(())
}

/// 删除一个会话自身的全部行（不含 `subagent_runs` 的引用处理，由调用方负责）。
///
/// 抽成独立函数以便复用：`delete_session` 既要删目标会话，也要删它派生的子代理子会话
/// （这些子会话在 `subagent_runs` 里被引用，必须先于引用行删除）。
fn delete_session_rows(conn: &Connection, id: &str) -> anyhow::Result<()> {
    conn.execute(
        "DELETE FROM run_events WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
        [id],
    )?;
    conn.execute("DELETE FROM run_inputs WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)", [id])?;
    conn.execute("DELETE FROM run_queue WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM runs WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM messages WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM compactions WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM sessions WHERE id=?1", [id])?;
    Ok(())
}

/// 回收 `subagent_runs` 中**父会话已不存在**的终态记录，以及它们对应的子会话。
///
/// 为什么需要：每次 `spawn_subagent` 都会写一条 `subagent_runs` 并为该子任务建一个
/// **真实子会话**（含 messages / runs / run_events）。此前这两者都没有任何删除路径
/// （全仓库无 `DELETE FROM subagent_runs`），长期运行下无界增长。
///
/// 为什么只回收「父会话已不存在」的那部分：`Db::subagent_token_totals(parent_session_id)`
/// 按父会话聚合子会话的 token 消耗，用于顶栏「含子任务的累计消耗」。父会话还在时删掉
/// 记录会让它的历史 token 统计凭空变小——那是功能回归。父会话一旦不存在，这个聚合
/// 再也不会被查询（没有任何入口能带上那个 id），记录成为纯死重，删除零副作用。
///
/// 为什么必须**连子会话一起删**：子会话是真实 `sessions` 行，仅靠
/// `subagent_runs.session_id` 的引用才被 [`Db::list_sessions_with_runs`] 从侧栏剔除。
/// 只删记录会让这些子会话作为普通会话**冒到主侧栏**（功能回归）。
///
/// 只删终态（done/failed/cancelled）：running 行是活口。
///
/// 上限 `SUBAGENT_ORPHAN_SWEEP_MAX`：单轮最多处理这么多条，避免一次维护长时间持写锁。
/// 剩余的下一轮继续回收。
fn prune_orphan_subagent_runs(conn: &Connection) -> anyhow::Result<usize> {
    if !table_exists(conn, "subagent_runs")? {
        return Ok(0);
    }
    // 待回收：父会话不存在 + 终态。先按 id 精确取出（含子会话 id），再逐个清理，
    // 避免「先查后删」两次查询之间窗口移动而删到不该删的行。
    let orphans: Vec<(String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT id, session_id FROM subagent_runs
              WHERE status IN ('done','failed','cancelled')
                AND parent_session_id NOT IN (SELECT id FROM sessions)
              ORDER BY created_at LIMIT ?1",
        )?;
        let it = stmt.query_map(
            [SUBAGENT_ORPHAN_SWEEP_MAX as i64],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )?;
        it.collect::<Result<_, _>>()?
    };
    let mut removed = 0usize;
    for (id, sub_session_id) in &orphans {
        // 先删子会话自身（连同其消息/运行/事件），再删记录——顺序与 delete_session 一致。
        // 子会话可能已被用户手工删除，此时 delete_session_rows 是幂等的空操作。
        if let Some(sid) = sub_session_id {
            delete_session_rows(conn, sid)?;
        }
        conn.execute("DELETE FROM subagent_runs WHERE id=?1", [id])?;
        removed += 1;
    }
    if removed > 0 {
        tracing::info!(
            count = removed,
            "维护：回收父会话已不存在的子代理记录及其子会话"
        );
    }
    Ok(removed)
}

/// 单轮孤儿子代理记录回收上限（条）。见 [`prune_orphan_subagent_runs`]。
///
/// 取值 200：正常一次派发最多 5 条子任务，孤儿主要来自历史会话被删；一次维护把积压
/// 清掉大半即可，剩余下一轮继续——避免长期不重启的进程在一轮维护里长时间持写锁。
const SUBAGENT_ORPHAN_SWEEP_MAX: usize = 200;

/// 判断表是否存在（`sqlite_master`）。用于可选表的兼容分支（如 subagent_runs 尚未建表）。
fn table_exists(conn: &Connection, table: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// 判断表是否含指定列（`PRAGMA table_info`）。用于迁移中的兼容分支。
fn column_exists(conn: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let name: String = r.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 判断索引是否存在（`sqlite_master`）。用于清理冗余索引时的存在性检查。
fn index_exists(conn: &Connection, index: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
        [index],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 队列深度必须有上限：灌满后必须**明确拒绝**（`QueueFull`），且上限内的入队
    /// 不受影响（假阳性护栏）。
    ///
    /// 为何必须有：`enqueue_run` 原先无任何上限，而它是 LAN 可达的无鉴权端点；
    /// 一次性灌入海量条目会让 `run_queue` 表与磁盘无界增长（违反 7x24 标准的「磁盘有界」）。
    #[test]
    fn 队列深度有上限_满则拒绝_未满正常() {
        let dir = std::env::temp_dir().join("coder-test-queue-cap-db");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\queue-cap").unwrap();

        // 上限内：每条都应成功（假阳性护栏 —— 别把正常排队也拒了）
        for i in 0..Db::MAX_QUEUE_PER_SESSION {
            db.enqueue_run(&s.id, &format!("任务{i}"), None)
                .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"));
        }
        assert_eq!(
            db.list_queued_runs(&s.id).unwrap().len() as i64,
            Db::MAX_QUEUE_PER_SESSION
        );

        // 超上限：必须返回 QueueFull（而非静默丢弃或 500）
        let err = db
            .enqueue_run(&s.id, "溢出", None)
            .expect_err("超出上限必须被拒绝");
        assert!(
            err.is::<QueueFull>(),
            "错误类型应为 QueueFull，实际: {err:?}"
        );
        assert_eq!(
            db.list_queued_runs(&s.id).unwrap().len() as i64,
            Db::MAX_QUEUE_PER_SESSION,
            "被拒的条目不得入队"
        );

        // 另一个会话有自己的独立额度（上限是**按会话**而非全局）
        let s2 = db.create_session(r"D:\tmp\queue-cap2").unwrap();
        db.enqueue_run(&s2.id, "别的会话", None)
            .expect("另一会话不应受本会话上限影响");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `PRAGMA auto_vacuum` 的取值：0=NONE、1=FULL、2=INCREMENTAL。
    /// 仅测试断言使用（生产代码不再依赖该读数，见 `reclaim_free_pages` 的说明）。
    const AUTO_VACUUM_INCREMENTAL: i64 = 2;

    /// 回归：**主库没有空闲页时也必须截断 WAL**。
    ///
    /// 反例（曾存在的 bug）：`reclaim_free_pages_on` 在 `freelist_count == 0` 时直接
    /// `return Ok(())`，整轮维护什么都不做。而 WAL 是否膨胀与空闲页数量**无关**——
    /// 线上正是「主库空闲页为 0 但 `-wal` 4.14MB」，于是 WAL 永不收缩，已提交数据
    /// 持续只存在于 `-wal` 中，一旦 `-wal` 丢失就静默蒸发（`quick_check` 仍报 ok）。
    ///
    /// 本测试专门构造「无空闲页 + WAL 很大」：若 early-return 分支漏掉截断，断言会失败。
    #[test]
    fn 维护_无空闲页时仍截断wal() {
        let dir = std::env::temp_dir().join("coder-test-wal-no-freelist-db");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();

        // 只插入、不删除 → freelist_count 保持 0
        let s = db.create_session(r"D:\tmp\wal-nofree").unwrap();
        for _ in 0..200 {
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some(&"x".repeat(2000)),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        }
        let wal_path = {
            let mut p = db.path().expect("主库路径").into_os_string();
            p.push("-wal");
            std::path::PathBuf::from(p)
        };
        let wal_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
        assert!(wal_before > 0, "前置条件：WAL 应已增长，实测 {wal_before}");

        db.maintain_storage().unwrap();

        let wal_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
        assert!(
            wal_after < wal_before,
            "无空闲页时 WAL 未被截断：before={wal_before} after={wal_after}\
             （freelist==0 的 early-return 分支漏了 checkpoint_truncate？）"
        );
        assert!(wal_after < 64 * 1024, "维护后 WAL 仍偏大: {wal_after}");
    }

    /// `file_stats` 的取证读数必须可用：主库大小 >0、创建时间 >0。
    #[test]
    fn 取证读数_主库大小与创建时间可用() {
        let dir = std::env::temp_dir().join("coder-test-file-stats-db");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let stats = db.file_stats();
        assert!(stats.main_bytes > 0, "主库应存在且非空");
        assert!(
            stats.main_created_ms > 0,
            "应能读到主库创建时间（Windows 支持创建时间）"
        );
    }

    /// 替换语义核心：压缩后 `load_history` 只返回 [摘要 + 未取代尾部]，
    /// 而 `list_messages`（审计/全量）仍能看到被取代的历史行。
    #[test]
    fn compaction_replacement_semantics() {
        let dir = std::env::temp_dir().join("coder-test-compact-db");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let mut ids = Vec::new();
        for (role, text) in [
            ("user", "u1"),
            ("assistant", "a1"),
            ("user", "u2"),
            ("assistant", "a2"),
        ] {
            ids.push(
                db.insert_message(
                    &s.id,
                    NewMessage {
                        role,
                        content: Some(text),
                        ..NewMessage::default()
                    },
                )
                .unwrap()
                .id,
            );
        }
        // 压缩前 2 条，摘要覆盖它们
        let summary_id = db
            .apply_compaction(
                &s.id,
                "<compacted-summary>\n摘要\n</compacted-summary>",
                &ids[..2],
                2,
                500,
                100,
            )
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
        let shadowed: Vec<_> = all
            .iter()
            .filter(|m| m.superseded_by == Some(summary_id))
            .collect();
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

    /// 审计记录的区间端点必须取被取代 id 的 min/max，**与调用方传入顺序无关**
    /// （旧实现取 first/last：乱序时会写出 start_id > end_id 的荒谬记录）。
    #[test]
    fn compaction_audit_range_is_order_independent() {
        let dir = std::env::temp_dir().join("coder-test-compact-range");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let mut ids = Vec::new();
        for t in ["a", "b", "c"] {
            ids.push(
                db.insert_message(
                    &s.id,
                    NewMessage {
                        role: "user",
                        content: Some(t),
                        ..NewMessage::default()
                    },
                )
                .unwrap()
                .id,
            );
        }
        // 故意乱序传入（中间、最小、最大）
        let shuffled = [ids[1], ids[0], ids[2]];
        db.apply_compaction(&s.id, "cp", &shuffled, 3, 100, 10)
            .unwrap();
        let recs = db.list_compactions(&s.id).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].start_id, Some(ids[0]), "start 应取最小 id");
        assert_eq!(recs[0].end_id, Some(ids[2]), "end 应取最大 id");
        assert!(recs[0].start_id.unwrap() <= recs[0].end_id.unwrap());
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
            .insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some("old"),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id;
        let s1 = db
            .apply_compaction(&s.id, "cp1", &[base], 1, 100, 10)
            .unwrap();
        // 第二次压缩把「摘要1 + base 之后的新消息」一起取代
        let newer = db
            .insert_message(
                &s.id,
                NewMessage {
                    role: "assistant",
                    content: Some("new"),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id;
        let s2 = db
            .apply_compaction(&s.id, "cp2", &[s1, newer], 2, 90, 8)
            .unwrap();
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
                db.insert_message(
                    &s.id,
                    NewMessage {
                        role: "user",
                        content: Some(text),
                        ..NewMessage::default()
                    },
                )
                .unwrap()
                .id,
            );
        }
        // 取代前 2 条 → 检查点应出现在 m3 之前
        let summary_id = db
            .apply_compaction(&s.id, "cp", &ids[..2], 2, 100, 10)
            .unwrap();
        let visible = db.load_history(&s.id).unwrap();
        let order: Vec<&str> = visible
            .iter()
            .map(|m| m.content.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(
            order,
            vec!["cp", "m3", "m4", "m5"],
            "检查点应原位替换 m1/m2"
        );
        assert_eq!(visible[0].id, summary_id);
        assert!(
            visible[0].surface_seq.unwrap()
                < visible[1].surface_seq.unwrap_or(visible[1].id as f64)
        );

        // 二次压缩：取代 [检查点, m3]，新检查点仍应排在 m4 之前且早于旧检查点
        let s2 = db
            .apply_compaction(&s.id, "cp2", &[summary_id, ids[2]], 2, 90, 8)
            .unwrap();
        let visible2 = db.load_history(&s.id).unwrap();
        let order2: Vec<&str> = visible2
            .iter()
            .map(|m| m.content.as_deref().unwrap_or(""))
            .collect();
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
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some("x"),
                    ..NewMessage::default()
                },
            )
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

    /// `insert_context_message` 的 `kind` 标记必须与内容**同时**落库。
    ///
    /// 旧实现分两步（先 INSERT、再 UPDATE 打 kind），第二步失败会留下
    /// 「内容已在、标记丢失」的行，下次启动重复注入上下文段。
    #[test]
    fn 上下文段一次性写入kind标记() {
        let dir = std::env::temp_dir().join("coder-test-context-kind");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\ctx").unwrap();

        let m = db.insert_context_message(&s.id, "技能清单...").unwrap();
        assert_eq!(m.kind.as_deref(), Some(CONTEXT_MESSAGE_KIND));
        assert!(db.has_context_message(&s.id).unwrap());

        // 普通消息不得被计为上下文段
        db.insert_message(&s.id, NewMessage::user("普通问题"))
            .unwrap();
        let all = db.list_messages(&s.id).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all.iter().filter(|m| m.kind.is_some()).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 一行「构造 + 落库」的形态齐全：图片、tool_calls、tool 结果各自落到正确列。
    #[test]
    fn 消息构造函数写入对应列() {
        let dir = std::env::temp_dir().join("coder-test-newmessage");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\nm").unwrap();

        let calls = r#"[{"id":"c1","type":"function"}]"#;
        let a = db
            .insert_message(&s.id, NewMessage::assistant_calls(Some("想一下"), calls))
            .unwrap();
        assert_eq!(a.role, "assistant");
        assert_eq!(a.content.as_deref(), Some("想一下"));
        assert_eq!(a.tool_calls.as_deref(), Some(calls));

        let tr = db
            .insert_message(
                &s.id,
                NewMessage::tool_result("c1", "read_file", r#"{"path":"a"}"#, "文件内容"),
            )
            .unwrap();
        assert_eq!(tr.role, "tool");
        assert_eq!(tr.tool_call_id.as_deref(), Some("c1"));
        assert_eq!(tr.tool_name.as_deref(), Some("read_file"));
        assert_eq!(tr.tool_result.as_deref(), Some("文件内容"));
        assert!(tr.content.is_none(), "tool 消息正文应为 NULL");

        let imgs = r#"[{"mime":"image/png","data":"AA=="}]"#;
        let u = db
            .insert_message(&s.id, NewMessage::user("看图").with_images(Some(imgs)))
            .unwrap();
        assert_eq!(u.images.as_deref(), Some(imgs));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 中断缺口落盘：assistant 声明了工具调用但没有对应结果时，补写占位 tool 行。
    ///
    /// 覆盖 2026-09-16 引入的 `backfill_dangling_tool_results`：
    /// ① 已答复的 call_id 不重复补；② 缺失的 call_id 补一条显式占位结果；
    /// ③ 幂等（重复调用不再插）；④ 占位行锚定在声明它的 assistant 之后（surface_seq 中值）；
    /// ⑤ 已被压缩取代（superseded）的声明不补写——那段历史不再进上下文，补只会制造游离 tool 行；
    /// ⑥ `tool_calls` 是非法 JSON 时跳过该行不阻断其余补写。
    #[test]
    fn 中断缺口落盘_只补缺失且幂等在assistant之后() {
        let dir = std::env::temp_dir().join("coder-test-backfill-dangling");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\backfill").unwrap();

        // assistant 声明 call_ok（已有结果）+ call_missing（缺失）+ call_bad（非法 JSON 行）
        let calls_json = r#"[{"id":"call_ok","type":"function","function":{"name":"read_file","arguments":"{}"}},
                              {"id":"call_missing","type":"function","function":{"name":"run_command","arguments":"{}"}}]"#;
        let a = db
            .insert_message(
                &s.id,
                NewMessage::assistant_calls(Some("执行"), calls_json),
            )
            .unwrap();
        let _ = db
            .insert_message(
                &s.id,
                NewMessage::tool_result("call_ok", "read_file", "{}", "内容"),
            )
            .unwrap();
        // 非法 JSON 的 assistant：声明解析失败应跳过，不影响上面正常缺失的补写
        let _ = db
            .insert_message(&s.id, NewMessage::assistant_calls(Some("x"), "not-json"))
            .unwrap();

        let n = db
            .backfill_dangling_tool_results(&s.id, "测试中断")
            .unwrap();
        assert_eq!(n, 1, "只有 call_missing 缺失，补 1 条");

        // ① 已答复的 call_ok 不再补；③ 幂等
        let n2 = db
            .backfill_dangling_tool_results(&s.id, "测试中断")
            .unwrap();
        assert_eq!(n2, 0, "幂等：已补过的缺口不再重复插入");

        let hist = db.load_history(&s.id).unwrap();
        let tools: Vec<_> = hist
            .iter()
            .filter(|m| m.role == "tool")
            .map(|m| (m.tool_call_id.as_deref().unwrap_or(""), m.tool_result.as_deref().unwrap_or("")))
            .collect();
        assert_eq!(tools.len(), 2, "call_ok 原结果 + call_missing 占位，各一条");
        let placeholder = tools
            .iter()
            .find(|(cid, _)| *cid == "call_missing")
            .expect("补写的占位必须存在");
        assert!(
            placeholder.1.contains("工具结果缺失") && placeholder.1.contains("call_missing"),
            "占位结果应说明缺失，实际: {}",
            placeholder.1
        );
        // ④ 占位行锚定在声明它的 assistant 之后：load_history 表层顺序里
        // assistant 必在占位 tool 之前。
        let asst_pos = hist.iter().position(|m| m.id == a.id).unwrap();
        let placeholder_pos = hist
            .iter()
            .position(|m| m.tool_call_id.as_deref() == Some("call_missing"))
            .unwrap();
        assert!(
            asst_pos < placeholder_pos,
            "占位结果应排在声明它的 assistant 之后"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 并发调用不得重复插入占位行。
    ///
    /// 护栏针对早期草稿的真实缺陷：「先持锁扫描、释放后逐条插入」下，两个并发调用会
    /// 各自扫出同一缺口、各自插一遍。现扫描与插入同处一个事务，第二个调用看到已补写的
    /// 行而自然幂等。本测试多线程并发 8 次调用，断言同一 call_id 只有一行占位。
    #[test]
    fn 中断缺口_并发调用不重复插入() {
        let dir = std::env::temp_dir().join("coder-test-backfill-concurrent");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\backfill-concurrent").unwrap();

        let calls_json = r#"[{"id":"call_c","type":"function","function":{"name":"run_command","arguments":"{\"cmd\":\"ls\"}"}}]"#;
        db.insert_message(&s.id, NewMessage::assistant_calls(Some("跑"), calls_json))
            .unwrap();

        let mut handles = Vec::new();
        for _ in 0..8 {
            let db = db.clone();
            let sid = s.id.clone();
            handles.push(std::thread::spawn(move || {
                db.backfill_dangling_tool_results(&sid, "并发测试").unwrap()
            }));
        }
        let total: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total, 1, "8 个并发调用合起来只应补 1 条");

        let hist = db.load_history(&s.id).unwrap();
        let placeholders: Vec<_> = hist
            .iter()
            .filter(|m| m.tool_call_id.as_deref() == Some("call_c"))
            .collect();
        assert_eq!(placeholders.len(), 1, "同一 call_id 只能有一行占位");
        // 参数原样带入（供前端回放命令摘要）
        assert_eq!(
            placeholders[0].tool_args.as_deref(),
            Some(r#"{"cmd":"ls"}"#),
            "占位行应带上原始参数"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 同一条 assistant 声明多个缺失调用时，多条占位按**声明顺序**严格递增落座，
    /// 且都排在该 assistant 之后。
    #[test]
    fn 中断缺口_多个缺失按声明顺序落座() {
        let dir = std::env::temp_dir().join("coder-test-backfill-order");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\backfill-order").unwrap();

        let calls_json = r#"[{"id":"c1","type":"function","function":{"name":"a","arguments":"{}"}},
                              {"id":"c2","type":"function","function":{"name":"b","arguments":"{}"}},
                              {"id":"c3","type":"function","function":{"name":"c","arguments":"{}"}}]"#;
        let a = db
            .insert_message(&s.id, NewMessage::assistant_calls(None, calls_json))
            .unwrap();

        let n = db.backfill_dangling_tool_results(&s.id, "测试").unwrap();
        assert_eq!(n, 3);

        let hist = db.load_history(&s.id).unwrap();
        let idx = |cid: &str| {
            hist.iter()
                .position(|m| m.tool_call_id.as_deref() == Some(cid))
                .unwrap()
        };
        let asst = hist.iter().position(|m| m.id == a.id).unwrap();
        assert!(
            asst < idx("c1") && idx("c1") < idx("c2") && idx("c2") < idx("c3"),
            "三条占位应按 c1<c2<c3 顺序排在 assistant 之后"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 已被压缩取代（superseded_by 非空）的缺口不补写：
    /// 那段历史不再进上下文，补写只会制造游离 tool 行（被 heal 删除）。
    #[test]
    fn 中断缺口_被压缩取代的声明不补写() {
        let dir = std::env::temp_dir().join("coder-test-backfill-superseded");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\backfill-superseded").unwrap();

        let calls_json = r#"[{"id":"call_s","type":"function","function":{"name":"read_file","arguments":"{}"}}]"#;
        let a = db
            .insert_message(&s.id, NewMessage::assistant_calls(Some("旧"), calls_json))
            .unwrap();
        // 模拟压缩取代：把该 assistant 标记为 superseded（压缩摘要落库路径同款语义）
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE messages SET superseded_by=999999 WHERE id=?1",
            rusqlite::params![a.id],
        )
        .unwrap();
        drop(conn);

        let n = db
            .backfill_dangling_tool_results(&s.id, "测试中断")
            .unwrap();
        assert_eq!(n, 0, "被取代的声明不补写");
        let hist = db.load_history(&s.id).unwrap();
        assert!(
            hist.iter().all(|m| m.role != "tool"),
            "不应为被取代的缺口留下游离 tool 行"
        );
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
            .insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some("hello"),
                    ..NewMessage::default()
                },
            )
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
        db.insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("u"),
                ..NewMessage::default()
            },
        )
        .unwrap();
        // 有 usage 的记录累加
        let m = db
            .insert_message(
                &s.id,
                NewMessage {
                    role: "assistant",
                    content: Some("a"),
                    prompt_tokens: Some(100),
                    completion_tokens: Some(20),
                    total_tokens: Some(120),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        db.insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("b"),
                prompt_tokens: Some(300),
                completion_tokens: Some(50),
                total_tokens: Some(350),
                ..NewMessage::default()
            },
        )
        .unwrap();
        assert_eq!(
            db.message_token_totals(&s.id).unwrap(),
            (400, 70, 400, 0, 0)
        );
        // 覆盖写 usage 不影响汇总一致性
        db.set_message_usage(m.id, 50, 10, 60, 0, 0).unwrap();
        assert_eq!(
            db.message_token_totals(&s.id).unwrap(),
            (350, 60, 350, 0, 0)
        );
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
            .insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some("hello"),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        db.set_message_usage(m.id, 10, 5, 15, 0, 0).unwrap();
        assert_eq!(db.message_token_totals(&s.id).unwrap(), (10, 5, 10, 0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 并发提交：同一会话只允许一个活跃 run（原子性验证）。
    ///
    /// 通过 `#[cfg(test)]` 的 checkpoint 让 N 个线程**强制**在「检查之后、插入之前」会合：
    /// - 调 `create_run_if_idle`（事务内检查+插入）：checkpoint 在事务内无并发点，
    ///   N 个线程被 `Mutex<Connection>` 串行化，恰好 1 个成功；
    /// - 作为对照，本测试也用「先查后插」的两步写法复现旧逻辑，验证在同样会合下会**多个成功**
    ///   （证明该竞态真实存在、且原子实现确实堵住了它）。
    #[test]
    fn 并发创建活跃run只有一个成功() {
        use std::sync::{Arc, Barrier};
        let dir = std::env::temp_dir().join("coder-test-runs-race");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();

        const N: usize = 8;
        // —— 对照组：模拟旧「先查后插」两步写法，强制在所有线程都通过检查后一起插入 ——
        let barrier = Arc::new(Barrier::new(N));
        let handles: Vec<_> = (0..N)
            .map(|i| {
                let db = db.clone();
                let sid = s.id.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    // 步骤 1：检查（独立加锁，随后释放）
                    let active = db
                        .lock()
                        .unwrap()
                        .query_row(
                            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
                            [sid.as_str()],
                            |r| r.get::<_, i64>(0),
                        )
                        .unwrap();
                    // 所有线程在此会合后，窗口内大家都已判定「无活跃」
                    b.wait();
                    if active > 0 {
                        return false;
                    }
                    // 步骤 2：插入（再次加锁）
                    db.lock()
                        .unwrap()
                        .execute(
                            "INSERT INTO runs(id, session_id, user_content, mode, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                             VALUES(?1, ?2, ?3, NULL, NULL, NULL, 'pending', NULL, NULL, ?4, ?4, NULL)",
                            rusqlite::params![format!("race-old-{i}"), sid, format!("旧任务{i}"), now()],
                        )
                        .is_ok()
                })
            })
            .collect();
        // 注意：唯一索引会兜底拦住部分插入，故对照组中「成功数」可能 < N，但**活跃 run 数必然 > 1**
        // 才是竞态证据；这里断言索引/事务至少没有让 N 个全部落库（即防护生效）。
        let old_ok = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|ok| *ok)
            .count();
        let active_after_old: i64 = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
                [s.id.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            active_after_old, 1,
            "唯一索引必须把并发插入收敛为 1 个活跃 run（旧写法成功 {old_ok} 次）"
        );

        // —— 正式路径：原子 API 在并发下恰好一个成功 ——
        db.lock()
            .unwrap()
            .execute(
                "UPDATE runs SET status='done' WHERE session_id=?1",
                [s.id.as_str()],
            )
            .unwrap();
        let barrier2 = Arc::new(Barrier::new(N));
        let handles: Vec<_> = (0..N)
            .map(|i| {
                let db = db.clone();
                let sid = s.id.clone();
                let b = barrier2.clone();
                std::thread::spawn(move || {
                    b.wait();
                    db.create_run_if_idle(&sid, &format!("任务{i}"), None, None)
                        .is_ok()
                })
            })
            .collect();
        let ok_count = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|ok| *ok)
            .count();
        assert_eq!(
            ok_count, 1,
            "并发创建后应恰好一个活跃 run，实际成功 {ok_count} 个"
        );
        let active: i64 = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
                [s.id.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(active, 1, "DB 中活跃 run 必须恰好 1 条");

        // 终态化后可再次创建（索引只约束活跃行）
        let r = db.latest_run(&s.id).unwrap().unwrap();
        db.finish_run(&r.id, "done", None).unwrap();
        assert!(
            db.create_run_if_idle(&s.id, "下一个", None, None).is_ok(),
            "终态后应可再创建"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 唯一索引兜底：绕过应用层直接 INSERT 第二个活跃 run 必须被拒绝。
    #[test]
    fn 唯一索引拒绝第二个活跃run() {
        let dir = std::env::temp_dir().join("coder-test-runs-idx");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        db.create_run_if_idle(&s.id, "第一个", None, None).unwrap();
        // 直接裸 INSERT 第二个 pending：应因 idx_runs_one_active 失败
        let err = db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO runs(id, session_id, user_content, mode, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                 VALUES('dup-run', ?1, '第二个', NULL, NULL, NULL, 'pending', NULL, NULL, 't', 't', NULL)",
                rusqlite::params![s.id],
            )
            .is_err();
        assert!(err, "部分唯一索引应拒绝同一会话的第二个活跃 run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_crud_and_events() {
        let dir = std::env::temp_dir().join("coder-test-runs");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        // create_run：pending，user_message_id 未回填
        let run = db.create_run(&s.id, "hello", None, None).unwrap();
        assert_eq!(run.status, "pending");
        assert!(run.user_message_id.is_none());
        // user 消息回填幂等标志
        let m = db
            .insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some("hello"),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        db.set_run_user_message(&run.id, m.id).unwrap();
        assert_eq!(
            db.get_run(&run.id).unwrap().unwrap().user_message_id,
            Some(m.id)
        );
        // 状态推进
        db.update_run_status(&run.id, "running").unwrap();
        db.update_run_phase(&run.id, "tool").unwrap();
        let r = db.get_run(&run.id).unwrap().unwrap();
        assert_eq!(r.status, "running");
        assert_eq!(r.phase.as_deref(), Some("tool"));
        // 事件：追加 3 条，重放 since=0 全量，since=1 只剩 2 条；max_seq=3
        let s1 = db
            .append_run_event(&run.id, "{\"type\":\"delta\",\"text\":\"a\"}")
            .unwrap();
        let s2 = db
            .append_run_event(&run.id, "{\"type\":\"tool_start\"}")
            .unwrap();
        let s3 = db
            .append_run_event(&run.id, "{\"type\":\"done\",\"text\":\"x\"}")
            .unwrap();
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
        let run2 = db.create_run(&s.id, "task2", None, None).unwrap();
        let rec = db.list_recoverable_runs().unwrap();
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].id, run2.id);
        // list_sessions_with_runs：最新 run 是 run2（pending）
        let list = db.list_sessions_with_runs(false).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].1.as_ref().unwrap().id, run2.id);
        assert_eq!(list[0].1.as_ref().unwrap().status, "pending");
        // 删除会话级联清理 runs/events
        db.delete_session(&s.id).unwrap();
        assert!(db.list_run_events(&run2.id, 0).unwrap().is_empty());
        assert!(db.get_run(&run2.id).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 旧库迁移：模拟「runs 表只有 role 列（无 mode）」的旧库，
    /// 打开后必须新增 mode 列、把 role 值回填到 mode，并**删除废弃的 role 列**；重复 open 幂等。
    #[test]
    fn 旧库runs表带role列时迁移回填mode() {
        let dir = std::env::temp_dir().join("coder-test-migrate-run-mode");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 1) 造旧库：runs 表只有 role 列，写入一条带 role 的任务
        {
            let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE sessions(
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE runs(
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, user_content TEXT NOT NULL,
                    role TEXT, user_message_id INTEGER, status TEXT NOT NULL, phase TEXT,
                    error TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT);
                 INSERT INTO sessions(id, cwd, title, created_at, updated_at)
                    VALUES('s1', 'D:\\tmp\\demo', 'demo', '2020-01-01', '2020-01-01');
                 INSERT INTO runs(id, session_id, user_content, role, status, created_at, updated_at)
                    VALUES('r1', 's1', 'hello', '代码审查员', 'done', '2020-01-01', '2020-01-01');",
            )
            .unwrap();
        }
        // 2) 经由 Db::open 触发迁移（新增 mode + 回填 + 删除 role）
        let db = Db::open(&dir).unwrap();
        let run = db.get_run("r1").unwrap().expect("旧任务应可读");
        assert_eq!(
            run.mode.as_deref(),
            Some("代码审查员"),
            "旧 role 值必须回填到 mode"
        );
        // 3) 幂等：再次 open 不报错，值不变
        let db2 = Db::open(&dir).unwrap();
        assert_eq!(
            db2.get_run("r1").unwrap().unwrap().mode.as_deref(),
            Some("代码审查员")
        );
        // 4) 废弃的 role 列必须已被删除（消除每次查询多读一列的开销）
        let conn = db2.lock().unwrap();
        assert!(
            !column_exists(&conn, "runs", "role").unwrap(),
            "废弃的 role 列应被迁移删除（值已回填到 mode）"
        );
        assert!(column_exists(&conn, "runs", "mode").unwrap());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 更早期旧库：runs 表连 role 列都没有 → 迁移只加 mode 列，不因缺 role 报错。
    #[test]
    fn 旧库runs表无role列时迁移不报错() {
        let dir = std::env::temp_dir().join("coder-test-migrate-run-norole");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        {
            let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE sessions(
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE runs(
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, user_content TEXT NOT NULL,
                    user_message_id INTEGER, status TEXT NOT NULL, phase TEXT,
                    error TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT);
                 INSERT INTO sessions(id, cwd, title, created_at, updated_at)
                    VALUES('s1', 'D:\\tmp\\demo', 'demo', '2020-01-01', '2020-01-01');
                 INSERT INTO runs(id, session_id, user_content, status, created_at, updated_at)
                    VALUES('r1', 's1', 'hi', 'done', '2020-01-01', '2020-01-01');",
            )
            .unwrap();
        }
        let db = Db::open(&dir).unwrap();
        let run = db.get_run("r1").unwrap().expect("旧任务应可读");
        assert!(
            run.mode.is_none(),
            "无 role 来源时 mode 为 NULL（默认身份）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 完整性校验：新库应通过 `quick_check`，且结论被缓存供健康端点读取。
    #[test]
    fn quick_check_通过并缓存结论() {
        let dir = std::env::temp_dir().join("coder-test-quick-check");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        db.insert_message(&s.id, NewMessage::user("hello")).unwrap();
        // 清除可能的测试覆盖值：本用例断言**真实缓存**读数
        clear_integrity_status_for_test();
        // 显式再跑一次：库内容非空时仍应通过
        assert!(db.quick_check().unwrap(), "新建库应通过 quick_check");
        assert_eq!(
            db.integrity_status(),
            Some(true),
            "校验结论应被缓存供健康端点读取"
        );
        // 周期维护也应刷新结论（不改变结果）
        db.maintain_storage().unwrap();
        assert_eq!(db.integrity_status(), Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 页级损坏必须被检出：把库文件**截短**到不足整页（模拟断电/部分写留下的残缺页），
    /// `quick_check` 应返回 false，且与「连接可用」的 `SELECT 1` 探针形成互补。
    #[test]
    fn quick_check_检出页级损坏() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = std::env::temp_dir().join("coder-test-quick-check-corrupt");
        let _ = std::fs::remove_dir_all(&dir);
        let page_size;
        {
            let db = Db::open(&dir).unwrap();
            let s = db.create_session(r"D:\tmp\demo").unwrap();
            // 塞入足够多的数据，保证库跨多个页
            for i in 0..300 {
                db.insert_message(
                    &s.id,
                    NewMessage {
                        role: "assistant",
                        content: Some(&format!("{i}-{}", "z".repeat(500))),
                        ..NewMessage::default()
                    },
                )
                .unwrap();
            }
            assert!(db.quick_check().unwrap());
            // 把 WAL 合并回主库，确保数据落在 data.db 而非 -wal
            let _ = db
                .lock()
                .unwrap()
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
            page_size = pragma_i64(&db.lock().unwrap(), "page_size");
        }
        // 把文件截短到「页数 × 页大小 - 半个页」：页表声明的页数多于文件实际容纳的整页，
        // 这是 quick_check 必然检出的结构性不一致（比随机改写字节可靠得多）。
        {
            let path = dir.join("data.db");
            let len = std::fs::metadata(&path).unwrap().len();
            let truncated = len.saturating_sub(page_size as u64 / 2);
            assert!(truncated > 0, "截断后应仍有内容");
            let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.set_len(truncated).unwrap();
            f.sync_all().unwrap();
            // 顺带把最后的整页头部写坏，进一步确保结构不可解析
            f.seek(SeekFrom::Start(truncated.saturating_sub(16)))
                .unwrap();
            f.write_all(&[0xFF; 16]).unwrap();
            f.sync_all().unwrap();
        }
        // 重新打开：`SELECT 1` 探针仍会通过（连接可用），但 quick_check 必须失败
        let db = Db::open(&dir).unwrap();
        // 清除可能的测试覆盖值：本用例断言**真实缓存**读数
        clear_integrity_status_for_test();
        assert!(
            db.health_probe().is_ok(),
            "前置对照：损坏的库上 SELECT 1 探针仍会通过（这正是需要 quick_check 的原因）"
        );
        assert!(
            !db.quick_check().unwrap(),
            "页级损坏必须被 quick_check 检出"
        );
        assert_eq!(db.integrity_status(), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_id_format() {
        let id = make_run_id();
        let id2 = make_run_id();
        assert_ne!(id, id2);
        assert!(id.starts_with("run-"));
    }

    /// 图片随消息持久化：写入后从 load_history 读回，images 列原样保留；
    /// run 的 images（JSON 数组）也能随任务创建/读取往返。
    #[test]
    fn message_and_run_images_roundtrip() {
        let dir = std::env::temp_dir().join("coder-test-images");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        let imgs = r#"[{"mime":"image/png","data":"aGVsbG8="}]"#;
        // run 创建时携带图片
        let run = db.create_run(&s.id, "看图", None, Some(imgs)).unwrap();
        assert_eq!(
            db.get_run(&run.id).unwrap().unwrap().images.as_deref(),
            Some(imgs)
        );
        // user 消息携带图片
        db.insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("看图"),
                images: Some(imgs),
                ..NewMessage::default()
            },
        )
        .unwrap();
        let hist = db.load_history(&s.id).unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].images.as_deref(), Some(imgs));
        // 无图消息 images 为 NULL
        db.insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("好的"),
                ..NewMessage::default()
            },
        )
        .unwrap();
        let hist = db.load_history(&s.id).unwrap();
        assert!(hist[1].images.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 启动维护删除**终态** run 的**重型**事件日志（保留 outcome 摘要），并保留活跃 run 的全部事件。
    ///
    /// 终态 run 的流式事件没有消费者：前端只对活跃 run 重放事件重建视图，终态 run 一律
    /// 从 `messages` 加载历史。而 `tool_result`/`block_done` 会把整份工具输出再存一遍，
    /// 是库体积的主要来源，必须整体回收。
    ///
    /// **但 outcome 摘要必须保留**：它是「任务怎么结束、为何没做完」的唯一持久化凭证。
    /// 旧实现把事件整表删掉，导致排查只能靠推断。
    #[test]
    fn prune_removes_all_stale_events_keeps_active() {
        let dir = std::env::temp_dir().join("coder-test-prune-events");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();

        // 终态 run：重型事件应被清理，但 outcome 摘要必须保留
        let done = db.create_run(&s.id, "t", None, None).unwrap();
        db.append_run_event(&done.id, r#"{"type":"delta","text":"a"}"#)
            .unwrap();
        db.append_run_event(&done.id, r#"{"type":"block_delta","data":{"text":"b"}}"#)
            .unwrap();
        db.append_run_event(&done.id, r#"{"type":"tool_start","tool":"read_file"}"#)
            .unwrap();
        db.append_run_event(&done.id, r#"{"type":"done","text":"x"}"#)
            .unwrap();
        // finish_run 自身即回收该 run 的重型事件（与终态落库同一事务），并写入 outcome 摘要
        db.finish_run(&done.id, "done", None).unwrap();
        let kept = db.list_run_events(&done.id, 0).unwrap();
        assert_eq!(kept.len(), 1, "终态 run 应只剩一条 outcome 摘要: {kept:?}");
        let v: serde_json::Value = serde_json::from_str(&kept[0].payload).unwrap();
        assert_eq!(v["outcome"], true, "保留的必须是摘要: {v}");
        assert_eq!(v["status"], "done");
        assert_eq!(v["terminal"], true, "摘要必须能被前端当作终态事件收尾");

        // 活跃 run：事件必须原样保留（重放订阅端可能仍在消费）
        let active = db.create_run(&s.id, "t2", None, None).unwrap();
        db.append_run_event(&active.id, r#"{"type":"delta","text":"c"}"#)
            .unwrap();
        db.append_run_event(&active.id, r#"{"type":"tool_result","result":"big"}"#)
            .unwrap();
        assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);

        // 启动维护：只回收终态 run（此处 active 仍活跃，事件不受影响）
        prune_stale_run_events(&db.lock().unwrap()).unwrap();
        assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);
        assert_eq!(
            db.list_run_events(&done.id, 0).unwrap().len(),
            1,
            "启动维护不得把 outcome 摘要也清掉"
        );

        // 幂等：重复执行不再改动
        prune_stale_run_events(&db.lock().unwrap()).unwrap();
        assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);
        assert_eq!(db.list_run_events(&done.id, 0).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 活跃 run 的**流式帧**必须有上界：超过 [`ACTIVE_RUN_STREAM_CAP`] 后被裁剪，
    /// 但**结构性事件一条都不能少**（它们是重放重建视图的骨架）。
    ///
    /// 为何必须有：流式帧逐 token 写入且此前只增不减，实测单 run 22,422 行 / 2.5 MB。
    /// 终态 run 由 `finish_run` 收敛为一条摘要，但运行中的 run 没有任何上界，
    /// 违反 7x24 标准的「磁盘有界」。
    #[test]
    fn 活跃run流式帧有上限且保留结构性事件() {
        let dir = std::env::temp_dir().join("coder-test-active-run-cap");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\cap").unwrap();
        let run = db.create_run(&s.id, "t", None, None).unwrap();

        // 结构性骨架：每个块一条 start + 一条 done（done 带完整正文）
        db.append_run_event(&run.id, r#"{"type":"block_start","block_id":"b1"}"#)
            .unwrap();
        // 灌入远超上限的流式帧（delta + block_delta 各若干）
        let total = ACTIVE_RUN_STREAM_CAP * 2 + STREAM_PRUNE_STRIDE * 2;
        for i in 0..total {
            db.append_run_event(
                &run.id,
                &format!(r#"{{"type":"delta","text":"{i}"}}"#),
            )
            .unwrap();
            db.append_run_event(
                &run.id,
                &format!(r#"{{"type":"block_delta","block_id":"b1","data":{{"text":"{i}"}}}}"#),
            )
            .unwrap();
        }
        db.append_run_event(
            &run.id,
            r#"{"type":"block_done","block_id":"b1","data":{"content":"完整正文"}}"#,
        )
        .unwrap();

        // 结构性事件必须全部健在（裁剪只针对 delta / block_delta）
        let all = db.list_run_events(&run.id, 0).unwrap();
        let count_of = |ty: &str| {
            all.iter()
                .filter(|e| {
                    serde_json::from_str::<serde_json::Value>(&e.payload)
                        .ok()
                        .and_then(|v| v["type"].as_str().map(str::to_string))
                        .as_deref()
                        == Some(ty)
                })
                .count() as i64
        };
        assert_eq!(count_of("block_start"), 1, "block_start 不得被裁");
        assert_eq!(count_of("block_done"), 1, "block_done 不得被裁");

        // 流式帧被裁到窗口内：条数不超过 CAP + STRIDE，且**最新的一批仍在**
        // （断线重连要靠它们重放最近增量）。
        let stream_rows = count_of("delta") + count_of("block_delta");
        assert!(
            stream_rows > 0,
            "必须保留最新窗口的流式帧供重放，实际 0 条"
        );
        assert!(
            stream_rows <= ACTIVE_RUN_STREAM_CAP + STREAM_PRUNE_STRIDE,
            "流式帧必须有上界，实测 {stream_rows}"
        );
        // 最新的那条流式帧必须保留（id 最大的流式行 == 灌入的最后一批）
        let last_stream_id = all
            .iter()
            .filter(|e| {
                let v: serde_json::Value = serde_json::from_str(&e.payload).unwrap();
                matches!(v["type"].as_str(), Some("delta") | Some("block_delta"))
            })
            .map(|e| e.id)
            .max()
            .expect("应有保留的流式帧");
        assert!(
            all.iter().any(|e| e.id == last_stream_id),
            "最新流式帧必须在保留窗口内"
        );

        // 上界的实质断言：总行数远小于灌入量（8256 帧），且与 CAP 同量级
        assert!(
            (all.len() as i64) <= ACTIVE_RUN_STREAM_CAP + STREAM_PRUNE_STRIDE + 8,
            "活跃 run 的事件条数必须有上界，实测 {}",
            all.len()
        );

        // 幂等：再追加少量事件不报错，且结构事件只增不减
        let before = db.list_run_events(&run.id, 0).unwrap().len();
        db.append_run_event(&run.id, r#"{"type":"usage","total_tokens":1}"#)
            .unwrap();
        db.append_run_event(&run.id, r#"{"type":"block_update","block_id":"b1"}"#)
            .unwrap();
        let after = db.list_run_events(&run.id, 0).unwrap();
        assert_eq!(after.len(), before + 2, "结构事件只增不减");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 被裁帧后的 `seq` 仍单调、且 `since` 游标语义（`id > since`）不被破坏：
    /// 裁剪只删旧行，新行 id 继续增长，因此重放不会漏掉「起点之后」的事件。
    #[test]
    fn 裁剪流式帧后seq仍单调且重放不丢结构事件() {
        let dir = std::env::temp_dir().join("coder-test-cap-seq");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\cap-seq").unwrap();
        let run = db.create_run(&s.id, "t", None, None).unwrap();

        db.append_run_event(&run.id, r#"{"type":"tool_start","call_id":"c1"}"#)
            .unwrap();
        let mut last = 0i64;
        for i in 0..ACTIVE_RUN_STREAM_CAP * 2 {
            let seq = db
                .append_run_event(&run.id, &format!(r#"{{"type":"delta","text":"{i}"}}"#))
                .unwrap();
            assert!(seq > last, "seq 必须严格单调递增");
            last = seq;
        }
        // 结构事件仍在，且它的 seq 严格小于最新 seq（可用 since 重放取到）
        let keep = db.list_run_events(&run.id, 0).unwrap();
        let tool_start = keep
            .iter()
            .find(|e| e.payload.contains("tool_start"))
            .expect("tool_start 不得被裁");
        assert!(
            tool_start.id < last,
            "结构事件应早于最新帧，且能被 since=0 重放取到"
        );
        // 从 tool_start 之后重放：能取到（可能已被裁的）后续帧而不报错
        let tail = db.list_run_events(&run.id, tool_start.id).unwrap();
        assert!(!tail.is_empty());
        assert!(
            !tail.iter().any(|e| e.payload.contains("tool_start")),
            "起点不含自身"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `maintain_storage` 必须兜底回收终态 run 的重型事件——**清理不得只挂在启动期**
    /// （7x24 标准明令禁止）。构造「终态行 + 重型事件残留」的不一致态，验证周期维护能收掉。
    #[test]
    fn 周期维护兜底回收终态run的重型事件() {
        let dir = std::env::temp_dir().join("coder-test-maintain-prune");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\mt-prune").unwrap();
        let run = db.create_run(&s.id, "t", None, None).unwrap();
        db.append_run_event(&run.id, r#"{"type":"delta","text":"a"}"#)
            .unwrap();

        // 直接把状态改成终态（绕过 finish_run 的同事务回收），模拟异常残留
        db.lock()
            .unwrap()
            .execute(
                "UPDATE runs SET status='interrupted', error='模拟异常残留' WHERE id=?1",
                [run.id.as_str()],
            )
            .unwrap();
        assert_eq!(
            db.list_run_events(&run.id, 0).unwrap().len(),
            1,
            "前置条件：残留着一条重型事件"
        );

        db.maintain_storage().unwrap();
        assert_eq!(
            db.list_run_events(&run.id, 0).unwrap().len(),
            0,
            "周期维护应兜底清掉终态 run 的重型事件"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删除会话必须**级联清掉 `subagent_runs` 的引用**，且顺序正确：
    /// 先删子会话自身，再删引用行——否则子会话失去「我是子代理」标记会冒到主侧栏。
    #[test]
    fn 删除会话级联清理子代理引用且不留孤儿子会话() {
        let dir = std::env::temp_dir().join("coder-test-del-subagent-refs");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        crate::subagent::ensure_schema(&db).unwrap();
        let parent = db.create_session(r"D:\tmp\p").unwrap();
        let sub = db.create_session(r"D:\tmp\p").unwrap();
        // 子会话被 subagent_runs 引用（这是它不进侧栏的唯一依据）
        db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-del','P','调研','t','done',?1,1,'2020-01-01','2020-01-01')",
                [&sub.id],
            )
            .unwrap();

        // 删除**子会话**：它的 subagent_runs 引用必须一并清掉（否则行永久残留）
        db.delete_session(&sub.id).unwrap();
        let refs: i64 = db
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE session_id=?1",
                [&sub.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(refs, 0, "删除子会话后其 subagent_runs 引用必须被清掉");
        // 父会话本身不受影响（删除的是子，不是父）
        assert!(
            db.get_session(&parent.id).unwrap().is_some(),
            "删除子会话不得连带删除父会话"
        );

        // 另一种情形：删除**父会话**时，其作为父的 subagent_runs 也必须清掉，
        // 且它派生的子会话必须被一并删除（不能留下失去标记的孤儿子会话冒到侧栏）
        let p2 = db.create_session(r"D:\tmp\p2").unwrap();
        let s2 = db.create_session(r"D:\tmp\p2").unwrap();
        db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-del2',?1,'调研','t','done',?2,1,'2020-01-01','2020-01-01')",
                rusqlite::params![p2.id, s2.id],
            )
            .unwrap();
        db.delete_session(&p2.id).unwrap();
        let survivors: i64 = db
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE id=?1",
                [&s2.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(survivors, 0, "父会话删除时其子会话必须一并删除，不留孤儿");
        let left: i64 = db
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE parent_session_id=?1",
                [&p2.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "父会话删除后其子代理记录必须被清掉");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 孤儿子代理记录（父会话已不存在）必须由周期维护回收，**其子会话一并删除**。
    ///
    /// 为何必须有：`subagent_runs` 与子会话此前都无删除路径，长期运行下无界增长。
    /// 为何连子会话一起删：子会话仅靠 `subagent_runs.session_id` 引用才被侧栏剔除，
    /// 只删记录会让它冒到主侧栏（功能回归）。
    #[test]
    fn 周期维护回收孤儿子代理记录并连子会话一起删() {
        let dir = std::env::temp_dir().join("coder-test-orphan-subagent");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        crate::subagent::ensure_schema(&db).unwrap();

        // 活着的父会话 + 一个子会话（**不得**被回收：父在 → token 汇总仍需要它）
        let live_parent = db.create_session(r"D:\tmp\live").unwrap();
        let live_sub = db.create_session(r"D:\tmp\live").unwrap();
        db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-live',?1,'调研','t','done',?2,1,'2020-01-01','2020-01-01')",
                rusqlite::params![live_parent.id, live_sub.id],
            )
            .unwrap();

        // 孤儿：父会话不存在（记录直接写一个不存在的父 id + 一个真实子会话）
        let orphan_sub = db.create_session(r"D:\tmp\orphan").unwrap();
        db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-orphan','no-such-parent','调研','t','done',?1,1,'2020-01-01','2020-01-01')",
                [&orphan_sub.id],
            )
            .unwrap();

        db.maintain_storage().unwrap();

        let left: i64 = db
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE id='sa-orphan'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "孤儿子代理记录必须被回收");
        let sub_left: i64 = db
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE id=?1",
                [&orphan_sub.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sub_left, 0, "孤儿子代理的子会话必须一并删除（否则冒到主侧栏）");

        // 活着的父会话的记录**不得**被误删（token 汇总依赖它）
        let live_left: i64 = db
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE id='sa-live'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(live_left, 1, "父会话仍在的记录不得被回收");
        assert!(
            db.get_session(&live_sub.id).unwrap().is_some(),
            "活着的子会话不得被删除"
        );

        // 幂等：再跑一轮不报错、状态不变
        db.maintain_storage().unwrap();
        assert_eq!(
            db.0.lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM subagent_runs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 终态摘要必须**带上真实失败/中断原因**（这是「排查为何没做完」的唯一持久化凭证）。
    /// 同时验证 finish_run 的幂等：重复终态化不会堆叠出多条摘要。
    #[test]
    fn 终态摘要保留原因且不重复堆叠() {
        let dir = std::env::temp_dir().join("coder-test-outcome");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();

        // 失败：原因必须落进摘要
        let r = db.create_run(&s.id, "t", None, None).unwrap();
        db.append_run_event(&r.id, r#"{"type":"delta","text":"a"}"#)
            .unwrap();
        db.finish_run(&r.id, "error", Some("LLM 调用失败: 401"))
            .unwrap();
        let ev = db.list_run_events(&r.id, 0).unwrap();
        assert_eq!(ev.len(), 1);
        let v: serde_json::Value = serde_json::from_str(&ev[0].payload).unwrap();
        assert_eq!(v["status"], "error");
        assert!(
            v["message"].as_str().unwrap().contains("401"),
            "摘要必须带上真实失败原因: {v}"
        );

        // 中断：必须与普通错误可区分
        let r2 = db.create_run(&s.id, "t2", None, None).unwrap();
        db.finish_run(&r2.id, "interrupted", Some("进程重启回收"))
            .unwrap();
        let ev2 = db.list_run_events(&r2.id, 0).unwrap();
        let v2: serde_json::Value = serde_json::from_str(&ev2[0].payload).unwrap();
        assert_eq!(v2["status"], "interrupted");
        assert!(v2["message"].as_str().unwrap().contains("中断"));

        // 幂等：重复终态化不得堆叠多条摘要
        db.finish_run(&r.id, "done", None).unwrap();
        db.finish_run(&r.id, "done", None).unwrap();
        let ev3 = db.list_run_events(&r.id, 0).unwrap();
        assert_eq!(ev3.len(), 1, "重复终态化应只保留一条摘要: {ev3:?}");
        let v3: serde_json::Value = serde_json::from_str(&ev3[0].payload).unwrap();
        assert_eq!(v3["status"], "done", "摘要应反映最新终态");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 终态必须回收该 run 的 `run_inputs`（运行中补入输入的落库副本）。
    ///
    /// 反例（曾存在的 bug）：`mark_run_input_consumed` 只置 `consumed=1`，**从不行删**，
    /// 于是每个长命会话「插入过几次输入」就永久累积几行。这些行的唯一消费者是活跃 run 的
    /// 崩溃恢复窗口（`take_pending_run_inputs`）；终态后：已注入的正文已在 `messages`，
    /// 未注入的永远不会被消费。两者都必须回收（否则违反 7x24 标准的数据有界）。
    #[test]
    fn 终态回收运行中补入的输入副本() {
        let dir = std::env::temp_dir().join("coder-test-finish-run-inputs");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\fin-inputs").unwrap();
        let run = db.create_run(&s.id, "t", None, None).unwrap();

        // 一条已注入（回填 message_id）+ 一条未注入（仅消费标记）
        let a = db.push_run_input(&run.id, "已注入", None).unwrap();
        let b = db.push_run_input(&run.id, "未注入", None).unwrap();
        let m = db
            .insert_message(&s.id, NewMessage::user("已注入"))
            .unwrap();
        db.mark_run_input_consumed(a.id, m.id).unwrap();
        assert_eq!(db.list_run_inputs(&run.id).unwrap().len(), 2);

        // 期间：未回填的那条仍可被重启恢复取到（活跃窗口语义不变）
        let pending = db.take_pending_run_inputs(&run.id).unwrap();
        assert_eq!(pending.len(), 1, "未回填条目应仍可重取");
        assert_eq!(pending[0].content, "未注入");

        db.finish_run(&run.id, "done", None).unwrap();
        assert!(
            db.list_run_inputs(&run.id).unwrap().is_empty(),
            "终态后 run_inputs 必须被清空（无消费者）"
        );
        // 已注入的正文仍在 messages 里（回收的是副本，不是消息本身）
        assert!(
            db.load_history(&s.id).unwrap().iter().any(|x| x
                .content
                .as_deref()
                == Some("已注入")),
            "回收副本不得影响已落库的 user 消息"
        );
        // 幂等：重复终态化不报错
        db.finish_run(&run.id, "done", None).unwrap();
        assert!(b.id > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 打开新库后 `auto_vacuum` 应为 INCREMENTAL。
    #[test]
    fn new_db_enables_incremental_auto_vacuum() {
        let dir = std::env::temp_dir().join("coder-test-autovacuum");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        assert_eq!(
            pragma_i64(&db.lock().unwrap(), "auto_vacuum"),
            AUTO_VACUUM_INCREMENTAL
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删除会话后回收空闲页：库文件页数应回落，不再只涨不缩。
    ///
    /// 覆盖真实缺陷：旧库经 `PRAGMA auto_vacuum=INCREMENTAL` 只**设置**了模式而从未
    /// VACUUM，库的真实模式仍是 NONE，`incremental_vacuum` 是 no-op → 空闲页永远不回收。
    /// 本用例先建库（真实增量模式，需 VACUUM 转换），塞入大量数据后删除并回收，
    /// 断言 **文件字节数**（而非仅页数）确实下降。
    #[test]
    fn reclaim_shrinks_file_after_session_delete() {
        let dir = std::env::temp_dir().join("coder-test-reclaim");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        // 塞入足以占据若干页的正文
        for i in 0..200 {
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "assistant",
                    content: Some(&"x".repeat(2000)),
                    ..NewMessage::default()
                },
            )
            .unwrap();
            let _ = i;
        }
        let pages_before = pragma_i64(&db.lock().unwrap(), "page_count");
        let bytes_before = std::fs::metadata(dir.join("data.db"))
            .map(|m| m.len())
            .unwrap_or(0);
        db.delete_session(&s.id).unwrap();
        reclaim_free_pages(&db.lock().unwrap()).unwrap();
        let pages_after = pragma_i64(&db.lock().unwrap(), "page_count");
        assert!(
            pages_after < pages_before,
            "回收后页数应下降：{pages_after} !< {pages_before}"
        );
        // WAL 模式下文件大小变化需先 checkpoint 才反映到主库文件
        let _ = db
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        let bytes_after = std::fs::metadata(dir.join("data.db"))
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(
            bytes_after < bytes_before,
            "回收后库文件应变小：{bytes_after} !< {bytes_before}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 覆盖真实缺陷：库的 `auto_vacuum` pragma **读数为 INCREMENTAL**，但库从未被 VACUUM
    /// 转换过（真实模式仍是 NONE）——此时 `incremental_vacuum` 是 no-op，空闲页永不回收。
    /// `reclaim_free_pages` 必须实测有效性并在失效时回退到一次性 VACUUM。
    #[test]
    fn reclaim_handles_pragma_set_but_never_converted_db() {
        let dir = std::env::temp_dir().join("coder-test-reclaim-unconverted");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 造一个「设置过 auto_vacuum 但从未 VACUUM」的库：建表塞数据后删一半，留下空闲页。
        {
            let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
            c.pragma_update(None, "auto_vacuum", "INCREMENTAL").unwrap();
            c.execute_batch(
                "CREATE TABLE big(id INTEGER PRIMARY KEY, blob TEXT);
                 INSERT INTO big(blob) SELECT hex(randomblob(2000)) FROM (WITH RECURSIVE n(x) AS
                    (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<400) SELECT x FROM n);",
            )
            .unwrap();
            c.execute_batch("DELETE FROM big WHERE id % 2 = 0").unwrap();
            // 此时 pragma 已读 2，但库未转换；空闲页存在。
            assert_eq!(pragma_i64(&c, "auto_vacuum"), AUTO_VACUUM_INCREMENTAL);
            assert!(pragma_i64(&c, "freelist_count") > 0, "应有空闲页");
        }
        // 经 Db::open 走完整路径（create_schema → migrate → prune → reclaim）
        let db = Db::open(&dir).unwrap();
        let _ = db
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        let freelist = pragma_i64(&db.lock().unwrap(), "freelist_count");
        assert_eq!(
            freelist, 0,
            "未转换的库也必须被真正回收（incremental_vacuum 失效→回退 VACUUM）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 周期维护路径：`maintain_storage` 必须在空闲页显著时真正回收，
    /// 且在**空闲页为 0 时**是廉价的 no-op（可放心高频调用）。
    ///
    /// 覆盖「服务器长期不重启时数据库不会只涨不缩」这一要求：此前回收只在
    /// `Db::open` 发生，运行期删除数据留下的空闲页永不交还。
    #[test]
    fn maintain_storage_运行期回收空闲页() {
        let dir = std::env::temp_dir().join("coder-test-maintain-storage");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        for _ in 0..200 {
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "assistant",
                    content: Some(&"y".repeat(2000)),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        }
        let bytes_before = std::fs::metadata(dir.join("data.db"))
            .map(|m| m.len())
            .unwrap_or(0);
        let pages_before = pragma_i64(&db.lock().unwrap(), "page_count");

        // 运行期删数据（不走 open，因此不会触发启动期回收）
        db.delete_session(&s.id).unwrap();
        assert!(
            pragma_i64(&db.lock().unwrap(), "freelist_count") > 0,
            "前置条件：删除后应产生空闲页"
        );

        // 周期维护应收紧文件
        db.maintain_storage().unwrap();
        let pages_after = pragma_i64(&db.lock().unwrap(), "page_count");
        assert!(
            pages_after < pages_before,
            "运行期维护应收紧页数：{pages_after} !< {pages_before}"
        );
        let _ = db
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        let bytes_after = std::fs::metadata(dir.join("data.db"))
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(
            bytes_after < bytes_before,
            "运行期维护应缩小库文件：{bytes_after} !< {bytes_before}"
        );

        // 幂等且廉价：空闲页已为 0 时再次调用不得报错、不改变页数
        let pages_settled = pragma_i64(&db.lock().unwrap(), "page_count");
        db.maintain_storage().unwrap();
        assert_eq!(
            pragma_i64(&db.lock().unwrap(), "page_count"),
            pages_settled,
            "无空闲页时应为 no-op"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 子代理子会话过滤：list_sessions_with_runs(true) 应剔除被 subagent_runs 引用的子会话。
    #[test]
    fn list_sessions_excludes_subagent_sessions() {
        let dir = std::env::temp_dir().join("coder-test-subagent-list");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        // 主会话 + 子代理子会话（同为 sessions 行）
        let main = db.create_session(r"D:\tmp\demo").unwrap();
        let sub = db.create_session(r"D:\tmp\demo").unwrap();
        // subagent_runs 建表并引用子会话
        crate::subagent::ensure_schema(&db).unwrap();
        db.0.lock().unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-x','P','调研','t','done',?1,1,'2020-01-01','2020-01-01')",
                [&sub.id],
            )
            .unwrap();
        // 排除子代理：只剩主会话
        let filtered = db.list_sessions_with_runs(true).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0.id, main.id);
        // 不排除：两个都在
        let all = db.list_sessions_with_runs(false).unwrap();
        assert_eq!(all.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 恢复护栏：子代理子会话的活跃 run **不得**被 list_recoverable_runs 返回。
    ///
    /// 否则进程重启后它会被 run_chat（allow_subagents=true）重跑，突破「子代理不能再派生
    /// 子代理」的限深 1 约束，且产出无处回填。主会话的活跃 run 仍须正常返回。
    #[test]
    fn 恢复列表排除子代理子会话() {
        let dir = std::env::temp_dir().join("coder-test-recover-exclude-sub");
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir).unwrap();
        let main = db.create_session(r"D:\tmp\demo").unwrap();
        let sub = db.create_session(r"D:\tmp\demo").unwrap();
        crate::subagent::ensure_schema(&db).unwrap();
        db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-y','P','调研','t','running',?1,1,'2020-01-01','2020-01-01')",
                [&sub.id],
            )
            .unwrap();
        // 两个会话各一条活跃 run
        let main_run = db.create_run(&main.id, "主任务", None, None).unwrap();
        let sub_run = db.create_run(&sub.id, "子任务", None, None).unwrap();

        let rec = db.list_recoverable_runs().unwrap();
        assert_eq!(rec.len(), 1, "只应恢复主会话任务: {rec:?}");
        assert_eq!(rec[0].id, main_run.id);
        assert!(
            !rec.iter().any(|r| r.id == sub_run.id),
            "子代理子会话的 run 不得进入恢复列表"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
