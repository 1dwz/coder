//! 原文 ↔ 归一化文本的对齐：行尾风格保真、偏移回映、最相似行诊断。
//! 从 `edit/mod.rs` 切出（语义未改）：这三件事都不碰编辑语义，只回答「同一段文字在两种表示里怎么对齐」。

use super::{norm, Fuzzy};

/// 检测原文的行尾风格：返回 (主导行尾, 是否混合, 逐行行尾序列)。
///
/// 逐行序列用于混合行尾文件的原样还原；空行不计入主导统计（避免把
/// 「CRLF 文件末尾的孤立 LF」之类误判为混合）。混合判定：同时存在 CRLF 与其他风格。
pub(super) fn detect_line_endings(text: &str) -> (&'static str, bool, Vec<&'static str>) {
    let mut endings: Vec<&'static str> = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {
                chars.next();
                endings.push("\r\n");
            }
            '\r' => endings.push("\r"),
            '\n' => endings.push("\n"),
            _ => {}
        }
    }
    let crlf = endings.iter().filter(|e| **e == "\r\n").count();
    let lf = endings.iter().filter(|e| **e == "\n").count();
    let cr = endings.iter().filter(|e| **e == "\r").count();
    let mixed = (crlf > 0 && (lf > 0 || cr > 0)) || (lf > 0 && cr > 0);
    let ending = if crlf >= lf && crlf >= cr && crlf > 0 {
        "\r\n"
    } else if cr > lf && cr > 0 {
        "\r"
    } else {
        "\n"
    };
    (ending, mixed, endings)
}

/// 把（换行已统一为 `\n` 的）编辑结果按原文行尾风格还原。
///
/// - 统一行尾文件（绝大多数）：全部转为该风格（与既有行为一致）。
/// - 混合行尾文件：按行还原为原文对应行的风格，避免「改一行却整篇被改写」产生伪 diff。
///   若编辑改变了行数（插入/删除换行），逐行序列对不齐，退化为主导风格。
pub(super) fn restore_line_endings(
    next: &str,
    ending: &str,
    mixed: bool,
    original_endings: &[&'static str],
) -> String {
    let convert_all = |s: &str| match ending {
        "\r\n" => s.replace('\n', "\r\n"),
        "\r" => s.replace('\n', "\r"),
        _ => s.to_string(),
    };
    if !mixed {
        return convert_all(next);
    }
    // 混合：按行套用原文行尾；行数不一致（编辑增删了行）则退化为主导风格。
    let lines: Vec<&str> = next.split('\n').collect();
    // split('\n') 产生的段数比换行数多 1（末段无换行）；原文行尾数 = original_endings.len()
    if lines.len().saturating_sub(1) != original_endings.len() {
        return convert_all(next);
    }
    let mut out = String::with_capacity(next.len() + original_endings.len());
    for (idx, line) in lines.iter().enumerate() {
        out.push_str(line);
        if idx < original_endings.len() {
            out.push_str(original_endings[idx]);
        }
    }
    out
}
pub(super) fn similar(base: &str, old: &str) -> Option<(usize, String)> {
    let o = old.trim();
    base.lines()
        .enumerate()
        .map(|(i, l)| {
            let common = l.chars().zip(o.chars()).take_while(|(a, b)| a == b).count();
            (common, i + 1, l.to_owned())
        })
        .max_by_key(|x| x.0)
        .and_then(|(n, l, s)| if n > 0 { Some((l, s)) } else { None })
}

/// Convert an offset in normalized text back to a byte offset in the original.
/// This is essential for CRLF and Unicode-tolerant matches: normalized strings
/// are only used to locate the edit, never written back directly.
///
/// [`norm`] is deliberately *not* a per-character map: `lines()+join("\n")` drops
/// the trailing newline and `trim_end` removes trailing whitespace, so normalized
/// prefix lengths can stay flat or go backwards and some offsets are unreachable.
/// The reference implementation therefore re-normalizes every prefix (O(n²)).
///
/// For the [`Fuzzy::Auto`] path (no case folding) that prefix length *is* derivable
/// in one forward pass, because the normalized prefix can be decomposed line by line:
/// each complete line contributes `|trim_end(line)| + 1` (its separator `\n`), while
/// the still-open last line contributes only `|trim_end(line)|` and — like `lines()`
/// — is dropped entirely when the prefix ends right after a `\n`. `original_offset_auto`
/// tracks exactly that in O(n); [`Fuzzy::Aggressive`] keeps the reference scan because
/// `to_lowercase` is not length-preserving per character (e.g. `İ`, `ß`), and the
/// exact path returns early. `original_offset_matches_reference` guards equivalence.
pub(super) fn original_offset(
    original: &str,
    normalized_offset: usize,
    fuzzy: Fuzzy,
) -> Option<usize> {
    if fuzzy == Fuzzy::Off {
        return Some(normalized_offset);
    }
    if normalized_offset == 0 {
        return Some(0);
    }
    match fuzzy {
        Fuzzy::Auto => original_offset_auto(original, normalized_offset, false),
        // `String::to_lowercase` 的上下文相关映射只有希腊终结 Σ（final sigma）会随邻字符变；
        // 含 Σ 的文本退回参考扫描，其余（含 İ/ß 这类简单展开）按字符累加即可 O(n)。
        Fuzzy::Aggressive if !original.contains('Σ') => {
            original_offset_auto(original, normalized_offset, true)
        }
        _ => original_offset_scan(original, normalized_offset, fuzzy),
    }
}

/// O(n) mapping for [`Fuzzy::Auto`] / [`Fuzzy::Aggressive`]: one forward pass accumulating
/// the normalized prefix length line by line (see [`original_offset`] for the derivation).
///
/// Per line `trim_end` drops the trailing whitespace run, so we keep `open` (length
/// of the line's non-trailing part) plus `trail` (length of the current trailing
/// whitespace run). A non-whitespace character first folds the previous run into
/// `open`, then counts itself (lowercased length in Aggressive mode).
fn original_offset_auto(
    original: &str,
    normalized_offset: usize,
    aggressive: bool,
) -> Option<usize> {
    let mut closed = 0usize; // 已闭合行的累计归一化长度（含每行分隔的 `\n`）
    let mut open = 0usize; // 当前行 trim_end 后的长度
    let mut trail = 0usize; // 当前行尾随空白长度（trim_end 会丢弃）
    let bytes = original.as_bytes();
    let mut matched: Option<usize> = None;
    for (i, ch) in original.char_indices() {
        // 前缀 `original[..i]` 的归一化长度：以换行结尾时最后一段是空行，被 lines() 丢弃，
        // 分隔符也不计；否则为已闭合部分 + 当前行 trim_end 后的长度。
        let prefix_ends_nl = i > 0 && matches!(bytes[i - 1], b'\n' | b'\r');
        // 前缀以换行结尾时最后一段是空行，被 lines() 丢弃，且该行的分隔符也不计入
        // （join 只在「行之间」插 `\n`，末尾空行没有后继行）→ 从 closed 中减掉 1。
        let probe = if prefix_ends_nl {
            closed.saturating_sub(1)
        } else {
            closed + open
        };
        if probe == normalized_offset {
            matched = Some(i);
            break;
        }
        match ch {
            '\n' => {
                closed += open + 1;
                open = 0;
                trail = 0;
            }
            '\r' if original[i + 1..].starts_with('\n') => {
                // `\r\n` 的 `\r` 不计：分隔符由随后的 `\n` 统一处理。
            }
            '\r' => {
                closed += open + 1;
                open = 0;
                trail = 0;
            }
            c if c.is_whitespace() => trail += c.len_utf8(),
            // 智能标点在 Auto/Aggressive 归一化中折叠为 ASCII（长度随之变为 1 字节）。
            '“' | '”' | '‘' | '’' | '–' | '—' | '−' => {
                open += trail + 1;
                trail = 0;
            }
            _ => {
                let n = if aggressive {
                    ch.to_lowercase().map(char::len_utf8).sum::<usize>()
                } else {
                    ch.len_utf8()
                };
                open += trail + n;
                trail = 0;
            }
        }
    }
    if matched.is_some() {
        return matched;
    }
    // 末尾：无尾随换行 → closed + open（尾随空白被 trim_end 丢弃、不计入 open）；
    // 以换行结尾 → lines() 丢弃末尾空行与最后一个分隔符，故 closed - 1。
    let ends_nl = original.ends_with('\n') || original.ends_with('\r');
    let tail = if ends_nl {
        closed.saturating_sub(1)
    } else {
        closed + open
    };
    (tail == normalized_offset).then_some(original.len())
}

/// Reference scan: re-normalize each prefix (O(n²)). Used for [`Fuzzy::Aggressive`]
/// where `to_lowercase` is not length-preserving, so no incremental accumulator applies.
fn original_offset_scan(original: &str, normalized_offset: usize, fuzzy: Fuzzy) -> Option<usize> {
    let mut last = 0usize;
    for (i, _) in original.char_indices() {
        let n = norm(&original[..i], fuzzy).len();
        if n == normalized_offset {
            return Some(i);
        }
        if n > normalized_offset && last <= normalized_offset {
            return None;
        }
        last = n;
    }
    if norm(original, fuzzy).len() == normalized_offset {
        Some(original.len())
    } else {
        None
    }
}
