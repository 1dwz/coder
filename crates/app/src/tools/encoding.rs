//! 文本编码探测与转换 hook。
//!
//! read_file 读取任意文本文件时自动执行：
//! 1. **编码探测**：优先识别 UTF-8（兼容 ASCII）；带 BOM 的 UTF-8/16/32 按 BOM 裁决；
//!    非 UTF-8 用 chardetng 启发式检测（GBK / Big5 / Shift_JIS / EUC-KR / windows-1252 等）；
//!    无法判定时回退 GBK（Windows 简体中文环境下最常见的中文编码），避免把字节当 UTF-8 硬解出乱码。
//! 2. **编码转换**：统一转为 UTF-8 文本返回。
//! 3. **换行符统一**：CRLF / 单独 CR 统一转为 LF（`\n`）。
//!
//! 头 4KB 用于 BOM 与启发式检测（覆盖绝大多数文件）；超长文件全量解码。

use std::path::Path;

/// 解码结果：转码后的 UTF-8 文本 + 检测到的编码名（供输出展示）。
pub struct Decoded {
    /// 统一为 UTF-8 且换行符统一为 LF 后的文本
    pub text: String,
    /// 检测到的原始编码（如 "UTF-8"、"GBK"、"UTF-16LE"、带 BOM 时附注）
    pub encoding: String,
    /// 检测到并剥离的 BOM 标记（如 "UTF-8 BOM"、"UTF-16LE BOM"），无则为空串
    pub bom: String,
}

/// 编码转换 hook：读取文件字节 → 探测编码 → 转为 UTF-8 → 统一换行符。
pub fn decode_file_bytes(bytes: &[u8]) -> Decoded {
    let mut bom = "";
    let (encoding, text) = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        bom = "UTF-8 BOM";
        (
            "UTF-8".to_string(),
            String::from_utf8_lossy(&bytes[3..]).into_owned(),
        )
    } else if bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        bom = "UTF-32LE BOM";
        ("UTF-32LE".to_string(), decode_utf32(&bytes[4..], true))
    } else if bytes.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        bom = "UTF-32BE BOM";
        ("UTF-32BE".to_string(), decode_utf32(&bytes[4..], false))
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        bom = "UTF-16LE BOM";
        ("UTF-16LE".to_string(), decode_utf16(&bytes[2..], true))
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        bom = "UTF-16BE BOM";
        ("UTF-16BE".to_string(), decode_utf16(&bytes[2..], false))
    } else {
        match std::str::from_utf8(bytes) {
            Ok(s) => ("UTF-8".to_string(), s.to_string()),
            Err(_) => {
                // 非 UTF-8：chardetng 启发式检测，回退 GBK
                let mut det = chardetng::EncodingDetector::new();
                let head = &bytes[..bytes.len().min(4096)];
                det.feed(head, true);
                let enc = det.guess(None, true);
                let label = enc.name().to_string();
                let (cow, _used_encoding, _had_errors) = enc.decode(bytes);
                (label, cow.into_owned())
            }
        }
    };
    Decoded {
        text: normalize_newlines(&text),
        encoding,
        bom: bom.to_string(),
    }
}

/// 从文件读取并解码（供 read_file 使用）。
pub fn read_text_file(path: &Path) -> std::io::Result<(String, String, String)> {
    let bytes = std::fs::read(path)?;
    let d = decode_file_bytes(&bytes);
    Ok((d.text, d.encoding, d.bom))
}

/// Encode edited text back to the detected source encoding and BOM.
pub fn encode_text(text: &str, encoding: &str, bom: &str) -> Vec<u8> {
    let mut out: Vec<u8> = match encoding.to_ascii_uppercase().as_str() {
        "UTF-16LE" => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        "UTF-16BE" => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        "UTF-32LE" => text
            .chars()
            .flat_map(|c| (c as u32).to_le_bytes())
            .collect(),
        "UTF-32BE" => text
            .chars()
            .flat_map(|c| (c as u32).to_be_bytes())
            .collect(),
        "UTF-8" => text.as_bytes().to_vec(),
        label => {
            // GBK/Big5/Shift_JIS/windows-1252 等：按源编码写回（chardetng 的 name() 即
            // WHATWG 标签，encoding_rs::for_label 可直接使用）。旧实现落到 `_ =>` 写
            // UTF-8——编辑 GBK 文件会静默转成 UTF-8（编码并未保留）。
            match encoding_rs::Encoding::for_label(label.as_bytes()) {
                Some(enc) => enc.encode(text).0.into_owned(),
                None => text.as_bytes().to_vec(),
            }
        }
    };
    let prefix: &[u8] = match bom {
        "UTF-8 BOM" => &[0xEF, 0xBB, 0xBF],
        "UTF-16LE BOM" => &[0xFF, 0xFE],
        "UTF-16BE BOM" => &[0xFE, 0xFF],
        "UTF-32LE BOM" => &[0xFF, 0xFE, 0x00, 0x00],
        "UTF-32BE BOM" => &[0x00, 0x00, 0xFE, 0xFF],
        _ => &[],
    };
    if prefix.is_empty() {
        out
    } else {
        let mut result = prefix.to_vec();
        result.append(&mut out);
        result
    }
}

/// 统一换行符：CRLF 与单独 CR 一律转为 LF。
fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_string()
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf32(bytes: &[u8], little_endian: bool) -> String {
    let mut out = String::new();
    for c in bytes.chunks_exact(4) {
        let cp = if little_endian {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        };
        if cp <= 0x10FFFF {
            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
        } else {
            out.push('\u{FFFD}');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_plain() {
        let d = decode_file_bytes("你好 hello".as_bytes());
        assert_eq!(d.text, "你好 hello");
        assert_eq!(d.encoding, "UTF-8");
        assert_eq!(d.bom, "");
    }

    #[test]
    fn utf8_bom_stripped() {
        let mut b = vec![0xEF, 0xBB, 0xBF];
        b.extend_from_slice("中文abc".as_bytes());
        let d = decode_file_bytes(&b);
        assert_eq!(d.text, "中文abc");
        assert_eq!(d.encoding, "UTF-8");
        assert_eq!(d.bom, "UTF-8 BOM");
    }

    #[test]
    fn utf16le_bom() {
        let mut b = vec![0xFF, 0xFE];
        for u in "中文abc".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        let d = decode_file_bytes(&b);
        assert_eq!(d.text, "中文abc");
        assert_eq!(d.encoding, "UTF-16LE");
        assert_eq!(d.bom, "UTF-16LE BOM");
    }

    #[test]
    fn gbk_decoded() {
        // "中文GBK测试" 的 GBK 字节
        let gbk = [
            0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0xB2, 0xE2, 0xCA, 0xD4,
        ];
        let d = decode_file_bytes(&gbk);
        assert_eq!(d.text, "中文GBK测试");
        assert!(
            d.encoding.eq_ignore_ascii_case("GBK"),
            "期望 GBK，实际 {}",
            d.encoding
        );
    }

    #[test]
    fn newlines_normalized() {
        let d = decode_file_bytes("a\r\nb\rc\n".as_bytes());
        assert_eq!(d.text, "a\nb\nc\n");
    }

    /// 回归护栏：GBK 文本按源编码写回必须还原 GBK 字节（旧实现落到 UTF-8——
    /// 编辑 GBK 文件会静默转码：read_file 报 GBK、写回却变 UTF-8，编码并未保留）。
    #[test]
    fn gbk_roundtrip_preserves_bytes() {
        let original_gbk = [0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0x0A]; // "中文GBK\n"
        let d = decode_file_bytes(&original_gbk);
        assert_eq!(d.text, "中文GBK\n");
        let back = encode_text(&d.text, &d.encoding, &d.bom);
        assert_eq!(back, original_gbk, "GBK 往返应逐字节还原");
        // windows-1252 同理
        let latin = b"caf\xe9\n"; // café in windows-1252
        let d2 = decode_file_bytes(latin);
        let back2 = encode_text(&d2.text, &d2.encoding, &d2.bom);
        assert_eq!(back2, latin.to_vec(), "windows-1252 往返应逐字节还原");
        // UTF-8 行为不变
        let u = encode_text("hi", "UTF-8", "");
        assert_eq!(u, b"hi");
    }

    #[test]
    fn no_newline_change() {
        let d = decode_file_bytes("a\nb\n".as_bytes());
        assert_eq!(d.text, "a\nb\n");
    }

    #[test]
    fn empty_file() {
        let d = decode_file_bytes(b"");
        assert_eq!(d.text, "");
        assert_eq!(d.encoding, "UTF-8");
    }
}
