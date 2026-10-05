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

use common::ToolDef;

/// MCP 工具的保留前缀（`mcp__server__tool`）。
pub const RESERVED_MCP_PREFIX: &str = "mcp__";
/// 插件工具的保留前缀（`ex__plugin__tool`）。
pub const RESERVED_PLUGIN_PREFIX: &str = "ex__";
/// 协议工具名（恒开，不允许被动态注册顶掉）。
const PROTOCOL: &[&str] = &["update_plan", "finish_task"];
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

    /// 名字是否已被占用（内置或动态）。
    pub fn contains(&self, name: &str) -> bool {
        self.builtin.iter().any(|r| r.def.name == name)
            || self
                .dynamic
                .lock()
                .map(|d| d.iter().any(|r| r.def.name == name))
                .unwrap_or(false)
    }

    /// 某名字的来源；未注册返回 `None`。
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
    pub fn register_dynamic(&self, def: ToolDef) -> Result<(), String> {
        let name = def.name.trim().to_string();
        validate_name(&name)?;
        if self.contains(&name) {
            return Err(format!("工具名已被占用: {name}"));
        }
        let mut d = self
            .dynamic
            .lock()
            .map_err(|_| "工具注册表锁中毒".to_string())?;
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
    if PROTOCOL.contains(&name) {
        return Err(format!("{name} 是协议工具，不允许被动态注册覆盖"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str) -> ToolDef {
        ToolDef {
            name: name.into(),
            description: "d".into(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        }
    }

    #[test]
    fn 注册后可见_注销后不可见() {
        let r = ToolRegistry::new(vec![def("read_file")]);
        assert!(!r.contains("probe"));
        r.register_dynamic(def("probe").clone()).unwrap();
        assert!(r.contains("probe"));
        assert!(r.is_dynamic("probe"));
        assert_eq!(r.dynamic_names(), vec!["probe".to_string()]);
        assert_eq!(r.all_defs().len(), 2);
        assert!(r.unregister_dynamic("probe"));
        assert!(!r.contains("probe"));
        assert!(!r.unregister_dynamic("probe"));
    }

    #[test]
    fn 内置工具不可被注销也不可被覆盖() {
        let r = ToolRegistry::new(vec![def("read_file")]);
        assert!(!r.unregister_dynamic("read_file"));
        let err = r.register_dynamic(def("read_file")).unwrap_err();
        assert!(err.contains("已被占用"), "{err}");
    }

    #[test]
    fn 保留前缀与协议工具与非法名被拒() {
        let r = ToolRegistry::new(vec![]);
        assert!(r.register_dynamic(def("mcp__x__y")).is_err());
        assert!(r.register_dynamic(def("ex__p__t")).is_err());
        assert!(r.register_dynamic(def("finish_task")).is_err());
        assert!(r.register_dynamic(def("")).is_err());
        assert!(r.register_dynamic(def("has space")).is_err());
        assert!(r.register_dynamic(def("OK_name-1")).is_ok());
    }

    #[test]
    fn 动态工具数量有上限() {
        let r = ToolRegistry::new(vec![]);
        for i in 0..MAX_DYNAMIC_TOOLS {
            r.register_dynamic(def(&format!("t{i}"))).unwrap();
        }
        assert!(r.register_dynamic(def("overflow")).is_err());
    }
}
