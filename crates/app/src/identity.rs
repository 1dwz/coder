//! 默认身份文件加载：项目级 `.coder/system.md`（优先）→ 项目级 `.pi/system.md`（pi 兼容兜底）
//! → 全局 `<数据目录>/system.md`。
//!
//! # 为什么需要
//!
//! 默认模式的内置身份写在模板 `resources/prompt/mode/default.md` 里。用户/项目方常需要
//! 在它之前补充自己的身份与项目背景（例如把 coder 作为某个团队产品的内嵌助手），
//! 内置模板无法覆盖——身份文件就是这份**前置内容**（仅默认模式拼接，见 `agent::mode_template`）。
//!
//! 同时提供**追加指令**载体 `system_append.md`：其正文不替换任何内容，而是拼在
//! 默认模式模板的**最末尾**（用户补充要求，如「本项目一律用 pnpm」）。
//! 三段拼接后统一经 `prompt_render::fill` 替换占位符，因此身份 / 追加正文里也可写
//! `{{env}}` / `{{project_context}}`。
//!
//! # 载体（六处：项目级优先，全局兜底）
//!
//! ```text
//! <工作区>/.coder/system.md          # 项目级身份（coder 原生，优先）
//! <工作区>/.pi/system.md             # 项目级身份（pi 兼容，.coder 缺失时兜底）
//! <数据目录>/system.md                # 用户级全局身份（%APPDATA%/coder/system.md，最后兜底）
//! <工作区>/.coder/system_append.md   # 项目级追加指令（coder 原生，优先）
//! <工作区>/.pi/system_append.md      # 项目级追加指令（pi 兼容兜底）
//! <数据目录>/system_append.md         # 用户级全局追加指令（最后兜底）
//! ```
//!
//! 身份与追加段都按 `.coder` → `.pi` → 全局 的顺序，各返回**首个存在且非空**的文件正文；
//! 都无则返回 `None`（调用方不拼接该段，只用默认模式模板自身的身份正文）。
//!
//! # 不变量
//!
//! - **逐字节稳定**：同一工作区内，只要身份文件内容不变，返回的文本就完全一致
//!   （system 段位于 KV cache 前缀最前端，任何字节变化都会击穿缓存）。
//! - **编码安全**：复用 `tools::encoding::decode_file_bytes`（GBK/UTF-16 等非 UTF-8
//!   文件与换行符自动归一），绝不因非 UTF-8 内容 panic。
//! - **截断防爆**：正文按 [`PER_IDENTITY_MAX_BYTES`] 截断（UTF-8 边界安全）。
//! - 读取失败（权限/IO）一律视为「无」，只 warn，绝不阻塞 agent 循环。

use crate::text::truncate_bytes_with_note;
use std::path::Path;

/// 项目级身份文件（相对工作区根，coder 原生）。
pub const PROJECT_IDENTITY_FILE: &str = ".coder/system.md";

/// 项目级身份文件（相对工作区根，pi 兼容）：`.coder/system.md` 缺失时兜底。
pub const PI_IDENTITY_FILE: &str = ".pi/system.md";

/// 项目级追加指令文件（相对工作区根，coder 原生）。
pub const PROJECT_APPEND_FILE: &str = ".coder/system_append.md";

/// 项目级追加指令文件（相对工作区根，pi 兼容）：`.coder/system_append.md` 缺失时兜底。
pub const PI_APPEND_FILE: &str = ".pi/system_append.md";

/// 单份身份正文截断字节（UTF-8 边界安全）。
pub const PER_IDENTITY_MAX_BYTES: usize = 32 * 1024;

/// 按项目级候选（`rels`，依优先级）→ 全局（`global`）顺序，返回首个存在且非空的文件正文。
///
/// 全局路径与某个项目级候选重合时不再重复读取（原实现用 `global != project` 表达同一意图）。
fn first_non_empty(ws: &Path, rels: &[&str], global: &Path) -> Option<String> {
    for rel in rels {
        if let Some(text) = read_identity(&ws.join(rel)) {
            return Some(text);
        }
    }
    if rels.iter().any(|rel| ws.join(rel) == *global) {
        return None;
    }
    read_identity(global)
}

/// 按【项目 `.coder/system.md` → 项目 `.pi/system.md` → 全局 `<数据目录>/system.md`】顺序，
/// 返回首个存在且非空的身份文件正文；都不存在（或全为空白）时返回 `None`。
pub fn load(cwd: &str) -> Option<String> {
    first_non_empty(
        Path::new(cwd),
        &[PROJECT_IDENTITY_FILE, PI_IDENTITY_FILE],
        &crate::paths::system_identity_path(),
    )
}

/// 按【项目 `.coder/system_append.md` → 项目 `.pi/system_append.md` → 全局
/// `<数据目录>/system_append.md`】顺序，返回首个存在且非空的追加指令正文；都不存在时返回 `None`。
pub fn load_append(cwd: &str) -> Option<String> {
    first_non_empty(
        Path::new(cwd),
        &[PROJECT_APPEND_FILE, PI_APPEND_FILE],
        &crate::paths::system_append_path(),
    )
}

/// 读取并解码单个身份文件；不存在 / 为空 / 读取失败 → `None`。
fn read_identity(path: &Path) -> Option<String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!("身份文件读取失败，已忽略: {} ({e})", path.display());
            return None;
        }
    };
    // 残留 NUL 视为二进制，不作为身份文本
    if bytes[..bytes.len().min(8192)].contains(&0) {
        tracing::warn!("身份文件疑似二进制，已忽略: {}", path.display());
        return None;
    }
    let decoded = crate::tools::encoding::decode_file_bytes(&bytes);
    let text = decoded.text.trim();
    if text.is_empty() {
        return None;
    }
    tracing::info!(path = %path.display(), "已载入默认身份文件");
    Some(truncate_bytes_with_note(
        text,
        PER_IDENTITY_MAX_BYTES,
        "…（身份文件过长，已截断）",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 测试隔离：`load` 会读取**全局**身份文件（`<数据目录>/system.md`），并复用
    /// `paths::ENV_LOCK` 与其他改动 `CODER_DATA_DIR` 的测试串行化。
    fn with_data_dir<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::paths::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_DATA_DIR").ok();
        std::env::set_var("CODER_DATA_DIR", dir);
        let out = f();
        match prev {
            Some(v) => std::env::set_var("CODER_DATA_DIR", v),
            None => std::env::remove_var("CODER_DATA_DIR"),
        }
        out
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        crate::test_support::fresh_temp_dir(&format!("identity-{tag}"))
    }

    fn write(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// (a) 项目 system.md 优先于全局。
    #[test]
    fn 项目身份优先于全局() {
        let ws = tmp_dir("proj-priority-ws");
        let data = tmp_dir("proj-priority-data");
        write(&ws.join(PROJECT_IDENTITY_FILE), "项目身份文本。");
        write(&data.join("system.md"), "全局身份文本。");
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("项目身份文本。"));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// (b) 只有全局时用全局。
    #[test]
    fn 仅全局时使用全局() {
        let ws = tmp_dir("global-only-ws");
        let data = tmp_dir("global-only-data");
        write(&data.join("system.md"), "全局身份文本。");
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("全局身份文本。"));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// (c) 都没有时返回 None（调用方回退内置身份）。
    #[test]
    fn 都缺失时返回_none() {
        let ws = tmp_dir("none-ws");
        let data = tmp_dir("none-data");
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert!(got.is_none());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 空白的项目身份文件视为「无」，应回退到全局。
    #[test]
    fn 空白项目身份回退全局() {
        let ws = tmp_dir("blank-ws");
        let data = tmp_dir("blank-data");
        write(&ws.join(PROJECT_IDENTITY_FILE), "   \n\t \n");
        write(&data.join("system.md"), "全局身份文本。");
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("全局身份文本。"));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `.pi/system.md` 是 pi 兼容的项目级兜底：`.coder/system.md` 缺失（或空白）时用它，
    /// 且它优先于全局身份；两者都在时 `.coder` 胜。
    #[test]
    fn pi身份文件兜底与优先级() {
        let ws = tmp_dir("pi-ws");
        let data = tmp_dir("pi-data");
        // 只有 .pi + 全局 → .pi 优先于全局
        write(&ws.join(PI_IDENTITY_FILE), "pi 身份文本。");
        write(&data.join("system.md"), "全局身份文本。");
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("pi 身份文本。"));
        // `.coder` 为空白 → 仍回退 `.pi`（空白视为无）
        write(&ws.join(PROJECT_IDENTITY_FILE), "   \n\t ");
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("pi 身份文本。"));
        // `.coder` 有内容 → 优先于 `.pi`
        write(&ws.join(PROJECT_IDENTITY_FILE), "coder 身份文本。");
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("coder 身份文本。"));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 追加段同样支持 `.pi/system_append.md`：项目级兜底、优先于全局、`.coder` 更优先。
    #[test]
    fn pi追加指令兜底与优先级() {
        let ws = tmp_dir("pi-append-ws");
        let data = tmp_dir("pi-append-data");
        write(&ws.join(PI_APPEND_FILE), "pi 追加。");
        write(&data.join("system_append.md"), "全局追加。");
        let got = with_data_dir(&data, || load_append(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("pi 追加。"));
        write(&ws.join(PROJECT_APPEND_FILE), "coder 追加。");
        let got = with_data_dir(&data, || load_append(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("coder 追加。"));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 非 UTF-8（GBK）身份文件不 panic，且能正确解码。
    #[test]
    fn 非utf8身份文件不panic() {
        let ws = tmp_dir("gbk-ws");
        let data = tmp_dir("gbk-data");
        // "中文GBK测试" 的 GBK 字节
        let gbk = [
            0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0xB2, 0xE2, 0xCA, 0xD4,
        ];
        let p = ws.join(PROJECT_IDENTITY_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, gbk).unwrap();
        let got = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("中文GBK测试"));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 同一输入多次调用逐字节一致（KV cache 前缀稳定的前提）。
    #[test]
    fn 同一输入逐字节稳定() {
        let ws = tmp_dir("stable-ws");
        let data = tmp_dir("stable-data");
        write(&ws.join(PROJECT_IDENTITY_FILE), "稳定身份。\n第二行。");
        let a = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        let b = with_data_dir(&data, || load(ws.to_string_lossy().as_ref()));
        assert_eq!(a, b);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 追加指令文件：项目级优先、全局兜底、都缺为 None。
    #[test]
    fn 追加指令_项目优先与全局兜底() {
        let ws = tmp_dir("append-ws");
        let data = tmp_dir("append-data");
        // 只有全局
        write(&data.join("system_append.md"), "全局追加。");
        let got = with_data_dir(&data, || load_append(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("全局追加。"));
        // 项目级出现 → 优先
        write(&ws.join(PROJECT_APPEND_FILE), "项目追加。");
        let got = with_data_dir(&data, || load_append(ws.to_string_lossy().as_ref()));
        assert_eq!(got.as_deref(), Some("项目追加。"));
        // 都缺 → None
        let ws2 = tmp_dir("append-ws2");
        let data2 = tmp_dir("append-data2");
        assert!(with_data_dir(&data2, || load_append(ws2.to_string_lossy().as_ref())).is_none());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&ws2);
        let _ = std::fs::remove_dir_all(&data2);
    }
}
