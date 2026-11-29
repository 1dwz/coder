//! 角色：一角色一份 Markdown，替换 system 模板里的 `role` 变量。
//!
//! # 它是什么，不是什么
//!
//! 角色只回答「以什么身份答」：正文整份替换 `<role>`，规则 / 记忆 / 能力清单 / 环境照常注入
//! （与 `.coder/system.md` 同一语义，见 [`crate::identity`]）。它**不**带工具白名单、不派生
//! 协作模式、不创建成员会话——团队编排已于 2026-11-29 整份删除，角色是那次删除里被误伤、
//! 随后恢复的独立功能。
//!
//! # 载体
//!
//! - 内置默认：`prompt_builtin::DEFAULT_ROLE`（随二进制发布，不可编辑）。
//! - 用户角色：`<数据目录>/Agents/*.md`，一个文件一个角色，文件名（去扩展名）就是 id。
//!   放进去即可，下一次读取生效；没有热重载，也不需要重启。
//!
//! # 文件契约
//!
//! ```text
//! ---
//! name: Example
//! description: 一句话说明它适合什么任务
//! ---
//! 角色正文（整份替换 role）
//! ```
//!
//! `name` / `description` 都可省：缺省分别取文件名与正文首个非空行。正文为空、疑似二进制、
//! 读失败的文件**逐份跳过并告警**，绝不阻塞其它角色或任务执行。
//!
//! # 生效与锁定
//!
//! - 绑定按会话记在 settings（`session_presets` 键）：并行的两个会话可以各用各的角色。
//! - 没有打开会话时选择的是「新会话的默认值」（`agent_role` 键），不影响已有会话。
//! - 会话发出第一条消息后锁定：system 是请求的第一个 token，历史是在另一个身份下生成的。
//!
//! # 优先级
//!
//! `.coder/system.md` > `.pi/system.md` > 会话绑定 / 全局默认角色 > 内置默认。
//! 工作区文件最具体，它存在时角色选择不生效——排在 `role_source` 里也能看出来。
//!
//! # 不变量
//!
//! - 逐字节稳定：清单按 id 排序，正文读取不做任何改写（KV cache 前缀）。
//! - 编码安全：复用 `crate::encoding::decode_file_bytes`。
//! - 不截断：作者写多少就下发多少。

use std::path::{Path, PathBuf};

use crate::db::Db;

/// 内置默认角色的 id（也是「没有绑定」时实际生效的那个）。
///
/// **id 与显示名是两个东西**：id 是 setting 里存的值、是接口路径参数，也是
/// 「与内置同名的角色文件要被忽略」的判据（[`crate::roles::list`]）——改它等于让已存的
/// `agent_role=worker` 全部失效。显示名只影响界面与 `/api/agents` 的 `name` 字段。
pub const DEFAULT_ID: &str = "worker";

/// 内置默认角色的**显示名**。
///
/// 唯一来源：`/api/agents` 的清单与正文两处都用它，不要再写字面量（曾经两处各写一份
/// `"Worker"`，改名时漏一处就会出现「清单叫 Default、点开叫 Worker」）。
/// 与 `DEFAULT_ID` 分开是有意的——见 [`DEFAULT_ID`] 的注释。
pub const DEFAULT_NAME: &str = "Default";

/// 全局默认角色存放在 settings 里的键（值就是角色 id 本身）。
pub const DEFAULT_KEY: &str = "agent_role";

/// 会话级绑定存放在 settings 里的键（值是 JSON 对象 `{ session_id: agent_id }`）。
pub const BINDINGS_KEY: &str = "session_presets";

/// 外部角色目录里的示例文件：目录为空时写一份，让用户知道格式。
pub const EXAMPLE_FILE: &str = "example.md";

pub const EXAMPLE: &str = r#"---
name: Example
description: 示例角色；复制本文件改名，正文写这个角色该怎么想、怎么说话。
---
# Example

你以 Example 的身份工作：

- 先读上下文再动手；缺信息时写明假设并继续。
- 只做任务要求的事，不扩大范围。
- 完成时给出做了什么、改了哪些文件、如何验证、还有什么没验证。
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub description: String,
    /// 正文（已 trim）。整份替换 `role`。
    pub body: String,
    pub builtin: bool,
    pub source: Option<PathBuf>,
}

/// 外部角色目录：`<数据目录>/Agents`。
pub fn root() -> PathBuf {
    crate::paths::data_dir().join("Agents")
}

fn role_at(path: &Path) -> Option<Role> {
    if !path.is_file()
        || path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("md"))
    {
        return None;
    }
    let id = crate::frontmatter::file_stem(path.file_name()?.to_str()?);
    if id.trim().is_empty() {
        return None;
    }
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(path = %path.display(), "读取角色失败，已跳过: {e}");
            return None;
        }
    };
    if crate::text::looks_binary(&raw) {
        tracing::warn!(path = %path.display(), "角色文件疑似二进制，已跳过");
        return None;
    }
    let text = crate::encoding::decode_file_bytes(&raw).text;
    let fm = crate::frontmatter::split(&text);
    let body = fm.body.trim();
    if body.is_empty() {
        tracing::warn!(path = %path.display(), "角色正文为空，已跳过");
        return None;
    }
    let name = crate::frontmatter::value(fm.head, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| id.clone());
    let description = crate::frontmatter::value(fm.head, "description").unwrap_or_default();
    Some(Role {
        id,
        name,
        description: description.trim().to_string(),
        body: body.to_string(),
        builtin: false,
        source: Some(path.to_path_buf()),
    })
}

/// 全部用户角色，按 id 排序（与目录遍历顺序无关，保证清单逐字节稳定）。
///
/// 与内置默认同名（`worker`）的文件会被忽略并告警：内置 id 是回落的锚点，
/// 被外部文件占掉之后「选默认」就会指向一份可随时删除的正文。
pub fn list() -> Vec<Role> {
    let mut out: Vec<Role> = std::fs::read_dir(root())
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| role_at(&e.path()))
        .filter(|r| {
            if r.id == DEFAULT_ID {
                tracing::warn!(path = ?r.source, "外部角色与内置默认 id 重名，已跳过");
                return false;
            }
            true
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn find(id: &str) -> Option<Role> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    list().into_iter().find(|r| r.id == id)
}

/// 某角色的正文；`None` = 该 id 不存在（内置默认由调用方回落）。
pub fn body(id: &str) -> Option<String> {
    find(id).map(|r| r.body)
}

pub fn exists(id: &str) -> bool {
    id.trim() == DEFAULT_ID || find(id).is_some()
}

/// 选择校验：返回规范化后的 id，或一句可以直接给用户看的原因。
///
/// 只收空串（= 内置默认）与真实存在的角色 id。未知 id 必须报错而不是静默回落——
/// 回落会让「我选了 X」在下一轮变成另一个身份，而界面仍显示 X。
pub fn selectable_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    if id.is_empty() {
        return Ok(DEFAULT_ID.to_string());
    }
    if exists(id) {
        Ok(id.to_string())
    } else {
        Err(format!(
            "角色 `{id}` 不存在：可选内置默认 `{DEFAULT_ID}` 或 {} 下的任一 .md",
            root().display()
        ))
    }
}

/// 全局默认角色 id（新会话从它起步）。缺失或文件已删时回落到内置默认。
pub fn selected_id(db: &Db) -> String {
    // 读失败与「没设置过」必须分开：前者说明库有问题，编一个默认值会让用户以为
    // 「我选的角色丢了」。它只影响本轮用哪个身份，所以告警后回落，不阻塞装配。
    match db.get_setting(DEFAULT_KEY) {
        Ok(Some(v)) => {
            let v = v.trim();
            if exists(v) {
                v.to_string()
            } else {
                DEFAULT_ID.to_string()
            }
        }
        Ok(None) => DEFAULT_ID.to_string(),
        Err(e) => {
            tracing::warn!("读取默认角色失败，本轮回落到内置默认: {e:#}");
            DEFAULT_ID.to_string()
        }
    }
}

/// 写全局默认角色。
pub fn select(db: &Db, id: &str) -> anyhow::Result<()> {
    let id = selectable_id(id).map_err(anyhow::Error::msg)?;
    db.set_setting(DEFAULT_KEY, &id)
}

/// 角色目录不存在时写入示例文件；目录非空则一字不动。
///
/// 失败只告警：示例是说明书，不是启动前提。
pub fn ensure_example() {
    let dir = root();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), "创建角色目录失败: {e}");
        return;
    }
    let has_files = std::fs::read_dir(&dir)
        .map(|rd| rd.flatten().any(|e| e.path().is_file()))
        .unwrap_or(false);
    if has_files {
        return;
    }
    if let Err(e) = crate::text::write_atomic_bytes(&dir.join(EXAMPLE_FILE), EXAMPLE.as_bytes()) {
        tracing::warn!(dir = %dir.display(), "写入角色示例失败: {e}");
    }
}

#[cfg(test)]
mod tests;
