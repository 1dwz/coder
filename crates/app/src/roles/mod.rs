//! 内置角色与可选外部子代理。
//!
//! 角色是**代码资产**：一个内置角色一个 `rs` 文件，升级随二进制走。用户可选的扩展只放在
//! `<数据目录>/Agents/*.md`，不再有 `Models/` 角色目录，也不再有可编辑的 `system.md`。
//!
//! ## 外部文件契约
//!
//! ```text
//! ---
//! name: Example
//! description: 一句话说明
//! when-use: 什么场景该选它
//! agent-option: true
//! ---
//! 角色正文
//! ```
//!
//! `agent-option` 缺省为 `true`；为 `false` 时只能由 Orchestrator 委派，不出现在主代理选择器。
//! 文件名（去 `.md`）就是 id，必须与内置 id 不冲突。

mod orchestrator;
mod task_acceptance;
mod worker;

use std::path::{Path, PathBuf};

use crate::db::Db;

pub const DEFAULT_ID: &str = worker::ID;
pub const ORCHESTRATOR_ID: &str = orchestrator::ID;
pub const TASK_ACCEPTANCE_ID: &str = task_acceptance::ID;

const SELECTED_KEY: &str = "agent_role";
const EXAMPLE_FILE: &str = "example.md";

const EXAMPLE: &str = r#"---
name: Example
description: 可选外部子代理示例；复制本文件改名即可创建自己的专家。
when-use: 当任务需要某个领域特有的检查清单或独立视角时，由 Orchestrator 委派。
agent-option: true
---

# Example

你是一个可选的外部子代理。收到 Orchestrator 的自足任务后，先读相关文件，再按任务声明的验收标准完成工作。

- 不向用户提问；缺信息时写明假设并继续。
- 不扩大任务范围。
- 完成后必须用 `team_report` 发布结论，包含做了什么、改了哪些文件、如何验证、剩余风险。
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub description: String,
    pub when_use: String,
    pub selectable: bool,
    pub builtin: bool,
    pub source: Option<PathBuf>,
    pub body: String,
}

fn builtin(
    id: &str,
    name: &str,
    description: &str,
    when_use: &str,
    selectable: bool,
    body: &str,
) -> Role {
    Role {
        id: id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        when_use: when_use.to_string(),
        selectable,
        builtin: true,
        source: None,
        body: body.trim().to_string(),
    }
}

pub fn builtins() -> Vec<Role> {
    vec![
        builtin(
            worker::ID,
            worker::NAME,
            worker::DESCRIPTION,
            worker::WHEN_USE,
            worker::SELECTABLE,
            default_body(),
        ),
        builtin(
            orchestrator::ID,
            orchestrator::NAME,
            orchestrator::DESCRIPTION,
            orchestrator::WHEN_USE,
            orchestrator::SELECTABLE,
            orchestrator::BODY,
        ),
        builtin(
            TASK_ACCEPTANCE_ID,
            task_acceptance::NAME,
            task_acceptance::DESCRIPTION,
            task_acceptance::WHEN_USE,
            task_acceptance::SELECTABLE,
            task_acceptance::BODY,
        ),
    ]
}

/// 外部子代理目录：`<数据目录>/Agents`。
pub fn root() -> PathBuf {
    crate::paths::data_dir().join("Agents")
}

/// 启动时播种示例文件；已存在时一个字节都不动。
pub fn seed_example() -> anyhow::Result<()> {
    let dir = root();
    let file = dir.join(EXAMPLE_FILE);
    if file.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)?;
    crate::text::write_atomic(&file, EXAMPLE)?;
    tracing::info!(path = %file.display(), "已创建外部子代理示例");
    Ok(())
}

fn parse_bool(v: Option<String>) -> Option<bool> {
    let v = v?.trim().to_ascii_lowercase();
    match v.as_str() {
        "true" | "yes" | "1" | "on" => Some(true),
        "false" | "no" | "0" | "off" => Some(false),
        _ => None,
    }
}

fn external_at(path: &Path) -> Option<Role> {
    if path.extension().and_then(|s| s.to_str()) != Some("md") {
        return None;
    }
    let id = crate::frontmatter::file_stem(path.file_name()?.to_str()?);
    if id.trim().is_empty() {
        return None;
    }
    if builtins().iter().any(|r| r.id == id) {
        tracing::warn!(path = %path.display(), id = %id, "外部子代理 id 与内置角色冲突，已跳过");
        return None;
    }
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(path = %path.display(), "读取外部子代理失败，已跳过: {e}");
            return None;
        }
    };
    if crate::text::looks_binary(&raw) {
        tracing::warn!(path = %path.display(), "外部子代理疑似二进制，已跳过");
        return None;
    }
    let text = crate::encoding::decode_file_bytes(&raw).text;
    let fm = crate::frontmatter::split(&text);
    let body = fm.body.trim();
    if body.is_empty() {
        tracing::warn!(path = %path.display(), "外部子代理正文为空，已跳过");
        return None;
    }
    let name = crate::frontmatter::value(fm.head, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| id.clone());
    let description = crate::frontmatter::value(fm.head, "description").unwrap_or_default();
    let when_use = crate::frontmatter::value(fm.head, "when-use")
        .or_else(|| crate::frontmatter::value(fm.head, "when_use"))
        .unwrap_or_default();
    let selectable = parse_bool(
        crate::frontmatter::value(fm.head, "agent-option")
            .or_else(|| crate::frontmatter::value(fm.head, "agent_option")),
    )
    .unwrap_or(true);
    Some(Role {
        id,
        name,
        description,
        when_use,
        selectable,
        builtin: false,
        source: Some(path.to_path_buf()),
        body: body.to_string(),
    })
}

/// 全部角色：内置在前，外部按 id 稳定排序。
pub fn list() -> Vec<Role> {
    let mut out = builtins();
    let mut external: Vec<Role> = std::fs::read_dir(root())
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter_map(|p| external_at(&p))
        .collect();
    external.sort_by(|a, b| a.id.cmp(&b.id));
    out.extend(external);
    out
}

pub fn find(id: &str) -> Option<Role> {
    let id = id.trim();
    list().into_iter().find(|r| r.id == id)
}

pub fn body(id: &str) -> Option<String> {
    find(id).map(|r| r.body)
}

/// 默认角色正文（Worker）。极端情况下还会被 `prompt_builtin::DEFAULT_ROLE` 兜底，
/// 但正常路径必须拿到这一份：内置角色文件删了或写坏了，Worker 仍然在场。
pub fn default_body() -> &'static str {
    worker::BODY
}

pub fn is_selectable(id: &str) -> bool {
    find(id).is_some_and(|r| r.selectable)
}

pub fn is_orchestrator(id: &str) -> bool {
    id.trim() == ORCHESTRATOR_ID
}

pub fn stored(db: &Db) -> Option<String> {
    match db.get_setting(SELECTED_KEY) {
        Ok(Some(v)) => {
            let v = v.trim().to_string();
            (!v.is_empty()).then_some(v)
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!("读取 agent_role 失败，按默认 Worker 处理: {e:#}");
            None
        }
    }
}

/// 当前全局默认：存储值可用且可选则用它，否则回 Worker。
pub fn selected_id(db: &Db) -> String {
    let raw = stored(db);
    match raw.as_deref() {
        Some(id) if is_selectable(id) => id.to_string(),
        Some(id) => {
            tracing::warn!(agent = %id, "已选角色不可用或不可选，回落 Worker");
            DEFAULT_ID.to_string()
        }
        None => DEFAULT_ID.to_string(),
    }
}

/// 把会话绑定值收敛为可用角色；不可用/为空时回落当前全局默认。
pub fn existing_or_default(db: &Db, bound: Option<&str>) -> String {
    match bound.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) if is_selectable(id) => id.to_string(),
        Some(id) => {
            tracing::warn!(agent = %id, "会话绑定的角色已不可用，回落当前默认");
            selected_id(db)
        }
        None => selected_id(db),
    }
}

/// 校验「它能不能作为主代理」并返回规范 id（空串 = 默认 Worker）。
///
/// **只校验、不写库**：会话内切换角色只应改这一条会话的绑定，不该顺带改掉
/// 「新会话的默认角色」——那是设置页的职责。2026-11-28 重设计：输入区只有角色一个
/// 入口，两种作用域必须分开（带 `session_id` = 本会话，不带 = 全局默认）。
pub fn selectable_id(id: &str) -> anyhow::Result<String> {
    let id = id.trim();
    let id = if id.is_empty() { DEFAULT_ID } else { id };
    let Some(role) = find(id) else {
        anyhow::bail!("角色 {id} 不存在");
    };
    if !role.selectable {
        anyhow::bail!("角色 {} 仅可由 Orchestrator 调用，不能作为主代理", role.id);
    }
    Ok(role.id)
}

/// 改**全局默认角色**（只影响以后的新会话）。设置页与「未打开会话时」的输入区用它。
pub fn select(db: &Db, id: &str) -> anyhow::Result<String> {
    let id = selectable_id(id)?;
    db.set_setting(SELECTED_KEY, &id)?;
    Ok(id)
}

fn role_json(r: &Role) -> serde_json::Value {
    serde_json::json!({
        "id": r.id,
        "name": r.name,
        "description": r.description,
        "when_use": r.when_use,
        "selectable": r.selectable,
        "builtin": r.builtin,
        "source": r.source.as_ref().map(|p| p.to_string_lossy().to_string()),
        "default": r.id == DEFAULT_ID,
    })
}

pub fn list_as_json(db: &Db) -> serde_json::Value {
    let agents: Vec<serde_json::Value> = list().iter().map(role_json).collect();
    serde_json::json!({
        "root": root().to_string_lossy(),
        "selected": selected_id(db),
        "agents": agents,
    })
}

/// 供 `identity::RoleSource` 展示的来源标签。
pub fn source_label(id: &str) -> String {
    match find(id) {
        Some(r) if r.builtin => format!("内置角色 {id}"),
        Some(r) => r
            .source
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("Agents/{id}.md")),
        None => format!("Agent {id}"),
    }
}

#[cfg(test)]
mod tests;
