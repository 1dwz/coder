//! 内置工具目录与下发集合的装配（schema 缓存、条件性追加、外部工具命名空间）。
//!
//! 「本轮该下发哪些工具」的**唯一**装配路径在这里；「允不允许执行」的唯一判据在
//! [`crate::tools::pipeline`]，两者必须走同一份判据（见该模块文档的历史教训）。
//! 本模块反向依赖若干工具定义所在的模块（已知架构债；原 `frontend/gates/archEdges.test.mjs`
//! 的登记表已随 2026-12 前端重写删除，当前无机械门禁），新增反向依赖前先确认
//! 有没有不动依赖方向的落点。

use std::sync::{Arc, Mutex};

use crate::model::llm::ToolSchema;

// 协议工具名单住在 `crate::tools::protocol`（工具注册表与工具目录都依赖它，
// 所以它不能住在任何一侧）。本模块不再转发——消费者直接引那个模块。

/// 拆开**外部工具的命名空间全名**：`<prefix><来源>__<工具>` → `(来源, 工具)`。
///
/// 只认传入的前缀（不认前缀一律 `None`，交由调用方回落内置分发）。
/// 按**首个**分隔符切分，因此来源名自身不可含 `__`（含则会被切短而找不到该来源），
/// 而工具名可以含 `__`（`ahk__ahk_check_syntax` 这类真实形态靠它成立）。
///
/// **唯一实现**：`mcp` 与 `plugins` 原先各持一份逐字相同的实现（只差前缀常量与
/// `server` / `plugin` 这个变量名）。这是「外部工具全名怎么解析」的同一件事，
/// 两处各写一份时，改一处漏一处**不会报错**
/// ——表现为某一个来源的工具静默解析不出来（回落成内置名，最终「工具不存在」）。
pub fn split_external_full_name(
    full: &str,
    prefix: &str,
    separator: &str,
) -> Option<(String, String)> {
    let rest = full.strip_prefix(prefix)?;
    let idx = rest.find(separator)?;
    let source = rest[..idx].to_string();
    let tool = rest[idx + separator.len()..].to_string();
    if source.is_empty() || tool.is_empty() {
        return None;
    }
    Some((source, tool))
}

/// 拼出外部工具全名 `<prefix><来源><separator><工具>`；与 [`split_external_full_name`]
/// 互为逆运算，必须同住一处共用前缀常量（原 `sharedImpl.test.mjs` 已删，当前无机械门禁）。
pub fn external_full_name(prefix: &str, source: &str, separator: &str, tool: &str) -> String {
    format!("{prefix}{source}{separator}{tool}")
}

/// 工具所属类别（设置页分组展示用）。
pub fn group_of(name: &str) -> &'static str {
    match name {
        "read_file" | "write_file" | "edit_file" | "list_dir" | "search_code" => "文件",
        // 代码定位：只读、产出是「文件 + 行号」，归文件类（同上用字面量，避免顶层层间加边）。
        "locate_code" => "文件",
        // AHK 静态诊断：只读、输出是一张文件清单——与文件类工具同类
        // （子串匹配而不是引用常量：`tool_catalog → tools` 是既有的架构债，
        // 不再加一条反向边）。
        "ahk_diagnostics" => "文件",
        "run_command" | "background_run" | "background_wait" | "background_output"
        | "background_kill" => "命令",
        // 与人交互的工具单独成组：它不改变本机任何状态，能力属性与「文件 / 命令」都不同，
        // 混进「扩展能力」会让用户以为它和 MCP / 技能是一类东西（要不要让它提问，
        // 是一个关于「我是否愿意被打断」的偏好决定）。
        "ask_user_question" => "交互",
        // Tavily 网络能力（8 个内置工具）：网络检索类，单独成组——它既不是本机文件，
        // 也不改本机状态（同样用字面量，不开新的顶层层间反向边）。
        "tavily_search" | "tavily_extract" | "tavily_crawl" | "tavily_map" | "tavily_research"
        | "tavily_usage" | "tavily_feedback" | "tavily_keys_status" => "网络",
        // 目标单独成组：它是「会话的持久目标」，与询问/委托/外部服务都不是一类。
        //
        // 这里用字面量而不是 `goal::tools::*` 常量：`goal → state → tool_catalog`，
        // 再让 `tool_catalog → goal` 就把顶层模块图连成环。
        // 本文件的映射按名字字符串做，与其余分组同一写法。
        "get_goal" | "update_goal" | "propose_goal" => "目标",
        _ => "扩展能力",
    }
}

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

    /// 把 `defs` 转成下发给模型 `tools` 字段的 schema 列表，并按 `key` 缓存。
    ///
    /// **本函数不再追加任何工具**：条件性内置工具（`use_skill` / `mcp_reconnect` /
    /// `todo_write` / `finish_task`）由调用方先经 [`append_conditional_defs`] 并入 `defs`。
    ///
    /// 为何必须如此：本缓存以 `defs` 为键；若在函数内部追加，调用方就无法在
    /// 「追加之后、缓存之前」插入自定义的集合变换（如按项目配置裁剪）。
    /// 把追加上移到调用方，工具集合的装配顺序才成为一条直线：
    /// 收集（内置+MCP+插件）→ 追加条件项 → 去重 → 缓存。
    pub fn get_or_build(
        &self,
        mut defs: Vec<crate::contracts::ToolDef>,
        skills: &[String],
        commands: &[String],
    ) -> Arc<Vec<ToolSchema>> {
        // 去重（按 name，保留首次出现）：外部工具（MCP / 插件）可能注册与内置或
        // 后续追加项同名的工具，重复 name 会让上游以 400
        // `the tool name is invalid or duplicated` 拒收**整个请求**。
        // 必须先排序再去重，使「保留哪一个」与调用方传入顺序无关（deterministic）。
        defs.sort_by(|a, b| a.name.cmp(&b.name));
        defs.dedup_by(|a, b| a.name == b.name);
        let key = serde_json::to_string(&serde_json::json!({
            "defs": &defs,
            "skills": skills,
            "commands": commands,
        }))
        .unwrap_or_default();

        if let Ok(guard) = self.entry.lock() {
            if let Some((cached_key, schemas)) = &*guard {
                if cached_key == &key {
                    return schemas.clone();
                }
            }
        }

        let schemas: Vec<ToolSchema> = defs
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
mod tests;
