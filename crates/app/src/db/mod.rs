//! SQLite 持久层：sessions / messages / settings。
//! 连接包在 std Mutex 中，只做同步小操作，不跨 await 持锁。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

mod admin;
/// 写类工具的改动读数（`run_file_edits` 表），交付里 `files` 块的唯一来源。
mod file_edits;
/// 成功执行过的执行类工具调用（`run_execs` 表），`finish_task` 验证门禁的唯一判据来源。
mod run_execs;
// 本模块只留 `Db` 结构体、跨仓引用的常量与装配；各关心点的方法在下面子模块里。
// 导入是双侧 glob：子模块 `use super::*` 能看到父模块的私有绑定（它是后代），
// 所以 `Db` / `Connection` / 各 DTO 不必在每个子文件里各写一遍。
// 每个 glob 都不能省：子模块之间没有直接 use 关系，都靠父模块这条绑定互相看到。
/// 会话持久目标（`session_goals` 表）：`/goal` 的唯一状态存储。
mod goals;
mod inputs;
mod messages;
/// 逐链迁移（`v(n) → v(n+1)`），由 `Db::open` 在启动期调用一次。
pub(crate) mod migrations;
mod runs;
/// 定时任务（`scheduled_tasks` 表）：一条「路径 + 指令 + 排期」，到点建一条普通会话 + 一轮普通任务。
mod scheduled;
mod schema;
mod sessions;
mod stats;
mod storage;
/// 子代理的持久层读数（子会话 / 并发计数 / 交付认领），见其模块文档。
mod subagent;
mod todos;
mod types;

use self::migrations::{migrate_to, MAX_MIGRATION_STEPS, MIN_MIGRATABLE_VERSION};
use self::schema::*;
use self::stats::*;
use self::storage::*;
use self::types::*;

// 对外（`crate::db::X`）仍被引用的条目必须重新导出：`pub use` 要求条目本身是 `pub`。
pub use self::runs::{BlockedAsk, DanglingCall, CANCEL_REQUESTED_KEY_PREFIX, RECOVERY_KEY_PREFIX};
pub(crate) use self::schema::delete_session_rows;
pub(crate) use self::schema::table_exists;
// 「成对历史」判据的唯一解析实现：数「这条 assistant 声明了几次调用」。
// 不重新导出的话 `use self::types::*` 的 glob 不会把 `pub(crate)` 项传到 `crate::db` 之外。
pub use self::goals::{
    GoalUpdate, SessionGoal, DEFAULT_GOAL_MAX_TURNS, GOAL_STATUS_ACTIVE, GOAL_STATUS_BLOCKED,
    GOAL_STATUS_BUDGET_LIMITED, GOAL_STATUS_COMPLETE, GOAL_STATUS_PAUSED,
    GOAL_STATUS_USAGE_LIMITED, UNLIMITED_GOAL_TURNS,
};
// 维护轮已经持有连接，必须走 `_on` 变体（`Db` 的那把锁不可重入，见 `prune_file_edits`）。
pub(crate) use self::file_edits::{prune_file_edits_on, FileEdit};
pub(crate) use self::run_execs::prune_run_execs_on;
pub(crate) use self::subagent::{prune_subagent_delivery_on, UndeliveredChild};
pub(crate) use self::types::parse_tool_call_ids;
// 定时任务：表读写 + DTO（路由与领域模块 `crate::schedule` 都经 `crate::db::X` 使用）。
pub use self::scheduled::{
    NewScheduledTask, ScheduleFull, ScheduledTask, ScheduledTaskPatch, KIND_CRON, KIND_INTERVAL,
};

pub use self::types::ContextRow;
pub use self::types::InputFull;
pub use self::types::Message;
pub use self::types::MessageNotInSession;
pub use self::types::NewMessage;
pub use self::types::QueueFull;
pub use self::types::Run;
pub use self::types::RunEvent;
pub use self::types::RunInput;
pub use self::types::Session;
pub use self::types::SessionBusy;
pub use self::types::SessionGone;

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
/// 数据目录的新类型（tuple struct 内的 `pub(crate) name: Type` 形态会让 rustc 报语法错）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirPath(pub(crate) PathBuf);

/// 一次终态落库失败的重试项（[`Db::finish_run_or_log`] 入队，周期维护重试）。
#[derive(Debug, Clone)]
pub(crate) struct FinishRetry {
    pub(crate) run_id: String,
    pub(crate) status: String,
    pub(crate) error: Option<String>,
}

/// 终态落库失败的重试队列上限。
///
/// `finish_run` 失败极罕见（SQLITE_BUSY / 磁盘压力 / 连接锁中毒），256 条足够覆盖
/// 一次故障窗口；超出时丢最旧并记 error——那条 run 仍可由重启恢复兜住。
pub(crate) const MAX_FINISH_RETRIES: usize = 256;

#[derive(Clone)]
pub struct Db {
    pub conn: Arc<Mutex<Connection>>,
    pub(crate) changes: Arc<std::sync::atomic::AtomicU64>,
    /// `message_stats` 的 TTL 缓存（见 [`MessageStatsCache`]）。
    pub(crate) stats_cache: Arc<std::sync::Mutex<MessageStatsCache>>,
    /// 终态落库失败的重试队列（有界），见 [`FinishRetry`]。
    ///
    /// 没有它时，`finish_run_or_log` 只记一条日志就继续释放活跃 entry：库里的 run
    /// 停在 `running`，`idx_runs_one_active` 锁死该会话，只能等下一次进程重启恢复。
    pub(crate) finish_retries: Arc<Mutex<Vec<FinishRetry>>>,
    /// 数据目录（打开时的那一个）。目标模块的进程级锁按它分键，并行测试互不阻塞。
    #[allow(dead_code)]
    pub(crate) dir: DirPath,
}

impl Db {
    /// 本库所在的数据目录（见字段文档：只用于进程级锁分键，不作为路径推导入口）。
    pub(crate) fn data_dir(&self) -> &std::path::Path {
        self.dir.0.as_path()
    }
}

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

/// 子代理终态时回注的那条消息（`messages.kind`）。
///
/// 与 `background_task` 分开的理由相同：界面必须说准**这是谁说的话**。
/// 它是子代理的交付，既不是用户中途插入的纠偏，也不是后台命令的结束通知。
pub const SUBAGENT_RESULT_MESSAGE_KIND: &str = "subagent_result";

/// 子代理交付标记的键前缀（`settings` 表：`subagent_delivery:<child_run_id>`）。
///
/// 值只记「谁赢了这次交付」（`tool` = `wait_subagent` 已交付 / `inject` = 已回注成消息），
/// 判据与回收见 [`Db::claim_subagent_delivery`] 与 [`Db::prune_subagent_delivery`]。
///
/// **常量住 db 而不是 `crate::subagent`**：交付裁定是持久层的事（跨进程有效），
/// 而 `subagent` 模块依赖 `db`。常量放在上层模块会让 `db ⇄ subagent` 成环
/// （`archAcyclic.test.mjs` 的红线）。
pub const SUBAGENT_DELIVERY_KEY_PREFIX: &str = "subagent_delivery:";

/// 规则 `globs` 判定回溯的工具消息条数上限。
///
/// 为什么有上限：`tool_touched_paths` 每个 run 的 system 装配都要跑一次，而会话可以无限长；
/// 只取最近这么多条既是性能保护，也符合 `globs` 的语义——早已退出上下文窗口的文件
/// 不再算「在上下文里」。50 条足够覆盖一次典型任务的读写面。
pub const MAX_TOUCHED_ARGS: usize = 50;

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

/// 会话列表单次返回的**默认**条数（侧栏首屏）。
///
/// 无上限时 `list_sessions_with_runs` 会把整个 sessions 表拉进内存并序列化给前端，
/// 随运行时间线性增长（7x24 要求内存有界）。但**有上限不等于有分页**：一个写死的
/// `LIMIT 500` 会让第 501 条以后的会话在界面上**永久不可达**（侧栏看不到，也没有
/// 按 id 直达的读端点）——那不是容量问题，是可访问性问题。
///
/// 所以默认页与硬上限分开：请求可以带 `?limit=` 要更多（`GET /api/sessions`），
/// 侧栏底部因此能给出「显示更早的会话」。
pub(crate) const DEFAULT_SESSION_LIST_ROWS: usize = 500;
/// 会话列表单次返回的**硬上限**（条）。
///
/// 取 5000：仍然是一份有界的内存与响应体（每行只有会话元数据 + 一条 run 摘要），
/// 同时远超真实使用量。`limit` 超界时**夹到这值**而不是报错：这里要防的是「一次请求
/// 拉太多」，而报错会让那个用户彻底看不到更早的会话。
pub(crate) const MAX_SESSION_LIST_ROWS: usize = 5000;

#[cfg(test)]
mod compaction_tests;
#[cfg(test)]
mod inputs_tests;
#[cfg(test)]
mod startup_tests;
#[cfg(test)]
mod tests;
