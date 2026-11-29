//! 主 agent 的身份正文：工作区覆盖（`.coder/system.md` 优先，`.pi/system.md` 兼容）、
//! 会话绑定的角色（`<数据目录>/Agents/<id>.md`），或内置 Default。
//!
//! 三者都**只替换 system 模板里的 `role` 变量**，其余变量照常注入。没有项目覆盖、也没有
//! 选定角色时用内置 Default 正文。团队编排（成员子会话、委派）已于 2026-11-29 删除；
//! 角色是那次删除里被误伤、随后恢复的独立功能（见 [`crate::roles`]）。
//!
//! # 优先级
//!
//! 1. `<工作区>/.coder/system.md`
//! 2. `<工作区>/.pi/system.md`
//! 3. 会话绑定角色 → 全局默认角色（见 [`crate::session_roles`]）
//! 4. 内置 Default（id 仍是 `worker`：显示名改了，标识符不能改）
//!
//! 工作区文件压过角色：它描述「在这个仓库里怎么干活」，比「我是谁」更具体。
//!
//! # 不变量
//!
//! - 逐字节稳定：同一份文件内容 → 同一段文本（system 是 KV cache 前缀，任何抖动都贵）。
//! - 编码安全：复用 `crate::encoding::decode_file_bytes`（GBK/UTF-16 等非 UTF-8 自动归一）。
//! - 不截断：作者写多少就下发多少，长度只影响 token 账单。
//! - 读失败只告警、视为「无」，绝不阻塞 agent 循环。

use std::path::Path;

/// 项目级身份覆盖文件（相对工作区根）。**优先**。
pub const SYSTEM_FILE: &str = ".coder/system.md";

/// 兼容路径：`pi` 时代的工作区约定。仅在 [`SYSTEM_FILE`] 不存在时生效。
pub const PI_SYSTEM_FILE: &str = ".pi/system.md";

/// 追加在最终 system 末尾的项目级正文（相对工作区根）。
pub const APPEND_FILE: &str = ".coder/append_system.md";

/// 一次读取的结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemOverride {
    /// 替换 `role` 变量的正文；`None` = 使用内置 Default。
    pub role: Option<String>,
    /// 追加在最终 system 末尾的正文。
    pub append: Option<String>,
}

/// 身份正文来自哪一份载体。
pub enum RoleSource<'a> {
    /// 工作区文件（`.coder/system.md` 或 `.pi/system.md`）。
    Project(&'a str),
    /// 角色（内置默认 `worker` 或 `<数据目录>/Agents/<id>.md`）。
    Agent(String),
}

impl RoleSource<'_> {
    /// 供 `GET /api/prompt` 的 `role_source` 字段与日志使用。
    pub fn label(&self) -> String {
        match self {
            RoleSource::Project(f) => (*f).to_string(),
            // 显示名取自 `roles::DEFAULT_NAME`（唯一来源）：只改角色清单不改这里，设置页会
            // 出现「角色叫 Default、身份来源写内置 Worker」——同一个东西两个名字。
            RoleSource::Agent(id) if id == crate::roles::DEFAULT_ID => {
                format!("内置 {}", crate::roles::DEFAULT_NAME)
            }
            RoleSource::Agent(id) => format!("角色 {id}"),
        }
    }
}

/// 解析生效的身份正文（不读追加文件）。
///
/// 优先级：`.coder/system.md` → `.pi/system.md` → 会话角色 → 内置 Default。
fn resolve_role(
    db: &crate::db::Db,
    cwd: &str,
    session: Option<&str>,
) -> (String, RoleSource<'static>) {
    match read_role(cwd) {
        (Some(text), Some(file)) => (text, RoleSource::Project(file)),
        _ => {
            let id = role_id_for(db, session);
            match crate::roles::body(&id) {
                Some(body) => (body, RoleSource::Agent(id)),
                None => (
                    crate::prompt_builtin::DEFAULT_ROLE.to_string(),
                    RoleSource::Agent(crate::roles::DEFAULT_ID.to_string()),
                ),
            }
        }
    }
}

/// 该会话实际生效的角色 id（没有会话 = 全局默认）。
///
/// 会话存在性不在这里校验：不存在的会话 id 拿到全局默认角色，与「预览一个还没建的会话」
/// 时一致；写入绑定前由路由层拒绝不存在的会话。
fn role_id_for(db: &crate::db::Db, session: Option<&str>) -> String {
    match session.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => crate::session_roles::effective(db, id),
        None => crate::roles::selected_id(db),
    }
}

/// 读取工作区下的覆盖/追加文件。不存在 / 空白 / 二进制 / 读失败都当作「无」。
pub fn load(db: &crate::db::Db, cwd: &str, session: Option<&str>) -> SystemOverride {
    let (role, _source) = resolve_role(db, cwd, session);
    SystemOverride {
        // 三种来源都产出正文：装配方只关心「用什么身份」，来源只服务于日志与预览。
        // 以前只有项目覆盖才填 `role`、其余回落常量，是因为当时角色正文是内置常量；
        // 现在角色可以是 `Agents/<id>.md`，回落常量会把选中的角色悄悄换掉。
        role: Some(role),
        append: read_text(&Path::new(cwd).join(APPEND_FILE), "append_system"),
    }
}

/// 身份正文来自哪里。供预览端点与日志说清「身份来自哪」。
pub fn role_source(db: &crate::db::Db, cwd: &str, session: Option<&str>) -> RoleSource<'static> {
    resolve_role(db, cwd, session).1
}

/// 读工作区的两个身份文件（`.coder/system.md` 优先，`.pi/system.md` 回落）。
///
/// 两个文件都没读到正文时返回 `None`——不能因为「试过 `.pi/system.md`」
/// 就报它生效（那会让预览端点指向一个不存在的文件）。
fn read_role(cwd: &str) -> (Option<String>, Option<&'static str>) {
    let root = Path::new(cwd);
    if let Some(text) = read_text(&root.join(SYSTEM_FILE), "system") {
        if read_text_quiet(&root.join(PI_SYSTEM_FILE)) {
            tracing::info!(
                ignored = %root.join(PI_SYSTEM_FILE).display(),
                used = %root.join(SYSTEM_FILE).display(),
                "{PI_SYSTEM_FILE} 与 {SYSTEM_FILE} 同时存在，按优先级忽略前者"
            );
        }
        return (Some(text), Some(SYSTEM_FILE));
    }
    match read_text(&root.join(PI_SYSTEM_FILE), "system") {
        Some(text) => (Some(text), Some(PI_SYSTEM_FILE)),
        None => (None, None),
    }
}

/// 读单个文件；`NotFound` 静默，其它 IO 错误告警后当作「无」。
fn read_text(path: &Path, label: &str) -> Option<String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(path = %path.display(), "读取 {label} 文件失败，已忽略: {e}");
            return None;
        }
    };
    if crate::text::looks_binary(&bytes) {
        tracing::warn!(path = %path.display(), "{label} 文件疑似二进制，已忽略");
        return None;
    }
    let decoded = crate::encoding::decode_file_bytes(&bytes);
    let text = decoded.text.trim();
    if text.is_empty() {
        return None;
    }
    tracing::info!(path = %path.display(), "已载入 {label} 文件");
    Some(text.to_string())
}

/// 只为回答「另一个文件存在吗」：内容不用，读到即返回。
fn read_text_quiet(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| !crate::text::looks_binary(&bytes))
}

#[cfg(test)]
mod tests;
