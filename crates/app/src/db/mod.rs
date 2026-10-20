//! SQLite 持久层：sessions / messages / settings。
//! 连接包在 std Mutex 中，只做同步小操作，不跨 await 持锁。

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

mod admin;
mod snapshots;
pub use snapshots::FileSnapshot;

/// `messages` 读数的缓存单元：值 + 生成时刻。
///
/// 时刻用 `std::time::Instant` 而不是墙钟：它单调、不受系统时间调整影响，
/// 而这个判据只关心「过了多久」，不关心绝对时刻。
#[derive(Debug, Default)]
pub(crate) struct MessageStatsCache {
    pub(crate) value: Option<MessageStats>,
    pub(crate) at: Option<std::time::Instant>,
    /// 缓存生成时连接上的 `total_changes()`。写入让这个数变大 => 缓存立即失效。
    ///
    /// 这是**失效判据的唯一实现**：messages 表的写点有十几处（INSERT / UPDATE
    /// superseded_by / UPDATE tool_result / DELETE by session ...），逐个调用
    /// invalidate 既分散又会漏，而漂移不报错、只让读数停在旧值。
    pub(crate) changes: u64,
}

/// `message_stats` 缓存的存活时长（毫秒）。
///
/// 取值的理由：这条查询全表扫（实测 39 MB / 11244 行 ≈ 53 ms），而健康端点被看门狗
/// 高频轮询，不能每请求扫一次；但新鲜度也不能由 300s 的周期维护决定——`Db::open`
/// 时库是空的，缓存会记住 0 并在头几分钟一直报错读数（实测踩到，两条既有用例当场变红）。
/// 取 10 秒：同一窗口内重复请求只算一次，同时让读数最迟 10 秒追上真实值——
/// 它本是容量趋势读数，这个滞后远小于人的感知。
pub(crate) const MESSAGE_STATS_TTL_MS: u128 = 10_000;

/// 连接包在 Mutex 中（Arc 包装以便多持有者共享，如 RunManager），只做同步小操作，不跨 await 持锁。
///
/// 第二个字段是**最近一次完整性校验**（`PRAGMA quick_check`）的结论编码。
/// 校验代价远高于 `SELECT 1` 探针，不能放进 `/api/health` 的每请求路径，故缓存在此：
/// `Db::open` 跑一次、周期维护（`maintain_storage`）再刷新，健康端点只读这个读数。
///
/// **为什么挂实例而不是进程级 static**（曾长期是 static，是个真实的测试缺陷）：
/// `Db::open` 会跑 `quick_check` 并写这个读数，而测试是并行跑的——任何模块打开的库都会
/// 覆盖它，于是「断言某个库损坏时读数应为失败」的用例会随机红
/// （`db::tests::quick_check_检出页级损坏` 与 `health::tests` 里几条都踩过，
/// 见 `.coder/memory/database-schema.md`）。结论本就是**一个连接**的属性，挂在实例上既
/// 消除了跨用例污染，也让语义更准：两个不同的库各说各话，而不是后开的那个说了算。
///
/// 取值：`0` = 尚未校验（刚起、或校验未及运行），`1` = 通过，`2` = 失败。
/// 用整数而非 `bool`：需要一个「未知」态与「通过」区分开，前者不应让健康判定变红。
#[derive(Clone)]
pub struct Db(
    pub Arc<Mutex<Connection>>,
    pub(crate) Arc<std::sync::atomic::AtomicU64>,
    /// `message_stats` 的 TTL 缓存（见 [`MessageStatsCache`]）。
    pub(crate) Arc<std::sync::Mutex<MessageStatsCache>>,
);

/// 测试专用：完整性读数覆盖值。取值：`-1` = 不覆盖（走实例上的真实读数）、`0` = 强制失败、
/// `1` = 强制通过、`2` = 强制未知（null）。
///
/// 生产路径下恒为 `-1`。测试用它驱动健康快照的三个分支（未知/通过/失败）——
/// 这三个分支里有两条在真实库上无法自然构造（没人能保证「尚未校验」或「通过」的时序），
/// 所以需要这个注入口。它是进程级的，故用完必须 `clear_integrity_status_for_test()`。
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
/// 与上下文段一样是**结构化判据**，前端据此把该类消息渲染成「任务执行中插入」的样式；
/// 与普通 user 消息的唯一区别就是这个标记，模型侧完全按普通 user 消息处理。
///
/// **呈现位置 = 真实时间线**：消息在轮边界作为普通追加落库（`surface_seq` 为空、按 id 排序），
/// 位于「上一轮全部输出之后、下一轮之前」；实时视图则由前端按插入时刻的 block 锚点定位
/// （`insertAnchor`）。不得再用 surface_seq 把它锚回首轮提问——那会让中途纠偏显示在会话顶部。
pub const INPUT_MESSAGE_KIND: &str = "input";

/// 工具返回的图片所补写的那条 user 消息（`messages.kind`）。
///
/// 为什么需要这个标记：它是「**图片由工具产生、随时可重拍**」与「**图片由用户上传、丢了就没了**」
/// 之间唯一的结构化区别。工具图片的保留上限（[`Db::prune_tool_images`]）只能回收前者；
/// 若靠正文前缀去猜，改一次文案就静默失效（把用户上传的图也回收掉）。
pub const TOOL_IMAGE_MESSAGE_KIND: &str = "tool_image";

/// 后台任务终态时回注的那条消息（`messages.kind`）。
///
/// 为什么单独一个标记而**不复用 `input`**：`input` 的语义是「用户在任务中途补入的纠偏」，
/// 前端据此渲染成「↩ 任务执行中插入」。把系统生成的后台任务结果混进去，
/// 界面就会陈述一件不实的事（用户以为那是自己说过的）。
///
/// 内容由 `crate::background_inject::render_finish_text` 生成（含状态/退出码/输出尾部）。
pub const BACKGROUND_TASK_MESSAGE_KIND: &str = "background_task";

/// 长期目标每轮注入的**提示词**消息（`messages.kind`）。
///
/// 为什么需要这个标记：goal 轮的提示词是宿主生成的（目标全文 + 上一轮收尾总结，实测单条
/// 一两千字符），却以普通 `role='user'` 落库——前端无从与「用户真的说的话」区分，只能渲染成
/// 右侧大气泡。一个 50 轮的目标会往会话里塞 50 块这样的气泡，把真正的对话彻底稀释。
/// 有了标记，前端就能把它折成一张默认折叠的卡片（与 `context` / `background_task` 同一手法）。
///
/// **写入判据唯一**在 [`crate::goal::is_current_goal_round`]（`goals.current_run_id == 本 run`），
/// **不得**用「该会话有活跃目标」代替：那会把同会话的用户插入、后台任务回注、队列任务
/// 一起标成 goal 轮提示词，前端就会把真实用户输入折进「长期目标」卡片里。
///
/// 老库中改动前落下的那些行由 [`crate::goal::ensure_schema`] 的幂等回填补齐
/// （正文形状判据 = `goal::PROMPT_TITLE_PREFIX` + `goal::PROMPT_TITLE_MARK`）。
pub const GOAL_ROUND_MESSAGE_KIND: &str = "goal_round";

/// 补入输入落库时 `messages.kind` 的**唯一**回落判据：条目自带 kind 用它，否则按 `input`。
///
/// 为什么必须是函数而不是三处 `unwrap_or`：同一条输入要经过**三条**落库路径——轮边界注入
/// （`agent::inject_pending_inputs`）、终态收尾补写（[`Db::finish_run`]）、以及「已提交未生效」
/// 的历史回读（`routes::pending_run_inputs_json`）。各写一份回落时，只要有一处漏了
/// `background_task`，界面就会在那条路径上把宿主回注的任务结果陈述成「用户中途插入」
/// （实测：前两条都带 kind，只有回读那条硬编码 `input`，于是 F5 与实时视图分叉）。
pub fn resolve_message_kind(kind: Option<&str>) -> &str {
    kind.unwrap_or(INPUT_MESSAGE_KIND)
}

/// 每个会话保留的**工具图片**条数上限（超出的旧图回收 base64，保留文字说明）。
///
/// 取值依据：一张全屏截图的 base64 实测 **3.75 MB**（PNG 2,815,871 字节；编码调优前是
/// 4.98 MB），而它同时是**磁盘**与**每次请求体**两笔开销——历史重建会把所有图重新发给模型，
/// 10 张就是几十 MB 的请求。取 3 的含义是「最近三张图仍在上下文里，更早的那张拍的已是过去」，
/// 需要看当前状态随时可以让工具再给一张（同一调用是幂等的）。
/// 最坏驻留 = 3 张 ≈ 11 MB/会话。
pub const TOOL_IMAGE_KEEP_LAST: i64 = 3;

/// 工具图片被回收后追加在原正文后的一句说明（同时给模型和看界面的人）。
pub const TOOL_IMAGE_RECLAIMED_NOTE: &str =
    "\n（该图片已回收：会话内只保留最近 3 张工具图片。需要这张图请重新执行对应工具。）";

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
    /// **会话级锁定模式**（[`crate::run_mode::RunMode`] 的字面值）：会话首次提交任务时写入，
    /// 此后该会话所有轮次都用它。`None` = 尚未提交过（模式仍可选）/ 默认全能力。
    ///
    /// 与 `runs.mode` 的关系：`runs.mode` 是**单条任务**的模式快照（恢复/子代理继承读它），
    /// `sessions.mode` 是**会话**的锁定值（创建新 run 时用它覆盖请求里的模式）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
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
    /// 运行模式（[`crate::run_mode::RunMode`] 的 DB 表示）：`None` = 默认全能力，
    /// `Some("plan")` = 只读。由 `/api/chat` 一次性写入，恢复与子代理派发都从这里读回。
    /// `alias = "role"` 是早期接口字面量，保留以免旧客户端 JSON 解析失败。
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
    /// 落成 `messages` 行时的 `kind` 标记（`None` = 默认 `input`）。
    ///
    /// 为什么存进表而不是只走内存：崩溃窗口里未消费的条目会在下次启动时被重放
    /// （`take_pending_run_inputs`），那时原始的内存副本已不存在——kind 不落库
    /// 就会在那条路径上退化成 `input`（前台显示成「用户中途插入」，与事实不符）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// 会话任务队列中的一条待执行输入（当前任务完成后自动作为新任务提交）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedRun {
    pub id: i64,
    pub session_id: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<String>,
    /// 运行模式（`runs.mode` 的同义列）。`None` = 默认全能力。
    ///
    /// 为什么队列必须带着它：出队时用 `create_with_mode(.., next.mode, ..)` 落成 run，
    /// 少了这一列就等于「只读模式排队的任务，真正跑起来变成全能力」——静默扩大权限。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub created_at: String,
}

/// 把 `run_queue` 的一行映射成 [`QueuedRun`]。
///
/// **列顺序必须与各查询的 `SELECT` 列表一致**（`id, session_id, content, images, mode, created_at`）：
/// 出队 / 单条读取 / 列表三处曾各写一份同样的闭包，任一处列序写错都不会报错，
/// 只会让该路径读出**错位**的字段（`mode` 与 `created_at` 互换这类）。
fn queued_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<QueuedRun> {
    Ok(QueuedRun {
        id: r.get(0)?,
        session_id: r.get(1)?,
        content: r.get(2)?,
        images: r.get(3)?,
        mode: r.get(4)?,
        created_at: r.get(5)?,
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
/// 自由函数而非 `Db` 方法：使其可在**已持有事务/连接**的调用点复用
/// （事务与 `Connection` 同接口，但类型不同，无法直接传递 `&self`）。
/// 当前唯一消费者是 `backfill_dangling_tool_results`（占位 tool 结果行原位落座）。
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
        rusqlite::params![crate::clock::now_rfc3339()],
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
        // 老库既有的超量工具图片就地回收（单张全屏截图 base64 约 4.98 MB）。
        // 此后由写入侧的每会话收敛与周期维护兜住，见 [`prune_tool_images_on`]。
        match prune_tool_images_on(&conn, TOOL_IMAGE_KEEP_LAST) {
            Ok(0) => {}
            Ok(n) => tracing::info!(count = n, "启动维护：回收超出上限的工具图片"),
            Err(e) => tracing::warn!("启动期工具图片回收失败（下轮维护重试）: {e:#}"),
        }
        reclaim_free_pages(&conn)?;
        // 完整性校验（页级结构 + 索引一致性）：`SELECT 1` 探针发现不了断电/部分写造成的页级
        // 损坏，而自迭代构建 + 看门狗重启正是这类中断的高发场景。此处跑一次并把结论缓存，
        // 供健康端点 O(1) 读取（不进每请求路径，代价见 `Db::quick_check`）。
        let db = Self(
            Arc::new(Mutex::new(conn)),
            Arc::new(std::sync::atomic::AtomicU64::new(INTEGRITY_UNKNOWN)),
            Arc::new(std::sync::Mutex::new(MessageStatsCache::default())),
        );
        db.quick_check()?;
        Ok(db)
    }

    pub fn create_session(&self, cwd: &str) -> anyhow::Result<Session> {
        let id = make_session_id(cwd);
        let title: String = crate::paths::cwd_basename(cwd).to_string();
        let ts = crate::clock::now_rfc3339();
        self.lock()?.execute(
            "INSERT INTO sessions(id, cwd, title, created_at, updated_at) VALUES(?1,?2,?3,?4,?4)",
            rusqlite::params![id, cwd, title, ts],
        )?;
        Ok(Session {
            id,
            cwd: cwd.into(),
            title,
            // 新模式会话尚未提交任务：`mode = NULL` = 模式仍可选。
            mode: None,
            created_at: ts.clone(),
            updated_at: ts,
        })
    }

    pub fn get_session(&self, id: &str) -> anyhow::Result<Option<Session>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, cwd, title, mode, created_at, updated_at FROM sessions WHERE id=?1",
        )?;
        let mut rows = stmt.query_map([id], |r| {
            Ok(Session {
                id: r.get(0)?,
                cwd: r.get(1)?,
                title: r.get(2)?,
                mode: r.get(3)?,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    /// 读会话的模式锁定状态：`(是否已锁定, 锁定的模式字面值)`。会话不存在返回 `None`。
    ///
    /// 「已锁定」不能由 `mode IS NULL` 推断：`NULL` 既表示「未锁定」也表示
    /// 「锁定为默认全能力」，必须读 `mode_locked` 列（见 [`Db::lock_session_mode`]）。
    pub fn session_mode_lock(&self, id: &str) -> anyhow::Result<Option<(bool, Option<String>)>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT mode_locked, mode FROM sessions WHERE id=?1")?;
        let mut rows = stmt.query_map([id], |r| {
            Ok((r.get::<_, i64>(0)? != 0, r.get::<_, Option<String>>(1)?))
        })?;
        Ok(rows.next().transpose()?)
    }

    /// **原子地**把会话的模式锁定为 `mode`（`None` = 锁成默认全能力）。
    ///
    /// 只在**尚未锁定**（`mode IS NULL`）时写入，返回锁定后的权威值。
    /// 单条 SQL 完成「条件更新 + 回读」，因此并发的两个首个任务不会写出两个不同的锁定值——
    /// 「先查后写」在两次 `/api/chat` 并发时会各自看到 NULL 并双双写入（后写覆盖先写）。
    ///
    /// 返回 `None` 表示会话不存在。
    pub fn lock_session_mode(
        &self,
        id: &str,
        mode: Option<&str>,
    ) -> anyhow::Result<Option<Option<String>>> {
        let conn = self.lock()?;
        // 只在未锁定时写入：`COALESCE` 保不住「显式锁成 Default（NULL）」这一情形，
        // 故用一个哨兵列语义——写入 `mode` 列的**非 NULL 哨兵**不能表达「锁成默认」，
        // 因此这里改用两列表意：`mode` 存字面值，`mode_locked` 存是否已锁定。
        let changed = conn.execute(
            "UPDATE sessions SET mode=?2, mode_locked=1, updated_at=?3 \
             WHERE id=?1 AND mode_locked=0",
            rusqlite::params![id, mode, crate::clock::now_rfc3339()],
        )?;
        let mut stmt = conn.prepare("SELECT mode FROM sessions WHERE id=?1")?;
        let mut rows = stmt.query_map([id], |r| r.get::<_, Option<String>>(0))?;
        let current = match rows.next() {
            Some(v) => v?,
            None => return Ok(None),
        };
        tracing::debug!(session = %id, changed, "会话模式锁定结果");
        Ok(Some(current))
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
        // 文件快照的登记一并删掉，镜像路径取出来留到提交后删文件
        // （两步的理由见 `snapshots::take_snapshot_backups_in_tx`）。
        let mut snap_ids = sub_session_ids.clone();
        snap_ids.push(id.to_string());
        let mirrors = snapshots::take_snapshot_backups_in_tx(&tx, &snap_ids)?;
        tx.commit()?;
        drop(conn);
        crate::snapshots::remove_mirrors(&mirrors);
        Ok(())
    }

    pub fn touch_session(&self, id: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET updated_at=?2 WHERE id=?1",
            rusqlite::params![id, crate::clock::now_rfc3339()],
        )?;
        Ok(())
    }

    /// 重命名会话标题。标题为空串时拒绝，避免把会话标题清空。
    ///
    /// **故意不刷新 `updated_at`**：侧栏按 `updated_at DESC` 排序，那个字段的意思是
    /// 「最近有过对话」，而改名只是改元数据。旧实现顺手刷新它，结果是
    /// 「重命名一条很久以前的会话」会把它整条顶到列表最前 —— 用户没做任何事却重排了列表。
    pub fn rename_session(&self, id: &str, title: &str) -> anyhow::Result<()> {
        let title = title.trim();
        if title.is_empty() {
            anyhow::bail!("标题不能为空");
        }
        self.lock()?.execute(
            "UPDATE sessions SET title=?2 WHERE id=?1",
            rusqlite::params![id, title],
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
        let ts = crate::clock::now_rfc3339();
        let mode = normalize_mode(mode);
        self.lock()?.execute(
            INSERT_RUN_SQL,
            rusqlite::params![id, session_id, user_content, mode, images, ts],
        )?;
        Ok(Run::pending(id, session_id, user_content, mode, images, ts))
    }

    pub fn get_run(&self, id: &str) -> anyhow::Result<Option<Run>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id=?1"))?;
            let mut rows = stmt.query_map([id], row_to_run)?;
            Ok(rows.next().transpose()?)
        })
    }

    /// 会话是否仍有活跃任务（pending/running）。
    ///
    /// 给「中断缺口落盘」当闸门：会话还在跑时，未返回的 tool 结果是进行中，
    /// 不是中断。若在 `GET /messages` 时把它们写成「进程重启中断」，用户会看到
    /// 假失败，而真实结果稍后入库会变成同一 call_id 两行——自愈会留下假失败、丢掉真结果。
    pub fn session_has_active_run(&self, session_id: &str) -> anyhow::Result<bool> {
        let n: i64 = self.lock()?.query_row(
            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
            [session_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// 覆盖已有 tool 结果正文（用于把误标的中断占位换成恢复出的真实子代理结果）。
    /// 找不到对应行时返回 `false`，不插入。
    pub fn update_tool_result_text(
        &self,
        session_id: &str,
        call_id: &str,
        result: &str,
    ) -> anyhow::Result<bool> {
        let n = self.lock()?.execute(
            "UPDATE messages SET tool_result=?3
             WHERE session_id=?1 AND tool_call_id=?2 AND role='tool' AND superseded_by IS NULL",
            rusqlite::params![session_id, call_id, result],
        )?;
        Ok(n > 0)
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

    /// 任务列表（任务管理面板 / 历史查询），按创建时间倒序。
    ///
    /// 三个可选项：`session_id` 限定会话，`status` 限定状态（可多值，任一命中即返回），
    /// `exclude_subagents` 排除子代理子会话（与 [`Db::list_sessions_with_runs`] 同一判据，
    /// 避免子代理子任务混入用户可见的任务列表）。
    ///
    /// `status` 用 IN 而非 `=`：`interrupted` / `cancelled` / `error` 这三个终态各有读者
    /// （排查中断、看被取消、看失败），一次查询就能拿到，不用逐状态各查一遍。
    /// 空 `status` 不作过滤（返回全部），避免「传空数组得到空结果」这种反直觉行为。
    ///
    /// `limit` 由调用方给上界（HTTP 层硬限制），避免一次拉出全表。
    pub fn list_runs(
        &self,
        session_id: Option<&str>,
        statuses: &[String],
        exclude_subagents: bool,
        limit: i64,
    ) -> anyhow::Result<Vec<Run>> {
        let conn = self.lock()?;
        let mut wheres: Vec<String> = Vec::new();
        if session_id.is_some() {
            wheres.push("session_id = ?1".into());
        }
        if !statuses.is_empty() {
            // 占位符从 ?2 起（?1 已被 session_id 占用），保证参数绑定顺序与 SQL 一致。
            let base = if session_id.is_some() { 2 } else { 1 };
            let ph: Vec<String> = (0..statuses.len())
                .map(|i| format!("?{}", base + i))
                .collect();
            wheres.push(format!("status IN ({})", ph.join(",")));
        }
        if exclude_subagents && table_exists(&conn, "subagent_runs").unwrap_or(false) {
            wheres.push(
                "session_id NOT IN (SELECT session_id FROM subagent_runs WHERE session_id IS NOT NULL)"
                    .into(),
            );
        }
        let where_sql = if wheres.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wheres.join(" AND "))
        };
        // limit 由调用方保证 >=1（HTTP 层 clamp）；SQL 里再夹一道，防意外传 0/负数。
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM runs {where_sql}
             ORDER BY created_at DESC, id DESC LIMIT {}",
            limit.clamp(1, 1000)
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut params: Vec<&dyn rusqlite::ToSql> = Vec::new();
        if let Some(sid) = session_id.as_ref() {
            params.push(sid);
        }
        for s in statuses {
            params.push(s);
        }
        let rows = stmt.query_map(params.as_slice(), row_to_run)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 全局待执行队列深度（`run_queue` 行数）。供健康自省报告「积压多少」。
    ///
    /// 与 `queued_counts()`（按会话分组）分工：本函数只要一个标量，避免为读一个总数
    /// 而拼出每会话的 map。
    pub fn queued_total(&self) -> anyhow::Result<i64> {
        self.lock().and_then(|conn| {
            // run_queue 表在旧库中可能不存在（未被 enqueue 过），退化为 0 而不是报错。
            if !table_exists(&conn, "run_queue").unwrap_or(false) {
                return Ok(0);
            }
            Ok(conn.query_row("SELECT COUNT(*) FROM run_queue", [], |r| r.get(0))?)
        })
    }

    /// 会话列表 + 各会话最新任务摘要（侧栏运行标记），按 updated_at 降序。
    ///
    /// 默认**排除子代理子会话**（`exclude_subagents=true`）：子代理为执行子任务会各建一个
    /// 真实 sessions 行，若不排除，它们会与用户主任务并列混入侧栏「任务」列表。
    /// 判据 = 该会话已被某条 `subagent_runs.session_id` 引用（侧栏据此过滤）。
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
            "SELECT s.id, s.cwd, s.title, s.mode, s.created_at, s.updated_at,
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
                mode: r.get(3)?,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
            };
            let brief = match r.get::<_, Option<String>>(6)? {
                Some(id) => Some(RunBrief {
                    id,
                    status: r.get(7)?,
                    phase: r.get(8)?,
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
    /// **调用方必须先确认会话没有活跃 run**（见 [`Db::session_has_active_run`]）。
    /// 会话还在跑时，未返回的 tool 是进行中，不是中断；误补会写成假失败。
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
    /// 补写的占位行按 `surface_seq` 中值鎢定在声明它的 assistant 之后（经
    /// [`place_message_after_conn`]），保证展示顺序不依赖 id；忽略已被压缩取代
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
        let ts = crate::clock::now_rfc3339();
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
            rusqlite::params![id, status, crate::clock::now_rfc3339()],
        )?;
        Ok(())
    }

    /// 更新任务阶段（thinking/tool/subagent，侧栏与恢复用）。
    pub fn update_run_phase(&self, id: &str, phase: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET phase=?2, updated_at=?3 WHERE id=?1",
            rusqlite::params![id, phase, crate::clock::now_rfc3339()],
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
    /// 为何 `run_inputs` 也要收尾：它是**运行中补入输入**的落库副本，只在「活跃 run 的崩溃
    /// 恢复窗口」里有消费者（[`Db::take_pending_run_inputs`] 供 `run_dispatch` 重放）。
    /// 已关联消息的条目只是副本，未关联消息的条目则先在本事务内转为 `messages(kind='input')`，
    /// 再统一删除副本；这样终态不会丢掉已经提交、但尚未到达注入边界的用户输入。
    ///
    /// 两者此前都留在表里（`mark_run_input_consumed` 只置 `consumed=1`、从不行删），
    /// 于是每个长命会话的「插入过几次输入」就永久累积几行——违反 7x24 标准的数据有界。
    /// 终态落库失败时记 `tracing::error!`，不吞掉原因。
    ///
    /// 生产路径禁止 `let _ = db.finish_run(...)`：失败会让 run 停在 pending/running，
    /// `idx_runs_one_active` 锁死该会话。本包装是唯一允许的「尽力而为」出口。
    pub fn finish_run_or_log(&self, id: &str, status: &str, error: Option<&str>) {
        if let Err(e) = self.finish_run(id, status, error) {
            tracing::error!(run = %id, status, "终态落库失败: {e:#}");
        }
    }

    pub fn finish_run(&self, id: &str, status: &str, error: Option<&str>) -> anyhow::Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE runs SET status=?2, error=?3, updated_at=?4, finished_at=?4 WHERE id=?1",
            rusqlite::params![id, status, error, crate::clock::now_rfc3339()],
        )?;
        // 终态前把尚未关联真实消息的输入补写为 user 消息，再删除副本。
        // 这一步必须和终态更新、run_inputs 清理处于同一事务：否则进程在两者之间退出
        // 会让用户已经提交的输入既不在消息历史里，也不再有活跃消费者可以恢复。
        {
            let pending: Vec<(i64, String, Option<String>, Option<String>)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, content, images, kind FROM run_inputs
                     WHERE run_id=?1 AND message_id IS NULL ORDER BY id",
                )?;
                let rows = stmt.query_map([id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                })?;
                rows.collect::<Result<_, _>>()?
            };
            let session_id: String =
                tx.query_row("SELECT session_id FROM runs WHERE id=?1", [id], |r| {
                    r.get(0)
                })?;
            let ts = crate::clock::now_rfc3339();
            for (input_id, content, images, kind) in pending {
                // kind 沿用条目自带的（未指定则退化为 `input`，与历史行为一致）。
                let kind = resolve_message_kind(kind.as_deref());
                tx.execute(
                    "INSERT INTO messages(session_id, role, content, images, kind, created_at)
                     VALUES(?1, 'user', ?2, ?3, ?4, ?5)",
                    rusqlite::params![session_id, content, images, kind, ts],
                )?;
                let message_id = tx.last_insert_rowid();
                tx.execute(
                    "UPDATE run_inputs SET consumed=1, message_id=?2 WHERE id=?1",
                    rusqlite::params![input_id, message_id],
                )?;
            }
        }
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
            rusqlite::params![
                id,
                outcome_payload(status, error),
                crate::clock::now_rfc3339()
            ],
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
            rusqlite::params![run_id, payload, crate::clock::now_rfc3339()],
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
        let ts = crate::clock::now_rfc3339();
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

    /// 单个 run 的**待注入输入上限**。
    ///
    /// 与 [`Db::MAX_QUEUE_PER_SESSION`] 同口径：`POST /api/runs/:id/input` 是 LAN 可达的
    /// 无鉴权端点，活跃窗口内 inbox / `run_inputs` 若无上限即可把内存和磁盘灌满。
    /// 上限取 100：远超正常纠偏次数，又能挡住滥用。`finish_run` 会清掉该 run 的输入行。
    pub const MAX_INPUTS_PER_RUN: i64 = 100;

    /// 追加一条待注入输入（运行中的任务）。返回落库后的记录。
    ///
    /// 只入队不直接插消息：agent 在轮边界从队列取出并作为 user 消息插入，
    /// 保证注入点总落在「一次 assistant 请求完成之后」，不会插进工具调用与结果之间。
    /// 超过 [`Db::MAX_INPUTS_PER_RUN`] 时返回 [`InputFull`]。
    pub fn push_run_input(
        &self,
        run_id: &str,
        content: &str,
        images: Option<&str>,
        kind: Option<&str>,
    ) -> anyhow::Result<RunInput> {
        let ts = crate::clock::now_rfc3339();
        let conn = self.lock()?;
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM run_inputs WHERE run_id=?1",
            [run_id],
            |r| r.get(0),
        )?;
        if pending >= Self::MAX_INPUTS_PER_RUN {
            return Err(InputFull {
                limit: Self::MAX_INPUTS_PER_RUN,
            }
            .into());
        }
        conn.execute(
            "INSERT INTO run_inputs(run_id, content, images, kind, consumed, message_id, created_at)
             VALUES(?1,?2,?3,?4,0,NULL,?5)",
            rusqlite::params![run_id, content, images, kind, ts],
        )?;
        Ok(RunInput {
            id: conn.last_insert_rowid(),
            run_id: run_id.into(),
            content: content.into(),
            images: images.map(String::from),
            consumed: false,
            message_id: None,
            created_at: ts,
            kind: kind.map(String::from),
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
                "SELECT id, run_id, content, images, consumed, message_id, created_at, kind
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

    /// 某会话下**尚未落成消息**的补入输入（`consumed` 为假或 `message_id` 为空）。
    ///
    /// 为什么需要它：`POST /api/runs/:id/input` 只把输入写进 `run_inputs`，真正的
    /// `messages` 行要等到 agent 循环走到**轮边界**才插入（那是保证消息序列安全的唯一时机）。
    /// 于是这段窗口里前端一旦 F5 / 切换会话，历史重建拿不到任何痕迹 —— 用户刚敲进去的纠偏
    /// 内容凭空消失，且无从判断「是没提交成功，还是还没生效」。
    ///
    /// 本方法让历史重建路径能把它们以 `pending` 形态一并返回，前端据此显示为「待生效」气泡。
    /// 按会话过滤：`run_inputs` 只带 run_id，会话归属要靠 `runs` 关联。
    pub fn list_pending_run_inputs_for_session(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Vec<RunInput>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT i.id, i.run_id, i.content, i.images, i.consumed, i.message_id, i.created_at, i.kind
             FROM run_inputs i JOIN runs r ON r.id = i.run_id
             WHERE r.session_id=?1 AND (i.consumed=0 OR i.message_id IS NULL)
             ORDER BY i.id",
        )?;
        let rows = stmt.query_map([session_id], row_to_run_input)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// 某 run 的全部输入（按入队顺序）。**仅测试使用**：生产路径按会话查询
    /// （[`Db::list_pending_run_inputs_for_session`]，历史重建要的是「某会话下尚未落成消息的输入」）。
    #[cfg(test)]
    pub fn list_run_inputs(&self, run_id: &str) -> anyhow::Result<Vec<RunInput>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, run_id, content, images, consumed, message_id, created_at, kind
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
        mode: Option<&str>,
    ) -> anyhow::Result<QueuedRun> {
        let ts = crate::clock::now_rfc3339();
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
            "INSERT INTO run_queue(session_id, content, images, mode, created_at) VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![session_id, content, images, mode, ts],
        )?;
        Ok(QueuedRun {
            id: conn.last_insert_rowid(),
            session_id: session_id.into(),
            content: content.into(),
            images: images.map(String::from),
            mode: mode.map(String::from),
            created_at: ts,
        })
    }

    /// 取出队首（FIFO）并**原子删除**——「取出即出队」，避免并发/重启下同一条被提交两次。
    pub fn dequeue_run(&self, session_id: &str) -> anyhow::Result<Option<QueuedRun>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let row: Option<QueuedRun> = tx
            .query_row(
                "SELECT id, session_id, content, images, mode, created_at FROM run_queue
                 WHERE session_id=?1 ORDER BY id LIMIT 1",
                [session_id],
                queued_run_row,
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
                "SELECT id, session_id, content, images, mode, created_at FROM run_queue WHERE id=?1",
            )?;
            let mut rows = stmt.query_map([id], queued_run_row)?;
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

    /// 修改一条排队输入的**正文**（用户在执行前编辑待执行任务）。
    ///
    /// **只更新 `content`**，`images` 与 `mode` 原样保留：
    /// - `images` 是用户已经选定的附件，一次文字编辑不该把它丢掉；
    /// - `mode`（`plan` = 只读）是**权限语义**。若编辑顺带把它重置，就等于给出一个
    ///   「改一次错别字即静默扩权」的入口 —— 那正是 `QueuedRun::mode` 这一列要防的事
    ///   （见其字段文档与 `routes::runs::update_queue`）。需要换模式时请撤销后重新排队。
    ///
    /// 返回是否确有该条目。返回 `false` 时**什么都没写**：条目要么已被出队（出队是
    /// 「取出即删除」的原子动作，此刻它已经变成 run），要么已被用户撤销，
    /// 调用方据此回 404 而不是假装改成功。
    pub fn update_queued_run(&self, id: i64, content: &str) -> anyhow::Result<bool> {
        let n = self.lock()?.execute(
            "UPDATE run_queue SET content=?2 WHERE id=?1",
            rusqlite::params![id, content],
        )?;
        Ok(n > 0)
    }

    /// 会话的待执行队列（按入队顺序）。
    pub fn list_queued_runs(&self, session_id: &str) -> anyhow::Result<Vec<QueuedRun>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, content, images, mode, created_at FROM run_queue
                 WHERE session_id=?1 ORDER BY id",
            )?;
            let it = stmt.query_map([session_id], queued_run_row)?;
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
        let ts = crate::clock::now_rfc3339();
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

    /// 会话内是否存在上下文段消息（**含已被压缩取代的行**）。
    ///
    /// 首轮注入判据：已存在 → 不再重复注入（重启/多轮/续跑均幂等）。
    /// 必须看全量而不只看可见行：一个会话**一辈子只注入一条**上下文段
    /// （`rebuild_messages_from_history` 用它做幂等），若只数可见行，压缩把那条
    /// 取代掉之后就会「再注入一次」，用户在历史里看到两遍工作区上下文。
    pub fn has_context_message(&self, session_id: &str) -> anyhow::Result<bool> {
        self.has_kind_message(session_id, CONTEXT_MESSAGE_KIND)
    }

    /// 会话内是否存在指定 `kind` 的消息（**含已被压缩取代的行**）。
    ///
    /// 通用化的注入判据：每种一次性注入的段落/工具对有自己的 `kind` 标记，
    /// 首轮注入前查一次即可保证幂等（重启 / 多轮 / 续跑一致）。
    /// 与 [`Db::has_context_message`] 同样看全量而不只看可见行——被压缩取代的行不再可见，
    /// 若只数可见行，压缩之后就会「再注入一次」，用户在历史里看到两遍。
    pub fn has_kind_message(&self, session_id: &str, kind: &str) -> anyhow::Result<bool> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id=?1 AND kind=?2",
            rusqlite::params![session_id, kind],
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
        let ts = crate::clock::now_rfc3339();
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
    /// 正文与工具结果的字符数合计（历史的逻辑体积，**不含**图片 base64）
    pub bytes: i64,
    /// `messages.images` 列的字符数合计（图片 base64）。
    ///
    /// 为什么要单独报：`bytes` 有意不含图片，于是「截图把库撑大」这件事在健康读数上
    /// 完全看不见。实测两次全屏截图就往库里写了 **9.97 MB**
    /// （单张约 4.98 MB），而同期 `bytes` 只有 35 KB、`db.main_bytes` 从 160 KB 跳到 10.4 MB
    /// ——三个读数没有一个说得出「是图片在长」。
    /// 回收口径见 [`Db::prune_tool_images`]（工具图片按会话保留上限即时回收，
    /// 用户上传的截图不回收）。
    pub images_bytes: i64,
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
        kind: r.get(7)?,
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

/// 工具图片保留上限的执行处：把每个会话**超出最新 [`TOOL_IMAGE_KEEP_LAST`] 张**的
/// 工具图片（`kind='tool_image'`）的 base64 回收掉，只留一句说明。
///
/// 为什么必须回收（实测，2026-09-25）：一个会话里两次全屏截图就往
/// `messages.images` 写了 **9.97 MB**，而同一时刻 `messages.bytes`（只算正文）只有 35 KB、
/// `/api/health` 三个读数没有一个说得出「是图片在长」。这些 base64 不只是占库：
/// 历史重建会把它们**逐条重新发给模型**，于是每次请求都带着全部历史截图。
///
/// 只回收工具图片，**不碰用户上传的图**（`images` 同样落在这一列，但 kind 为空）：
/// 用户贴的截图丢了就回不来，工具截的图重拍一张就有。
///
/// 幂等：条件要求 `images IS NOT NULL`，已回收过的行不会被再次改写（也不会重复追加说明）。
/// 返回被回收的行数。
fn prune_tool_images_on(conn: &Connection, keep: i64) -> anyhow::Result<u64> {
    let reclaimed = conn.execute(
        "UPDATE messages
            SET images = NULL,
                content = COALESCE(content,'') || ?1
          WHERE kind = 'tool_image'
            AND images IS NOT NULL AND images <> ''
            AND id NOT IN (
                SELECT id FROM (
                    SELECT id, row_number() OVER (PARTITION BY session_id ORDER BY id DESC) AS rn
                      FROM messages
                     WHERE kind = 'tool_image' AND images IS NOT NULL AND images <> ''
                ) WHERE rn <= ?2
            )",
        rusqlite::params![TOOL_IMAGE_RECLAIMED_NOTE, keep],
    )?;
    Ok(reclaimed as u64)
}

/// [`prune_tool_images_on`] 的 `Db` 入口。
impl Db {
    /// 单个会话的即时回收：在**插入新的工具图片之后**立刻调用，把该会话的驻留量当场钉回上限，
    /// 而不是等到下一轮小时级维护（一次连续截几十张图的任务不该先把库撑起来）。
    pub fn prune_tool_images(&self, session_id: &str) -> anyhow::Result<u64> {
        let conn = self.lock()?;
        let reclaimed = conn.execute(
            "UPDATE messages
                SET images = NULL,
                    content = COALESCE(content,'') || ?1
              WHERE session_id = ?2 AND kind = 'tool_image'
                AND images IS NOT NULL AND images <> ''
                AND id NOT IN (
                    SELECT id FROM messages
                     WHERE session_id = ?2 AND kind = 'tool_image'
                       AND images IS NOT NULL AND images <> ''
                     ORDER BY id DESC LIMIT ?3
                )",
            rusqlite::params![TOOL_IMAGE_RECLAIMED_NOTE, session_id, TOOL_IMAGE_KEEP_LAST],
        )?;
        Ok(reclaimed as u64)
    }

    /// 本会话所有工具图片行的 `(行 id, 图片是否仍在)`，用于把**内存历史**与库里的回收结果对齐。
    ///
    /// 见 [`tool_image_states_on`]：没有这张表，调用方就只能靠正文前缀去认「这条是工具图」，
    /// 改一次文案就静默失效，还有把用户上传的图一并清掉的风险。
    pub fn tool_image_states(&self, session_id: &str) -> anyhow::Result<Vec<(i64, bool)>> {
        let conn = self.lock()?;
        tool_image_states_on(&conn, session_id)
    }
}

/// [`Db::prune_tool_images`] 的判据表：本会话每一条工具图片行的 `(id, 图片是否还在)`。
///
/// 为什么调用方需要它：内存里的 `messages` 与本 run 的历史**同构但没有 kind**，
/// 光看正文前缀去认「这条是工具图」会在改文案时静默失效。用 DB 行 id 对齐
/// （`messages[i]` ↔ `msg_ids[i]`）就能精确判定，且**用户上传的图不在这张表里**，
/// 因此绝不会被顺手清空。
fn tool_image_states_on(conn: &Connection, session_id: &str) -> anyhow::Result<Vec<(i64, bool)>> {
    let mut stmt = conn.prepare(
        "SELECT id, COALESCE(images,'') <> '' FROM messages
          WHERE session_id=?1 AND kind='tool_image'",
    )?;
    let rows = stmt
        .query_map([session_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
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
///
/// **两个动作的成败互相独立**（这层包装的全部意义）：回收与 WAL 截断在结构上被拆开，
/// 截断**无条件执行**，因此不存在「某条 `?` 分支漏了截断」的可能。历史形态就是三条
/// 失败分支（`incremental_vacuum` / `pragma_update` / `VACUUM`）各自 `?` 直接上抛，
/// 而它们恰恰是 `-wal` 最可能很大的时刻（回收失败往往因为被占用或磁盘紧张）——
/// 已提交数据继续只停在 `-wal` 里，丢失风险窗口不必要地拉长。规则要求「每个返回分支
/// 都须截断 WAL」，这里用结构而非纪律来保证它。
pub fn reclaim_free_pages_on(conn: &Connection) -> anyhow::Result<()> {
    let reclaimed = reclaim_free_pages_inner(conn);
    // 截断与回收成败无关：WAL 是否膨胀与空闲页数量无关（见 `checkpoint_truncate`）。
    // 先做回收再截断的顺序也对：VACUUM 会重写整库并刷新 WAL，截断放在其后才真正收起文件。
    checkpoint_truncate(conn);
    reclaimed
}

/// [`reclaim_free_pages_on`] 的回收部分（不含 WAL 截断，由外层无条件负责）。
fn reclaim_free_pages_inner(conn: &Connection) -> anyhow::Result<()> {
    let page_count = pragma_i64(conn, "page_count");
    let page_size = pragma_i64(conn, "page_size").max(1);
    if page_count <= 0 {
        return Ok(());
    }
    let before = pragma_i64(conn, "freelist_count");
    if before == 0 {
        // 无空闲页可回收（WAL 截断已由外层完成）。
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
            mode TEXT,
            mode_locked INTEGER NOT NULL DEFAULT 0,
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
            kind TEXT,
            consumed INTEGER NOT NULL DEFAULT 0,
            message_id INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS run_queue(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            content TEXT NOT NULL,
            images TEXT,
            mode TEXT,
            created_at TEXT NOT NULL
        );
        -- 任务级文件快照：写类工具动手**之前**把原文件镜像一份，供「撤销本次任务的改动」用。
        --
        -- `UNIQUE(run_id, path)` 是刻意的：同一任务里第二次改同一个文件时，撤销要回到的是
        -- **任务开始前**的状态，不是上一轮之间。有了唯一约束 + `INSERT OR IGNORE`，
        -- 「只存最初那份」由数据库保证，而不是靠先查后写的竞态。
        -- `kind`：overwrite=原文件存在（backup 指向镜像）；create=原本不存在（撤销=删除）；
        -- skipped_large=文件超过镜像上限（撤销对它无能为力，必须如实列出来而不是静默跳过）。
        CREATE TABLE IF NOT EXISTS file_snapshots(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            path TEXT NOT NULL,
            kind TEXT NOT NULL,
            backup TEXT,
            bytes INTEGER,
            created_at TEXT NOT NULL,
            UNIQUE(run_id, path) ON CONFLICT IGNORE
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
        CREATE INDEX IF NOT EXISTS idx_run_queue_session ON run_queue(session_id, id);
        -- 快照的删除入口是「按会话/按任务回收」，表会随写类工具调用线性增长，必须有索引。
        CREATE INDEX IF NOT EXISTS idx_file_snapshots_session ON file_snapshots(session_id, id);",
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

    // 一次性归位：给**上一版二进制**写下的工具图片补上 `kind='tool_image'`。
    //
    // 为什么必须补而不是只等新数据：图片保留上限按 `kind` 认领收对象，而 `kind` 是这个
    // 机制同时引入的——不回填的话，线上库里已经躺着的几十 MB 截图（实测两次
    // 全屏截图就写了 9.97 MB）永远回收不掉，等于修了龙头忘了水池。
    //
    // 判据是那条正文的**固定形状**（`[工具 <名字> 返回图片，以下为图片内容]`），
    // 它只由 `agent::persist_tool_results` 一处生成，用户上传的图片消息不长这样，
    // 因此不会把用户的图误标成可回收。只处理还带着 base64 的行（回收过的无需再动）。
    let backfilled = conn.execute(
        "UPDATE messages SET kind = ?1
          WHERE kind IS NULL AND role = 'user'
            AND images IS NOT NULL AND images <> ''
            AND content LIKE '[工具 % 返回图片，以下为图片内容]'",
        rusqlite::params![TOOL_IMAGE_MESSAGE_KIND],
    )?;
    if backfilled > 0 {
        tracing::info!(count = backfilled, "模式归位：为既有工具图片补上 kind 标记");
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

    // — sessions：补会话级模式锁定列（`mode` 字面值 + `mode_locked` 是否已锁定）—
    //
    // 两列分开是刻意的：`mode = NULL` 既可能表示「未锁定」也可能表示「锁定为默认全能力」，
    // 用一个 `mode` 列无法区分二者。老库补列后 `mode_locked` 默认 0 → 既有会话仍可自由选模式
    // （与历史行为一致：老会话从未锁定过）。
    add_column_if_missing(conn, "sessions", "mode TEXT")?;
    add_column_if_missing(conn, "sessions", "mode_locked INTEGER NOT NULL DEFAULT 0")?;

    // — run_queue：补 `mode` 列（排队的任务也要带上运行模式）—
    // 队列行出队时会落成 runs 行；若队列不带 mode，用户以只读模式排队的任务会在真正
    // 执行时被静默升级成全能力（`create_with_mode(.., None, ..)`）。
    // 老库的残留行 mode 为 NULL → 按默认模式，与历史行为一致。
    add_column_if_missing(conn, "run_queue", "mode TEXT")?;

    // — run_inputs：补 `kind` 列（补入来源的标记）—
    //
    // 为什么存进表：补入的来源不只一种（用户中途纠偏 / 后台任务结束回注），
    // 它们在崩溃恢复路径（`take_pending_run_inputs`）上会被重放——那条路径没有原始内存副本，
    // 不落库就会退化成 `input`（前台把后台任务结果陈述成「用户中途插入」，与事实不符）。
    // 老库残留行 kind 为 NULL → 按 `input` 处理，与历史行为一致。
    add_column_if_missing(conn, "run_inputs", "kind TEXT")?;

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
    conn.execute(
        "DELETE FROM run_inputs WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)",
        [id],
    )?;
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
        let it = stmt.query_map([SUBAGENT_ORPHAN_SWEEP_MAX as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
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
pub(crate) fn table_exists(conn: &Connection, table: &str) -> anyhow::Result<bool> {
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
mod tests;
