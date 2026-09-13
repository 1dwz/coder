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
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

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
}
