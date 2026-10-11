//! 文本工具：截断与安全落盘。
//!
//! 此前每个模块各写一份：`agent` / `system_prompt` / `plugins` 三处 `truncate_chars`
//! 逐字节相同，`agents` / `identity` / `subagent` 三处字节截断只差结尾提示语。
//! 提示语属调用方语义，故本模块只提供纯函数，拼接由调用方负责。

/// 原子替换文件内容：先写同目录临时文件，再 `rename` 覆盖目标。
///
/// 直接 `fs::write(目标)` 在中途崩溃/被杀时会留下半截文件；下一次启动解析失败会
/// **静默回退为空配置**（表现为 MCP server / 插件凭空消失）。同一文件系统内
/// `rename` 是原子的——要么旧文件完整，要么新文件完整。
pub fn write_atomic(path: &std::path::Path, contents: &str) -> anyhow::Result<()> {
    let tmp = temp_sibling(path);
    std::fs::write(&tmp, contents)?;
    // rename 失败时清理临时文件（与 write_atomic_async 同语义），避免残留 .tmp 垃圾
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// 异步版原子写（用于 async 上下文，如工具执行路径）。
///
/// 与 [`write_atomic`] 同语义：写同目录唯一临时文件 → `tokio::fs::rename` 覆盖。
pub async fn write_atomic_async(path: &std::path::Path, contents: &[u8]) -> std::io::Result<()> {
    let tmp = temp_sibling(path);
    tokio::fs::write(&tmp, contents).await?;
    // rename 失败时清理临时文件，避免残留
    if let Err(e) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    Ok(())
}

/// 生成目标文件的同目录临时文件名：`<名>.<pid>.<seq>.tmp`。
///
/// **不用 `with_extension("tmp")`**——那是「替换扩展名」：`a.json` 与 `a.toml` 会同争
/// `a.tmp`（并发写互相覆盖）、`data.db` 会变成语义可疑的 `data.tmp`。追加式命名保证
/// 与目标同名但不同扩展名的文件互不干扰，且 `pid`+进程内序号保证并发唯一。
fn temp_sibling(path: &std::path::Path) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp_name = format!(
        "{name}.{}.{:04x}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    );
    path.with_file_name(tmp_name)
}

/// 二进制嗅探：内容**前缀**含 NUL（`\0`）即判为二进制（与 `file(1)` 同一启发式）。
///
/// 只嗅探前 [`BINARY_SNIFF_BYTES`] 字节：配置/指令文件通常很小，前缀命中已足够，
/// 也避免为超大文件整体遍历。NUL 虽在 UTF-8 中合法（U+0000），但普通文本/Markdown
/// 配置里几乎不可能出现，用作二进制指标误判率极低。规则 / 模式 / 身份 /
/// @文件注入四个读入点共用这一个判据，不得各写一份（注意 `tools/exec` 有一处
/// **尾部**嗅探，方向相反，不要合并）。
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_SNIFF_BYTES).any(|&b| b == 0)
}

/// 二进制嗅探的前缀长度（与读入点 8 KiB 的量级一致）。
pub const BINARY_SNIFF_BYTES: usize = 8192;

/// 按**字符数**截断；超长时保留 `max - 1` 个字符并补省略号 `…`。
///
/// 用于注入提示词的描述/错误文案：这些位置按「可见字符」计预算，
/// 且必须保持 UTF-8 合法（`chars()` 天然满足）。
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 按**字节数**截断，截断点回退到最近的 UTF-8 字符边界。
///
/// 用于大段文件内容（指令、身份文件、工具结果）：按字节计上限更贴近实际体积，
/// 且绝不切出半个多字节字符。返回原串的切片，调用方按需拼提示语或 `.to_string()`。
pub fn truncate_bytes(s: &str, limit: usize) -> &str {
    if s.len() <= limit {
        return s;
    }
    let mut end = limit;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 按字节截断并在**确实截断时**追加提示语（`note` 前会补一个换行）。
///
/// 未超限时逐字节返回原串、不加任何提示——调用方普遍用「结果是否为空」
/// 判断内容有无（如空定义应被跳过），无条件拼接提示语会把空内容变成非空。
pub fn truncate_bytes_with_note(s: &str, limit: usize, note: &str) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    format!("{}\n{note}", truncate_bytes(s, limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 字符截断_超长补省略号且计数正确() {
        assert_eq!(truncate_chars("abc", 5), "abc");
        assert_eq!(truncate_chars("abcdef", 4), "abc…");
        // 多字节字符按字符计，不按字节
        assert_eq!(truncate_chars("你好世界再见", 3), "你好…");
        // max = 0 不得 panic（saturating_sub 保证）
        assert_eq!(truncate_chars("abc", 0), "…");
    }

    #[test]
    fn 字节截断_不切断多字节字符() {
        // "汉" 占 3 字节：10 字节上限落在第 4 个字的中间 → 回退到 9 字节
        let s = "汉".repeat(10);
        assert_eq!(truncate_bytes(&s, 10), "汉汉汉");
        assert_eq!(truncate_bytes("abcdef", 3), "abc");
        assert_eq!(truncate_bytes("abc", 10), "abc");
        assert_eq!(truncate_bytes("汉字", 0), "");
    }

    #[test]
    fn 字节截断结果恒为合法_utf8() {
        for text in ["你好世界", "a汉b字c", "emoji🙂tail"] {
            for limit in 0..=text.len() + 2 {
                let out = truncate_bytes(text, limit);
                assert!(std::str::from_utf8(out.as_bytes()).is_ok());
                assert!(out.len() <= limit || text.len() <= limit);
            }
        }
    }

    #[test]
    fn 二进制嗅探_前缀含nul才判二进制() {
        assert!(!looks_binary(b""));
        assert!(!looks_binary("普通文本，含汉字与 emoji 🙂".as_bytes()));
        assert!(looks_binary(b"abc\x00def"));
        // 只看前缀：NUL 在 8 KiB 之后不算（与四个读入点的旧前缀嗅探同口径）

        let mut tail = vec![b'a'; BINARY_SNIFF_BYTES + 10];
        tail[BINARY_SNIFF_BYTES + 2] = 0;
        assert!(!looks_binary(&tail));
        // 恰在嗅探窗口内（最后一个字节）算
        let mut edge = vec![b'a'; BINARY_SNIFF_BYTES];
        edge[BINARY_SNIFF_BYTES - 1] = 0;
        assert!(looks_binary(&edge));
    }
}

#[cfg(test)]
mod atomic_tests {
    use super::*;

    /// 写入后内容完整，且不残留临时文件。
    #[test]
    fn 原子写覆盖且不留临时文件() {
        let dir = std::env::temp_dir().join("coder-test-write-atomic");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("cfg.json");

        write_atomic(&f, "{\"a\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\"a\":1}");
        // 覆盖写：旧内容不得残留
        write_atomic(&f, "{\"b\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\"b\":2}");
        // 仅剩目标文件，临时文件已被 rename 消费
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["cfg.json".to_string()], "不应残留临时文件");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// rename 失败时必须清理临时文件（sync / async 两条路径一致）。
    /// 制造失败：目标路径是一个已存在的目录 → 用文件 rename 覆盖目录会失败。
    #[test]
    fn 原子写_rename失败不留临时文件() {
        let dir = std::env::temp_dir().join("coder-test-write-atomic-fail");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 目标：名为 out.txt 的**目录**（文件 rename 到目录路径会失败）
        let target = dir.join("out.txt");
        std::fs::create_dir_all(&target).unwrap();

        let r = write_atomic(&target, "data");
        assert!(r.is_err(), "覆盖目录应失败");
        // 目录本身仍在
        assert!(target.is_dir());
        // 目录内没有任何 .tmp 残留（失败路径已清理）
        let mut leftovers = 0;
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.ends_with(".tmp") {
                leftovers += 1;
            }
        }
        assert_eq!(leftovers, 0, "失败后不得残留 .tmp");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 临时文件名必须追加式（不替换扩展名）：同名不同扩展名不得争用同一 tmp。
    #[test]
    fn 临时名不替换扩展名() {
        let a = temp_sibling(std::path::Path::new(r"D:\x\cfg.json"));
        let b = temp_sibling(std::path::Path::new(r"D:\x\cfg.toml"));
        assert_ne!(a, b, "不同扩展名的同名文件不得共用同一临时文件");
        let sa = a.to_string_lossy();
        assert!(sa.contains("cfg.json"), "临时名应保留原名: {sa}");
        assert!(sa.ends_with(".tmp"), "临时名应以 .tmp 结尾: {sa}");
        // 两次调用唯一（并发安全）
        assert_ne!(
            temp_sibling(std::path::Path::new(r"D:\x\f")),
            temp_sibling(std::path::Path::new(r"D:\x\f"))
        );
    }

    /// 异步原子写：覆盖后内容完整，且不残留临时文件。
    #[tokio::test]
    async fn 异步原子写覆盖且不留临时文件() {
        let dir = std::env::temp_dir().join("coder-test-write-atomic-async");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.rs");

        write_atomic_async(&f, b"fn main() {}").await.unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn main() {}");
        write_atomic_async(&f, b"fn main() { 2 }").await.unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn main() { 2 }");
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["a.rs".to_string()], "不应残留临时文件");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
