//! MCP 客户端集成（仅客户端方向）：coder 作为 MCP client 连接外部 MCP server
//! （stdio 子进程 / streamable HTTP），把服务器暴露的工具注入 agent 循环
//! （工具全名 `mcp__<server>__<tool>`，即前缀 `mcp__` + server 名 + `__` + tool 名），
//! 工具调用转发到对应服务器。
//!
//! # 配置来源（两层，**项目级按会话 cwd 解析**）
//!
//! ```text
//! <数据目录>/mcp.json                全局配置（%APPDATA%\coder\mcp.json，兜底）
//! <会话 cwd>/.coder/mcp.json        项目级配置（优先；每个工作区各一份）
//! ```
//!
//! 项目根**不是一个进程级单例**：它与规则 / 记忆同一口径，按**当前会话的 cwd** 解析
//! （`crates/app/src/engine/agent/mod.rs` 的 `rules::collect(cwd)` 那一层）。
//! 一个「按项目」的配置若在启动时加载成单例，它实际上就是全局级——换目录开会话时指向的
//! 仍是启动目录，另有配置的工作区被完全忽略。因此本模块的**读路径一律带 `cwd`**，
//! 条目按 [`McpServer::config_root`] 归属到各自的根。
//!
//! 两处格式相同（与 pi / Claude Desktop 的 mcp.json 兼容）：
//! ```json
//! { "mcpServers": {
//!   "ahk":    { "command": "node", "args": ["server.js"], "env": { "K": "V" }, "lifecycle": "lazy" },
//!   "github": { "url": "https://...", "headers": { "Authorization": "Bearer ..." } }
//! } }
//! ```
//! 每个 server 可选字段：`enabled`（默认 true）；`lifecycle`：`eager`（默认，启动时连接）/
//! `lazy`（**按需**：不自动连接，工具也不预先下发，由 `mcp_reconnect` 显式请求触发）；
//! `requestTimeoutMs`（连接与工具调用超时，默认 30s/60s）。
//!
//! # 根注册表与有界性
//!
//! 项目层不再是「启动期那一个根」，而是一张**根注册表**（[`McpManager::roots`]）：
//! 第一次有会话在某工作区里跑任务时登记该根，之后由周期任务
//! （[`McpManager::reload_if_changed`]）对它刷新与回收。上界有两条硬约束：
//! - 活跃任务所在工作区 ∪ 置顶工作区**永不回收**（它们随时会被用到）；
//! - 其余根按 LRU 回收，总数不超 [`MAX_PROJECT_ROOTS`]（显式常量，见那里的理由）。
//!   回收 = 丢掉该根的项目条目（drop 即断开连接）并从注册表移除。
//!
//! 为何不把 [`McpManager`] 改成「每会话一个实例」：MCP server 是重资源
//! （stdio 子进程 / HTTP 会话），每会话一份会把全局条目的连接复制 N 份。
//! 现在的结构是「一份连接池 + 每条目归属到一个根 + 读路径按根过滤」，
//! 全局条目只有一条连接，跨会话共享（`source=global` 的条目永不属于任何根）。
//!
//! # 热重载（文件监测）
//!
//! 进程启动后 [`McpManager::reload_if_changed`] 由周期任务（`watch.rs::spawn_mcp_watch`）
//! 调用：传入「活跃根集合」，比较全局文件与**每个已注册根**的项目文件的指纹
//! （存在性 + mtime + 大小），一旦变化即重读并**差量对账**（新增 / 删除 / 改动 / 不变四类
//! 分别处理；未变化的根连接一个都不动）。因此外部新增/编辑/恢复 `mcp.json` 后
//! 无需重启进程即可生效——文件丢失后重新写回也能被自动找回。
//!
//! 容错：任一 server 连接失败只把该 server 标记为 Failed（记录原因），不阻塞 coder 启动；
//! 每次任务开始（`ensure_eager_connected`）会对该会话视图内未连接的 **eager** server 重试连接。
//!
//! # 按需加载（lazy，2026-10-11 改）
//!
//! 连接到 server 才可能知道它有哪些工具（要握手 + `tools/list`），因此**没连上就不下发**。
//! `lazy` server 在任务开始时也不连接，其工具不进请求；模型从首轮上下文的「MCP 服务器」
//! 段得知可按需加载，调 `mcp_reconnect(server=…)` 后其工具从**下一个工具轮**起下发
//! （靠 [`McpManager::revision`] 让每轮的能力边界比较察觉，见 `agent::CapabilitySnapshot`）。
//! 原因：MCP 工具的 schema 是固定注入的上下文开销，实测一份全量 IDA/逆向工具链约 21 万
//! token/请求——与任务无关时纯属浪费，而「这个任务要不要用 IDA」只有看到任务的模型才知道。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::model::ClientConfig;
use rmcp::service::RunningService;
use tokio::sync::RwLock;

// 子模块：本模块只留类型声明与装配。
// 兄弟子模块之间用 `use crate::integrations::mcp::{…}` 取对方条目，因此下面用整段重导出。
//
// `#[allow(unused_imports)]` 是**必要**的：这些 glob 是给**兄弟子模块**用的，
// mod.rs 自己一句都不引用；而 `pub(in crate::integrations::mcp)` 的作用域不足以让 rustc 认定
// 「可能被外部使用」，于是逐条报 unused（实测 5 条）。
// 改成 `pub(crate)` 能消警告，但那是把 mcp 的私有条目放大到全 crate——
// 不该为消警告放宽封装。
mod building;
mod calling;
mod config;
mod connect;
mod loading;
mod mutate;
mod roots;
mod transport;

#[allow(unused_imports)]
pub(in crate::integrations::mcp) use self::building::*;
#[allow(unused_imports)]
pub(in crate::integrations::mcp) use self::calling::*;
#[allow(unused_imports)]
pub(in crate::integrations::mcp) use self::config::*;
#[allow(unused_imports)]
pub(in crate::integrations::mcp) use self::connect::*;
#[allow(unused_imports)]
pub(in crate::integrations::mcp) use self::loading::*;
#[allow(unused_imports)]
pub(in crate::integrations::mcp) use self::mutate::*;
#[allow(unused_imports)]
pub(in crate::integrations::mcp) use self::transport::*;

// 下面这些原本就是 `pub`（对外/对全 crate 可见），单独用 `pub use` 提回去：
// `MAX_WHEN_USE_CHARS`（`system_prompt.rs` 用）。
pub use self::config::MAX_WHEN_USE_CHARS;
#[allow(unused_imports)]
pub(crate) use self::roots::active_roots;
#[allow(unused_imports)]
pub(crate) use self::transport::full_tool_name;

/// 工具全名分隔符（server 与 tool 之间）。
pub const TOOL_SEPARATOR: &str = "__";

/// MCP 工具全名命名空间前缀：`mcp__<server>__<tool>`。
///
/// 与插件（[`crate::integrations::plugins`]）的 `ex__` 前缀互不重叠——否则同名 MCP server 与插件
/// （例如都叫 `github`）会产出完全相同的工具名，上游以 400
/// `the tool name is invalid or duplicated` 拒收（实测 deepseek 渠道）。
pub const TOOL_PREFIX: &str = "mcp__";

/// 连接超时（秒）：serve 握手/发现卡死时兜底退出，避免拖垮启动/任务。
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// 工具调用超时（秒）：对齐内置 run_command 的默认上限。
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// 内存里同时保留的**项目根**上限（不含全局层）。
///
/// 显式常量 + 理由（7x24 标准要求有界且可解释）：每个保留的根都占着一批 MCP 连接
/// （stdio 子进程 / HTTP 会话，都是重资源），而历史工作区数量是**无界**的——不设上限就会
/// 随会话数单调增长。8 覆盖「一个人同时开着的几个工程」这一真实场景；
/// 活跃任务所在的根与置顶工作区**不受此上限约束**（见 [`McpManager::prune_roots`]：
/// 正在用的根不能因为上限被丢掉，正确性优先于界）。
pub(crate) const MAX_PROJECT_ROOTS: usize = 8;

/// 空闲根的保留时长：超过且不在活跃集合里的根被回收。
///
/// 10 分钟的理由：够长到「同一个人连续发几条消息」不必重连项目级 server（stdio 的
/// `npx` 冷启动实测量级是秒），又够短到「换了个工程就再也不回来」时不白占连接。
const PROJECT_ROOT_IDLE_KEEP: Duration = Duration::from_secs(10 * 60);

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

/// MCP 客户端管理器：进程生命周期内持有全部 server 连接的运行时状态。
/// 线程安全：状态读写走 RwLock，工具调用在锁外进行（克隆 Arc 句柄）。
pub struct McpManager {
    /// 全局配置目录（`<数据目录>/mcp.json` 所在处）。
    data_dir: PathBuf,
    servers: RwLock<Vec<McpServer>>,
    /// 已加载的项目根：归一化键（[`root_key`]）→ 注册项。
    ///
    /// 上界见 [`MAX_PROJECT_ROOTS`] 与 [`McpManager::prune_roots`]。
    roots: Mutex<BTreeMap<String, RootEntry>>,
    /// `<数据目录>/mcp.json` 的指纹：全局层只有一个槽位。
    ///
    /// **不要**把它下沉到每个根里：同一个全局文件会在 N 个根里各存一份指纹，
    /// 全局文件一变就要对账 N 次，而第一次就把它记成「已生效」了——其余 N-1 次白跑。
    global_fp: Mutex<crate::platform::hot_reload::FileFingerprint>,
    /// 读不出来的 scope 键（`""` = 全局层，其余为归一化根键）。
    ///
    /// 存在的理由：读失败时内存里这个 scope 的条目**保持上一次成功读到的那份**，而写回是
    /// 「以内存快照整份覆盖盘上那份」（[`McpManager::persist_config`]）。若启动时就没读到
    /// （解析错误 / I/O 错误），内存里是**空**的——此时任何一次开关动作都会把盘上那份
    /// 覆盖成 `{"mcpServers": {}}`，修一个引号就能找回的配置变成一条不剩。
    /// 因此写回前必须确认该 scope 的**上一次读盘是成功的**，否则拒写并告诉用户先修文件。
    read_failed: Mutex<BTreeSet<String>>,
    /// 工具集合代次：任何可能改变「已连接 server 的工具集合」的动作都使其 +1。
    ///
    /// 消费者是 `agent::CapabilitySnapshot`——它决定**每个工具轮**是否重建下发集合。
    /// 没有它，AI 在本轮调用 `mcp_reconnect` 连接一个 server 后，其工具要等到**下一个
    /// run** 才会出现在 `tools` 里（本轮模型看不到自己刚加载的工具，只能干等）。
    ///
    /// 递增点必须是「工具集合真的可能变了」的操作：连接成功、断开、启用/禁用、重载对账。
    /// 宁可多递增一次（多重建一次 schema，代价是一次克隆），也不漏——漏掉的那种失效
    /// 表现为「工具连上了但模型看不到」，静默且难归因。
    revision: AtomicU64,
}

pub struct McpServer {
    pub name: String,
    pub config: McpServerConfig,
    /// 该条目来自哪个配置文件（决定写回目标与展示来源）。
    pub source: ConfigSource,
    /// 项目条目所属的工作区根（**归一化键**，`None` = 全局条目）。
    ///
    /// 存归一化键而不是原始路径：它是**归属标识**，判定在热路径上
    /// （每个工具轮 `tool_defs(cwd)` 都要过一遍），必须是一次字符串比较，
    /// 不能每次重新归一化。原始路径（展示 / 落盘）由
    /// [`McpManager::project_config_path`] 按调用方的 cwd 拼。
    pub config_root: Option<PathBuf>,
    pub status: McpStatus,
    /// 「连接尝试」代次：每次 `connect_many` 标记 Connecting 时递增。
    ///
    /// 存在的理由：连接是异步且慢的，而期间用户可能断开/禁用/改配置。写回结果时
    /// 只凭名字定位就会把刚置下的 `Idle` 又拨回 `Connected`（「点了停止它自己又连上」）。
    /// 代次 + 「状态仍是 Connecting」两条一起才能确认这次结果仍属于当前期望。
    pub generation: u64,
}

pub enum McpStatus {
    /// 尚未尝试连接（lazy 且未触发 / disabled 之外的初始化态）
    Idle,
    /// 正在连接（并发启动时短暂出现）
    Connecting,
    /// 已连接：持有保活句柄（Drop 即断开）与工具定义
    Connected {
        running: Arc<RunningService<rmcp::RoleClient, ClientConfig>>,
        tools: Vec<crate::contracts::ToolDef>,
    },
    /// 连接失败（记录原因与**失败种类**；后续任务会重试）
    Failed {
        error: String,
        /// 失败能不能靠「等一等 / 修配置 / 装依赖」自己好起来。
        ///
        /// 为什么必须分类而不是只记一句错误文本：`Failed` 同时装着两件性质不同的事——
        /// ① **永久**失败（`command` 指向的可执行文件不存在、`url`/`command` 都没配），
        ///    重连一万次结果一字不差；② **瞬态**失败（握手超时、子进程崩了一次），
        ///    下一轮可能就好了。两者的可执行动作完全不同（改配置 vs 再等等），
        ///    而错误文本本身答不了这个问题（本仓真实发生过：ida-pro-mcp 少写 `--stdio`、
        ///    browser 的 `dist/` 没构建），人只能去翻启动日志猜。
        ///
        /// 这个分类**不进** `/api/health` 的 `degraded_because`：MCP 失败整族都不参与
        /// `status` 判定（见 `health::snapshot`），它只经 `failed_detail[].kind` 外显。
        kind: McpFailureKind,
    },
}

/// MCP 连接失败的**种类**：决定「要不要再试」与「该给人什么动作」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum McpFailureKind {
    /// 永久失败：配置本身决定了它不可能连上（可执行文件不存在 / 配置缺字段）。
    /// 重连无意义，修的是配置或环境。
    Permanent,
    /// 瞬态失败：握手超时、子进程异常退出等，下一轮重连有意义。
    Transient,
}

impl McpFailureKind {
    /// 展示用的判据码（小写下划线，`failed_detail[].kind` 直接发它）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permanent => "permanent",
            Self::Transient => "transient",
        }
    }
}

/// 把一条连接错误**按可自愈性**归类（唯一实现，`connect_many` 与测试共用）。
///
/// 判据是「重试有没有意义」，不是「错误文本好不好看」：
/// - `command` 指向的路径根本不存在（Windows `ENOENT` 表现为退出码 `-4058`，
///   错误串里同时带 `ENOENT` 与 `program not found`）→ 永久；
/// - **子进程根本没起来且 OS 错误码是 2 / 3** → 永久（见下面那段注释：中文 locale 下
///   没有 `ENOENT` 字样，只靠英文字面量会把它误判成瞬态）；
/// - 配置缺 `command` 与 `url`、或字段为空 → 永久（这是配置校验错误，不是网络抖动）；
/// - 其余（超时 / 握手被拒 / 子进程启动后立刻关闭）→ 瞬态，下一轮再试有意义。
///
/// **宁可把瞬态误判成瞬态**：把一次真实超时标成永久会让用户以为配置坏了去乱改配置。
/// 反过来（永久标成瞬态）只是多一次必然失败的重试，代价是一次握手超时。
pub(in crate::integrations::mcp) fn classify_failure(error: &str) -> McpFailureKind {
    // 配置校验错误：`build_transport` 的原话。
    if error.contains("配置缺少 command 或 url")
        || error.contains("command 为空")
        || error.contains("url 为空")
    {
        return McpFailureKind::Permanent;
    }
    // 可执行文件 / 命令不存在：node 的 `ENOENT`、Windows 的 `program not found`、
    // Rust `std::io` 的 `entity not found`。
    let lower = error.to_lowercase();
    if lower.contains("enoent")
        || lower.contains("program not found")
        || lower.contains("entity not found")
        || lower.contains("no such file")
    {
        return McpFailureKind::Permanent;
    }
    // **子进程没起来 + OS 错误码 2 / 3 = 配置里的路径不存在**，而中文 locale 下这条错误
    // 长这样：`启动子进程 D:/…/nothing.exe 失败: 系统找不到指定的路径。 (os error 3)`
    // ——上面那几个**英文字面量**一个都不含，于是「配置写错了一个路径」被报成 `transient`，
    // 等于告诉人去「再等等」（实测：本轮隔离探针抓到的原形）。
    // 只认 `启动子进程` 这个前缀（`transport.rs` 拼的 spawn 失败），不全局匹配 `os error N`：
    // 同样的错误码若出现在握手 / 工具列表阶段，那不是配置错，判成永久会让用户去乱改配置。
    if error.contains("启动子进程")
        && (error.contains("(os error 2)") || error.contains("(os error 3)"))
    {
        return McpFailureKind::Permanent;
    }
    McpFailureKind::Transient
}

impl McpServer {
    fn is_connected(&self) -> bool {
        matches!(self.status, McpStatus::Connected { .. })
    }

    /// 是否按需连接（`lifecycle: "lazy"`）：不随任务开始自动连接，工具也不预先下发。
    /// 缺省（未写 / 其它值）一律 eager，与 `reconcile` 的既有判据同口径。
    fn is_lazy(&self) -> bool {
        self.config.lifecycle.as_deref() == Some("lazy")
    }

    /// 条目归属的根键（归一化）；`None` = 全局条目。
    ///
    /// `config_root` 只可能由 [`root_key`] 的 `String` 构造，故 `to_str` 恒 `Some`；
    /// 真出现非 UTF-8 路径时按「不属于任何根」处理（= 全局），这也是安全的一侧。
    fn root_key(&self) -> Option<&str> {
        self.config_root
            .as_deref()
            .and_then(std::path::Path::to_str)
    }

    /// 本条目是否就是 `addr` 指向的那一条（不分配）。
    fn matches(&self, addr: &EntryKey) -> bool {
        self.name == addr.name && self.root_key() == addr.root.as_deref()
    }
}

/// 条目的**地址**：归属根键（`None` = 全局层）+ server 名。
///
/// 为什么不能只用名字定位：同名条目在全局层与每个项目层各存一份（视图层才判定谁胜出），
/// 因此「按名找条目」在多根共存下会命中错的那一条——断开的可能是**别的工程**的连接，
/// 而本工程那条还在跑。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::integrations::mcp) struct EntryKey {
    pub(in crate::integrations::mcp) root: Option<String>,
    pub(in crate::integrations::mcp) name: String,
}

impl EntryKey {
    /// 由一个条目的身份字段构造地址（连接/断开/写回三条路径共用，不各写一份）。
    pub(in crate::integrations::mcp) fn of(s: &McpServer) -> Self {
        Self {
            root: s.root_key().map(str::to_string),
            name: s.name.clone(),
        }
    }
}

impl McpManager {
    /// 在 `cwd` 视角下可见的条目：**全局层 + 该 cwd 的项目层，同名时项目条目胜出**。
    ///
    /// 这是「项目级覆盖全局」的**唯一**实现。两层在存储上并存（见 `read_scope` 的说明），
    /// 因此「谁胜出」只能在这一层决定；把它散进各个读方法就会有一处漏掉，
    /// 表现为「设置了项目级覆盖，但全局那份又回来了」。
    ///
    /// `cwd` 为空（没有工作区，如未打开会话的设置页）⇒ **只认全局层**：
    /// 「没有工作区」不允许被解释成「所有工作区」（那样会让 A 工程的项目配置
    /// 出现在 B 工程的工具集里，而这个错误是静默的）。
    pub(in crate::integrations::mcp) fn visible<'g>(
        servers: &'g [McpServer],
        cwd: &str,
    ) -> Vec<&'g McpServer> {
        let Some(key) = root_key(cwd) else {
            return servers.iter().filter(|s| s.config_root.is_none()).collect();
        };
        // 该根声明的名字集合：全局层里同名的那些被遮住。
        let overlay: std::collections::BTreeSet<&str> = servers
            .iter()
            .filter(|s| s.root_key() == Some(key.as_str()))
            .map(|s| s.name.as_str())
            .collect();
        servers
            .iter()
            .filter(|s| match s.root_key() {
                Some(k) => k == key,
                None => !overlay.contains(s.name.as_str()),
            })
            .collect()
    }

    /// 在 `cwd` 视角下按名解析条目地址（“找得到”与“能操作”必须同判据）。
    ///
    /// 可见条目里拿到的那一条就是用户/模型指的那一条：同名项已被 [`Self::visible`]
    /// 去重，所以这里不会“猜”——猜错的代价是断开别的工程的连接。
    async fn addr_in_view(&self, cwd: &str, name: &str) -> Option<EntryKey> {
        let guard = self.servers.read().await;
        Self::visible(&guard, cwd)
            .into_iter()
            .find(|s| s.name == name)
            .map(EntryKey::of)
    }
}

// ---------------------------------------------------------------------------
// 配置加载（全局 + 项目级）
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests;
