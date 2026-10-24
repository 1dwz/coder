//! 主 agent 的**角色覆盖**：`.coder/system.md`（项目级，优先）或 `.pi/system.md`（兼容）。
//!
//! # 语义（2026-10-23 起）
//!
//! 两份文件**只替换 system 模板里的 `role` 变量**，其余变量照常注入：
//!
//! ```text
//! 内置默认                    项目覆盖
//! ────────────────────────    ────────────────────────
//! role   ← DEFAULT_ROLE       role   ← .coder/system.md 或 .pi/system.md
//! rules  ← AGENTS.md + 规则    rules  ← 不变
//! memory ← 记忆库介绍行         memory ← 不变
//! env    ← 工作目录 + 模型事实   env    ← 不变
//! ```
//!
//! # 为什么只替换角色
//!
//! 旧实现是「整份替换内置模板」：`.coder/system.md` 一旦存在，规则与记忆的注入就全靠作者
//! 自己写 `{{project_context}}` 兜底。两个后果——写漏了项目规则整份消失（静默），写对了也要
//! 每个项目各抄一遍编排。现在项目只回答「你是什么角色、怎么干活」，规则与记忆是工作区里
//! 已有的事实来源，由宿主统一注入。
//!
//! # 两个文件的分工与优先级
//!
//! - `.coder/system.md`：本仓自己的项目级覆盖，**优先**。
//! - `.pi/system.md`：兼容既有工作区（`.pi/` 是历史遗留目录）。两者同时存在时只读前者，
//!   并在日志里说清后者被忽略——两份各说一套时模型无从判断听谁。
//!
//! # 不变量
//!
//! - 逐字节稳定：同一份文件内容 → 同一段文本（system 是 KV cache 前缀，任何抖动都贵）。
//! - 编码安全：复用 `tools::encoding::decode_file_bytes`（GBK/UTF-16 等非 UTF-8 自动归一）。
//! - 不截断：作者写多少就下发多少，长度只影响 token 账单。
//! - 读失败只告警、视为「无」，绝不阻塞 agent 循环。

use std::path::Path;

/// 项目级角色覆盖文件（相对工作区根）。**优先**。
pub const SYSTEM_FILE: &str = ".coder/system.md";

/// 兼容路径：`pi` 时代的工作区约定。仅在 [`SYSTEM_FILE`] 不存在时生效。
pub const PI_SYSTEM_FILE: &str = ".pi/system.md";

/// 追加在最终 system 末尾的项目级正文（相对工作区根）。
///
/// 与角色覆盖是两件事：覆盖回答「你是谁」，追加回答「还要额外遵守什么」。
pub const APPEND_FILE: &str = ".coder/append_system.md";

/// 一次读取的结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemOverride {
    /// 替换 `role` 变量的正文。
    pub role: Option<String>,
    /// 追加在最终 system 末尾的正文。
    pub append: Option<String>,
}

/// 角色正文来自哪个文件（`None` = 内置默认）。
///
/// 独立成一个函数而不是放进 [`SystemOverride`]：消费者只需要正文，
/// 「来自哪个文件」只服务于日志与预览展示。
///
/// 注意：两个文件都没读到正文时返回 `None`——不能因为「试过 `.pi/system.md`」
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

/// 读取工作区下的覆盖/追加文件。不存在 / 空白 / 二进制 / 读失败都当作「无」。
pub fn load(cwd: &str) -> SystemOverride {
    let (role, _) = read_role(cwd);
    let append = read_text(&Path::new(cwd).join(APPEND_FILE), "append_system");
    SystemOverride { role, append }
}

/// 角色覆盖来自哪个文件（`None` = 内置默认）。供预览端点说清「角色来自哪」。
pub fn role_file(cwd: &str) -> Option<&'static str> {
    read_role(cwd).1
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
    let decoded = crate::tools::encoding::decode_file_bytes(&bytes);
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
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        crate::test_support::fresh_temp_dir(&format!("identity-{tag}"))
    }

    fn write(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn 两份文件分别读取() {
        let ws = tmp("both");
        write(&ws.join(SYSTEM_FILE), "  角色正文  ");
        write(&ws.join(APPEND_FILE), "追加正文");
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got.role.as_deref(), Some("角色正文"));
        assert_eq!(got.append.as_deref(), Some("追加正文"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// `.pi/system.md` 是兼容路径：`.coder/system.md` 不在时生效。
    #[test]
    fn pi路径在coder缺席时生效() {
        let ws = tmp("pi-only");
        write(&ws.join(PI_SYSTEM_FILE), "PI 角色");
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got.role.as_deref(), Some("PI 角色"));
        assert_eq!(
            role_file(ws.to_string_lossy().as_ref()),
            Some(PI_SYSTEM_FILE)
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// 两份同时存在时只认 `.coder/system.md`（不让模型面对两套角色）。
    ///
    /// 反向对照：把 `read_role` 里的优先级顺序对调，本用例即红。
    #[test]
    fn coder路径压过pi路径() {
        let ws = tmp("both-roles");
        write(&ws.join(SYSTEM_FILE), "CODER 角色");
        write(&ws.join(PI_SYSTEM_FILE), "PI 角色");
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got.role.as_deref(), Some("CODER 角色"));
        assert_eq!(role_file(ws.to_string_lossy().as_ref()), Some(SYSTEM_FILE));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn 缺失或空白都视为没有() {
        let ws = tmp("empty");
        std::fs::create_dir_all(ws.join(".coder")).unwrap();
        write(&ws.join(SYSTEM_FILE), "   \n\t ");
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got, SystemOverride::default());
        assert_eq!(role_file(ws.to_string_lossy().as_ref()), None);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn 只认精确文件名() {
        let ws = tmp("legacy");
        // 其它候选名（含更早的旧通道）即使存在也不得被读：
        // 少一个候选就少一条「哪份在生效」的分叉。
        write(&ws.join(".coder/system_append.md"), "旧追加");
        write(&ws.join(".coder/role.md"), "旧角色");
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got, SystemOverride::default());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn 二进制文件被忽略() {
        let ws = tmp("binary");
        std::fs::create_dir_all(ws.join(".coder")).unwrap();
        std::fs::write(ws.join(SYSTEM_FILE), [0u8, 159, 146, 150, 0]).unwrap();
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got.role, None);
        let _ = std::fs::remove_dir_all(&ws);
    }
}
