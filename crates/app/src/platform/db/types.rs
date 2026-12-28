//! 行 DTO 与建库前的独立辅助
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;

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
    /// **思考过程原文**（assistant 消息的 `reasoning_content`）。
    ///
    /// 为什么必须落库：思考块在流式期只经 SSE 事件下发，前端渲染在内存里；刷新后
    /// 一切以 `messages` 表重建，本列缺失就等于**整段思考永久消失**——而这恰是
    /// 用户回看时最想核对「模型当时怎么想的」的那部分。
    /// 为 `None` 表示本轮模型没吐思考（或旧数据），与「思考为空串」同义。
    pub reasoning: Option<&'a str>,
    /// goal 轮上下文（v4 的 `goal_id` / `goal_revision` / `goal_turn_id` 三列）；
    /// `None` = 非目标轮（三列写 NULL）。
    pub goal: Option<GoalContext<'a>>,
}

/// 一条消息所属的 **goal 轮上下文**（v4 的 `messages.goal_id` / `goal_revision` / `goal_turn_id`）。
///
/// 三列同生同灭：非目标轮全为 NULL；目标轮三列都写（`turn_id` = 产生这条消息的 `runs.id`）。
/// 用途：证据窗口的 goalContext 过滤、provenance 判定、按 turn 汇总 token 与证据型工具
/// 结果（`ledger.take_goal_turn_tokens(turn_id)` / `..._tool_results`）。
///
/// `Copy` 且只借用 `&str`，与 [`NewMessage`] 同一生命周期风格——调用点不引入额外分配。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalContext<'a> {
    pub goal_id: &'a str,
    pub revision: i64,
    pub turn_id: &'a str,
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

    /// 附加思考过程原文（assistant 消息）。空串归一为 `None`——存空串与不存
    /// 在 UI 上是同一件事（都不该渲染一个空的「思考过程」折叠块）。
    pub fn with_reasoning(mut self, reasoning: Option<&'a str>) -> Self {
        self.reasoning = reasoning.filter(|r| !r.trim().is_empty());
        self
    }

    /// 附加 goal 轮上下文（目标轮消息带三列；普通消息不调它，三列落 NULL）。
    #[allow(dead_code)]
    pub fn with_goal(mut self, goal: Option<GoalContext<'a>>) -> Self {
        self.goal = goal;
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
    /// 子代理会话回指派发者；`None` = 顶层会话。
    #[serde(default)]
    pub parent_session_id: Option<String>,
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
    /// 目前只有 `"context"`：首轮注入的上下文段 user 消息（技能/规则/记忆/MCP 状态等）。
    /// 该标记使「本轮是否已注入上下文段」成为**结构化判据**（查 `kind='context'`），
    /// 而不是对正文前缀做内容嗅探——用户粘贴同样前缀的文本不会造成误判。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// **思考过程原文**（assistant 消息的 `reasoning_content`）。
    ///
    /// 刷新后前端一律以 `messages` 表重建气泡，而思考块在流式期只存在于 SSE 事件里。
    /// 不落这一列的话，F5 之后「思考过程」折叠块就永久消失——用户回看时最想核对的
    /// 「模型当时怎么想的」那部分没有了，且没有任何报错。
    /// `None` = 本轮模型没吐思考，或旧数据（旧库无此列）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// goal 轮上下文（v4）：这条消息属于哪个目标的哪一版 / 哪一轮。
    ///
    /// 三列同生同灭：非目标轮全为 `None`（也包含 v4 之前的历史行）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_turn_id: Option<String>,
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
pub(in crate::platform::db) const INSERT_RUN_SQL: &str =
    "INSERT INTO runs(id, session_id, user_content, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
     VALUES(?1,?2,?3,?4,NULL,'pending',NULL,NULL,?5,?5,NULL)";

impl Run {
    /// 一条刚插入、尚未开始的 run（内存视图，字段须与 [`INSERT_RUN_SQL`] 写入的列一致）。
    pub(crate) fn pending(
        id: String,
        session_id: &str,
        user_content: &str,
        images: Option<&str>,
        ts: String,
    ) -> Self {
        Self {
            id,
            session_id: session_id.into(),
            user_content: user_content.into(),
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

/// 侧栏运行标记（联查最新 run 的摘要）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunBrief {
    pub id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// 这个 run 是否有挂起的 `ask_user_question` 在等人作答。
    ///
    /// 由路由层从进程内注册表补齐（DB 里没有这个事实）：前端只订阅**当前会话**的事件流，
    /// 没有它就无法发现「别的会话在等人作答」，那个 run 会静默占着活跃位到超时。
    #[serde(default)]
    pub pending_ask: bool,
    /// 挂起提问的第一个问题正文（通知用，已截断）；没有提问时省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_ask_text: Option<String>,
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
    /// 落成 `messages` 行时的 `kind` 标记（`None` = 默认 `input`）。
    ///
    /// 为什么存进表而不是只走内存：崩溃窗口里未消费的条目会在下次启动时被重放
    /// （`take_pending_run_inputs`），那时原始的内存副本已不存在——kind 不落库
    /// 就会在那条路径上退化成 `input`（前台显示成「用户中途插入」，与事实不符）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// 会话上下文原料的一行（`Db::recent_context_messages` 的形状）。
///
/// **形状定义在 db 而不是 polish**：它是查询结果，查询在 `db`，于是类型也必须在 `db`。
/// 定义在 `polish` 会让 `db -> polish` 成为一条只为类型而存在的依赖边，把两个原本
/// 单向的模块连成一个环（实测被 `archAcyclic.test.mjs` 抓到）。
///
/// 只有「这一行是什么」这个判断留在 `polish`（它知道 `ask_user_question` 与 `finish_task`
/// 的语义），本结构只挑列、不做任何业务判断。
#[derive(Debug, Clone, Default)]
pub struct ContextRow {
    pub role: String,
    pub content: String,
    pub tool_name: Option<String>,
    pub tool_args: Option<String>,
    pub tool_result: Option<String>,
    /// 随消息附带的图片（JSON 数组 `[{"mime":…,"data":…}]`，仅 user 消息会有）。
    pub images: Option<String>,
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

/// 把 `run_queue` 的一行映射成 [`QueuedRun`]。
///
/// **列顺序必须与各查询的 `SELECT` 列表一致**（`id, session_id, content, images, created_at`）。
pub(in crate::platform::db) fn queued_run_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<QueuedRun> {
    Ok(QueuedRun {
        id: r.get(0)?,
        session_id: r.get(1)?,
        content: r.get(2)?,
        images: r.get(3)?,
        created_at: r.get(4)?,
    })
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

/// 「某条消息不属于该会话」——回退历史里唯一的客户端错误。
///
/// 与 [`QueueFull`] 同构：用**独立类型**而非字符串匹配，HTTP 层靠
/// `err.is::<MessageNotInSession>()` 把它映射成 404。此前的实现是
/// `msg.contains("不属于会话")`——改一句文案，客户端错误就变成
/// 500「服务端内部错误」（用户看到「服务器坏了」），而且没有任何测试会红。
#[derive(Debug, Clone)]
pub struct MessageNotInSession {
    pub message_id: i64,
    pub session_id: String,
}

impl std::fmt::Display for MessageNotInSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "消息 {} 不属于会话 {}", self.message_id, self.session_id)
    }
}

impl std::error::Error for MessageNotInSession {}

/// 「该会话已有活跃任务」——**客户端**错（HTTP 409），不是服务端故障。
///
/// 与 [`QueueFull`] 同构：路由层靠 `err.is::<SessionBusy>()` 分流。此前 `retry_run` 把
/// `create_run_if_idle` 的**所有** `Err` 一律映射成 409，于是 DB 抖动时用户看到
/// 「会话已有任务在运行」，按提示等下去永远等不到。
#[derive(Debug, Clone)]
pub struct SessionBusy {
    pub active_run_id: String,
}

impl std::fmt::Display for SessionBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "该会话已有任务在运行中（{}），请等待完成或取消后再发送",
            self.active_run_id
        )
    }
}

impl std::error::Error for SessionBusy {}

/// 「这一组会话（父会话 + 它的全部子会话）同时在跑的任务数已达上限」。
///
/// 这是**客户端**错（HTTP 429），不是服务端故障：等一条跑完就能再提交。
///
/// 为什么用独立类型而不是把 `SessionBusy` 加个字段：两者的处置完全不同——
/// `SessionBusy` 说的是「**这一个**会话自己有任务在跑」（等它或取消它），
/// 本类型说的是「**整组**加起来满了」（换个会话也满，得先收掉一个队友）。
/// 塌成同一个类型，文案就只能二选一，而错的那一种会把用户引向无效操作。
#[derive(Debug, Clone)]
pub struct ConcurrencyFull {
    /// 生效的上限（父会话 + 子会话合计的在跑任务数）。
    pub limit: i64,
    /// 此刻在跑的条数。
    pub active: i64,
}

impl std::fmt::Display for ConcurrencyFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "本会话（含子会话）同时最多 {} 个任务在跑（当前 {} 个）。先等一条跑完，\
             或取消不需要的，再提交",
            self.limit, self.active
        )
    }
}

impl std::error::Error for ConcurrencyFull {}

/// 「会话已不存在」——同样是客户端错（HTTP 404），不是服务端故障。
#[derive(Debug, Clone)]
pub struct SessionGone;

impl std::fmt::Display for SessionGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "会话不存在（可能已被删除），无法为它创建任务")
    }
}

impl std::error::Error for SessionGone {}

/// 单个 run 的运行中补入输入上限（见 [`Db::MAX_INPUTS_PER_RUN`]）。
///
/// 与 [`QueueFull`] 同构：HTTP 层靠 `err.is::<InputFull>()` 映射成 429。
#[derive(Debug, Clone, Copy)]
pub struct InputFull {
    pub limit: i64,
}

impl std::fmt::Display for InputFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "该任务的待注入输入已满（上限 {} 条），请等当前轮次消费后再提交",
            self.limit
        )
    }
}

impl std::error::Error for InputFull {}

/// 任务 id：时间戳 + 进程内单调序号（简单唯一即可，会话 id 已含工作目录哈希）。
pub fn make_run_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "run-{}-{:04x}",
        crate::platform::clock::stamp_millis(),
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
        crate::platform::clock::stamp_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff,
    )
}

/// 解析 `messages.tool_calls` 列的原始 JSON（assistant 消息落库的 `Vec<ToolCall>` 序列化），
/// 提取 `(call_id, 工具名, 参数)` 三元组列表。
///
/// `pub(crate)`：成对历史判据也要用它数「声明了几次调用」——
/// 它是「成对历史」判据的唯一实现，不得在那里另写一份解析。
///
/// 格式与 `agent.rs` 落库时 `serde_json::to_string(&calls)` 的输出一致：
/// `[{"id":"call_x","type":"function","function":{"name":"read_file","arguments":"..."}}]`。
/// `arguments` 缺失/非字符串时返回空串（不阻断，调用方用 `{}` 兜底）。
///
/// 解析失败返回 `None`（调用方跳过该行），不因单条脏数据阻断整体补写。
pub(crate) fn parse_tool_call_ids(raw: &str) -> Option<Vec<(String, String, String)>> {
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
/// 自由函数而非 `Db` 方法：使其可在**已持有事务/连接**的调用点复用
/// （事务与 `Connection` 同接口，但类型不同，无法直接传递 `&self`）。
/// 当前唯一消费者是 `backfill_dangling_tool_results`（占位 tool 结果行原位落座）。
/// 锚点不存在 / 不属于该会话时不做任何改动（保持普通追加语义）。
pub(in crate::platform::db) fn place_message_after_conn(
    conn: &Connection,
    session_id: &str,
    message_id: i64,
    anchor_id: i64,
) -> anyhow::Result<()> {
    let Some(a) = anchor_seq_of(conn, session_id, anchor_id)? else {
        return Ok(());
    };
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
    place_between_conn(conn, session_id, message_id, a, next)
}

/// 把消息放到 `anchor_id` **之前**（表层顺序取前驱与锚点的中值）。
///
/// 与 [`place_message_after_conn`] 同一套判据，只是空档取在另一侧。用途唯一：
/// 「更早的半截正文」那一行必须排在本轮正文之前（见 `Db::place_message_before`）。
pub(in crate::platform::db) fn place_message_before_conn(
    conn: &Connection,
    session_id: &str,
    message_id: i64,
    anchor_id: i64,
) -> anyhow::Result<()> {
    let Some(b) = anchor_seq_of(conn, session_id, anchor_id)? else {
        return Ok(());
    };
    // 前驱 = 表层顺序严格小于锚点的最近一条。
    let prev: Option<f64> = conn
        .query_row(
            "SELECT COALESCE(surface_seq, CAST(id AS REAL)) AS s FROM messages
             WHERE session_id=?1 AND COALESCE(surface_seq, CAST(id AS REAL)) < ?2
             ORDER BY s DESC LIMIT 1",
            rusqlite::params![session_id, b],
            |r| r.get(0),
        )
        .optional()?;
    place_between_conn(
        conn,
        session_id,
        message_id,
        prev.unwrap_or(b - 1.0),
        Some(b),
    )
}

/// 锚点的表层顺序（没定过 `surface_seq` 的行取自身 id）。锚点不存在 / 不属于本会话时
/// 返回 `None`——锚点必须属于本会话，否则两端取值会跨会话串味（`surface_seq` 全局单调）。
fn anchor_seq_of(
    conn: &Connection,
    session_id: &str,
    anchor_id: i64,
) -> anyhow::Result<Option<f64>> {
    let anchor_seq: Option<Option<f64>> = conn
        .query_row(
            "SELECT surface_seq FROM messages WHERE id=?1 AND session_id=?2",
            rusqlite::params![anchor_id, session_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(anchor_seq.map(|s| s.unwrap_or(anchor_id as f64)))
}

/// 在 `lo` 与 `hi` 之间的空档里给消息定一个表层顺序——**唯一**实现（前/后两个方向共用）。
///
/// 中值退化为端点（浮点精度耗尽，需要同一空档被反复二分几十次才会发生）时退回
/// `lo + 1.0`：次序退化成「与后继相等、按 id 排」，但绝不产生 NaN，也不会退回到与
/// `lo` 相等而破坏严格次序。
fn place_between_conn(
    conn: &Connection,
    session_id: &str,
    message_id: i64,
    lo: f64,
    hi: Option<f64>,
) -> anyhow::Result<()> {
    let mid = hi.map(|b| (lo + b) / 2.0);
    let placed = match (mid, hi) {
        (Some(m), Some(b)) if m > lo && m < b => m,
        _ => lo + 1.0,
    };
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
pub(in crate::platform::db) fn cleanup_duplicate_active_runs(
    conn: &Connection,
) -> anyhow::Result<()> {
    // 找出每个会话中「除最新一条外」的活跃 run，全部终态化。
    //
    // **必须同时把 `phase` 置 NULL**（2026-12 审查 P3）：终态不清 phase 会留下
    // 「`cancelled` + `phase=thinking`」这种自相矛盾的读数（前端据此显示「思考中」而任务
    // 早已结束，且再也不会有下一帧来纠正）。`db/runs.rs::finish_run` 为同一不变量写了长注释
    // 并有反向对照用例（`终态时清空 phase`），本函数是它的第二个作者。
    let changed = conn.execute(
        "UPDATE runs SET status='cancelled', phase=NULL,
                            error='服务启动清理：同一会话存在多个活跃任务，保留最新一条',
                            updated_at=?1, finished_at=?1
         WHERE status IN ('pending','running')
           AND EXISTS (
                SELECT 1 FROM runs AS newer
                WHERE newer.session_id = runs.session_id
                  AND newer.status IN ('pending','running')
                  AND (newer.created_at > runs.created_at
                       OR (newer.created_at = runs.created_at AND newer.id > runs.id))
           )",
        rusqlite::params![crate::platform::clock::now_rfc3339()],
    )?;
    if changed > 0 {
        tracing::warn!(
            count = changed,
            "启动清理：把重复的并发活跃任务标记为 cancelled"
        );
    }
    Ok(())
}
