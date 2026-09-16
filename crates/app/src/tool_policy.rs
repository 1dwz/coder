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

/// 一份工具开关策略（纯数据，无 IO，便于单测与快照）。
#[derive(Debug, Clone, Default)]
pub struct ToolPolicy {
    /// 总开关：`false` 时整份配置不生效（等同「全开」）。
    enabled: bool,
    mode: Mode,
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
            Some(format!(
                "工具 `{full_name}` 已被项目级工具配置禁用（.coder/tools.json，模式 {}）",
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
        Ok(Self {
            // 缺省 true：文件存在即表示用户想启用本配置
            enabled: obj
                .get("enabled")
                .and_then(|e| e.as_bool())
                .unwrap_or(true),
            mode,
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

    /// 文件是否存在（UI 用来区分「未配置」与「已配置但全开」）。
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
            14,
            "16 个内置工具中应恰有 2 个放行: {:?}",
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

    /// `disabled_builtin` 必须覆盖 16 个内置工具（9 个工具集 + 4 个计划/条件工具 + 3 个 Goal 工具）。
    /// 漏掉追加项会导致「白名单模式下 use_skill / spawn_subagent 仍可用」。
    #[test]
    fn 被禁内置清单覆盖全部内置工具() {
        let p = ToolPolicy::from_json(&serde_json::json!({
            "enabled": true, "mode": "whitelist", "builtin": {},
        }))
        .unwrap();
        let disabled = p.disabled_builtin();
        for n in [
            "read_file",
            "write_file",
            "list_dir",
            "edit_file",
            "run_command",
            "run_background",
            "wait_task",
            "get_task_output",
            "kill_task",
            "use_skill",
            "spawn_subagent",
            "mcp_reconnect",
            "update_plan",
            "CreateGoal",
            "GetGoal",
            "UpdateGoal",
        ] {
            assert!(disabled.contains(&n.to_string()), "应禁用 {n}: {disabled:?}");
        }
        assert_eq!(disabled.len(), 16, "内置工具共 16 个: {disabled:?}");
    }

    /// 本轮收敛用的小型 executor：避免为几个纯异步方法引入 tokio 运行时依赖。
    /// 这些方法的实现不含真正的挂起点（只有文件 IO 与锁），阻塞调用是安全的。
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
