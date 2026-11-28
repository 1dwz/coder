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
//! tools: read_file, search_code, run_command
//! can-delegate-to: worker, task-acceptance
//! ---
//! 角色正文
//! ```
//!
//! `agent-option` 缺省为 `true`；为 `false` 时只能由 Orchestrator 委派，不出现在主代理选择器。
//! 文件名（去 `.md`）就是 id，必须与内置 id 不冲突。
//!
//! `tools` / `can-delegate-to` 都是**可选白名单**，缺省 = 不限（见 [`Role::allowed_tools`]）：
//! 它们是能力边界，服务端据此裁剪下发集合与委派目标，而不是写在提示词里等模型自觉。
//! 写成提示词的话，模型换一种说法就能绕过去。

mod debugger;
mod doc_writer;
mod orchestrator;
mod planner;
mod release_engineer;
mod security_auditor;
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
    /// 该角色可用的工具白名单。**空 = 不限**（缺省即空）。
    ///
    /// 判据落成 `Role` 上的数据而不是提示词里的一句话：工具集由服务端裁剪，
    /// 模型看不到被裁掉的工具，也就不会去试一个它本来就用不了的调用。
    /// 空向量的语义是「没声明」，不是「一个工具都不许」——后者会让新角色开局全盲。
    pub allowed_tools: Vec<String>,
    /// 该角色可以把任务派给哪些成员（只对编排者有意义）。**空 = 名册全员**。
    ///
    /// 与 [`Self::allowed_tools`] 同一形态：判据是数据，服务端在委派处拒绝，
    /// 而不是在提示词里写「请不要派给 X」。
    pub can_delegate_to: Vec<String>,
}

/// 内置角色的构造器：六个元数据字段 + 空白的两个能力边界（= 不限）。
///
/// 白名单留空不是「还没想好」，而是对 Worker / Orchestrator 的正确语义：它们的工具集由
/// **身份层**（队长 / 成员）决定，早于角色元数据。纯专家成员走 [`builtin_member`]。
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
        allowed_tools: Vec::new(),
        can_delegate_to: Vec::new(),
    }
}

/// 纯专家成员：可声明工具白名单。**当前全部成员都不可选**（`SELECTABLE = false`）。
///
/// # 为什么白名单只在这里可用
///
/// 可选的内置角色只有 Worker 与 Orchestrator，它们的工具集由**身份**（队长 / 成员）决定；
/// 白名单只对成员角色有意义——成员子会话的工具集完全由
/// `tool_assembly::apply_role_tools` 按这里的声明裁剪（`finish_task` 与全部 `team_*`
/// 工具不受裁剪，见该函数的文档，所以裁掉 `team_report` 这种事不会发生）。
///
/// `selectable` 照旧由角色自己的常量给，不在这里写死：常量是「这个角色能不能当主代理」的
/// 唯一出处，构造器再写一份 `false` 会让「可选性」出现两个作者。
///
/// 传空切片 = 不设边界（= 不限），与 [`builtin`] 完全一致。要不要设边界只看一件事：
/// 这个角色**不该有的能力**被裁掉之后，它还能不能完成本职。
fn builtin_member(
    id: &str,
    name: &str,
    description: &str,
    when_use: &str,
    selectable: bool,
    body: &str,
    allowed_tools: &'static [&'static str],
) -> Role {
    let mut role = builtin(id, name, description, when_use, selectable, body);
    role.allowed_tools = allowed_tools.iter().map(|t| (*t).to_string()).collect();
    role
}

/// 内置角色表。**顺序就是展示顺序**（设置页、输入区选择器、编排名册），
/// 也是 `roles/tests.rs` 里 ids 断言的唯一事实源。
///
/// 前三个是身份（Worker 直接执行 / Orchestrator 编排 / Task-Acceptance 验收），
/// 其后全部是**纯专家成员**：只能由 Orchestrator 委派，不出现在主代理选择器里。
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
        // 验收者也是只读的：正文要求它亲自重跑关键验证，所以留 `run_command`；
        // 写类工具不在白名单里——「实现与验收必须是不同子代理」这句话因此不只是正文里的一句
        // 承诺，而是服务端会拒绝的能力边界（执行期同判据，见 `agent::execute_tool_round`）。
        //
        // `use_skill` 必须给：它只**读**技能正文（检查清单往往就住在技能里），不给就等于
        // 「只读」被误解成「连手册都看不了」——白名单漏掉它时该角色调 `use_skill` 会被
        // 执行期直接拒绝，而症状只是「它没按我说的清单做」。
        builtin_member(
            TASK_ACCEPTANCE_ID,
            task_acceptance::NAME,
            task_acceptance::DESCRIPTION,
            task_acceptance::WHEN_USE,
            task_acceptance::SELECTABLE,
            task_acceptance::BODY,
            &[
                "read_file",
                "search_code",
                "list_dir",
                "run_command",
                "use_skill",
            ],
        ),
        // 只读：规划与审计都不该有写类工具——裁掉之后它们连「顺手改一下」都做不到。
        builtin_member(
            planner::ID,
            planner::NAME,
            planner::DESCRIPTION,
            planner::WHEN_USE,
            planner::SELECTABLE,
            planner::BODY,
            &[
                "read_file",
                "search_code",
                "list_dir",
                "todo_write",
                "use_skill",
            ],
        ),
        // 排查要跑命令、要临时改一处再还原：裁成只读会让它在最需要动手的环节停下。
        builtin_member(
            debugger::ID,
            debugger::NAME,
            debugger::DESCRIPTION,
            debugger::WHEN_USE,
            debugger::SELECTABLE,
            debugger::BODY,
            &[],
        ),
        builtin_member(
            security_auditor::ID,
            security_auditor::NAME,
            security_auditor::DESCRIPTION,
            security_auditor::WHEN_USE,
            security_auditor::SELECTABLE,
            security_auditor::BODY,
            &[
                "read_file",
                "search_code",
                "list_dir",
                "run_command",
                "use_skill",
            ],
        ),
        // 文档同步的判据是「按清单对账」，不是「跑一遍看看」：给写文件，不给跑命令。
        builtin_member(
            doc_writer::ID,
            doc_writer::NAME,
            doc_writer::DESCRIPTION,
            doc_writer::WHEN_USE,
            doc_writer::SELECTABLE,
            doc_writer::BODY,
            &[
                "read_file",
                "search_code",
                "list_dir",
                "write_file",
                "edit_file",
                "use_skill",
            ],
        ),
        builtin_member(
            release_engineer::ID,
            release_engineer::NAME,
            release_engineer::DESCRIPTION,
            release_engineer::WHEN_USE,
            release_engineer::SELECTABLE,
            release_engineer::BODY,
            &[],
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
    let allowed_tools = parse_list(
        crate::frontmatter::value(fm.head, "tools")
            .or_else(|| crate::frontmatter::value(fm.head, "allowed-tools"))
            .or_else(|| crate::frontmatter::value(fm.head, "allowed_tools")),
    );
    let can_delegate_to = parse_list(
        crate::frontmatter::value(fm.head, "can-delegate-to")
            .or_else(|| crate::frontmatter::value(fm.head, "can_delegate_to"))
            .or_else(|| crate::frontmatter::value(fm.head, "controllable")),
    );
    Some(Role {
        id,
        name,
        description,
        when_use,
        selectable,
        builtin: false,
        source: Some(path.to_path_buf()),
        body: body.to_string(),
        allowed_tools,
        can_delegate_to,
    })
}

/// 解析逗号 / 空白分隔的白名单字段。
///
/// 两种分隔符都收：`tools: a, b` 与 `tools: a b` 都有人写，而前一种更常见。
/// 空串 → 空向量（= 没声明 = 不限），不是「全都不许」。
fn parse_list(v: Option<String>) -> Vec<String> {
    v.unwrap_or_default()
        .split([',', '，', ' ', '\t'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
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

/// 编排者能否把任务派给 `member_id`（`can-delegate-to` 白名单；空 = 名册全员）。
///
/// 返回 `Err(理由)` 时调用方（`team::runtime::delegate`）直接拒绝，不再建任务。
/// 理由里必须列出**允许的目标**：模型只有看到替代项才会改做法，只被告知「不行」
/// 会诱使它换个措辞重试。
pub fn can_delegate_to(lead_id: &str, member_id: &str) -> Result<(), String> {
    let Some(role) = find(lead_id) else {
        return Ok(()); // 角色不存在：交给调用方的角色校验报更准确的错
    };
    if role.can_delegate_to.is_empty() {
        return Ok(());
    }
    if role.can_delegate_to.iter().any(|m| m == member_id) {
        return Ok(());
    }
    Err(format!(
        "角色 `{lead_id}` 的可委派目标只有：{}；`{member_id}` 不在其中（`can-delegate-to` 白名单）",
        role.can_delegate_to.join("、")
    ))
}

/// 该角色的工具白名单（`None` = 不限）。
///
/// 「没声明」与「声明了空」在 frontmatter 里无法区分（都解析成空向量），
/// 统一按「不限」处理：让一个刚建的角色因为少写一行 frontmatter 就全盲，
/// 比放过一次过宽的工具集更糟。
pub fn allowed_tools(id: &str) -> Option<Vec<String>> {
    let role = find(id)?;
    (!role.allowed_tools.is_empty()).then_some(role.allowed_tools)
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
        // 两个白名单原样给出（空数组 = 没声明 = 不限）：设置页与名册据此能说清
        // 「这个角色能做什么、能派给谁」，而不是让用户去读 Agents 文件的 frontmatter。
        "allowed_tools": r.allowed_tools,
        "can_delegate_to": r.can_delegate_to,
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
