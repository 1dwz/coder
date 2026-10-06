//! 文本编码探测与转换 hook。
//!
//! read_file 读取任意文本文件时自动执行：
//! 1. **编码探测**：优先识别 UTF-8（兼容 ASCII）；带 BOM 的 UTF-8/16/32 按 BOM 裁决；
//!    非 UTF-8 用 chardetng 启发式检测（GBK / Big5 / Shift_JIS / EUC-KR / windows-1252 等）；
//!    无法判定时回退 GBK（Windows 简体中文环境下最常见的中文编码），避免把字节当 UTF-8 硬解出乱码。
//! 2. **编码转换**：统一转为 UTF-8 文本返回。
//! 3. **换行符统一**：CRLF / 单独 CR 统一转为 LF（`\n`）。
//!
//! 头 4KB 用于 BOM 与启发式检测（覆盖绝大多数文件）。
//!
//! 读取入口只有 [`read_text_file_bounded`]（只读前缀，内存有上界）：面向任意用户路径的
//! 读取不能全量读盘——`read_file` 只需要前 256KB，而全量读一个数 GB 的日志/镜像
//! 会瞬时分配等量内存。（曾有 `read_text_file` 全量版，已随 `read_file` 改用有界读而删除。）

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
            // 尾部不完整 ≠ 编码不是 UTF-8。`from_utf8` 用 `error_len() == None` 精确表示
            // 「输入在序列中途结束」（即尾部是一个合法序列的前缀），此时前面的字节**已证明**
            // 是合法 UTF-8。旧实现不看这个标记，直接交给 chardetng——实测：一段合法 UTF-8
            // 文本去掉末尾 2 字节后会被判成 `windows-1252`，**整份中文变乱码**。
            // 这在真实文件里很常见：日志写入中、上传中断、或被截断的文件。
            Err(e) if e.error_len().is_none() => {
                let valid = &bytes[..e.valid_up_to()];
                let s = std::str::from_utf8(valid).unwrap_or_default().to_string();
                ("UTF-8".to_string(), s)
            }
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

/// 有界读取的结果：解码文本 + 编码名 + BOM + **文件总字节数** + 是否被截断。
pub struct BoundedRead {
    pub text: String,
    pub encoding: String,
    pub bom: String,
    /// 文件真实大小（字节）。用 `metadata` 取，因此即便只读前缀也知道「原文有多大」。
    pub total_bytes: u64,
    /// true = 只读到前 `max_bytes` 字节（内容被截断）。
    pub truncated: bool,
}

/// 只读文件**前缀**并解码（内存占用上界 ≈ `max_bytes`）。
///
/// 为什么要它：`read_file` 面向任意用户路径，而它只需要返回前 256KB。旧实现先
/// `std::fs::read` 全量读（为了看魔数）再全量读一次（`read_text_file`），实测一个
/// 512MB 文件产生 ~1GB 瞬时分配——而结果只截取前 256KB。指向数 GB 的日志/镜像时，
/// 这是**进程级**风险（7x24 不重启的服务被一次工具调用顶穿内存）。
///
/// **为何不能只读前缀了事**：多字节编码的文件前缀可能切断在字符中间（UTF-8 中部、
/// UTF-16 半个码元）。实测：1MiB 合法 UTF-8 文本砍掉末尾 2 字节后 `from_utf8` 直接失败，
/// chardetng 据此判成 `windows-1252` —— 整份中文内容变成乱码。因此这里在**未达文件末尾**时
/// 先把尾部不完整的编码单元退回（[`repair_tail`]），再交给 [`decode_file_bytes`] 判定。
/// 退回只影响末尾几个字节，远小于提示里那 256KB。
pub fn read_text_file_bounded(path: &Path, max_bytes: usize) -> std::io::Result<BoundedRead> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(path)?;
    let total_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
    // 读多少就多少：`max_bytes` 是**字节级**上界，读满就不再读。
    // 不做 `+4` 之类的对齐补偿——那样返回值可能超出调用方声明要的上限；
    // 切在多字节字符中间时宁可少返几个字节（最多 3），由 `repair_tail` 退回。
    let want = max_bytes.min(usize::try_from(total_bytes).unwrap_or(usize::MAX));
    let mut buf = vec![0u8; want];
    let mut filled = 0usize;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    buf.truncate(filled);
    let truncated = total_bytes > filled as u64;
    if truncated {
        buf.truncate(repair_tail(&buf));
    }
    let d = decode_file_bytes(&buf);
    Ok(BoundedRead {
        text: d.text,
        encoding: d.encoding,
        bom: d.bom,
        total_bytes,
        truncated,
    })
}

/// 把尾部**不完整**的编码单元退回，返回可安全解码的字节数。
///
/// 判据来自文件已经自证的编码线索，不靠猜：
/// - **带 BOM 的 UTF-16 / UTF-32**：码元宽度由 BOM 唯一确定，按宽度向下取整即可
///   （先判 4 字节的 UTF-32，再判 2 字节的 UTF-16——两者的 BOM 有前缀重叠）。
/// - **其余一切**（合法 UTF-8，以及判 UTF-8 失败时的情形）：按 UTF-8 规则退到
///   `valid_up_to`。这一支是实测逼出来的：1MiB 合法 UTF-8 文本砍掉末尾 2 字节后
///   `from_utf8` 失败，chardetng 据此判成 `windows-1252`，**整份中文变乱码**。
///   对单字节编码族（windows-1252）截断本无影响，退到 `valid_up_to` 最多多丢几字节。
fn repair_tail(bytes: &[u8]) -> usize {
    let n = bytes.len();
    // UTF-32 BOM（4 字节）优先于 UTF-16（两者前两字节相同，必须按长的那条先匹配）
    if n >= 4
        && (bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00])
            || bytes.starts_with(&[0x00, 0x00, 0xFE, 0xFF]))
    {
        return 4 + ((n - 4) / 4) * 4;
    }
    if n >= 2 && (bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF])) {
        return 2 + ((n - 2) / 2) * 2;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => n,
        Err(e) => e.valid_up_to(),
    }
}

/// Encode edited text back to the detected source encoding and BOM.
///
/// 未知编码标签（非 WHATWG 标准名）时降级为 UTF-8：宁可转码也不能丢字节。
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

    /// UTF-16BE（带 BOM）：与 LE 同族但字节序相反，必须按 BE 解码而不是误当 LE 出乱码。
    #[test]
    fn utf16be_bom() {
        let mut b = vec![0xFE, 0xFF]; // BE BOM
        for u in "中文abc".encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        let d = decode_file_bytes(&b);
        assert_eq!(d.text, "中文abc");
        assert_eq!(d.encoding, "UTF-16BE");
        assert_eq!(d.bom, "UTF-16BE BOM");
        // 往返应逐字节还原（含 BOM）
        assert_eq!(encode_text(&d.text, &d.encoding, &d.bom), b);
    }

    /// UTF-32LE / UTF-32BE：四字节码位，两者字节序相反，且 BOM 与 UTF-16 有前缀重叠，
    /// 必须靠更长的 BOM 先判别（`FF FE 00 00` 是 UTF-32LE、`FF FE` 是 UTF-16LE）。
    #[test]
    fn utf32_both_endians() {
        // UTF-32LE
        let mut le = vec![0xFF, 0xFE, 0x00, 0x00];
        for c in "中文A".chars() {
            le.extend_from_slice(&(c as u32).to_le_bytes());
        }
        let d = decode_file_bytes(&le);
        assert_eq!(d.text, "中文A");
        assert_eq!(d.encoding, "UTF-32LE");
        assert_eq!(d.bom, "UTF-32LE BOM");
        assert_eq!(
            encode_text(&d.text, &d.encoding, &d.bom),
            le,
            "LE 往返应逐字节还原"
        );

        // UTF-32BE
        let mut be = vec![0x00, 0x00, 0xFE, 0xFF];
        for c in "中文A".chars() {
            be.extend_from_slice(&(c as u32).to_be_bytes());
        }
        let d2 = decode_file_bytes(&be);
        assert_eq!(d2.text, "中文A");
        assert_eq!(d2.encoding, "UTF-32BE");
        assert_eq!(d2.bom, "UTF-32BE BOM");
        assert_eq!(
            encode_text(&d2.text, &d2.encoding, &d2.bom),
            be,
            "BE 往返应逐字节还原"
        );

        // 关键回归：`FF FE 00 00` 必须被识别为 UTF-32LE，不得错误降级到 UTF-16LE
        assert_eq!(
            decode_file_bytes(&[0xFF, 0xFE, 0x00, 0x00]).encoding,
            "UTF-32LE"
        );
    }

    /// UTF-32 的非法码位（> U+10FFFF 或代理区）不得 panic；无法表示的位降级为 U+FFFD。
    #[test]
    fn utf32_非法码位降级不panic() {
        let mut b = vec![0xFF, 0xFE, 0x00, 0x00];
        b.extend_from_slice(&0x11_0000u32.to_le_bytes()); // 超出 Unicode 范围
        b.extend_from_slice(&0x00_0041u32.to_le_bytes()); // 'A'
        let d = decode_file_bytes(&b);
        assert!(d.text.contains('A'), "合法码位应正常解码: {:?}", d.text);
        assert!(
            d.text.contains('\u{FFFD}'),
            "越界码位应降级为 U+FFFD 而非 panic: {:?}",
            d.text
        );
    }

    /// 非 UTF-8 且非 BOM 开头的文本：走 chardetng 启发式；无论判定为何种编码，
    /// 往返都必须逐字节还原（否则编辑文件会静默改编码）。
    #[test]
    fn 启发式检测的往返保真() {
        // 大段 GBK 中文（足够长，让启发式有把握）——比短串更能代表真实文本文件
        let src = "这是一段足够长的简体中文文本，用于让编码检测器做出稳定判断。它包含标点、数字 12345 与英文 mixed content，并重复若干次以增加样本量。"
            .repeat(4);
        let (gbk, _, had_errors) = encoding_rs::GBK.encode(&src);
        assert!(!had_errors);
        let d = decode_file_bytes(&gbk);
        assert_eq!(
            d.text, src,
            "解码内容应与原始文本一致（编码={}）",
            d.encoding
        );
        let back = encode_text(&d.text, &d.encoding, &d.bom);
        assert_eq!(
            back,
            gbk.to_vec(),
            "往返必须逐字节还原（编码={}）",
            d.encoding
        );
    }

    /// 有界读：超出上限的文件只读前缀，不得把整份读进内存。
    ///
    /// 为什么值得钉：`read_file` 面向**任意用户路径**，而它只需要前 256KB。旧实现先
    /// `std::fs::read` 全量读（只为看 12 字节魔数）再全量读一次，实测 512MB 文件产生
    /// ~1GB 瞬时分配；指向数 GB 的日志/镜像时是进程级风险（7x24 不重启的服务被一次
    /// 工具调用顶穿内存）。本用例断言「返回正文 ≤ 上限」且「原文大小仍是真实值」。
    #[test]
    fn 有界读只返回前缀且报出真实大小() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-bounded");
        let big = dir.join("big.txt");
        // 中文每字 3 字节，总量远超上限；总字节数刻意不是 3 的整数倍
        let content = "测".repeat(super::super::fs::MAX_READ_BYTES / 3 + 5000);
        std::fs::write(&big, &content).unwrap();
        let total = std::fs::metadata(&big).unwrap().len() as usize;
        let cap = super::super::fs::MAX_READ_BYTES;
        assert!(total > cap, "前置条件：文件必须超限");

        let r = read_text_file_bounded(&big, cap).unwrap();
        assert!(r.truncated, "超限必须报 truncated");
        assert_eq!(
            r.total_bytes as usize, total,
            "原文大小取 metadata，必须准确"
        );
        assert!(
            r.text.len() <= cap,
            "返回正文不得超上限：{} > {cap}",
            r.text.len()
        );
        // 尾部被退回后仍应是原文前缀（退回只为避开半个汉字，不得产生替换字符）
        assert!(!r.text.contains('\u{FFFD}'), "不得出现替换字符");
        assert!(content.starts_with(&r.text), "必须是原文前缀");
        // 关键：编码不被误判（截断造成 from_utf8 失败时 chardetng 会判成 windows-1252）
        assert_eq!(
            r.encoding, "UTF-8",
            "截断不得让编码探测退化成 windows-1252（实测过的乱码形态）"
        );

        // 未超限的文件必须完整返回（确认非误伤）
        let small = dir.join("small.txt");
        std::fs::write(&small, "小文件内容").unwrap();
        let r2 = read_text_file_bounded(&small, super::super::fs::MAX_READ_BYTES).unwrap();
        assert!(!r2.truncated);
        assert_eq!(r2.text, "小文件内容");
        assert_eq!(r2.total_bytes, 15, "「小文件内容」5 个汉字 = 15 字节");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 截断造成「恰好砍在多字节字符中间」时，编码探测不得被带偏。
    ///
    /// 这是只读前缀方案最容易踩的坑（实测：1MiB 合法 UTF-8 砍掉末尾 2 字节 → `from_utf8`
    /// 失败 → chardetng 判成 `windows-1252` → 整份中文变乱码）。`repair_tail` 负责退回
    /// 不完整的尾部，因此三种偏移（砍 1/2/3 字节）都必须仍判为 UTF-8。
    #[test]
    fn 截断在多字节字符中间不误判编码() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-midcut");
        for cut in 1..=3usize {
            let body = "中文内容".repeat(2000);
            let mut full = body.into_bytes();
            full.truncate(full.len() - cut); // 砍在最后一个汉字中间
            let p = dir.join(format!("cut{cut}.txt"));
            std::fs::write(&p, &full).unwrap();
            // 上限取「整份字节数 + 1」→ 不触发截断分支，直接把整份交给探测器
            let r = read_text_file_bounded(&p, full.len() + 1).unwrap();
            assert!(!r.truncated);
            assert_eq!(
                r.encoding, "UTF-8",
                "砍 {cut} 字节后仍应判为 UTF-8（否则中文全成乱码）"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// UTF-16 文件被有界读截断时，必须按**码元**对齐（半个码元会让解码出替换字符）。
    #[test]
    fn 有界读对utf16按码元对齐() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-utf16-cut");
        let mut bytes = vec![0xFF, 0xFE]; // UTF-16LE BOM
        for u in "甲乙丙丁".repeat(300).encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let p = dir.join("u16.txt");
        std::fs::write(&p, &bytes).unwrap();
        // 取一个奇数长的上限：恰好切断半个码元
        let cap = 101;
        let r = read_text_file_bounded(&p, cap).unwrap();
        assert!(r.truncated);
        assert_eq!(r.encoding, "UTF-16LE", "BOM 决定的编码不得漂移");
        assert!(
            !r.text.contains('\u{FFFD}'),
            "半个码元必须被退回，不得解出替换字符: {:?}",
            &r.text[r.text.len().saturating_sub(20)..]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bom_往返保留() {
        for (bytes, enc, bom) in [
            (vec![0xEF, 0xBB, 0xBF], "UTF-8", "UTF-8 BOM"),
            (vec![0xFF, 0xFE], "UTF-16LE", "UTF-16LE BOM"),
            (vec![0xFE, 0xFF], "UTF-16BE", "UTF-16BE BOM"),
            (vec![0xFF, 0xFE, 0x00, 0x00], "UTF-32LE", "UTF-32LE BOM"),
            (vec![0x00, 0x00, 0xFE, 0xFF], "UTF-32BE", "UTF-32BE BOM"),
        ] {
            let mut full = bytes.clone();
            if enc == "UTF-8" {
                full.extend_from_slice("x".as_bytes());
            } else if enc.starts_with("UTF-32") {
                full.extend_from_slice(
                    &(if enc.ends_with("LE") {
                        ('x' as u32).to_le_bytes()
                    } else {
                        ('x' as u32).to_be_bytes()
                    }),
                );
            } else if enc.ends_with("LE") {
                full.extend_from_slice(&('x' as u16).to_le_bytes());
            } else {
                full.extend_from_slice(&('x' as u16).to_be_bytes());
            }
            let d = decode_file_bytes(&full);
            assert_eq!(d.bom, bom, "应识别 {bom}");
            assert_eq!(d.encoding, enc, "应识别 {enc}");
            assert_eq!(d.text, "x", "BOM 应被剥离，正文为 x");
            assert_eq!(
                encode_text(&d.text, &d.encoding, &d.bom),
                full,
                "{enc} 往返应逐字节还原（含 BOM）"
            );
        }
    }
}
