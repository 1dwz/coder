//! 主 agent 的项目级 system 覆盖：`.coder/system.md`（整份替换内置模板）+
//! `.coder/append_system.md`（追加在最终 system 末尾）。
//!
//! 这是**唯一**的项目级 system 通道。模式系统已整份删除，也不再有其它兼容候选：
//! 多一个候选就多一条「哪份在生效」的分叉。
//!
//! # 语义
//!
//! - `system.md` 存在且非空 → 它**替换** `resources/prompt/system.md` 的内置模板；
//!   不存在 / 空白 / 读失败 → 用内置模板。
//! - `append_system.md` 存在且非空 → 它经 `prompt_render::fill_inline` 只替换占位符后**追加**在最终
//!   system 的末尾；不存在 → 不追加。
//! - 两份文件都**只作用于主 agent**。子代理的 system 是它自己的类型指令
//!   （`resources/prompt/agent/*.md` 或 `.coder/agents/<名>.md`），不读这里。
//!
//! # 不变量
//!
//! - 逐字节稳定：同一份文件内容 → 同一段文本（system 是 KV cache 前缀，任何抖动都贵）。
//! - 编码安全：复用 `tools::encoding::decode_file_bytes`（GBK/UTF-16 等非 UTF-8 自动归一）。
//! - 不截断：作者写多少就下发多少（与子代理/命令正文一致），长度只影响 token 账单。
//! - 读失败只告警、视为「无」，绝不阻塞 agent 循环。

use std::path::Path;

/// 项目级 system 覆盖文件（相对工作区根）。
pub const SYSTEM_FILE: &str = ".coder/system.md";

/// 项目级 system 追加文件（相对工作区根）。
pub const APPEND_FILE: &str = ".coder/append_system.md";

/// 一次读取的结果：`None` = 该段不存在（或为空/不可读），调用方走内置/不追加。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemOverride {
    /// 整份替换内置模板的正文。
    pub base: Option<String>,
    /// 追加在最终 system 末尾的正文。
    pub append: Option<String>,
}

/// 读取工作区下的两份 system 文件。不存在 / 空白 / 二进制 / 读失败都当作「无」。
pub fn load(cwd: &str) -> SystemOverride {
    SystemOverride {
        base: read_text(&Path::new(cwd).join(SYSTEM_FILE), "system"),
        append: read_text(&Path::new(cwd).join(APPEND_FILE), "append_system"),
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
    let decoded = crate::tools::encoding::decode_file_bytes(&bytes);
    let text = decoded.text.trim();
    if text.is_empty() {
        return None;
    }
    tracing::info!(path = %path.display(), "已载入 {label} 文件");
    Some(text.to_string())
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
        write(&ws.join(SYSTEM_FILE), "  覆盖正文  ");
        write(&ws.join(APPEND_FILE), "追加正文");
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got.base.as_deref(), Some("覆盖正文"));
        assert_eq!(got.append.as_deref(), Some("追加正文"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn 缺失或空白都视为没有() {
        let ws = tmp("empty");
        std::fs::create_dir_all(ws.join(".coder")).unwrap();
        write(&ws.join(SYSTEM_FILE), "   \n\t ");
        let got = load(ws.to_string_lossy().as_ref());
        assert_eq!(got, SystemOverride::default());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn 只认两个精确文件名() {
        let ws = tmp("legacy");
        // 旧通道（不同文件名）即使存在也不得被读；这里刻意用中性名字，
        // 避免任何人把旧文件名当成受支持路径又抄回来。
        write(&ws.join(".coder/legacy_append.md"), "旧追加");
        write(&ws.join(".legacy/system.md"), "旧覆盖");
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
        assert_eq!(got.base, None);
        let _ = std::fs::remove_dir_all(&ws);
    }
}
