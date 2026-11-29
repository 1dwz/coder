//! 主 agent 的身份正文：会话绑定的角色（`<数据目录>/Agents/<id>.md`），或内置 Default。
//!
//! 两者都**只替换 system 模板里的 `role` 变量**，其余变量照常注入。团队编排（成员子会话、
//! 委派）已于 2026-11-29 删除；角色是那次删除里被误伤、随后恢复的独立功能（见 [`crate::roles`]）。
//!
//! # 优先级
//!
//! 1. 会话绑定角色 → 全局默认角色（见 [`crate::session_roles`]）
//! 2. 内置 Default（id 仍是 `worker`：显示名改了，标识符不能改）
//!
//! # 不再有工作区身份文件
//!
//! `.coder/system.md` 与 `.pi/system.md` 两个身份覆盖通道**已删除**（操作者要求不再兼容
//! 其它编程工具的配置）。这两条路径现在完全不读——文件还留在某个工作区里也不会生效，
//! 且没有任何告警：判据是「载体不存在了」，不是「载体被忽略」。想换身份只有一条路，
//! 写 `Agents/<id>.md` 角色文件。项目级追加段仍旧保留，见 [`APPEND_FILE`]。
//!
//! # 不变量
//!
//! - 逐字节稳定：同一份文件内容 → 同一段文本（system 是 KV cache 前缀，任何抖动都贵）。
//! - 编码安全：复用 `crate::encoding::decode_file_bytes`（GBK/UTF-16 等非 UTF-8 自动归一）。
//! - 不截断：作者写多少就下发多少，长度只影响 token 账单。
//! - 读失败只告警、视为「无」，绝不阻塞 agent 循环。

use std::path::Path;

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
///
/// 只有一种：角色。工作区身份文件（`.coder/system.md` / `.pi/system.md`）已删除，
/// 当初为它们准备的 `Project(&str)` 变体也随之删除——留着它只会让新增分支以为
/// 还有第二条来源。
pub struct RoleSource(String);

impl RoleSource {
    /// 角色（内置默认 `worker` 或 `<数据目录>/Agents/<id>.md`）。
    fn agent(id: String) -> Self {
        RoleSource(id)
    }

    /// 供 `GET /api/prompt` 的 `role_source` 字段与日志使用。
    pub fn label(&self) -> String {
        let id = &self.0;
        // 显示名取自 `roles::DEFAULT_NAME`（唯一来源）：只改角色清单不改这里，设置页会
        // 出现「角色叫 Default、身份来源写内置 Worker」——同一个东西两个名字。
        if *id == crate::roles::DEFAULT_ID {
            format!("内置 {}", crate::roles::DEFAULT_NAME)
        } else {
            format!("角色 {id}")
        }
    }
}

/// 解析生效的身份正文（不读追加文件）。
///
/// 优先级：会话角色 → 内置 Default。**不再有工作区身份文件**（见模块文档）。
fn resolve_role(db: &crate::db::Db, session: Option<&str>) -> (String, RoleSource) {
    let id = role_id_for(db, session);
    match crate::roles::body(&id) {
        Some(body) => (body, RoleSource::agent(id)),
        None => (
            crate::prompt_builtin::DEFAULT_ROLE.to_string(),
            RoleSource::agent(crate::roles::DEFAULT_ID.to_string()),
        ),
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

/// 读取工作区下的追加文件。不存在 / 空白 / 二进制 / 读失败都当作「无」。
pub fn load(db: &crate::db::Db, cwd: &str, session: Option<&str>) -> SystemOverride {
    let (role, _source) = resolve_role(db, session);
    SystemOverride {
        // 两种来源都产出正文：装配方只关心「用什么身份」，来源只服务于日志与预览。
        // 以前只有项目覆盖才填 `role`、其余回落常量，是因为当时角色正文是内置常量；
        // 现在角色可以是 `Agents/<id>.md`，回落常量会把选中的角色悄悄换掉。
        role: Some(role),
        append: read_text(&Path::new(cwd).join(APPEND_FILE), "append_system"),
    }
}

/// 身份正文来自哪里。供预览端点与日志说清「身份来自哪」。
pub fn role_source(db: &crate::db::Db, session: Option<&str>) -> RoleSource {
    resolve_role(db, session).1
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

#[cfg(test)]
mod tests;
