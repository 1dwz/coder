//! 配置模型：来源、指纹、server 条目与超时解析
//!
//! **`impl McpManager` 在原文件里是一整块**，切分后每个承载它的文件各写一个同类型
//! `impl` 块（Rust 允许）：`implHead` / `implTail` 显式声明接缝，不靠猜。

use crate::integrations::mcp::{DEFAULT_CALL_TIMEOUT, DEFAULT_CONNECT_TIMEOUT};

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::integrations::mcp) struct McpConfigFile {
    #[serde(default)]
    pub(in crate::integrations::mcp) mcp_servers: HashMap<String, McpServerConfig>,
    /// 本仓**不认识**的顶层键，原样保留并在写回时带回去。
    ///
    /// 不加这一条的后果（2026-12 对抗审查第十四轮 P3，无需任何故障即可复现）：
    /// 写回是「以内存快照**整份覆盖**盘上那份」，而快照只装本仓认识的字段——
    /// 用户在 `mcp.json` 里手写的 `$schema` / 其他客户端的扩展键，在设置页点一次开关
    /// 之后就静默消失了。
    #[serde(flatten)]
    pub(in crate::integrations::mcp) extra: BTreeMap<String, serde_json::Value>,
}

/// 配置条目的来源（决定该 server 的写回文件，与「项目覆盖全局」的展示口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigSource {
    /// `<数据目录>/mcp.json`
    Global,
    /// `<项目根>/.coder/mcp.json`
    Project,
}

impl ConfigSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ConfigSource::Global => "global",
            ConfigSource::Project => "project",
        }
    }
}

/// 项目级配置文件在某个工作区根下的路径：`<根>/.coder/mcp.json`。
///
/// 唯一实现：根注册、读写回、展示三处都必须拼出同一个路径，各写一份就会在
/// 「改了一处、另一处仍指向旧位置」时静默失效。
pub(crate) fn project_config_path_for(root: &Path) -> PathBuf {
    root.join(crate::platform::paths::PROJECT_CONFIG_DIR)
        .join("mcp.json")
}

/// 工作区根 → 归一化键；空/纯空白 → `None`（= 没有工作区，只认全局层）。
///
/// 归一化口径与置顶工作区、工作区别名**同一个实现**
/// （[`crate::platform::paths::normalize_workspace_path`]）：Windows 下 `D:\\a` 与 `d:\\a/`
/// 必须是同一个根，否则同一个工作区会在「注册根」与「按 cwd 查条目」两侧被当成两处，
/// 表现为「本工作区的项目配置时有时无」。
pub(in crate::integrations::mcp) fn root_key(cwd: &str) -> Option<String> {
    let t = cwd.trim();
    if t.is_empty() {
        return None;
    }
    let key = crate::platform::paths::normalize_workspace_path(t);
    // `normalize_workspace_path` 对空串返回空串；只有纯分隔符的路径同样没有意义。
    (!key.trim_matches('\\').is_empty()).then_some(key)
}

/// 一个已加载的项目根。
///
/// 为什么需要它（而不是只留 `servers` 里的条目）：**项目文件可能还不存在**。
/// 只按条目记根的话，「新建 `.coder/mcp.json`」这件事永远没人发现——根要在条目为空时
/// 也被记住（连同它的指纹），才能在文件出现的第一时间被对账进来。
pub(in crate::integrations::mcp) struct RootEntry {
    /// 原始路径：落盘与展示用（归一化键只用于比较，不是给人看的）。
    pub(in crate::integrations::mcp) path: PathBuf,
    /// `<根>/.coder/mcp.json` 的指纹（`None` = 文件不存在）。
    ///
    /// 口径见 [`crate::platform::hot_reload::FileFingerprint`]——MCP 与插件共用唯一实现。
    pub(in crate::integrations::mcp) fp: crate::platform::hot_reload::FileFingerprint,
    /// 最近一次被「需要」的时刻（注册 / 触达）。有界回收的 LRU 依据。
    pub(in crate::integrations::mcp) last_used: Instant,
}

/// 单个 MCP server 的配置（兼容 pi / Claude Desktop 的 mcp.json 字段）。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    /// stdio 子进程的可执行文件（与 `url` 二选一）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// stdio 子进程参数
    #[serde(default)]
    pub args: Vec<String>,
    /// stdio 子进程环境变量（追加）
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// streamable HTTP 端点（与 `command` 二选一）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// HTTP 请求头（如 Authorization），随每个请求发送
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// 是否启用（默认 true；false 的 server 不连接也不暴露工具）
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// eager（启动连接，默认）| lazy（首次任务前连接）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<String>,
    /// 连接与工具调用超时（毫秒；缺省回落 30s/60s）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_timeout_ms: Option<u64>,
    /// 何时该连接本 server 的一句话提示（如「需要反编译 / 交叉引用 / 固件分析时」）。
    ///
    /// **写给模型做选型**，只影响展示（首轮上下文段 / `GET /api/mcp/servers` / 设置页卡片），
    /// **不参与**连接、超时与生命周期决策。为什么需要它：`lazy` server 的工具不预先下发，
    /// 模型只看到名字（+ 传输）时无从判断「这个任务要不要它」，这句话就是唯一依据。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_use: Option<String>,
    /// 工具**白名单**（server 的裸工具名，精确匹配；非空时只有列表里的工具才对模型可见）。
    ///
    /// 借鉴 QwenLM/qwen-code 的 per-server `includeTools`（见 `docs/research/qwen-code.md` §4 ⑫）：
    /// 面对 100+ 工具的 server（浏览器自动化、反编译），把绝大多数工具从 schema 里摘掉能省下
    /// 大量 token。缺省/空 = 不限（全部可见）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include_tools: Vec<String>,
    /// 工具**黑名单**（server 的裸工具名，精确匹配）：列表里的工具不下发、也不可调用。
    ///
    /// 与 `includeTools` 同时出现时黑名单优先（两者都不满足即不可见）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_tools: Vec<String>,
    /// 本仓**不认识**的其他键，原样保留并在写回时带回去（同 [`McpConfigFile::extra`]）。
    ///
    /// 现实例子：其他 MCP 客户端的扩展字段、拼错的键（`lifecircle`——留着比静默删掉好，
    /// 用户能从文件里看到自己的笔误）。
    ///
    /// 它**参与** [`McpServerConfig::connect_eq`] 的比较（默认行为，不列进 `DISPLAY_ONLY_FIELDS`）：
    /// 未知键里可能藏着影响连接的东西（别名、传输类型），改了就重连是安全一侧。
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// 策略：只影响**展示**、改它们不需要重连的配置字段。
///
/// 这里是 `serde` 后的**键名**（`rename_all = "camelCase"` → `whenUse`），不是 Rust 字段名：
/// 与 [`McpServerConfig::connect_eq`] 里的序列化比较同一口径。
///
/// 新增字段时：**纯展示的**才加进来，其余不要加（默认一律参与比较 → 改了就会重连，安全）；
/// 键名拼错不会报错，只会静默变成“改了还是重连”，所以
/// `mcp::tests::展示字段清单里的键必须真的存在于配置里` 把住拼写。
pub(in crate::integrations::mcp) const DISPLAY_ONLY_FIELDS: &[&str] = &["whenUse"];

fn default_enabled() -> bool {
    true
}

/// `whenUse` 进提示词的**字符上限**（超出截断补 `…`）。
///
/// 与 `skills::MAX_SKILL_DESC_CHARS` 同值同因：这段文本在 system 的 `<capabilities>` 里
/// **每轮**都发，而它只需要回答「什么时候该连它」。200 会装下大半份配置说明。
/// 上限是**提示词预算**口径，截断实现仍走唯一的 [`crate::platform::text::truncate_chars`]。
pub const MAX_WHEN_USE_CHARS: usize = 100;

/// 按需套超时：`None` = **不限时**（直接 await，不套 `tokio::time::timeout`）。
///
/// 超时返回 `Err(那个预算)`，调用方据此拼自己的文案；`None` 分支永不超时。
///
/// 为什么要有这个包装：调用点有三处（握手 / `tools/list` / 工具调用），每处各写一遍
/// `match budget { Some(d) => timeout(d, fut)…, None => fut.await }` 迟早会漏一处——
/// 而漏掉的那一处就是「配了 `requestTimeoutMs: 0` 却照样被掐断」，且这种失效是静默的。
pub(in crate::integrations::mcp) async fn run_with_timeout<F, T>(
    budget: Option<Duration>,
    fut: F,
) -> Result<T, Duration>
where
    F: std::future::Future<Output = T>,
{
    match budget {
        Some(d) => tokio::time::timeout(d, fut).await.map_err(|_| d),
        None => Ok(fut.await),
    }
}

impl McpServerConfig {
    /// **连接参数**是否等价：“纯展示字段”（见 [`DISPLAY_ONLY_FIELDS`]）不参与。
    ///
    /// 为什么需要单独一条：`whenUse` 只进提示词与设置页，用户改一句提示不该让 server
    /// 断连重试——那条路径会丢掉在飞连接、工具短暂不可用，且 `reload` 请求还挂在旧连接上。
    /// 反过来也不能“一律不重连”：命令 / url / 参数 / 环境 / 请求头 / 启停 / 生命周期 /
    /// 超时任何一个变了都必须重连。
    ///
    /// 实现用**序列化比较 + 排除清单**而不是手写逐字段比较：新增字段时默认参与比较
    /// （方向安全：最多多一次重连，不会静默不重连）；手写清单则会随字段添加而漏掉。
    /// 序列化失败时保守返回 `false`（视为变化 → 重连）。
    pub(in crate::integrations::mcp) fn connect_eq(&self, other: &Self) -> bool {
        let (Ok(serde_json::Value::Object(mut a)), Ok(serde_json::Value::Object(mut b))) =
            (serde_json::to_value(self), serde_json::to_value(other))
        else {
            return false;
        };
        for f in DISPLAY_ONLY_FIELDS {
            a.remove(*f);
            b.remove(*f);
        }
        a == b
    }

    /// `whenUse` 的**展示文本**：去首尾空白 + 把内部连续空白（含换行）折叠为单个空格；
    /// 未配置 / 空串 / 纯空白一律得到空串。
    ///
    /// 为什么在这里折叠：这段话会作为**一行**列表项进提示词、也会作为单行文本进设置页卡片，
    /// 原始值里的换行会把列表结构撑坏（`- 名称（传输）：第一行␊第二行`）。
    /// 两个展示面（上下文段 / API）共用本方法，不各写一份空白处理。
    pub fn when_use_text(&self) -> String {
        self.when_use
            .as_deref()
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }

    /// 该 server 的某个工具（**全名** `mcp__<server>__<tool>`）是否对模型可见。
    ///
    /// 判据（唯一实现，`tool_defs` 与 `call_by_full_name` 共用）：取裸名（`split_full_name` 的
    /// tool 段）→ 在黑名单 `excludeTools` 里 → 不可见；白名单 `includeTools` 非空且裸名不在
    /// 白名单里 → 不可见；其余可见。**精确匹配**（与 qwen 同口径，不做 glob）。
    ///
    /// 为什么在**配置**上判、且不把两列加进 `DISPLAY_ONLY_FIELDS`：改了过滤清单必须让连接
    /// 重连（否则旧工具集继续挂着，编辑等于没生效）——`connect_eq` 的「序列化比较 + 排除
    /// 清单」默认就让新字段参与比较，别把它们加进那个清单。
    pub fn tool_visible(&self, full_name: &str) -> bool {
        let bare = match super::split_full_name(full_name) {
            Some((_, tool)) => tool,
            None => full_name.to_string(),
        };
        if self.exclude_tools.iter().any(|t| t == &bare) {
            return false;
        }
        self.include_tools.is_empty() || self.include_tools.iter().any(|t| t == &bare)
    }

    /// 本 server 超时是否被**显式关掉**（`requestTimeoutMs: 0`）。
    ///
    /// 为什么要这一档：有真实耗时的 MCP 工具（浏览器抓取、IDA 批量分析、跑长测试），
    /// 任何有限上限都会掐断正在正常干活的调用；而「配一个很大的数」只是把问题推后，
    /// 不表达意图，也会随任务变长再次踩线。写 `0` 明确说「这一项不限时」。
    fn timeout_disabled(&self) -> bool {
        self.request_timeout_ms == Some(0)
    }

    /// 连接超时；`None` = 不限时。
    ///
    /// 三分支：配了正数用它；**配了 `0` 即不限时**；未配置才回落
    /// [`DEFAULT_CONNECT_TIMEOUT`]。
    pub(in crate::integrations::mcp) fn connect_timeout(&self) -> Option<Duration> {
        if self.timeout_disabled() {
            return None;
        }
        Some(
            self.request_timeout_ms
                .map(Duration::from_millis)
                .unwrap_or(DEFAULT_CONNECT_TIMEOUT),
        )
    }

    /// 工具调用超时；`None` = 不限时（判据同 [`Self::connect_timeout`]）。
    pub(in crate::integrations::mcp) fn call_timeout(&self) -> Option<Duration> {
        if self.timeout_disabled() {
            return None;
        }
        Some(
            self.request_timeout_ms
                .map(Duration::from_millis)
                .unwrap_or(DEFAULT_CALL_TIMEOUT),
        )
    }
}

// ---------------------------------------------------------------------------
// 运行时状态
// ---------------------------------------------------------------------------
