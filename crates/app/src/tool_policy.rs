//! 项目级工具开关：`<工作区根>/.coder/tools.json`。
//!
//! 用途：按**项目**粒度控制哪些工具下发给模型、哪些工具允许执行。典型场景是
//! 「只允许 AI 读写文件」——把 `run_command` 等命令执行类工具关掉。
//!
//! # 三条设计约束（改动前必读）
//!
//! 1. **缺省即全开**。文件不存在、字段缺失、数组为空，一律视为无限制。
//!    这样旧工作区无需任何迁移，行为与未引入本功能时逐字节一致。
//!
//! 2. **不下发 ≠ 不能执行**。本宿主的执行分发（`agent.rs::run_exec` 的工具分发分支）
//!    与「下发的 tools 清单」是**两套独立实现**：前者只看工具名能否被某个分支匹配，
//!    完全不查询本轮下发了什么。因此只过滤下发清单会留下「模型幻觉出被禁工具名照样执行」
//!    的旁路。**下发与执行必须成对拦截**（见 [`ToolPolicy::deny_reason`] 的调用点）。
//!
//! 3. **这是行为护栏，不是权限沙箱**。它只能阻止「模型按名调用」这条路：一旦
//!    `run_command` 放行，模型仍可通过它绕过其它限制；插件自身的 HTTP 权限与 MCP
//!    server 自身的能力都不受本配置约束。文案与注释都不得暗示它是安全隔离机制。
//!
//! 4. **黑名单模式无法阻止「能力替代」**（实测事实，2026-09-15）：
//!    命令执行是五个工具（`run_command` / `run_background` / `wait_task` /
//!    `get_task_output` / `kill_task`）。只禁其中 `run_command`，模型会改用
//!    `run_background` + `wait_task` 执行**同一条命令**——实测它确实成功执行了
//!    `Write-Output HELLO_FROM_TOOL` 并回报了真实输出。
//!    要真正关掉某类能力，必须用**白名单**模式只放行所需工具
//!    （实测白名单下模型找不到任何可执行路径，会如实报告能力缺失）。
//!    前端「工具」分区按当前模式给出对应警示，不得省略该提示——否则用户会认为
//!    「我禁了命令执行，AI 却还是执行了命令」，把功能判定为失效。
//!
//! # 为什么不做「项目级替换全局级」
//!
//! MCP 配置（`mcp.json`）的合并规则是「同名时项目级条目**替换**全局级」。工具开关
//! **不能**沿用该规则：若用户只在项目文件里写 `{"builtin":{"run_command":false}}`，
//! 替换语义会得到一个**空白白名单**（项目文件没声明其它工具），把全部工具一次性关掉。
//! 因此本配置**只有项目级一层**，且语义是「只描述被关掉/被放行的项，其余保持默认」。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::sync::Arc;

/// 项目级配置目录名（与 `paths::PROJECT_CONFIG_DIR` 一致）。
const CONFIG_DIR: &str = ".coder";
/// 工具开关配置文件名。
const CONFIG_FILE: &str = "tools.json";

/// 策略模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// 列出的项（值为 `true` 的项）被**禁用**，其余放行。缺省模式。
    #[default]
    Blacklist,
    /// 列出的项被**放行**，其余全部禁用。
    Whitelist,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Mode::Blacklist => "blacklist",
            Mode::Whitelist => "whitelist",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "blacklist" => Some(Mode::Blacklist),
            "whitelist" => Some(Mode::Whitelist),
            _ => None,
        }
    }
}

/// 策略作用域：决定这份 `.coder/tools.json` 影响哪些工作区。
///
/// 这是「项目级」语义的显式表达。**缺省为 [`Scope::Project`]**，与引入本字段之前
/// 的逐字节行为一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// 项目级：只作用于**写有该文件的那个工作区根**（即会话 cwd 下能找到
    /// `<cwd>/.coder/tools.json` 时才生效）。这是默认值，也是绝大多数场景。
    #[default]
    Project,
    /// 全局级：无论会话在哪个工作区，该策略一律生效。
    ///
    /// 用途是「整机统一约束」——例如公司要求所有工作区都禁用命令执行。写在工作区 A
    /// 的 `tools.json` 里并置 `"scope": "global"`，则工作区 B/C 的会话也受约束。
    ///
    /// **多个全局策略同时存在时的合并规则**：取**最严格**的一份（同一工具只要有一份
    /// 策略禁用即禁用；白名单模式下取交集）。不采用「就近覆盖」，因为安全类配置
    /// 的静默放宽比误禁更难排查。
    Global,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Global => "global",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "project" => Some(Scope::Project),
            "global" => Some(Scope::Global),
            _ => None,
        }
    }
}

/// 一份工具开关策略（纯数据，无 IO，便于单测与快照）。
#[derive(Debug, Clone, Default)]
pub struct ToolPolicy {
    /// 总开关：`false` 时整份配置不生效（等同「全开」）。
    enabled: bool,
    mode: Mode,
    /// 作用域（项目级 / 全局级）。
    scope: Scope,
    /// 内置工具名 → 是否勾选。缺省（不在表中）= 勾选。
    builtin: HashMap<String, bool>,
    /// MCP server 名 → 是否勾选。缺省 = 勾选。
    mcp_servers: HashMap<String, bool>,
    /// MCP 工具全名（`mcp__server__tool`）→ 是否勾选。缺省 = 勾选。
    mcp_tools: HashMap<String, bool>,
    /// 插件工具全名（`ex__plugin__tool`）→ 是否勾选。缺省 = 勾选。
    plugin_tools: HashMap<String, bool>,
}

/// 判定单个条目是否放行。
///
/// 语义（两种模式对称）：
/// - 黑名单：勾选（`true`）→ 禁用；未列出或缺省 → 放行。
/// - 白名单：勾选（`true`）→ 放行；未列出或缺省 → 禁用。
///
/// 注意「未列出」在两种模式下的默认值是**相反**的——这正是白名单模式的危险性所在：
/// 新增一个工具后，白名单用户若不去勾选它，该工具就默认不可用。
fn allow_flag(mode: Mode, checked: Option<bool>) -> bool {
    let checked = checked.unwrap_or(false);
    match mode {
        Mode::Blacklist => !checked,
        Mode::Whitelist => checked,
    }
}

impl ToolPolicy {
    /// 「全开」策略：总开关关闭或文件缺失时的取值。
    pub fn unrestricted() -> Self {
        Self {
            enabled: false,
            mode: Mode::Blacklist,
            scope: Scope::Project,
            builtin: HashMap::new(),
            mcp_servers: HashMap::new(),
            mcp_tools: HashMap::new(),
            plugin_tools: HashMap::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// 内置工具是否放行。
    pub fn allow_builtin(&self, name: &str) -> bool {
        if !self.enabled {
            return true;
        }
        allow_flag(self.mode, self.builtin.get(name).copied())
    }

    /// MCP 工具是否放行。`server` 级与 `tool` 级**取与**：任一层被禁即禁。
    ///
    /// 保留两级是有意的：`server` 级用于「整个 server 临时静默」（连接照旧，不触发重连），
    /// `tool` 级用于「只关掉某个 server 的个别工具」。
    pub fn allow_mcp_tool(&self, full_name: &str, server: &str) -> bool {
        if !self.enabled {
            return true;
        }
        allow_flag(self.mode, self.mcp_servers.get(server).copied())
            && allow_flag(self.mode, self.mcp_tools.get(full_name).copied())
    }

    /// 插件工具是否放行。
    pub fn allow_plugin_tool(&self, full_name: &str) -> bool {
        if !self.enabled {
            return true;
        }
        allow_flag(self.mode, self.plugin_tools.get(full_name).copied())
    }

    /// 按工具全名判定是否放行（自动识别命名空间前缀）。
    ///
    /// 内置工具名不带前缀；`mcp__<server>__<tool>` 与 `ex__<plugin>__<tool>` 各自解析。
    /// 前缀无法解析的外部工具名（畸形输入）按插件规则处理——它们只可能来自外部，
    /// 且不会与内置名单相交。
    pub fn allow_tool(&self, full_name: &str) -> bool {
        if !self.enabled {
            return true;
        }
        if let Some(rest) = full_name.strip_prefix(crate::mcp::TOOL_PREFIX) {
            let server = rest
                .split_once(crate::mcp::TOOL_SEPARATOR)
                .map(|(s, _)| s)
                .unwrap_or(rest);
            return self.allow_mcp_tool(full_name, server);
        }
        if full_name.starts_with(crate::plugins::TOOL_PREFIX) {
            return self.allow_plugin_tool(full_name);
        }
        self.allow_builtin(full_name)
    }

    /// 被禁原因（可读文案）；放行时返回 `None`。
    ///
    /// 执行侧用它生成工具错误结果——必须与下发侧**同源**，否则会出现
    /// 「模型看不到该工具却仍能执行」的情况。
    pub fn deny_reason(&self, full_name: &str) -> Option<String> {
        if self.allow_tool(full_name) {
            None
        } else {
            let where_ = match self.scope {
                Scope::Project => "项目级",
                Scope::Global => "全局级",
            };
            Some(format!(
                "工具 `{full_name}` 已被{where_}工具配置禁用（.coder/tools.json，模式 {}）",
                self.mode.as_str()
            ))
        }
    }

    /// 过滤工具定义列表（下发侧收口）。
    pub fn filter_defs(&self, defs: Vec<common::ToolDef>) -> Vec<common::ToolDef> {
        if !self.enabled {
            return defs;
        }
        defs.into_iter()
            .filter(|d| self.allow_tool(&d.name))
            .collect()
    }

    /// 序列化为配置 JSON（写回用）。
    ///
    /// 只写**影响语义的项**，使文件保持为「与缺省语义的差量」：
    /// - 黑名单：只写 `true`（勾选 = 禁用）。`false` 与「未列出」语义相同（都放行），不写。
    /// - 白名单：只写 `true`（勾选 = 放行）。**必须写**——白名单下「未列出」= 禁用，
    ///   若把放行项省略掉，重新加载后就变成空白名单（全部工具被禁），用户的勾选凭空消失。
    ///
    /// 因此两个模式的落盘规则**恰好相同**：只写值为 `true` 的项。
    /// （曾误按「与缺省相反」实现，导致白名单放行项不落盘——本函数是那种错误的唯一入口，
    /// 修改前请先看 `写回只落非默认项且可往返` 测试。）
    ///
    /// 两个模式共用一个规则还有一个好处：用户切换模式时勾选状态天然保留，不会因为
    /// 换模式而丢掉配置。
    pub fn to_json(&self) -> serde_json::Value {
        fn keep_checked(map: &HashMap<String, bool>) -> serde_json::Map<String, serde_json::Value> {
            map.iter()
                .filter(|(_, v)| **v)
                .map(|(k, v)| (k.clone(), serde_json::Value::Bool(*v)))
                .collect()
        }
        serde_json::json!({
            "enabled": self.enabled,
            "mode": self.mode.as_str(),
            // 总是落盘（含默认值 project）：`to_json` 必须与 `from_json` 严格往返，
            // 省略会破坏「写回 → 重载」的等价性判定（`reload` 用它比较新旧策略）。
            "scope": self.scope.as_str(),
            "builtin": keep_checked(&self.builtin),
            "mcp": {
                "servers": keep_checked(&self.mcp_servers),
                "tools": keep_checked(&self.mcp_tools),
            },
            "plugins": { "tools": keep_checked(&self.plugin_tools) },
        })
    }

    /// 从配置 JSON 解析。
    ///
    /// 容错原则（健壮性）：未知键忽略但不报错，让将来新增的工具名不会让旧文件失效；
    /// 类型不符的条目同样忽略而非整体失败。只有顶层不是 JSON 对象时才返回 `Err`。
    pub fn from_json(v: &serde_json::Value) -> Result<Self, String> {
        let obj = v
            .as_object()
            .ok_or_else(|| "tools.json 顶层必须是 JSON 对象".to_string())?;
        let mode = obj
            .get("mode")
            .and_then(|m| m.as_str())
            .and_then(Mode::parse)
            .unwrap_or(Mode::Blacklist);
        // 缺省 `project`：旧文件（无 scope 键）继续按项目级解释，行为不变。
        let scope = obj
            .get("scope")
            .and_then(|m| m.as_str())
            .and_then(Scope::parse)
            .unwrap_or(Scope::Project);
        Ok(Self {
            // 缺省 true：文件存在即表示用户想启用本配置
            enabled: obj
                .get("enabled")
                .and_then(|e| e.as_bool())
                .unwrap_or(true),
            mode,
            scope,
            builtin: read_bool_map(obj.get("builtin")),
            mcp_servers: read_bool_map(obj.get("mcp").and_then(|m| m.get("servers"))),
            mcp_tools: read_bool_map(obj.get("mcp").and_then(|m| m.get("tools"))),
            plugin_tools: read_bool_map(obj.get("plugins").and_then(|p| p.get("tools"))),
        })
    }

    /// 内置工具的当前勾选状态（供前端渲染；未列出的项按模式给默认值）。
    pub fn builtin_checked(&self, name: &str) -> bool {
        let checked = self.builtin.get(name).copied().unwrap_or(false);
        match self.mode {
            Mode::Blacklist => checked,
            Mode::Whitelist => self.builtin.contains_key(name) && checked,
        }
    }

    pub fn mcp_server_checked(&self, server: &str) -> bool {
        let checked = self.mcp_servers.get(server).copied().unwrap_or(false);
        match self.mode {
            Mode::Blacklist => checked,
            Mode::Whitelist => self.mcp_servers.contains_key(server) && checked,
        }
    }

    /// 设置单个内置工具的勾选状态（前端交互入口）。
    pub fn set_builtin(&mut self, name: &str, checked: bool) {
        self.builtin.insert(name.to_string(), checked);
    }

    pub fn set_mcp_server(&mut self, server: &str, checked: bool) {
        self.mcp_servers.insert(server.to_string(), checked);
    }

    pub fn set_mcp_tool(&mut self, full_name: &str, checked: bool) {
        self.mcp_tools.insert(full_name.to_string(), checked);
    }

    pub fn set_plugin_tool(&mut self, full_name: &str, checked: bool) {
        self.plugin_tools.insert(full_name.to_string(), checked);
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_scope(&mut self, scope: Scope) {
        self.scope = scope;
    }

    /// 切换模式。
    ///
    /// **必须同时清空全部勾选**：两种模式下「勾选」的含义相反（黑名单 = 禁用，
    /// 白名单 = 放行），把 A 模式的勾选带到 B 模式会立即产生一批用户从未选择过的禁用项。
    /// 实测症状：白名单勾了 4 个读写工具 → 切黑名单 → 那 4 个反而被禁用，
    /// 用户看到的是「切个模式，工具全乱了」。
    ///
    /// 清空后的语义是纯粹的模式默认值：黑名单 = 全开，白名单 = 全禁（用户再逐项勾选）。
    /// 这与前端切换时的确认弹窗文案一致。
    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.builtin.clear();
            self.mcp_servers.clear();
            self.mcp_tools.clear();
            self.plugin_tools.clear();
        }
        self.mode = mode;
    }

    /// 被禁用的内置工具名（去重排序，供 UI / 日志展示）。
    pub fn disabled_builtin(&self) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        let mut v: Vec<String> = crate::tools::BuiltinTools::builtin_tool_names()
            .into_iter()
            // 条件性内置工具名从 `tool_catalog` 的**单一来源**取，不在此处重抄字面量：
            // 两份清单会导致新增工具时白名单漏禁（详见该函数文档）。
            .chain(crate::tool_catalog::conditional_builtin_tool_names())
            .filter(|n| !self.allow_builtin(n))
            .collect();
        v.sort();
        v.dedup();
        v
    }
}

/// 读取 `{"名字": bool}` 形态的映射；非对象或非 bool 值的条目一律忽略。
fn read_bool_map(v: Option<&serde_json::Value>) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    let Some(obj) = v.and_then(|x| x.as_object()) else {
        return out;
    };
    for (k, val) in obj {
        if let Some(b) = val.as_bool() {
            out.insert(k.clone(), b);
        }
    }
    out
}

/// 文件指纹：存在性 + mtime + 大小。`None` 表示文件不存在。
///
/// 与 `mcp.rs::Fingerprints` / `plugins.rs` 同口径：固定长度，不随运行时间增长
/// （7x24 长期运行要求）。
type FileFingerprint = Option<(std::time::SystemTime, u64)>;

fn fingerprint_of(path: &Path) -> FileFingerprint {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.modified().ok()?, meta.len()))
}

/// 工具开关的持有者：配置路径 + 当前策略 + 文件指纹。
///
/// 一个实例对应**一个工作区根**的 `.coder/tools.json`。进程内按会话 `cwd` 复用
/// （见 [`ToolPolicyRegistry`]），因此本类型不做任何跨工作区缓存——那是 registry 的职责。
pub struct ToolPolicyManager {
    path: PathBuf,
    /// 当前策略。读多写少，用 `Arc` 快照让每个 run 拿到自洽的一份。
    policy: RwLock<Arc<ToolPolicy>>,
    /// 最近一次解析失败的原因（供 `/api/tools/policy` 与健康端点如实暴露）。
    /// 注意：解析失败时内存策略会**回落全开**（`read_policy` 返回 `unrestricted`），
    /// 但失败原因必须经本字段如实暴露——健康端点与策略端点据此让用户能看到
    /// 「配置有问题」而不是误以为限制仍在生效。
    error: RwLock<Option<String>>,
    fingerprint: Mutex<FileFingerprint>,
}

impl ToolPolicyManager {
    /// 从工作区根加载。文件不存在 = 全开（不是错误）。
    pub fn load(project_dir: &Path) -> Self {
        let path = project_dir.join(CONFIG_DIR).join(CONFIG_FILE);
        let fingerprint = fingerprint_of(&path);
        let (policy, error) = read_policy(&path);
        Self {
            path,
            policy: RwLock::new(Arc::new(policy)),
            error: RwLock::new(error),
            fingerprint: Mutex::new(fingerprint),
        }
    }

    /// 本工作区配置文件路径。
    ///
    /// 生产路径改用 [`ToolPolicyRegistry::path_for`]（按 cwd 解析）后，本方法只剩测试在用
    /// （`写盘读回一致且无bom` 等需要断言实际落盘位置）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 当前策略快照（`Arc` 克隆，廉价）。
    pub fn policy(&self) -> Arc<ToolPolicy> {
        self.policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 最近一次解析失败原因（`None` = 正常）。
    pub fn last_error(&self) -> Option<String> {
        self.error.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 本工作区文件是否存在（测试用；生产走 [`ToolPolicyRegistry::exists_for`]）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// 手动重载（无条件重读），返回是否有变化。
    pub async fn reload(&self) -> bool {
        let fp = fingerprint_of(&self.path);
        let (policy, error) = read_policy(&self.path);
        let changed = {
            let current = self.policy();
            // 用序列化文本比较：`ToolPolicy` 未派发 `PartialEq`（HashMap 的相等性
            // 对浮点/NaN 无意义，但此处全为 bool，用 JSON 比较更直观且可读）
            current.to_json() != policy.to_json()
        };
        *self.policy.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(policy);
        *self.error.write().unwrap_or_else(|e| e.into_inner()) = error;
        *self.fingerprint.lock().unwrap_or_else(|e| e.into_inner()) = fp;
        changed
    }

    /// 指纹变化时重载。返回 `Some(changed)` 表示指纹变了（`changed` 表示内容确有差异）。
    ///
    /// 由 `main.rs::spawn_tool_policy_watch` 周期调用。**无论是否解析失败都刷新指纹**，
    /// 否则坏文件会让每轮任务重复触发重载（与 `mcp.rs::reload` 同口径）。
    pub async fn reload_if_changed(&self) -> Option<bool> {
        let fp = fingerprint_of(&self.path);
        {
            let known = *self.fingerprint.lock().unwrap_or_else(|e| e.into_inner());
            if known == fp {
                return None;
            }
        }
        Some(self.reload().await)
    }

    /// 写入策略（先落盘、成功后再替换内存，避免「内存改了但盘上没改」）。
    pub async fn set_policy(&self, policy: ToolPolicy) -> Result<(), String> {
        write_policy(&self.path, &policy)?;
        *self.policy.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(policy);
        *self.error.write().unwrap_or_else(|e| e.into_inner()) = None;
        *self.fingerprint.lock().unwrap_or_else(|e| e.into_inner()) = fingerprint_of(&self.path);
        Ok(())
    }
}

/// 合并两份策略，取**最严格**的结果。
///
/// # 为什么必须按「每份各自的模式」分情况，不能统一套一套 map 规则
///
/// 两种模式下 `map[k] == true` 的含义**相反**（黑名单 = 禁用，白名单 = 放行），
/// 且两种模式的「未列出」默认值也相反。把两份策略按同一个模式去套规则，必然在一侧
/// 解释错。曾犯过两次，症状都很隐蔽：
///
/// 1. 「模式提升为 whitelist 后两侧都套白名单交集」→ 黑名单那份的 map 只含**被禁**项，
///    白名单那份的键几乎不可能同时出现在其中 → 交集为空 →
///    **白名单里显式放行的工具全部变禁用**。
/// 2. 「统一把结果记为白名单，out 里放两侧都未禁的键」→ 两侧 `map` 键的并集**不含**
///    那些两边都没列出的工具（黑名单下它们本应放行）→ 白名单语义把它们判为禁用 →
///    **两份黑名单合并后误禁了双方都没动的工具**。
///
/// 正确做法（集合论，`D` = 禁用集，`A` = 放行集，`U` = 全部工具）：
/// 目标是 `D_a ∪ D_b`，等价于 `A_a ∩ A_b`。
///
/// - 黑名单：`D` = map 中 `true` 的键（**有界可枚举**）；`A = U \ D`（无界，无法枚举）。
/// - 白名单：`A` = map 中 `true` 的键（**有界可枚举**，因为未列出即禁用）；`D = U \ A`。
///
/// 因此只有当**至少一侧是白名单**时，`A_a ∩ A_b` 才是可枚举的：
/// 取 `A_a ∩ A_b = A_white \ D_other`（白名单的放行集有限，减去另一侧的禁用集即可）。
/// 两侧都是黑名单时 `A` 无界，改用 `D_a ∪ D_b`（禁用集并集）表达，保持黑名单模式。
///
/// # 规则
///
/// - 任一份未启用 → 返回另一份（未启用 = 无限制，不该稀释已生效的约束）。
/// - 两侧都黑名单 → 禁用项取**并集**，结果仍为黑名单（未列出者继续放行）。
/// - 任一侧白名单 → 结果记为**白名单**，放行集 = `白名单侧放行集 \ 另一侧禁用集`。
///   另一侧若是黑名单，只能减去它**显式列出**的禁用项——那些它未列出、又不在白名单
///   放行集里的工具，按白名单语义统一判为禁用（比黑名单更严格，符合「取最严格」）。
/// - 两侧都白名单 → 退化为「放行集取交集」，与上式一致。
/// - 作用域取 `Global`（合并结果至少具备全局约束力，避免降级后静默放宽）。
///
/// 不采用「就近覆盖」：安全类配置的静默放宽比误禁更难排查，取最严格是唯一不会
/// 出现「合并后比任一份都宽松」的方向。
fn merge_strictest(a: &ToolPolicy, b: &ToolPolicy) -> ToolPolicy {
    if !a.is_enabled() {
        return b.clone();
    }
    if !b.is_enabled() {
        return a.clone();
    }

    /// 该份策略下**显式列出且被禁用**的键（黑名单语义下的禁用集，白名单语义下为空）。
    ///
    /// 用 `allow_flag` 保证与真正判定同一套语义，避免这里手写一套、`allow_tool` 里
    /// 又写一套而两处漂移。
    fn denied_keys(map: &HashMap<String, bool>, mode: Mode) -> std::collections::HashSet<String> {
        map.iter()
            .filter(|(_, v)| !allow_flag(mode, Some(**v)))
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// 该份策略下**显式列出且被放行**的键（白名单语义下的放行集）。
    fn allowed_keys(map: &HashMap<String, bool>, mode: Mode) -> std::collections::HashSet<String> {
        map.iter()
            .filter(|(_, v)| allow_flag(mode, Some(**v)))
            .map(|(k, _)| k.clone())
            .collect()
    }

    // 两侧都黑名单：禁用集取并集，结果仍是黑名单。
    let both_blacklist = a.mode == Mode::Blacklist && b.mode == Mode::Blacklist;

    let merge_map = |x: &HashMap<String, bool>, y: &HashMap<String, bool>| {
        let mut out = HashMap::new();
        if both_blacklist {
            // 黑名单：`true` = 被禁，两份的禁用项取并集。未列出者继续放行。
            for k in denied_keys(x, Mode::Blacklist)
                .into_iter()
                .chain(denied_keys(y, Mode::Blacklist))
            {
                out.insert(k, true);
            }
            return out;
        }
        // 至少一侧是白名单：结果按白名单表达（`true` = 放行）。
        //
        // 起点选**白名单那侧的放行集**（它有限且完整）；两侧都是白名单时取交集。
        let base: std::collections::HashSet<String> = match (a.mode, b.mode) {
            (Mode::Whitelist, Mode::Whitelist) => {
                let ax = allowed_keys(x, Mode::Whitelist);
                let by = allowed_keys(y, Mode::Whitelist);
                ax.intersection(&by).cloned().collect()
            }
            (Mode::Whitelist, Mode::Blacklist) => allowed_keys(x, Mode::Whitelist),
            (Mode::Blacklist, Mode::Whitelist) => allowed_keys(y, Mode::Whitelist),
            // 不可达（both_blacklist 已在上面提前返回），保留以满足穷尽性。
            (Mode::Blacklist, Mode::Blacklist) => std::collections::HashSet::new(),
        };
        // 减去另一侧显式列出的禁用项（黑名单侧只可能显式列出禁用项）。
        let denied_other: std::collections::HashSet<String> =
            denied_keys(x, a.mode).into_iter().chain(denied_keys(y, b.mode)).collect();
        for k in base {
            if !denied_other.contains(&k) {
                out.insert(k, true);
            }
        }
        out
    };

    ToolPolicy {
        enabled: true,
        mode: if both_blacklist {
            Mode::Blacklist
        } else {
            Mode::Whitelist
        },
        scope: Scope::Global,
        builtin: merge_map(&a.builtin, &b.builtin),
        mcp_servers: merge_map(&a.mcp_servers, &b.mcp_servers),
        mcp_tools: merge_map(&a.mcp_tools, &b.mcp_tools),
        plugin_tools: merge_map(&a.plugin_tools, &b.plugin_tools),
    }
}

/// 单个工作区的策略缓存条目。
struct CacheEntry {
    manager: Arc<ToolPolicyManager>,
    /// 最近一次被取用的序号，用于 LRU 淘汰。
    last_used: u64,
}

/// 按工作区根（会话 `cwd`）解析工具开关的注册表。
///
/// # 为什么要有这一层
///
/// `.coder/` 下的其它配置（`rules/`、`memory/`、`agents/`、`mcp.json`）都以**当前会话的
/// `cwd`** 为工作区根解析。工具开关最初只在进程启动时按 `paths::project_dir()` 加载
/// 一次，于是「换个目录开会话」时它仍指向启动目录——表现为**实际是全局级**：
/// 在 A 目录写的 `.coder/tools.json` 会作用于 B 目录的会话，而 B 自己的配置被完全忽略。
/// 本注册表即为修正该语义：**每次判定都以会话 cwd 为工作区根**。
///
/// # 有界性（7x24 硬要求）
///
/// 缓存按 LRU 淘汰，上限 [`MAX_CACHED_WORKSPACES`]。会话可以在任意多个目录创建，
/// 不设上限会让每个去过的目录常驻一份 manager（含文件指纹与策略快照）。
/// 淘汰只丢弃缓存，丢失后会按需重新读盘——配置本身在磁盘上，无状态可丢。
///
/// # 全局级策略为什么不与工作区缓存共生命周期
///
/// [`Scope::Global`] 的策略若只存在于 `cache` 里，会被 LRU 淘汰顺带丢掉：全局约束
/// **静默消失且无任何日志**。这恰好违背「静默放宽比误禁更难排查」——是安全语义随
/// 时间衰减，比误禁危险得多。
///
/// 因此携带全局策略的工作区在 [`globals`](Self::globals) 里**另存一份独立副本**，
/// 与 `cache` 同受 LRU 淘汰（同为有界），但**独立计数**：任一工作区被挤出 `cache`
/// 都不影响已登记的全局约束。
pub struct ToolPolicyRegistry {
    /// 会话 cwd（规范化后）→ 该工作区的策略。
    cache: RwLock<HashMap<PathBuf, CacheEntry>>,
    /// 携带 `scope: global` 的工作区 → 其全局策略（独立于 `cache` 的 LRU）。
    ///
    /// 只在 `set_policy_for` / `reload_for` / `policy_for` 发现该工作区是全局级时写入。
    globals: RwLock<HashMap<PathBuf, CacheEntry>>,
    /// LRU 计数器，单调递增（`cache` 与 `globals` 共用，便于统一比较新鲜度）。
    tick: std::sync::atomic::AtomicU64,
    /// 显式指定的工作区根（`CODER_PROJECT_DIR`），优先于会话 cwd。
    ///
    /// 保留它是因为该环境变量在别处（mcp/agents）已被用作「强制指定工作区」的开关；
    /// 工具开关若忽略它，会出现「MCP 配置跟着环境变量走、工具开关却不跟」的不一致。
    override_root: Option<PathBuf>,
}

/// 工作区缓存数量上限。会话可遍布任意目录，必须有界。
///
/// 取 32：远超正常同时使用的项目数，而每份缓存仅持有路径 + 一个策略快照（数百字节），
/// 即使全满也可忽略。淘汰按 LRU，最坏情况是热点工作区被反复重读一个 JSON 小文件。
/// `globals` 用同一上限独立计数（全局策略数远少于工作区数，很少触顶）。
const MAX_CACHED_WORKSPACES: usize = 32;

impl ToolPolicyRegistry {
    /// 从环境/默认工作区根创建空注册表（不预读盘，首次访问才加载）。
    pub fn new() -> Self {
        let override_root = std::env::var("CODER_PROJECT_DIR")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self {
            cache: RwLock::new(HashMap::new()),
            globals: RwLock::new(HashMap::new()),
            tick: std::sync::atomic::AtomicU64::new(0),
            override_root,
        }
    }

    /// 测试用：显式指定「强制工作区根」。
    #[cfg(test)]
    pub fn with_override(root: Option<PathBuf>) -> Self {
        Self {
            cache: RwLock::new(HashMap::new()),
            globals: RwLock::new(HashMap::new()),
            tick: std::sync::atomic::AtomicU64::new(0),
            override_root: root,
        }
    }

    /// 把会话 `cwd` 归一到缓存键。
    ///
    /// 必须归一，否则 `D:/proj`、`D:/proj/`、`D:\proj` 会被当成三个工作区，
    /// 各自加载一份配置——除了浪费，还会让「改了配置但某个会话没生效」这种
    /// 因写法不同而分叉的故障变得极难复现。
    fn normalize(cwd: &str) -> PathBuf {
        let raw = PathBuf::from(cwd);
        // `canonicalize` 会解析符号链接并失败于不存在的路径；cwd 可能已被删除，
        // 因此失败时退回「去掉结尾分隔符 + 统一分隔符」的轻量归一。
        match std::fs::canonicalize(&raw) {
            Ok(p) => p,
            Err(_) => {
                let s = cwd.trim_end_matches(['/', '\\']);
                PathBuf::from(if s.is_empty() { cwd } else { s })
            }
        }
    }

    /// 解析会话 `cwd` 对应的有效策略（项目级 + 全局级合并）。
    ///
    /// 每个 agent 轮次都会调用，因此必须廉价：命中缓存时只做一次读锁 + `Arc` 克隆。
    pub fn policy_for(&self, cwd: &str) -> Arc<ToolPolicy> {
        let key = match &self.override_root {
            Some(r) => r.clone(),
            None => Self::normalize(cwd),
        };
        let own = self.manager_for_key(key).policy();
        match self.strictest_global() {
            Some(global) => Arc::new(merge_strictest(&own, &global)),
            None => own,
        }
    }

    /// 已登记的作用域为 [`Scope::Global`] 的策略中**最严格**的一份。
    ///
    /// 遍历 `globals`（**不是** `cache`）：全局约束不得随普通工作区的 LRU 淘汰而消失。
    /// 只在已登记项里找、不主动扫描磁盘：全局策略必须「有人访问过那个工作区」才会被加载。
    /// 这是刻意的——「不经访问就全机生效」正是重构前的隐式全局行为，那条路已被移除。
    fn strictest_global(&self) -> Option<Arc<ToolPolicy>> {
        let globals = self.globals.read().unwrap_or_else(|e| e.into_inner());
        let mut acc: Option<Arc<ToolPolicy>> = None;
        for entry in globals.values() {
            let p = entry.manager.policy();
            if p.scope() != Scope::Global || !p.is_enabled() {
                continue;
            }
            acc = Some(match acc {
                None => p,
                Some(prev) => Arc::new(merge_strictest(&prev, &p)),
            });
        }
        acc
    }

    /// 已登记的全局策略来源数量（健康端点 / 测试用）。
    pub fn global_sources(&self) -> usize {
        self.globals.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// 取（或建立）某个工作区根的 manager，并推进 LRU。
    ///
    /// 若该工作区的策略是 `scope: global`，同时把它登记进 `globals`——这样它就不会
    /// 随 `cache` 的 LRU 淘汰而丢失约束力（见类型级文档）。
    fn manager_for_key(&self, key: PathBuf) -> Arc<ToolPolicyManager> {
        let tick = self
            .tick
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (manager, is_global) = {
            let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = cache.get_mut(&key) {
                entry.last_used = tick;
                let m = entry.manager.clone();
                let g = m.policy().scope() == Scope::Global;
                (m, g)
            } else {
                // 未命中：新建。先淘汰再做插入，保证峰值不超过上限。
                if cache.len() >= MAX_CACHED_WORKSPACES {
                    if let Some(oldest) = cache
                        .iter()
                        .min_by_key(|(_, e)| e.last_used)
                        .map(|(k, _)| k.clone())
                    {
                        cache.remove(&oldest);
                    }
                }
                let manager = Arc::new(ToolPolicyManager::load(&key));
                let g = manager.policy().scope() == Scope::Global;
                cache.insert(
                    key.clone(),
                    CacheEntry {
                        manager: manager.clone(),
                        last_used: tick,
                    },
                );
                (manager, g)
            }
        };
        self.register_global(key, &manager, is_global, tick);
        manager
    }

    /// 把（或不再把）某工作区登记为全局策略来源。
    ///
    /// 独立于 `cache` 的 LRU：全局约束**不得**因某个工作区长期未用而静默失效。
    /// `globals` 自身也按 LRU 有界（上限同为 [`MAX_CACHED_WORKSPACES`]），
    /// 但它的淘汰只由「全局策略数量」驱动，与普通工作区访问无关。
    fn register_global(
        &self,
        key: PathBuf,
        manager: &Arc<ToolPolicyManager>,
        is_global: bool,
        tick: u64,
    ) {
        let mut globals = self.globals.write().unwrap_or_else(|e| e.into_inner());
        if is_global {
            if globals.len() >= MAX_CACHED_WORKSPACES && !globals.contains_key(&key) {
                if let Some(oldest) = globals
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| k.clone())
                {
                    globals.remove(&oldest);
                }
            }
            globals.insert(
                key,
                CacheEntry {
                    manager: manager.clone(),
                    last_used: tick,
                },
            );
        } else {
            // 该工作区的策略已不再是全局级（用户改回 project / 删除配置）→ 摘除登记，
            // 否则会继续按过期的作用域约束其它工作区。
            globals.remove(&key);
        }
    }

    /// 当前缓存的工作区数量（健康端点 / 测试用）。
    pub fn cached_workspaces(&self) -> usize {
        self.cache.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// 某会话 cwd 对应的配置文件路径（UI 展示用）。
    ///
    /// 展示用路径要**去掉 Windows verbatim 前缀**：`normalize` 走 `canonicalize`，
    /// 在 Windows 上会得到 `\\?\D:\...`。该前缀对缓存键是正确的（它保证唯一性），
    /// 但直接回显给用户是噪声——把 `\\?\D:\a\b` 粘进资源管理器或终端行为与普通路径不同。
    /// `.coder/` 下其它端点（rules/agents/mcp）都不 canonicalize，故这里也不该暴露该前缀。
    pub fn path_for(&self, cwd: &str) -> PathBuf {
        let key = match &self.override_root {
            Some(r) => r.clone(),
            None => Self::normalize(cwd),
        };
        strip_verbatim(&key).join(CONFIG_DIR).join(CONFIG_FILE)
    }

    /// 某会话 cwd 下配置文件是否存在。
    pub fn exists_for(&self, cwd: &str) -> bool {
        self.path_for(cwd).exists()
    }

    /// 某会话 cwd 下最近一次解析失败原因。
    pub fn last_error_for(&self, cwd: &str) -> Option<String> {
        let key = match &self.override_root {
            Some(r) => r.clone(),
            None => Self::normalize(cwd),
        };
        self.manager_for_key(key).last_error()
    }

    /// 强制重载某会话 cwd 的配置（写入后 / 手动刷新）。
    pub async fn reload_for(&self, cwd: &str) -> bool {
        let key = match &self.override_root {
            Some(r) => r.clone(),
            None => Self::normalize(cwd),
        };
        let manager = self.manager_for_key(key.clone());
        let changed = manager.reload().await;
        // 重载可能改变了 scope（用户手改文件）→ 重新登记，否则会继续按旧作用域生效。
        let tick = self
            .tick
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let is_global = manager.policy().scope() == Scope::Global;
        self.register_global(key, &manager, is_global, tick);
        changed
    }

    /// 写入某会话 cwd 的策略（先落盘后换内存）。
    pub async fn set_policy_for(&self, cwd: &str, policy: ToolPolicy) -> Result<(), String> {
        let key = match &self.override_root {
            Some(r) => r.clone(),
            None => Self::normalize(cwd),
        };
        let manager = self.manager_for_key(key.clone());
        manager.set_policy(policy).await?;
        // 写入的 scope 可能刚变（前端切换「作用于所有工作区」）→ 必须重新登记，
        // 否则新设的全局约束不生效、或撤销的全局约束继续残留。
        let tick = self
            .tick
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let is_global = manager.policy().scope() == Scope::Global;
        self.register_global(key, &manager, is_global, tick);
        Ok(())
    }

    /// 逐项检查指纹并按需重载**已缓存**的工作区。返回发生变化的路径列表。
    ///
    /// 由 `main.rs::spawn_tool_policy_watch` 周期调用。只遍历已缓存项——不能为了
    /// 「扫描所有会话目录」去枚举数据库里的全部 cwd，那与维护任务的廉价原则相悖。
    pub async fn reload_changed(&self) -> Vec<PathBuf> {
        let managers: Vec<(PathBuf, Arc<ToolPolicyManager>)> = {
            let cache = self.cache.read().unwrap_or_else(|e| e.into_inner());
            cache
                .iter()
                .map(|(k, e)| (k.clone(), e.manager.clone()))
                .collect()
        };
        let mut changed = Vec::new();
        for (key, manager) in managers {
            if let Some(did) = manager.reload_if_changed().await {
                if did {
                    changed.push(key);
                }
            }
        }
        changed
    }
}

impl Default for ToolPolicyRegistry {
    fn default() -> Self {
        Self::new()
    }
}
/// 去掉 Windows verbatim 前缀（`\\?\` / `\\?\UNC\`），仅用于**展示**。
///
/// `canonicalize` 在 Windows 上返回 verbatim 路径。缓存键保留它是正确的（保证唯一性），
/// 但展示给用户时要还原成常规形式。非 Windows 或没有该前缀时原样返回。
fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        // `\\?\UNC\server\share` → `\\server\share`
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p.to_path_buf()
}

/// 读文件 → 解析。返回 `(策略, 错误)`：解析失败时策略回落到 `unrestricted()`，
/// 但错误被如实带出（调用方负责暴露与告警）。
fn read_policy(path: &Path) -> (ToolPolicy, Option<String>) {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        // 文件不存在 = 全开，不是错误
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (ToolPolicy::unrestricted(), None)
        }
        Err(e) => return (ToolPolicy::unrestricted(), Some(format!("读取失败: {e}"))),
    };
    // 编码容错：BOM / UTF-16 / GBK 都能正确解码（与 mcp.json 同口径）
    let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
    if text.trim().is_empty() {
        return (ToolPolicy::unrestricted(), None);
    }
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) => match ToolPolicy::from_json(&v) {
            Ok(p) => (p, None),
            Err(e) => (ToolPolicy::unrestricted(), Some(e)),
        },
        Err(e) => (
            ToolPolicy::unrestricted(),
            Some(format!("JSON 解析失败: {e}")),
        ),
    }
}

/// 写回：UTF-8 无 BOM，原子替换。目录不存在时创建。
fn write_policy(path: &Path, policy: &ToolPolicy) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let text = serde_json::to_string_pretty(&policy.to_json())
        .map_err(|e| format!("序列化失败: {e}"))?;
    crate::text::write_atomic(path, &text).map_err(|e| format!("写入失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coder-tool-policy-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 缺省即全开：文件不存在时任何工具都放行。
    /// 这是向后兼容的基础——旧工作区不因引入本功能而改变行为。
    #[test]
    fn 文件不存在时全开() {
        let dir = tmp_dir("absent");
        let m = ToolPolicyManager::load(&dir);
        assert!(!m.exists());
        assert!(m.last_error().is_none());
        let p = m.policy();
        assert!(!p.is_enabled(), "无文件时总开关应为关（= 无限制）");
        for t in [
            "read_file",
            "run_command",
            "kill_task",
            "use_skill",
            "spawn_subagent",
            "mcp_reconnect",
            "mcp__browser__navigate",
            "ex__foo__bar",
        ] {
            assert!(p.allow_tool(t), "无配置时 {t} 必须放行");
            assert!(p.deny_reason(t).is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 黑名单模式：勾选的被禁，未列出的放行。
    #[test]
    fn 黑名单勾选者被禁未列出者放行() {
        let v = serde_json::json!({
            "mode": "blacklist",
            "builtin": { "run_command": true },
        });
        let p = ToolPolicy::from_json(&v).unwrap();
        assert!(p.is_enabled());
        assert!(!p.allow_builtin("run_command"), "勾选者应被禁");
        assert!(p.allow_builtin("read_file"), "未列出者应放行");
        assert!(p.allow_tool("write_file"));
        assert!(p.allow_tool("mcp__browser__navigate"), "外部工具未列出应放行");
        assert!(p.deny_reason("run_command").is_some());
        assert!(p.deny_reason("read_file").is_none());
    }

    /// 白名单模式：勾选的放行，其余全禁——这是「只允许 AI 读写文件」的实现方式。
    #[test]
    fn 白名单只放行列出的项() {
        let v = serde_json::json!({
            "mode": "whitelist",
            "builtin": {
                "read_file": true, "write_file": true, "list_dir": true, "edit_file": true,
            },
        });
        let p = ToolPolicy::from_json(&v).unwrap();
        for t in ["read_file", "write_file", "list_dir", "edit_file"] {
            assert!(p.allow_builtin(t), "白名单内 {t} 应放行");
        }
        for t in [
            "run_command",
            "run_background",
            "wait_task",
            "kill_task",
            "get_task_output",
            "use_skill",
            "spawn_subagent",
            "mcp_reconnect",
        ] {
            assert!(!p.allow_builtin(t), "白名单外 {t} 应被禁");
            assert!(p.deny_reason(t).is_some());
        }
        // 外部工具同样受白名单收窄
        assert!(!p.allow_tool("mcp__browser__navigate"));
        assert!(!p.allow_tool("ex__foo__bar"));
    }

    /// MCP 的 server 级与 tool 级**取与**：任一层被禁即禁。
    #[test]
    fn mcp两级开关取与() {
        let v = serde_json::json!({
            "mcp": {
                "servers": { "browser": true },
                "tools": { "mcp__web__tavily_search": true },
            },
        });
        let p = ToolPolicy::from_json(&v).unwrap();
        // server 级禁用 → 该 server 全部工具禁
        assert!(!p.allow_mcp_tool("mcp__browser__navigate", "browser"));
        // server 未禁、tool 级禁用 → 仅该工具禁
        assert!(!p.allow_tool("mcp__web__tavily_search"));
        // server 未禁、该工具未列出 → 放行
        assert!(p.allow_tool("mcp__web__tavily_extract"));
        // 未涉及的 server 全部放行
        assert!(p.allow_tool("mcp__github__search_code"));
    }

    /// 工具全名解析：前缀识别必须与 mcp.rs / plugins.rs 的常量和拼接规则一致。
    #[test]
    fn 全名解析与前缀常量一致() {
        let v = serde_json::json!({ "builtin": { "read_file": true } });
        let p = ToolPolicy::from_json(&v).unwrap();
        // 内置：无前缀
        assert!(!p.allow_tool("read_file"));
        // MCP：mcp__<server>__<tool>，server 段解析正确才能命中 server 级开关
        let server_policy = ToolPolicy::from_json(&serde_json::json!({
            "mcp": { "servers": { "ida-pro-mcp": true } }
        }))
        .unwrap();
        let full = crate::mcp::full_tool_name("ida-pro-mcp", "decompile");
        assert_eq!(full, "mcp__ida-pro-mcp__decompile");
        assert!(
            !server_policy.allow_tool(&full),
            "server 级开关必须能命中带连字符的 server 名: {full}"
        );
        // 插件前缀不落入 MCP 分支
        let plugin_full = crate::plugins::full_tool_name("foo", "bar");
        assert_eq!(plugin_full, "ex__foo__bar");
        assert!(p.allow_tool(&plugin_full), "插件工具不应被内置黑名单影响");
    }

    /// 总开关关闭时整份配置不生效（用于「临时全开排查问题」）。
    #[test]
    fn 总开关关闭时全开() {
        let v = serde_json::json!({
            "enabled": false,
            "mode": "whitelist",
            "builtin": { "read_file": true },
        });
        let p = ToolPolicy::from_json(&v).unwrap();
        assert!(!p.is_enabled());
        assert!(p.allow_tool("run_command"), "总开关关闭后应全开");
        assert!(p.allow_tool("mcp__browser__navigate"));
        assert!(p.deny_reason("run_command").is_none());
    }

    /// 未知键、错误类型一律忽略而非整体失败（健壮性：对输入宽容）。
    /// 将来新增工具名不会让旧文件失效。
    #[test]
    fn 未知键与错误类型被忽略() {
        let v = serde_json::json!({
            "mode": "blacklist",
            "future_field": { "whatever": 1 },
            "builtin": { "run_command": true, "not_a_bool": "yes", "another": 3 },
        });
        let p = ToolPolicy::from_json(&v).unwrap();
        assert!(!p.allow_builtin("run_command"), "合法条目仍生效");
        assert!(
            p.allow_builtin("not_a_bool"),
            "非 bool 值应被忽略（不得当作 true 禁用）"
        );
        assert!(p.allow_builtin("another"));
        // 顶层不是对象才是硬错误
        assert!(ToolPolicy::from_json(&serde_json::json!([1, 2])).is_err());
        assert!(ToolPolicy::from_json(&serde_json::json!("x")).is_err());
    }

    /// 写回只落**勾选项**（值 `true`），两种模式规则相同，且必须往返一致。
    ///
    /// 这是本轮实测发现的缺陷所在：白名单下「放行」正是 `true`，「未列出」= 禁用。
    /// 曾按「写与缺省相反的值」实现 → 白名单把放行项 `true` 省略掉 → 重新加载得到
    /// **空白名单**（全部工具被禁），用户勾选凭空消失，且症状是「配置保存了但一重启就全禁」。
    #[test]
    fn 写回只落非默认项且可往返() {
        // 黑名单：只写 true（= 被禁项）
        let mut p = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "blacklist",
            "builtin": { "run_command": true, "read_file": false },
        }))
        .unwrap();
        p.set_builtin("kill_task", false);
        let v = p.to_json();
        let b = v["builtin"].as_object().unwrap();
        assert!(b.contains_key("run_command"), "黑名单应写 true 项");
        assert!(!b.contains_key("read_file"), "false 等于默认（放行），不该落文件");
        assert!(!b.contains_key("kill_task"));
        assert_eq!(v["mode"], "blacklist");
        assert_eq!(
            crate::tool_policy::ToolPolicy::from_json(&v).unwrap().to_json(),
            v
        );

        // 白名单：**放行项必须落盘**，否则重载后变空白名单
        let p = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "whitelist",
            "builtin": { "read_file": true, "write_file": true },
        }))
        .unwrap();
        let wv = p.to_json();
        let wb = wv["builtin"].as_object().unwrap();
        assert!(wb.contains_key("read_file"), "白名单的放行项必须落盘: {wv}");
        assert!(wb.contains_key("write_file"));
        assert_eq!(wb["read_file"], serde_json::Value::Bool(true));

        // 关键回归：往返后白名单语义完全保持（放行的仍放行、其余仍禁用）
        let back = crate::tool_policy::ToolPolicy::from_json(&wv).unwrap();
        assert!(back.allow_builtin("read_file"), "往返后 read_file 应仍放行");
        assert!(back.allow_builtin("write_file"));
        assert!(!back.allow_builtin("run_command"), "未列出者仍应禁用");
        assert_eq!(back.to_json(), wv);
    }

    /// 回归护栏（实测缺陷）：白名单写盘 → 重新加载 → 放行的工具**仍**放行。
    ///
    /// 覆盖的是「设置页勾选后立刻落盘，随后进程重启/热重载」这条真实路径：
    /// 旧实现的 `to_json` 会把白名单里 `true` 的项全部省略，重新加载得到空白名单，
    /// 表现为「保存了配置，但一重载就所有工具都不可用」。
    #[test]
    fn 白名单写盘重载后仍保持放行() {
        let dir = tmp_dir("whitelist-roundtrip");
        let m = ToolPolicyManager::load(&dir);
        let p = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "whitelist",
            "builtin": { "read_file": true, "list_dir": true },
        }))
        .unwrap();
        futures_lite_block_on(m.set_policy(p)).expect("写盘应成功");

        // 模拟重启：重新从磁盘加载
        let m2 = ToolPolicyManager::load(&dir);
        assert!(m2.last_error().is_none());
        let p2 = m2.policy();
        assert_eq!(p2.mode(), Mode::Whitelist);
        assert!(p2.allow_builtin("read_file"), "重载后 read_file 必须仍放行");
        assert!(p2.allow_builtin("list_dir"), "重载后 list_dir 必须仍放行");
        assert!(!p2.allow_builtin("run_command"), "未勾选者应禁用");
        assert_eq!(
            p2.disabled_builtin().len(),
            // 单一来源推导：全部内置工具数 − 放行的 2 个（read_file / list_dir）。
            // 不写死数字——新增工具（如 computer_*）时无需再回来改。
            {
                let mut all: Vec<String> = crate::tools::BuiltinTools::builtin_tool_names()
                    .into_iter()
                    .chain(crate::tool_catalog::conditional_builtin_tool_names())
                    .collect();
                all.sort();
                all.dedup();
                all.len() - 2
            },
            "白名单放行 2 个后，禁用集应为「全部内置 − 2」: {:?}",
            p2.disabled_builtin()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 写盘 → 读回：UTF-8 无 BOM，且解析结果与写入一致。
    #[test]
    fn 写盘读回一致且无bom() {
        let dir = tmp_dir("roundtrip");
        let m = ToolPolicyManager::load(&dir);
        let mut p = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "blacklist",
            "builtin": { "run_command": true },
            "mcp": { "servers": { "browser": true } },
        }))
        .unwrap();
        p.set_plugin_tool("ex__foo__bar", true);
        futures_lite_block_on(m.set_policy(p)).expect("写盘应成功");

        let raw = std::fs::read(m.path()).unwrap();
        assert!(
            !raw.starts_with(&[0xEF, 0xBB, 0xBF]),
            "写回必须是 UTF-8 无 BOM"
        );

        let m2 = ToolPolicyManager::load(&dir);
        let p2 = m2.policy();
        assert!(p2.is_enabled());
        assert_eq!(p2.mode(), Mode::Blacklist);
        assert!(!p2.allow_builtin("run_command"));
        assert!(p2.allow_builtin("read_file"));
        assert!(!p2.allow_tool("mcp__browser__navigate"));
        assert!(!p2.allow_tool("ex__foo__bar"));
        assert!(m2.last_error().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BOM / UTF-16 编码的配置必须能加载（与 mcp.json 同口径：整份配置被静默丢弃是
    /// 最难排查的故障形态）。
    #[test]
    fn bom与utf16编码的配置可加载() {
        let dir = tmp_dir("encoding");
        let cfg_dir = dir.join(CONFIG_DIR);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let json = r#"{"enabled":true,"mode":"blacklist","builtin":{"run_command":true}}"#;

        // UTF-8 BOM
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(json.as_bytes());
        std::fs::write(cfg_dir.join(CONFIG_FILE), &with_bom).unwrap();
        let m = ToolPolicyManager::load(&dir);
        assert!(m.last_error().is_none(), "UTF-8 BOM 应可解析: {:?}", m.last_error());
        assert!(!m.policy().allow_builtin("run_command"));

        // UTF-16LE
        let mut utf16 = vec![0xFF, 0xFE];
        for u in json.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(cfg_dir.join(CONFIG_FILE), &utf16).unwrap();
        let m2 = ToolPolicyManager::load(&dir);
        assert!(m2.last_error().is_none(), "UTF-16LE 应可解析: {:?}", m2.last_error());
        assert!(!m2.policy().allow_builtin("run_command"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 切模式必须清空全部勾选。
    ///
    /// 两种模式下「勾选」含义相反（黑名单 = 禁用，白名单 = 放行）。若把 A 模式的勾选带到
    /// B 模式，会立即产生一批用户从未选择过的禁用项——实测症状是白名单勾了 4 个读写工具、
    /// 切到黑名单后那 4 个反而全被禁用，用户看到的是「切个模式，工具全乱了」。
    #[test]
    fn 切换模式清空勾选() {
        let mut p = crate::tool_policy::ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "mode": "whitelist",
            "builtin": { "read_file": true, "write_file": true },
            "mcp": { "servers": { "browser": true }, "tools": { "mcp__web__x": true } },
            "plugins": { "tools": { "ex__foo__bar": true } },
        }))
        .unwrap();
        assert!(p.allow_builtin("read_file"));

        p.set_mode(Mode::Blacklist);
        // 清空后黑名单是「全开」：刚才被放行的读写工具仍在，且不得出现意外的禁用项
        assert!(p.allow_builtin("read_file"), "切模式后不应意外禁用");
        assert!(p.allow_builtin("write_file"));
        assert!(p.allow_builtin("run_command"));
        assert!(
            p.disabled_builtin().is_empty(),
            "切到黑名单（清空后）应无任何禁用项: {:?}",
            p.disabled_builtin()
        );
        // 外部工具的勾选同样被清空
        assert!(p.allow_tool("mcp__browser__navigate"));
        assert!(p.allow_tool("mcp__web__x"));
        assert!(p.allow_tool("ex__foo__bar"));

        // 同模式重复设置不得误清（幂等）
        p.set_builtin("kill_task", true);
        p.set_mode(Mode::Blacklist);
        assert!(
            !p.allow_builtin("kill_task"),
            "同模式重复设置应保留勾选（仅真正切换时才清）"
        );
    }

    /// 损坏的 JSON 不得静默放开全部工具：错误必须被如实带出，且策略不落到「全开之外的
    /// 任意松弛状态」（这里是回落全开 **并** 报告错误，由调用方暴露给用户）。
    #[test]
    fn 损坏配置如实报错() {
        let dir = tmp_dir("broken");
        let cfg_dir = dir.join(CONFIG_DIR);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(cfg_dir.join(CONFIG_FILE), "{ not json").unwrap();
        let m = ToolPolicyManager::load(&dir);
        assert!(m.last_error().is_some(), "损坏 JSON 必须报错而非静默");
        assert!(
            m.last_error().unwrap().contains("JSON"),
            "错误应指明解析失败: {:?}",
            m.last_error()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 空文件按「全开」处理（不报错）——用户清空文件是合法的「取消所有限制」操作。
    #[test]
    fn 空文件视为全开() {
        let dir = tmp_dir("empty");
        let cfg_dir = dir.join(CONFIG_DIR);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(cfg_dir.join(CONFIG_FILE), "   \n").unwrap();
        let m = ToolPolicyManager::load(&dir);
        assert!(m.last_error().is_none());
        assert!(m.policy().allow_builtin("run_command"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 指纹：文件不存在 → `None`；写入后 → `Some`；内容变化 → 不同指纹。
    /// `None` 必须是稳定值，否则「文件删除」会被每轮判定为变化、5 秒重复 reload。
    #[test]
    fn 指纹稳定且随变化更新() {
        let dir = tmp_dir("fingerprint");
        let m = ToolPolicyManager::load(&dir);
        assert!(fingerprint_of(m.path()).is_none());
        // 同一路径连续两次取值相同（不存在时的稳定性）
        assert_eq!(fingerprint_of(m.path()), fingerprint_of(m.path()));

        let cfg_dir = dir.join(CONFIG_DIR);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(cfg_dir.join(CONFIG_FILE), "{}").unwrap();
        let f1 = fingerprint_of(m.path());
        assert!(f1.is_some());
        assert_eq!(fingerprint_of(m.path()), f1, "同内容未变时指纹应稳定");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `reload_if_changed`：指纹未变返回 `None`；文件出现后返回 `Some`。
    #[test]
    fn 未变化时不重复重载() {
        let dir = tmp_dir("watch");
        let m = ToolPolicyManager::load(&dir);
        assert!(
            futures_lite_block_on(m.reload_if_changed()).is_none(),
            "无文件且指纹未变时应跳过"
        );
        let cfg_dir = dir.join(CONFIG_DIR);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join(CONFIG_FILE),
            r#"{"enabled":true,"builtin":{"run_command":true}}"#,
        )
        .unwrap();
        assert!(
            futures_lite_block_on(m.reload_if_changed()).is_some(),
            "文件出现后应触发重载"
        );
        assert!(!m.policy().allow_builtin("run_command"));
        assert!(
            futures_lite_block_on(m.reload_if_changed()).is_none(),
            "重载后指纹已刷新，不应再次触发"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `filter_defs` 是下发侧收口：过滤后列表不得含被禁工具。
    #[test]
    fn 过滤下发清单() {
        let def = |n: &str| common::ToolDef {
            name: n.into(),
            description: "d".into(),
            parameters: serde_json::json!({"type":"object"}),
        };
        let p = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true,
            "builtin": { "run_command": true, "kill_task": true },
        }))
        .unwrap();
        let defs = vec![
            def("read_file"),
            def("run_command"),
            def("kill_task"),
            def("mcp__browser__navigate"),
            def("ex__foo__bar"),
        ];
        let kept: Vec<String> = p
            .filter_defs(defs)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(
            kept,
            vec![
                "read_file".to_string(),
                "mcp__browser__navigate".to_string(),
                "ex__foo__bar".to_string()
            ],
            "被禁内置工具必须从下发清单剔除，外部工具不受影响"
        );
    }

    /// `disabled_builtin` 必须覆盖**全部**内置工具（恒驻工具集 + 条件性工具 + Goal 工具）。
    /// 漏掉追加项会导致「白名单模式下 use_skill / spawn_subagent / computer_* 仍可用」。
    ///
    /// 期望集合从**单一来源**推导（`BuiltinTools::builtin_tool_names()` 串联
    /// `conditional_builtin_tool_names()`），不在此处重抄字面量——否则每次新增工具
    /// 都要回来改这个数字，且改动者极易只改数字不改语义。
    #[test]
    fn 被禁内置清单覆盖全部内置工具() {
        let p = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "whitelist", "builtin": {},
        }))
        .unwrap();
        let disabled = p.disabled_builtin();
        // 白名单中一个都未放行 → 禁用集必须恰好等于全部内置工具名。
        let mut expected: Vec<String> = crate::tools::BuiltinTools::builtin_tool_names()
            .into_iter()
            .chain(crate::tool_catalog::conditional_builtin_tool_names())
            .collect();
        expected.sort();
        expected.dedup();
        // 抽样断言（保证测试失败时的报错可读，而不是只给一个集合差集）
        for n in [
            "read_file",
            "write_file",
            "list_dir",
            "edit_file",
            "run_command",
            "use_skill",
            "spawn_subagent",
            "update_plan",
            "CreateGoal",
            "computer_screenshot",
            "computer_click",
        ] {
            assert!(disabled.contains(&n.to_string()), "应禁用 {n}: {disabled:?}");
        }
        assert_eq!(
            disabled, expected,
            "禁用集必须恰等于全部内置工具（单一来源推导）: {disabled:?}"
        );
    }

    /// 本轮重构的**核心验收**：工具开关必须按会话 cwd 解析，而不是全进程共用一份。
    ///
    /// 重构前 `state.tool_policy` 是进程启动时按 `paths::project_dir()` 加载的**单例**，
    /// 于是换个目录开会话时它仍指向启动目录——表现为「写在工作区 A 的 tools.json
    /// 作用于工作区 B，B 自己的配置被完全忽略」。本用例固定住该语义。
    #[test]
    fn 工具开关按会话cwd解析而非全局共享() {
        let ws_a = tmp_dir("scope-a");
        let ws_b = tmp_dir("scope-b");
        // A 禁 run_command；B 什么都不禁
        std::fs::create_dir_all(ws_a.join(CONFIG_DIR)).unwrap();
        std::fs::write(
            ws_a.join(CONFIG_DIR).join(CONFIG_FILE),
            r#"{"enabled":true,"mode":"blacklist","builtin":{"run_command":true}}"#,
        )
        .unwrap();

        let reg = ToolPolicyRegistry::with_override(None);
        let a = ws_a.to_string_lossy().to_string();
        let b = ws_b.to_string_lossy().to_string();

        // A：配置生效，run_command 被禁
        assert!(
            !reg.policy_for(&a).allow_builtin("run_command"),
            "A 的配置必须对 A 生效"
        );
        assert!(
            reg.policy_for(&a).is_enabled(),
            "A 有配置，应处于启用态"
        );
        // B：无配置 → 全开。**不得**受 A 影响（这正是旧实现的问题）
        assert!(
            reg.policy_for(&b).allow_builtin("run_command"),
            "B 没有配置，run_command 必须放行——若被 A 的配置禁止即「全局级」回归"
        );
        assert!(!reg.policy_for(&b).is_enabled());

        // 交叉验证：B 的配置独立生效，也不影响 A
        std::fs::create_dir_all(ws_b.join(CONFIG_DIR)).unwrap();
        std::fs::write(
            ws_b.join(CONFIG_DIR).join(CONFIG_FILE),
            r#"{"enabled":true,"mode":"blacklist","builtin":{"write_file":true}}"#,
        )
        .unwrap();
        futures_lite_block_on(reg.reload_for(&b));
        assert!(
            !reg.policy_for(&b).allow_builtin("write_file"),
            "B 自己的配置应对 B 生效"
        );
        assert!(
            reg.policy_for(&b).allow_builtin("run_command"),
            "B 只禁了 write_file，run_command 仍应放行"
        );
        assert!(
            !reg.policy_for(&a).allow_builtin("run_command"),
            "A 的配置不应被 B 的加载挤掉"
        );
        assert!(
            reg.policy_for(&a).allow_builtin("write_file"),
            "A 没有禁 write_file，不应被 B 影响"
        );

        let _ = std::fs::remove_dir_all(&ws_a);
        let _ = std::fs::remove_dir_all(&ws_b);
    }

    /// 缓存必须**有界**：会话可遍布任意多个目录，无上限会让每个去过的目录常驻一份。
    /// 超限时按 LRU 淘汰，且淘汰后仍能按需重新读盘（配置在磁盘上，无状态可丢）。
    #[test]
    fn 工作区缓存有界且淘汰后可重建() {
        let reg = ToolPolicyRegistry::with_override(None);
        let root = std::env::temp_dir().join(format!("coder-tp-lru-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        // 造出超过上限的工作区
        let total = MAX_CACHED_WORKSPACES + 8;
        for i in 0..total {
            let d = root.join(format!("ws{i}"));
            std::fs::create_dir_all(&d).unwrap();
            reg.policy_for(&d.to_string_lossy());
        }
        assert_eq!(
            reg.cached_workspaces(),
            MAX_CACHED_WORKSPACES,
            "缓存必须被压在上限内"
        );

        // 被淘汰的工作区再次访问时能重新加载（不是「丢失即永久失效」）
        let first = root.join("ws0").to_string_lossy().to_string();
        assert!(
            reg.policy_for(&first).allow_builtin("run_command"),
            "淘汰后重建应回到「无配置 = 全开」"
        );
        assert!(reg.cached_workspaces() <= MAX_CACHED_WORKSPACES);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// cwd 写法差异（尾斜杠 / 分隔符）必须归一到同一个缓存键。
    /// 否则 `D:/proj` 与 `D:/proj/` 会各加载一份配置，出现「同一目录改了配置却只有
    /// 某个会话生效」这种极难复现的故障。
    #[test]
    fn cwd写法差异归一到同一工作区() {
        let ws = tmp_dir("normalize");
        std::fs::create_dir_all(ws.join(CONFIG_DIR)).unwrap();
        std::fs::write(
            ws.join(CONFIG_DIR).join(CONFIG_FILE),
            r#"{"enabled":true,"mode":"blacklist","builtin":{"run_command":true}}"#,
        )
        .unwrap();

        let reg = ToolPolicyRegistry::with_override(None);
        let plain = ws.to_string_lossy().to_string();
        let trailing = format!("{plain}/");
        let backslash = plain.replace('/', "\\");

        for variant in [&plain, &trailing, &backslash] {
            assert!(
                !reg.policy_for(variant).allow_builtin("run_command"),
                "写法 {variant:?} 必须命中同一份配置"
            );
        }
        assert_eq!(
            reg.cached_workspaces(),
            1,
            "三种写法应只占一个缓存槽，实际 {}",
            reg.cached_workspaces()
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    /// 全局级策略作用于所有工作区，且与项目级**取最严格**（不静默放宽）。
    #[test]
    fn 全局级策略跨工作区生效且取最严格() {
        let ws_global = tmp_dir("scope-global");
        let ws_other = tmp_dir("scope-other");
        std::fs::create_dir_all(ws_global.join(CONFIG_DIR)).unwrap();
        std::fs::write(
            ws_global.join(CONFIG_DIR).join(CONFIG_FILE),
            r#"{"enabled":true,"mode":"blacklist","scope":"global","builtin":{"run_command":true}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(ws_other.join(CONFIG_DIR)).unwrap();
        std::fs::write(
            ws_other.join(CONFIG_DIR).join(CONFIG_FILE),
            r#"{"enabled":true,"mode":"blacklist","scope":"project","builtin":{"write_file":true}}"#,
        )
        .unwrap();

        let reg = ToolPolicyRegistry::with_override(None);
        let g = ws_global.to_string_lossy().to_string();
        let o = ws_other.to_string_lossy().to_string();
        // 先访问 global 所在工作区，让 registry 看到它
        assert!(!reg.policy_for(&g).allow_builtin("run_command"));

        let other = reg.policy_for(&o);
        assert!(
            !other.allow_builtin("run_command"),
            "全局级策略必须作用于其它工作区"
        );
        assert!(
            !other.allow_builtin("write_file"),
            "该工作区自己的项目级配置仍须生效（两者取并集）"
        );
        assert!(
            other.is_enabled(),
            "合并结果应处于启用态"
        );

        let _ = std::fs::remove_dir_all(&ws_global);
        let _ = std::fs::remove_dir_all(&ws_other);
    }

    /// `scope` 字段的解析与落盘：缺省为 `project`（旧文件行为不变），显式 `global` 可往返。
    #[test]
    fn scope字段缺省项目级且可往返() {
        // 旧文件（无 scope 键）→ project
        let old = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "builtin": { "run_command": true },
        }))
        .unwrap();
        assert_eq!(old.scope(), Scope::Project, "缺省必须是项目级");
        assert_eq!(old.to_json()["scope"], "project");

        // 显式 global 往返一致
        let g = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "scope": "global", "builtin": { "run_command": true },
        }))
        .unwrap();
        assert_eq!(g.scope(), Scope::Global);
        let back = ToolPolicy::from_json(&g.to_json()).unwrap();
        assert_eq!(back.scope(), Scope::Global);
        assert_eq!(back.to_json(), g.to_json());

        // 非法值回落到 project（不报错，与其它字段的容错口径一致）
        let bad = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "scope": "planet",
        }))
        .unwrap();
        assert_eq!(bad.scope(), Scope::Project);
    }

    /// `deny_reason` 必须反映真实作用域——它直接展示给用户。
    /// 若全局级策略的拒绝理由写成「项目级」，用户会去错误的工作区找配置文件。
    #[test]
    fn 拒绝理由反映作用域() {
        let p = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "scope": "global", "builtin": { "run_command": true },
        }))
        .unwrap();
        let reason = p.deny_reason("run_command").unwrap();
        assert!(
            reason.contains("全局级"),
            "全局级策略的理由应写明全局级: {reason}"
        );

        let p2 = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "builtin": { "run_command": true },
        }))
        .unwrap();
        let r2 = p2.deny_reason("run_command").unwrap();
        assert!(r2.contains("项目级"), "项目级策略的理由应写明项目级: {r2}");
    }

    /// 回归护栏（评审 P1-1）：全局策略**不得**随普通工作区的 LRU 淘汰而失效。
    ///
    /// 曾把全局策略只存在 `cache` 里，于是它所在工作区被挤出缓存（上限 32）后，
    /// `strictest_global()` 返回 `None`，该全局约束对所有工作区**静默消失、无任何日志**。
    /// 这是安全语义随时间衰减，比误禁危险得多——故全局来源独立登记在 `globals`。
    #[test]
    fn 全局策略不随缓存淘汰失效() {
        let reg = ToolPolicyRegistry::with_override(None);
        let root = std::env::temp_dir().join(format!("coder-tp-glru-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        // 一个携带全局策略的工作区（禁 run_command）
        let g = root.join("global-src");
        std::fs::create_dir_all(g.join(CONFIG_DIR)).unwrap();
        std::fs::write(
            g.join(CONFIG_DIR).join(CONFIG_FILE),
            r#"{"enabled":true,"mode":"blacklist","scope":"global","builtin":{"run_command":true}}"#,
        )
        .unwrap();
        let gs = g.to_string_lossy().to_string();
        assert!(
            !reg.policy_for(&gs).allow_builtin("run_command"),
            "全局策略应先生效"
        );
        assert_eq!(reg.global_sources(), 1, "应登记 1 个全局来源");

        // 灌满超过上限的工作区，把 global 来源挤出 cache
        for i in 0..(MAX_CACHED_WORKSPACES + 8) {
            let d = root.join(format!("filler{i}"));
            std::fs::create_dir_all(&d).unwrap();
            reg.policy_for(&d.to_string_lossy());
        }

        // 关键断言：任意普通工作区仍受该全局约束
        let probe = root.join("probe");
        std::fs::create_dir_all(&probe).unwrap();
        assert!(
            !reg.policy_for(&probe.to_string_lossy()).allow_builtin("run_command"),
            "全局策略被 LRU 淘汰后仍须约束其它工作区（否则是静默放宽）"
        );
        assert_eq!(
            reg.global_sources(),
            1,
            "全局来源不应随 cache 淘汰而减少"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归护栏（评审 P1-2）：混合模式合并时**不得清空白名单的放行项**。
    ///
    /// 曾按「模式提升为 whitelist 后两侧都套白名单交集」实现：黑名单那份的 map 只含
    /// **被禁**项，白名单那份的键几乎不可能同时出现在其中 → 交集为空 → 白名单里显式
    /// 放行的工具全部变成禁用。用户会看到「加了第二个策略后所有工具都不可用」。
    #[test]
    fn 混合模式合并不清白名单放行项() {
        // 黑名单：只禁 run_command（其余全放行）
        let black = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "blacklist",
            "builtin": { "run_command": true },
        }))
        .unwrap();
        // 白名单：只放行 read_file / write_file
        let white = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "whitelist",
            "builtin": { "read_file": true, "write_file": true },
        }))
        .unwrap();

        let m = merge_strictest(&black, &white);
        assert!(
            m.allow_builtin("read_file"),
            "白名单显式放行的 read_file 不得被混合合并清空"
        );
        assert!(m.allow_builtin("write_file"));
        assert!(
            !m.allow_builtin("run_command"),
            "黑名单禁的项必须保持禁用（取最严格）"
        );
        // 白名单未列出的项：两侧都没有放行它的依据 → 禁用
        assert!(
            !m.allow_builtin("kill_task"),
            "白名单未列出者不得因混合合并被放行"
        );

        // 对称性：交换顺序结果一致
        let m2 = merge_strictest(&white, &black);
        assert_eq!(
            m.to_json(),
            m2.to_json(),
            "合并必须与参数顺序无关（否则 global 的遍历顺序会影响判定）"
        );
    }

    /// 同为黑名单的两份合并：并集被禁，未列出者仍放行（保持重构前语义）。
    #[test]
    fn 同黑名单合并取并集且不误禁() {
        let a = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "blacklist", "builtin": { "run_command": true },
        }))
        .unwrap();
        let b = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "blacklist", "builtin": { "write_file": true },
        }))
        .unwrap();
        let m = merge_strictest(&a, &b);
        assert!(!m.allow_builtin("run_command"));
        assert!(!m.allow_builtin("write_file"));
        assert!(
            m.allow_builtin("read_file"),
            "两份都没禁 read_file，合并后必须放行（不得误禁）"
        );
    }

    /// 全局策略的作用域被改回 project 后，必须从 `globals` 摘除，
    /// 否则会继续按过期作用域约束其它工作区。
    #[test]
    fn 作用域改回项目级后摘除全局登记() {
        let ws = tmp_dir("scope-downgrade");
        let cfg = ws.join(CONFIG_DIR);
        std::fs::create_dir_all(&cfg).unwrap();
        let c = ws.to_string_lossy().to_string();

        let reg = ToolPolicyRegistry::with_override(None);
        // 先设成 global
        let g = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "blacklist", "scope": "global",
            "builtin": { "run_command": true },
        }))
        .unwrap();
        futures_lite_block_on(reg.set_policy_for(&c, g)).expect("写盘应成功");
        assert_eq!(reg.global_sources(), 1, "设成 global 后应登记");

        // 改回 project（模拟前端切换作用域）
        let p = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "blacklist", "scope": "project",
            "builtin": { "run_command": true },
        }))
        .unwrap();
        futures_lite_block_on(reg.set_policy_for(&c, p)).expect("写盘应成功");
        assert_eq!(
            reg.global_sources(),
            0,
            "改回项目级后必须摘除全局登记，否则约束会残留在别的区"
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    /// `path_for` 展示用路径不得带 Windows verbatim 前缀（`\\?\`）。
    #[test]
    fn 展示路径去掉verbatim前缀() {
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\D:\a\b")),
            PathBuf::from(r"D:\a\b")
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\UNC\srv\share\a")),
            PathBuf::from(r"\\srv\share\a")
        );
        // 无前缀时原样返回
        assert_eq!(
            strip_verbatim(Path::new(r"D:\a\b")),
            PathBuf::from(r"D:\a\b")
        );
    }

    /// 本轮收敛用的小型 executor：避免为几个纯异步方法引入 tokio 运行时依赖。
    fn futures_lite_block_on<F: std::future::Future>(f: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut fut = Box::pin(f);
        loop {
            match fut.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(v) => return v,
                std::task::Poll::Pending => std::thread::yield_now(),
            }
        }
    }
}
