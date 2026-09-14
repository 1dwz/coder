use std::sync::{Arc, Mutex};

use crate::llm::ToolSchema;

/// 跨 run 复用最终 tools schema。
///
/// MCP/插件工具只在工具定义、技能集合或主代理能力发生变化时重建；
/// 每个 run 仍取得自己的 Arc 快照，保证运行期间工具集合不会中途变化。
pub struct ToolSchemaCache {
    entry: Mutex<Option<(String, Arc<Vec<ToolSchema>>)>>,
}

impl ToolSchemaCache {
    pub fn new() -> Self {
        Self {
            entry: Mutex::new(None),
        }
    }

    pub fn get_or_build(
        &self,
        mut defs: Vec<common::ToolDef>,
        skills: &[String],
        allow_subagents: bool,
        subagents_available: bool,
    ) -> Arc<Vec<ToolSchema>> {
        defs.sort_by(|a, b| a.name.cmp(&b.name));
        let key = serde_json::to_string(&serde_json::json!({
            "defs": &defs,
            "skills": skills,
            "allow_subagents": allow_subagents,
            "subagents_available": subagents_available,
        }))
        .unwrap_or_default();

        if let Ok(guard) = self.entry.lock() {
            if let Some((cached_key, schemas)) = &*guard {
                if cached_key == &key {
                    return schemas.clone();
                }
            }
        }

        let mut schemas: Vec<ToolSchema> = defs
            .into_iter()
            .map(|td| ToolSchema {
                r#type: "function".into(),
                function: serde_json::json!({
                    "name": td.name,
                    "description": td.description,
                    "parameters": td.parameters,
                }),
            })
            .collect();

        if !skills.is_empty() {
            schemas.push(ToolSchema {
                r#type: "function".into(),
                function: crate::skills::tool_def(),
            });
        }
        if allow_subagents && subagents_available {
            schemas.push(crate::subagent::tool_def());
        }
        schemas.push(crate::agent::mcp_reconnect_tool_def());

        let schemas = Arc::new(schemas);
        if let Ok(mut guard) = self.entry.lock() {
            *guard = Some((key, schemas.clone()));
        }
        schemas
    }
}

impl Default for ToolSchemaCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str) -> common::ToolDef {
        common::ToolDef {
            name: name.into(),
            description: "d".into(),
            parameters: serde_json::json!({"type":"object"}),
        }
    }

    #[test]
    fn 工具定义不变时复用同一快照() {
        let cache = ToolSchemaCache::new();
        let a = cache.get_or_build(vec![def("b"), def("a")], &[], false, false);
        let b = cache.get_or_build(vec![def("a"), def("b")], &[], false, false);
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn 工具定义变化时刷新快照() {
        let cache = ToolSchemaCache::new();
        let a = cache.get_or_build(vec![def("a")], &[], false, false);
        let b = cache.get_or_build(vec![def("a"), def("b")], &[], false, false);
        assert!(!Arc::ptr_eq(&a, &b));
    }

    /// 回归护栏：MCP server 与插件同名（都叫 `github`）且暴露同名工具时，全名必须不同。
    ///
    /// 修复前二者都用 `<name>__<tool>`，会产出完全相同的 `github__search_code`，
    /// 使下发给模型的 `tools` 出现重复 name，上游以 400
    /// `the tool name is invalid or duplicated` 拒收（实测 deepseek 渠道）。
    /// 现在 MCP 用 `mcp__` 前缀、插件用 `ex__` 前缀，命名空间隔离。
    #[test]
    fn 同名mcp与插件工具全名不冲突() {
        let mcp = crate::mcp::full_tool_name("github", "search_code");
        let plugin = crate::plugins::full_tool_name("github", "search_code");
        assert_ne!(mcp, plugin, "同名 MCP/插件工具全名不得相同");
        assert_eq!(mcp, "mcp__github__search_code");
        assert_eq!(plugin, "ex__github__search_code");
    }
}
