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
    let content = "测".repeat(crate::tools::fs::MAX_READ_BYTES / 3 + 5000);
    std::fs::write(&big, &content).unwrap();
    let total = std::fs::metadata(&big).unwrap().len() as usize;
    let cap = crate::tools::fs::MAX_READ_BYTES;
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
    let r2 = read_text_file_bounded(&small, crate::tools::fs::MAX_READ_BYTES).unwrap();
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

/// **P0 回归**：非 UTF-8 的大文件（超有界读上限）不得读出「空正文」。
///
/// 实测旧行为：一个 516,890 字节的 GBK 文件经 `read_text_file_bounded(256KB)` 返回
/// **正文 0 字节**、`encoding = "UTF-8"`、`truncated = true`——工具报成功而内容全丢。
/// 根因在 `repair_tail` 无条件退到 `valid_up_to()`：GBK 第一个中文就令 `from_utf8`
/// 失败且 `valid_up_to() == 0`，于是整个前缀被截成零长度。对模型的后果是致命的：
/// 它看到「读取成功但没内容」，只能改用 shell 去读（用户报的现象）。
///
/// 反向对照：把 `repair_tail` 改回 `Err(e) => e.valid_up_to()` → 本用例红（正文 0 字节）。
#[test]
fn 非UTF8大文件有界读不得返回空正文() {
    let dir = crate::test_support::fresh_temp_dir("coder-enc-gbk-big");
    let mut big = String::new();
    for i in 0..12000 {
        big.push_str(&format!("这是第 {i} 行简体中文内容，用于填充体积。\n"));
    }
    let (gbk, _, had_errors) = encoding_rs::GBK.encode(&big);
    assert!(!had_errors);
    let p = dir.join("big-gbk.txt");
    std::fs::write(&p, &gbk).unwrap();
    let cap = crate::tools::fs::MAX_READ_BYTES;
    assert!(gbk.len() > cap, "前置条件：必须触发截断分支");

    let r = read_text_file_bounded(&p, cap).unwrap();
    assert!(r.truncated);
    // ① 正文必须非空（旧行为：0 字节）——本用例的唯一核心断言
    assert!(
        r.text.len() > cap / 2,
        "非 UTF-8 大文件不得被截成空正文，实际 {} 字节",
        r.text.len()
    );
    // ② 编码不得漂到 UTF-8（那意味着把 GBK 字节当 UTF-8 硬解）
    assert_ne!(r.encoding, "UTF-8", "GBK 文件不得报 UTF-8");
    // ③ 报的是真实文件大小，不是读到的字节数
    assert_eq!(r.total_bytes as usize, gbk.len());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 两条路径同源（标签 + 正文逐字一致）。
///
/// 为什么要单独钉：小文件走 `read_text_file_bounded` 整份解码后切行，大文件走
/// `plan_for` 的流式逐行解码。两套判定一旦分叉，就会出现「同一文件加几行就不乱码」
/// 或反过来，而模型无从分辨，只会拿到与行号错位的代码。
///
/// 实测分叉确实发生过（本次改动前）：同一个 GBK 文件，整份路径报 `UTF-8` 且正文 0 字节
/// （`repair_tail` 把前缀截空的 bug，见 `非UTF8大文件有界读不得返回空正文`），
/// 而流式路径报 `windows-1252` 并真给出行——一个「空而标签错」、一个「有内容而乱码」。
/// 本用例只断言「两边一致」（不要求猜对）：实测 GBK / Big5 / Shift_JIS 大文件都会被猜成
/// `windows-1252`，那是 chardetng 的既有精度局限（见 [`guess_encoding`] 与
/// `.coder/memory/文件读取与编码探测.md`），**不在本次改动范围**；调大样本也不能修
/// （实测 4/16/64/256 KiB 全错），所以此处刻意不断言「一定猜成 GBK」。
#[test]
fn 两条路径的编码判定必须同源() {
    let dir = crate::test_support::fresh_temp_dir("coder-enc-agree");
    let cases: Vec<(&str, String, &'static encoding_rs::Encoding)> = vec![
        (
            "gbk",
            {
                let mut s = String::new();
                for i in 0..12000 {
                    s.push_str(&format!("这是第 {i} 行简体中文内容，用于填充体积。\n"));
                }
                s
            },
            encoding_rs::GBK,
        ),
        (
            "big5",
            {
                let mut s = String::new();
                for i in 0..12000 {
                    s.push_str(&format!("這是第 {i} 行繁體中文內容，用於填充體積。\n"));
                }
                s
            },
            encoding_rs::BIG5,
        ),
        (
            "sjis",
            {
                let mut s = String::new();
                for i in 0..12000 {
                    s.push_str(&format!("これは日本語のテキスト第 {i} 行です。\n"));
                }
                s
            },
            encoding_rs::SHIFT_JIS,
        ),
    ];
    for (tag, body, enc) in cases {
        let bytes = enc.encode(&body).0.into_owned();
        assert!(
            bytes.len() > crate::tools::fs::MAX_READ_BYTES,
            "前置条件：{tag} 必须走流式路径"
        );
        let p = dir.join(format!("{tag}.txt"));
        std::fs::write(&p, &bytes).unwrap();

        // 整份路径：把整个文件读进来（不截断）；流式路径：只请求第 1-2 行
        let whole = decode_file_bytes(&bytes);
        let streamed =
            read_text_file_lines(&p, 1, Some(2), crate::tools::fs::MAX_READ_BYTES).unwrap();
        assert_eq!(
            whole.encoding, streamed.encoding,
            "{tag}：同一文件的整份读与按行读不得给出不同编码标签"
        );
        assert_eq!(
            whole.text.lines().next().unwrap_or("").trim_end(),
            streamed.lines[0].1.trim_end(),
            "{tag}：两条路径的第 1 行正文必须逐字一致（行号与内容错位比乱码更难发现）"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 有界读（截断路径）与整份读（不截断路径）也必须同源——同一条 `decode_file_bytes`，
/// 但喂进去的字节长度不同（256KB vs 全量），因此这条断言不是同义反复。
#[test]
fn 有界读与整份读的编码标签一致() {
    let dir = crate::test_support::fresh_temp_dir("coder-enc-bounded-agree");
    let mut body = String::new();
    for i in 0..12000 {
        body.push_str(&format!("这是第 {i} 行简体中文内容，用于填充体积。\n"));
    }
    let (gbk, _, _) = encoding_rs::GBK.encode(&body);
    let p = dir.join("g.txt");
    std::fs::write(&p, &gbk).unwrap();

    let cap = crate::tools::fs::MAX_READ_BYTES;
    let bounded = read_text_file_bounded(&p, cap).unwrap();
    let full = read_text_file_bounded(&p, gbk.len()).unwrap();
    assert!(
        bounded.truncated && !full.truncated,
        "前置条件：两侧走不同分支"
    );
    assert_eq!(
        bounded.encoding, full.encoding,
        "截断与否不得改变编码标签（有界读只少给尾部，不该改判编码）"
    );
    assert!(
        full.text.starts_with(&bounded.text),
        "有界读的正文必须是整份读的开头（同一解码口径）"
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

/// 超长单行在**两条路径**（整份 / 流式）上必须给出一致的结论。
///
/// 2026-11-17 修 `read_text_file_lines` 时同时改了这两条路径：装不下时不再「一行都不给」，
/// 而是给出该行的前缀。两条路径的分界是 `total_bytes <= max_bytes`，所以同一条内容
/// 换个文件名大小就能走另一条——两边若各写一套，症状是「小文件能看到前缀、大文件一片空」
/// （或反过来），而两者都没有任何报错。
#[test]
fn 超长单行的截断在整份与流式路径上一致() {
    let dir = std::env::temp_dir().join(format!("coder-enc-oneline-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let max = 4096usize;
    // 一行，长度是上限的两倍：整份路径（总长 > max 走流式；构造一份 <= max 的走整份）
    let long = "X".repeat(max * 2);
    let big = dir.join("big.txt");
    std::fs::write(&big, &long).unwrap();
    let r = read_text_file_lines(&big, 1, Some(1), max).unwrap();
    assert!(
        !r.lines.is_empty(),
        "流式路径：装不下也必须给出该行的前缀，不能一行都不给（否则调用方只能报「没有内容」）: capped={} scan_limited={}",
        r.capped,
        r.scan_limited
    );
    assert!(r.capped, "必须如实标记 capped");
    assert!(r.lines[0].1.starts_with("XXX"), "给出的应是该行开头");
    assert!(
        r.lines[0].1.len() < long.len(),
        "装不下时给出的是截断前缀，不是整行"
    );

    // 整份路径：把上限调大，让文件整体进入 <= max，再请求一个**装不下**的范围预算
    // （这里靠 max 足够装下整行而无法触发该分支，故只验流式那侧的行为一致性由
    //  `tools::fs::tests` 的用例覆盖；此处断言报告字段不撒谎）
    let r2 = read_text_file_lines(&big, 1, Some(1), max * 4).unwrap();
    assert!(!r2.capped, "预算够大时不得谎报 capped");
    assert_eq!(r2.lines[0].1.len(), long.len(), "预算够大时必须给出整行");

    let _ = std::fs::remove_dir_all(&dir);
}
