//! 输入解码：BOM 优先，其次严格 UTF-8，其余一律要求显式 `--encoding`。
//!
//! # 为什么不猜编码
//!
//! 「猜」在结构化文本上会**静默**给出错误结果：一段 GBK 中文常被启发式判成 windows-1252，
//! 于是整份内容变成乱码而程序认为成功。本仓的 `read_file` 踩过同一个坑（见
//! `.coder/memory/文件读取与编码探测.md`，结论是加大样本长度也修不好）。所以分支只有三条：
//! 1. 有 BOM → 按 BOM 解；
//! 2. 无 BOM 且整份是合法 UTF-8 → 按 UTF-8 解（覆盖绝大多数 Markdown）；
//! 3. 否则**报错**，并给出具体出路（`--encoding gbk`），绝不输出可能是垃圾的内容。
//!
//! 显式给了 `--encoding` 就按它解；无法映射的字节替换成 U+FFFD 并在 stderr 报警
//! （不中断——一个坏字节不该让人看不到其余内容）。
//!
//! # 为什么 UTF-16/32 自己解
//!
//! `encoding_rs` 的 `for_label` 只覆盖 WHATWG 的那批「ASCII 兼容」标签，UTF-16LE/BE、
//! UTF-32 不在其中（UTF-32 根本不在 Encoding Standard 里）。这几个分支自己按码元解，
//! 行为可预期，也不必依赖上游标签表的人为取舍。见 [`Decoder`]。

use encoding_rs::Encoding;

/// 实际可用的解码器。
#[derive(Clone, Copy)]
pub enum Decoder {
    /// 交给 `encoding_rs`（UTF-8 / GBK / Big5 / Shift_JIS / windows-1252 等）
    Compat(&'static Encoding),
    Utf16Le,
    Utf16Be,
    Utf32Le,
    Utf32Be,
}

impl Decoder {
    /// 稳定的展示名（也用于「BOM 与 --encoding 是否冲突」的比较）。
    pub fn name(self) -> &'static str {
        match self {
            Decoder::Compat(e) => e.name(),
            Decoder::Utf16Le => "UTF-16LE",
            Decoder::Utf16Be => "UTF-16BE",
            Decoder::Utf32Le => "UTF-32LE",
            Decoder::Utf32Be => "UTF-32BE",
        }
    }

    fn same(self, other: Decoder) -> bool {
        self.name() == other.name()
    }
}

/// 解码结果。
#[derive(Debug)]
pub struct Decoded {
    /// 解码后的文本，换行已统一为 LF
    pub text: String,
    /// 实际使用的编码标签
    pub label: String,
    /// 有字节无法映射（已替换成 U+FFFD）
    pub lossy: bool,
}

/// 按 BOM / UTF-8 / 显式标签解码。
pub fn decode(bytes: &[u8], label: Option<&str>) -> Result<Decoded, String> {
    // BOM 先判：它是文件**自证**的编码，比命令行参数更可信。硬按错标签解只会得到乱码。
    let explicit = match label {
        Some(l) => Some(resolve_label(l)?),
        None => None,
    };
    let (decoder, body) = match bom_of(bytes) {
        Some((len, from_bom)) => {
            if let Some(want) = explicit {
                if !want.same(from_bom) {
                    return Err(format!(
                        "文件带 {} BOM，与 --encoding {} 冲突。BOM 是文件自证的编码，比命令行更可信：\
                         去掉 --encoding 让它按 BOM 解，或确认这个文件没有被误加 BOM。",
                        from_bom.name(),
                        want.name()
                    ));
                }
            }
            (from_bom, &bytes[len..])
        }
        None => match explicit {
            Some(d) => (d, bytes),
            None => match std::str::from_utf8(bytes) {
                Ok(s) => {
                    return Ok(Decoded {
                        text: normalize_newlines(s),
                        label: "UTF-8".to_string(),
                        lossy: false,
                    });
                }
                Err(e) => {
                    return Err(format!(
                        "文件不是合法 UTF-8（第 {} 字节处）且没有 BOM，无法确定编码。\
                         请用 --encoding 指定，例如 --encoding gbk；\
                         也支持 big5 / shift_jis / euc-kr / windows-1252 / utf-16be / utf-32le。\
                         （这里不做启发式猜测：猜错会静默产出乱码。）",
                        e.valid_up_to() + 1
                    ));
                }
            },
        },
    };
    let (text, lossy) = decode_with(decoder, body);
    Ok(Decoded {
        text: normalize_newlines(&text),
        label: decoder.name().to_string(),
        lossy,
    })
}

/// BOM 判定表：**长的前缀先判**（`FF FE 00 00` 与 `FF FE` 有前缀重叠）。
fn bom_of(bytes: &[u8]) -> Option<(usize, Decoder)> {
    const TABLE: &[(&[u8], Decoder)] = &[
        (&[0xFF, 0xFE, 0x00, 0x00], Decoder::Utf32Le),
        (&[0x00, 0x00, 0xFE, 0xFF], Decoder::Utf32Be),
        (&[0xEF, 0xBB, 0xBF], Decoder::Compat(encoding_rs::UTF_8)),
        (&[0xFF, 0xFE], Decoder::Utf16Le),
        (&[0xFE, 0xFF], Decoder::Utf16Be),
    ];
    TABLE
        .iter()
        .find(|(prefix, _)| bytes.starts_with(prefix))
        .map(|(prefix, d)| (prefix.len(), *d))
}

/// 解析 `--encoding` 的值。
///
/// 先用 WHATWG 标签表（`gbk` / `gb2312` / `cp936` 会落到同一个解码器），
/// 再单独认 UTF-16/32 这几个 `for_label` 不提供的取值。
fn resolve_label(label: &str) -> Result<Decoder, String> {
    let t = label.trim();
    let lower = t.to_ascii_lowercase();
    let utf_ext = match lower.as_str() {
        "utf-16" | "utf16" | "utf-16le" | "utf16le" => Some(Decoder::Utf16Le),
        "utf-16be" | "utf16be" => Some(Decoder::Utf16Be),
        "utf-32" | "utf32" | "utf-32le" | "utf32le" => Some(Decoder::Utf32Le),
        "utf-32be" | "utf32be" => Some(Decoder::Utf32Be),
        // Windows 上人多半按代码页思考，而这几个 `cp…` 名**不在** WHATWG 标签表里
        // （`cp936` 实测被 `for_label` 拒掉）。映射到同一解码器，省得为记不住 `gbk` 而卡住。
        "cp936" | "ms936" | "windows-936" => Some(Decoder::Compat(encoding_rs::GBK)),
        "cp950" | "ms950" | "windows-950" => Some(Decoder::Compat(encoding_rs::BIG5)),
        "cp932" | "ms932" | "windows-31j" => Some(Decoder::Compat(encoding_rs::SHIFT_JIS)),
        "cp1252" | "windows-1252" => Some(Decoder::Compat(encoding_rs::WINDOWS_1252)),
        "cp65001" => Some(Decoder::Compat(encoding_rs::UTF_8)),
        _ => None,
    };
    if let Some(d) = utf_ext {
        return Ok(d);
    }
    Encoding::for_label(t.as_bytes())
        .map(Decoder::Compat)
        .ok_or_else(|| {
            format!(
                "不认识的编码标签 `{t}`。可用的常见值：utf-8 / gbk / gb18030 / big5 / \
                 shift_jis / euc-kr / windows-1252 / iso-8859-1 / utf-16le / utf-16be / utf-32le，\
                 也认 Windows 代码页写法（cp936 / cp950 / cp932 / cp1252 / cp65001）"
            )
        })
}

/// 按解码器解出文本。返回 (文本, 是否有无法映射的字节)。
fn decode_with(d: Decoder, bytes: &[u8]) -> (String, bool) {
    match d {
        Decoder::Compat(enc) => {
            let (cow, _, had_errors) = enc.decode(bytes);
            (cow.into_owned(), had_errors)
        }
        Decoder::Utf16Le => decode_utf16(bytes, true),
        Decoder::Utf16Be => decode_utf16(bytes, false),
        Decoder::Utf32Le => decode_utf32(bytes, true),
        Decoder::Utf32Be => decode_utf32(bytes, false),
    }
}

/// UTF-16 码元流 → String。末尾落单的字节算 lossy（不算进内容）。
fn decode_utf16(bytes: &[u8], le: bool) -> (String, bool) {
    let mut lossy = !bytes.len().is_multiple_of(2);
    let mut out = String::with_capacity(bytes.len() / 2);
    let mut chunks: Vec<u16> = Vec::with_capacity(bytes.len() / 2);
    // 按字节索引切、不用 `chunks_exact(2)`：后者会被 clippy 要求换 `as_chunks::<2>()`，
    // 而那个 API 仍是 nightly（`Portable SIMD` 未稳定）——本仓钉 stable 1.100，
    // 写成下标不会引不稳定特性，也不触发 `chunks_exact_to_as_chunks`。
    for i in (0..bytes.len() - bytes.len() % 2).step_by(2) {
        let pair = [bytes[i], bytes[i + 1]];
        chunks.push(if le {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        });
    }
    for r in char::decode_utf16(chunks.iter().copied()) {
        match r {
            Ok(c) => out.push(c),
            Err(_) => {
                out.push('\u{FFFD}');
                lossy = true;
            }
        }
    }
    (out, lossy)
}

/// UTF-32 码位流 → String。末尾不足 4 字节的部分算 lossy。
fn decode_utf32(bytes: &[u8], le: bool) -> (String, bool) {
    let mut lossy = !bytes.len().is_multiple_of(4);
    let mut out = String::with_capacity(bytes.len() / 4);
    // 同 `decode_utf16`：下标遍历而非 `chunks_exact(4)`（理由见那里）。
    for i in (0..bytes.len() - bytes.len() % 4).step_by(4) {
        let quad = [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]];
        let cp = if le {
            u32::from_le_bytes(quad)
        } else {
            u32::from_be_bytes(quad)
        };
        match char::from_u32(cp) {
            Some(ch) => out.push(ch),
            None => {
                out.push('\u{FFFD}');
                lossy = true;
            }
        }
    }
    (out, lossy)
}

/// 统一换行：CRLF 与单独 CR 都变成 LF，表格解析因此只需处理 `\n`。
fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_无_bom_直接解() {
        let d = decode("| a | b |\n".as_bytes(), None).unwrap();
        assert_eq!(d.text, "| a | b |\n");
        assert_eq!(d.label, "UTF-8");
        assert!(!d.lossy);
    }

    #[test]
    fn utf8_bom_被剥掉不算内容() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("中".as_bytes());
        let d = decode(&bytes, None).unwrap();
        assert_eq!(d.text, "中");
        assert!(!d.lossy);
    }

    #[test]
    fn utf16le_bom_正确解码且不被当成_uint8() {
        let mut bytes = vec![0xFF, 0xFE];
        for u in "| 甲 |".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let d = decode(&bytes, None).unwrap();
        assert_eq!(d.text, "| 甲 |");
        assert_eq!(d.label, "UTF-16LE");
    }

    #[test]
    fn utf16be_bom_正确解码() {
        let mut bytes = vec![0xFE, 0xFF];
        for u in "甲".encode_utf16() {
            bytes.extend_from_slice(&u.to_be_bytes());
        }
        let d = decode(&bytes, None).unwrap();
        assert_eq!(d.text, "甲");
    }

    #[test]
    fn utf32le_bom_不被_utf16_bom_抢走() {
        let mut bytes = vec![0xFF, 0xFE, 0x00, 0x00];
        for cp in "甲".chars().map(|c| c as u32) {
            bytes.extend_from_slice(&cp.to_le_bytes());
        }
        let d = decode(&bytes, None).unwrap();
        assert_eq!(d.text, "甲");
        assert_eq!(d.label, "UTF-32LE");
    }

    #[test]
    fn 无_bom_非_utf8_要求显式标签而不是乱猜() {
        // GBK 的「中」= D6 D0，不是合法 UTF-8
        let err = decode(&[0xD6, 0xD0], None).unwrap_err();
        assert!(err.contains("--encoding"), "{err}");
        let d = decode(&[0xD6, 0xD0], Some("gbk")).unwrap();
        assert_eq!(d.text, "中");
        assert!(!d.lossy);
    }

    #[test]
    fn 显式编码的别名都能用() {
        // WHATWG 标签表：gd2312 / cp936 都归到 GBK
        for label in ["gbk", "gb2312", "cp936", "GBK"] {
            let d = decode(&[0xD6, 0xD0], Some(label)).unwrap();
            assert_eq!(d.text, "中", "label={label}");
        }
    }

    #[test]
    fn 显式编码也可指定_utf16_无_bom() {
        let bytes: Vec<u8> = "甲乙".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let d = decode(&bytes, Some("utf-16le")).unwrap();
        assert_eq!(d.text, "甲乙");
    }

    #[test]
    fn 未知标签给出可用取值() {
        let err = decode(b"abc", Some("no-such-encoding")).unwrap_err();
        assert!(err.contains("gbk"), "{err}");
    }

    #[test]
    fn bom_与显式编码冲突时报错而不是静默换编码() {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend_from_slice(&[0x41, 0x00]);
        let err = decode(&bytes, Some("gbk")).unwrap_err();
        assert!(err.contains("冲突"), "{err}");
    }

    #[test]
    fn crlf_被统一成_lf() {
        let d = decode(b"| a |\r\n| - |\r\n", None).unwrap();
        assert_eq!(d.text, "| a |\n| - |\n");
    }
}
