//! 工具注册表：把「进程里有哪些工具」收敛为**唯一来源**，并支持运行期动态增删。
//!
//! 对齐 deepseek-harness `ctx.tools.register` 的角色定位（注册表 + 名字可见性），但只取
//! coder 需要的子集：内置工具在启动时装配一次，动态工具经管理端点增删。
//!
//! 边界（**不得**越界）：
//! - 注册表只管**名字与定义**（`ToolDef`），不持有执行体。动态工具的执行体是
//!   [`crate::tools::BuiltinTools::dispatch`] 里的一个 stub（见该函数），
//!   本模块**不是**「把任意代码注入成工具」的通道。
//! - MCP / 插件工具仍由各自子系统持有（它们有独立的连接生命周期），注册表不接管；
//!   `mcp__` / `ex__` 前缀因此被保留，动态注册不得占用。

use std::sync::Mutex;

use crate::contracts::ToolDef;

/// MCP 工具的保留前缀（`mcp__server__tool`）。
pub const RESERVED_MCP_PREFIX: &str = "mcp__";
/// 插件工具的保留前缀（`ex__plugin__tool`）。
pub const RESERVED_PLUGIN_PREFIX: &str = "ex__";
/// 动态工具数量上限：注册表是进程级共享状态，管理端点又是无鉴权的本机端点，
/// 不设上限时一个脚本循环注册即可把每个请求的 `tools` 数组撑爆。
pub const MAX_DYNAMIC_TOOLS: usize = 64;
/// 工具名单项长度上限（与上游对 `function.name` 的宽松度对齐，取足够保守的值）。
pub const MAX_TOOL_NAME_CHARS: usize = 64;

/// 一个工具从哪来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSource {
    /// 启动时装配的内置工具。
    Builtin,
    /// 运行期经管理端点注册。
    Dynamic,
}

/// 注册表条目。
#[derive(Debug, Clone)]
pub struct RegisteredTool {
    pub def: ToolDef,
    pub source: ToolSource,
}

/// 进程级工具注册表。
pub struct ToolRegistry {
    builtin: Vec<RegisteredTool>,
    dynamic: Mutex<Vec<RegisteredTool>>,
}

impl ToolRegistry {
    /// 用启动时装配好的内置定义建表。
    pub fn new(builtin: Vec<ToolDef>) -> Self {
        Self {
            builtin: builtin
                .into_iter()
                .map(|def| RegisteredTool {
                    def,
                    source: ToolSource::Builtin,
                })
                .collect(),
            dynamic: Mutex::new(Vec::new()),
        }
    }

    /// 全量定义：内置在前，动态在后（顺序稳定，便于快照对比）。
    pub fn all_defs(&self) -> Vec<ToolDef> {
        let mut out: Vec<ToolDef> = self.builtin.iter().map(|r| r.def.clone()).collect();
        if let Ok(d) = self.dynamic.lock() {
            out.extend(d.iter().map(|r| r.def.clone()));
        }
        out
    }

    /// 动态注册的工具名（升序）。
    pub fn dynamic_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .dynamic
            .lock()
            .map(|d| d.iter().map(|r| r.def.name.clone()).collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    /// 某名字的来源；未注册返回 `None`。
    ///
    /// 它是「这个名字有没有被占用」的唯一查询口：`source_of(name).is_some()`
    /// 等价于旧版那个 `contains()`。旧方法已删除——它唯一的生产调用方是
    /// `register_dynamic` 里那次**跨临界区**的查重（TOCTOU，见该函数文档），
    /// 修掉之后它就只剩测试在用。留着一个「只在测试里活着的查询口」会诱使下一次
    /// 改动又把它用在锁外（这正是缺陷的成因），所以按死代码处理。
    pub fn source_of(&self, name: &str) -> Option<ToolSource> {
        if let Some(r) = self.builtin.iter().find(|r| r.def.name == name) {
            return Some(r.source);
        }
        let d = self.dynamic.lock().ok()?;
        d.iter().find(|r| r.def.name == name).map(|r| r.source)
    }

    /// 该名字是否是**动态注册**的工具。
    pub fn is_dynamic(&self, name: &str) -> bool {
        matches!(self.source_of(name), Some(ToolSource::Dynamic))
    }

    /// 运行期注册一个动态工具。校验不通过返回人读原因（由路由层转 400）。
    ///
    /// 拒绝的情形：名字非法 / 命中保留前缀 / 命中协议工具 / 与既有名字冲突 /
    /// 超过 [`MAX_DYNAMIC_TOOLS`]。
    ///
    /// # 为什么查重必须与写入在同一个临界区（TOCTOU）
    ///
    /// 曾写成「先 `self.contains(&name)`（内部取锁、读完即**释放**），再 `lock()` 写入」。
    /// 两步之间是开放的窗口：两个并发注册可以同时读到「这个名字不存在」，
    /// 于是**同名被注册两次**。
    ///
    /// 后果不是「多一行」而是**整个任务链崩掉**：`all_defs()` 会把重复的
    /// `function.name` 一起下发，上游对重名按 400 拒收（见 `mcp配置字段` 那条
    /// 「同名即撞名，400 the tool name is invalid or duplicated」），
    /// 之后**每一次** LLM 请求都被踢回来，而症状只表现为「任务全部失败」。
    ///
    /// 实测撞开概率（探针 `./.tmp/race_probe.exe`，同名并发注册 × 500 轮）：
    /// 2 / 4 线程 **0%**，8 线程 **0.2%**，16~32 线程 **0.6%**，64 线程 0.4%。
    /// 这个数字有两个含义：① 缺陷真实存在；② **只靠并发用例守不住它**——
    /// 8 线程 20 轮的用例只有约 4% 的概率能撞上，99.6% 的时间它是假绿。
    /// 因此本函数的正确性由**结构判据**守（见 tests 里的
    /// `register_dynamic_查重必须在写入的同一临界区内`），并发用例只作为不变量兜底。
    pub fn register_dynamic(&self, def: ToolDef) -> Result<(), String> {
        let name = def.name.trim().to_string();
        validate_name(&name)?;
        // 内置名在构造后不可变，无需持锁即可判定（但**动态名不行**，见下）。
        if self.builtin.iter().any(|r| r.def.name == name) {
            return Err(format!("工具名已被占用: {name}"));
        }
        // 动态名的查重与写入**必须持同一把锁**完成。
        // 不要为了「复用 contains()」把这里拆成两步——那正是上面文档说的那个缺陷。
        let mut d = self
            .dynamic
            .lock()
            .map_err(|_| "工具注册表锁中毒".to_string())?;
        if d.iter().any(|r| r.def.name == name) {
            return Err(format!("工具名已被占用: {name}"));
        }
        if d.len() >= MAX_DYNAMIC_TOOLS {
            return Err(format!("动态工具数量已达上限 {MAX_DYNAMIC_TOOLS}"));
        }
        d.push(RegisteredTool {
            def: ToolDef { name, ..def },
            source: ToolSource::Dynamic,
        });
        Ok(())
    }

    /// 注销一个动态工具。返回是否确实删掉了（内置工具删不掉，返回 false）。
    pub fn unregister_dynamic(&self, name: &str) -> bool {
        let Ok(mut d) = self.dynamic.lock() else {
            return false;
        };
        let before = d.len();
        d.retain(|r| r.def.name != name);
        d.len() != before
    }
}

/// 动态工具名的合法性判据（唯一实现，注册与测试共用）。
fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("工具名不能为空".into());
    }
    if name.chars().count() > MAX_TOOL_NAME_CHARS {
        return Err(format!("工具名过长（上限 {MAX_TOOL_NAME_CHARS} 字符）"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!(
            "工具名只允许 ASCII 字母/数字/下划线/连字符，收到 {name:?}"
        ));
    }
    if name.starts_with(RESERVED_MCP_PREFIX) || name.starts_with(RESERVED_PLUGIN_PREFIX) {
        return Err(format!(
            "工具名不得使用保留前缀 {RESERVED_MCP_PREFIX} / {RESERVED_PLUGIN_PREFIX}（外部工具命名空间）"
        ));
    }
    if crate::tools::protocol::is_protocol(name) {
        return Err(format!("{name} 是协议工具，不允许被动态注册覆盖"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
