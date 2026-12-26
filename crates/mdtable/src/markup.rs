//! 单元格文本处理：反斜杠转义还原（默认）与行内标记剥离（`--plain`）。
//!
//! # 两种口径
//!
//! - [`unescape`]（默认）：只把**反斜杠转义**还原成它代表的字符，其余标记（`*`、`` ` ``、
//!   `[]()`、HTML）**原样保留**。信息量最大，也最接近「单元格里本来写的字」。
//! - [`strip`]（`--plain`）：输出**渲染后的文本**——成对的强调标记、代码段的定界反引号、
//!   链接的 URL 部分、HTML 标签都被去掉，但落单的标记字符保留。
//!
//! 两者都先做 `\|` → `|`：GFM 的表格解析在**行内解析之前**就把转义管道还原了
//! （`cmark-gfm` 的 `unescape_pipes`），所以代码段里的 `` `\|` `` 也是 `|`。
//! 这条顺序不能反：若先按行内规则处理转义，`\|` 会变成未加引号的管道，切分阶段就已经错了。
//!
//! # 为什么强调标记要「成对才删」
//!
//! 无条件删 `*` / `_` 会毁掉正常内容：`2 * 3 * 4`、`snake_case` 在 GFM 里**都不会**渲染成
//! 强调（分隔符 run 不满足 flanking 规则），删掉就凭空改了数据。因此这里实现的是一条保守
//! 但正确的判据：**只有真的配成对的标记才删**，落单的按原文保留。

/// CommonMark/GFM 的「ASCII 标点」集合：只有它前面的反斜杠才是转义。
fn is_ascii_punct(c: char) -> bool {
    c.is_ascii() && c.is_ascii_punctuation()
}

/// 换行/空白判定（flanking 用）。
fn is_ws(c: char) -> bool {
    c.is_whitespace()
}

/// 标点判定（flanking 用）。
///
/// 非 ASCII 一律按标点算——这是**保守**方向：判成标点会削弱开/闭条件，于是
/// `中文**粗**中文` 这类邻近中文的强调标记可能不被删。少删只是留下标记字符，
/// 多删则是切断内容，两者不对称，宁可少删。
fn is_punct(c: char) -> bool {
    !c.is_ascii() || c.is_ascii_punctuation()
}

// ---------------------------------------------------------------------------
// 代码段切分
// ---------------------------------------------------------------------------

/// 一段内容：代码段（含定界反引号的个数）或普通文本。
enum Seg {
    Code { text: String, ticks: usize },
    Text(String),
}

/// 按 GFM 的代码段规则切分：开段是 N 个反引号，闭段必须是**恰好 N 个**反引号。
/// 找不到闭段时，开段就是普通文本（规范：不成段的反引号 run 按字面渲染）。
///
/// `trim_padding`：渲染路径按 CommonMark 去掉内容两端各一个空格（且不全为空格）；
/// `unescape` 默认口径只还原转义，**保留代码段原始空格**。
fn code_spans(s: &str, trim_padding: bool) -> Vec<Seg> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut text_start = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] != '`' {
            i += 1;
            continue;
        }
        let open_len = run_len(&chars, i, '`');
        // 找恰好同长度的闭段
        let mut j = i + open_len;
        let mut close = None;
        while j < chars.len() {
            if chars[j] == '`' {
                let n = run_len(&chars, j, '`');
                if n == open_len {
                    close = Some(j);
                    break;
                }
                j += n;
            } else {
                j += 1;
            }
        }
        match close {
            Some(j) => {
                if text_start < i {
                    out.push(Seg::Text(chars[text_start..i].iter().collect()));
                }
                let mut text: String = chars[i + open_len..j].iter().collect();
                // 规范：内容两端各有一个空格且不全为空格时，各去掉一个（仅渲染口径）
                let all_space = text.chars().all(|c| c == ' ');
                if trim_padding
                    && text.len() >= 2
                    && text.starts_with(' ')
                    && text.ends_with(' ')
                    && !all_space
                {
                    text = text[1..text.len() - 1].to_string();
                }
                out.push(Seg::Code {
                    text,
                    ticks: open_len,
                });
                i = j + open_len;
                text_start = i;
            }
            // 不成段：整段反引号是普通文本，从它后面继续找
            None => i += open_len,
        }
    }
    if text_start < chars.len() {
        out.push(Seg::Text(chars[text_start..].iter().collect()));
    }
    out
}

/// 从 `i` 起同字符连续 run 的长度。
fn run_len(chars: &[char], i: usize, c: char) -> usize {
    chars[i..].iter().take_while(|&&x| x == c).count()
}

/// `\|` → `|`（GFM 表格的行内前处理，见模块文档）。
///
/// 逐字节处理，与参照实现一致：`\` 后面不是 `|` 就原样复制。
/// 于是 `\\|` 先变成 `\|`，再交给后面的行内转义处理成 `|`。
fn unescape_pipes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' && it.peek() == Some(&'|') {
            it.next();
            out.push('|');
        } else {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 默认口径：只还原转义
// ---------------------------------------------------------------------------

/// 默认口径：还原反斜杠转义，保留其余标记。代码段内部不做转义处理。
pub fn unescape(raw: &str) -> String {
    let s = unescape_pipes(raw);
    let mut out = String::with_capacity(s.len());
    for seg in code_spans(&s, false) {
        match seg {
            // 代码段原样搬运：定界反引号的个数照抄，内容里的反斜杠不动
            Seg::Code { text, ticks } => {
                for _ in 0..ticks {
                    out.push('`');
                }
                out.push_str(&text);
                for _ in 0..ticks {
                    out.push('`');
                }
            }
            Seg::Text(t) => {
                let mut it = t.chars().peekable();
                while let Some(c) = it.next() {
                    if c == '\\' {
                        match it.peek() {
                            Some(&n) if is_ascii_punct(n) => {
                                it.next();
                                out.push(n);
                            }
                            // 非标点前的反斜杠是字面反斜杠（GFM：`\a` 渲染成 `\a`）
                            _ => out.push('\\'),
                        }
                    } else {
                        out.push(c);
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// --plain：输出渲染后的文本
// ---------------------------------------------------------------------------

/// 嵌套保护：`[[[[[…]]]]]` 这类输入会让链接内文递归到爆栈，超过上限就按原文处理。
const MAX_NEST: u8 = 16;

/// `--plain` 口径：输出渲染后的文本。
pub fn strip(raw: &str) -> String {
    strip_with_depth(&unescape_pipes(raw), 0)
}

fn strip_with_depth(s: &str, depth: u8) -> String {
    let mut out = String::with_capacity(s.len());
    for seg in code_spans(s, true) {
        match seg {
            Seg::Code { text, .. } => {
                // 代码段渲染出来就是纯文本：定界反引号去掉，内容原样
                out.push_str(&text);
            }
            Seg::Text(t) => out.push_str(&strip_inline(&t, depth)),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 行内处理（不含代码段的部分）
// ---------------------------------------------------------------------------

/// 行内元素：已定稿的文本，或一个待配对的强调分隔符 run。
enum Atom {
    Text(String),
    Delim {
        ch: char,
        len: usize,
        can_open: bool,
        can_close: bool,
    },
}

fn strip_inline(t: &str, depth: u8) -> String {
    let chars: Vec<char> = t.chars().collect();
    let mut atoms: Vec<Atom> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            // 反斜杠转义：被转义的字符按字面输出，不参与标记判定
            '\\' if chars.get(i + 1).copied().is_some_and(is_ascii_punct) => {
                push_text(&mut atoms, &chars[i + 1].to_string());
                i += 2;
            }
            '*' | '_' | '~' => {
                let n = run_len(&chars, i, c);
                if c == '~' && n > 2 {
                    // 3 个以上的波浪号不是删除线（GFM 只认 1~2），按字面保留
                    push_text(&mut atoms, &chars[i..i + n].iter().collect::<String>());
                } else {
                    let (can_open, can_close) = flanking(&chars, i, n);
                    atoms.push(Atom::Delim {
                        ch: c,
                        len: n,
                        can_open,
                        can_close,
                    });
                }
                i += n;
            }
            // 走到这里说明它不属于某个代码段（成段的已在 strip_with_depth 里剥掉），
            // 按字面保留即可。
            '`' => {
                push_text(&mut atoms, "`");
                i += 1;
            }
            '!' if chars.get(i + 1) == Some(&'[') => match parse_link(&chars, i + 1, depth) {
                Some((text, next)) => {
                    push_text(&mut atoms, &text);
                    i = next;
                }
                None => {
                    push_text(&mut atoms, "!");
                    i += 1;
                }
            },
            '[' => match parse_link(&chars, i, depth) {
                Some((text, next)) => {
                    push_text(&mut atoms, &text);
                    i = next;
                }
                None => {
                    push_text(&mut atoms, "[");
                    i += 1;
                }
            },
            '<' => match parse_angle(&chars, i) {
                Some((text, next)) => {
                    push_text(&mut atoms, &text);
                    i = next;
                }
                None => {
                    push_text(&mut atoms, "<");
                    i += 1;
                }
            },
            '&' => match parse_entity(&chars, i) {
                Some((text, next)) => {
                    push_text(&mut atoms, &text);
                    i = next;
                }
                None => {
                    push_text(&mut atoms, "&");
                    i += 1;
                }
            },
            _ => {
                push_text(&mut atoms, &c.to_string());
                i += 1;
            }
        }
    }
    resolve_emphasis(atoms)
}

fn push_text(atoms: &mut Vec<Atom>, s: &str) {
    if let Some(Atom::Text(buf)) = atoms.last_mut() {
        buf.push_str(s);
    } else {
        atoms.push(Atom::Text(s.to_string()));
    }
}

/// CommonMark 的 flanking 判定（左/右侧贴近性）。
///
/// - left-flanking：后面不是空白，且（后面不是标点 **或** 前面是空白/标点）
/// - right-flanking：前面不是空白，且（前面不是标点 **或** 后面是空白/标点）
///
/// `_` 额外受限：能开必须「左侧贴近 且（不右侧贴近 或 前面是标点）」，
/// 能闭必须「右侧贴近 且（不左侧贴近 或 后面是标点）」——这条就是 `snake_case`
/// 不被当成强调的原因。
fn flanking(chars: &[char], i: usize, len: usize) -> (bool, bool) {
    let prev = i.checked_sub(1).map(|k| chars[k]);
    let next = chars.get(i + len).copied();
    let prev_ws = prev.is_none_or(is_ws);
    let next_ws = next.is_none_or(is_ws);
    let prev_punct = prev.is_some_and(is_punct);
    let next_punct = next.is_some_and(is_punct);
    let left_flanking = !next_ws && (!next_punct || prev_ws || prev_punct);
    let right_flanking = !prev_ws && (!prev_punct || next_ws || next_punct);
    if chars[i] == '_' {
        (
            left_flanking && (!right_flanking || prev_punct),
            right_flanking && (!left_flanking || next_punct),
        )
    } else {
        (left_flanking, right_flanking)
    }
}

/// 配对并丢弃强调分隔符。落单的部分按字面保留。
fn resolve_emphasis(atoms: Vec<Atom>) -> String {
    let mut consumed = vec![false; atoms.len()];
    for close_idx in 0..atoms.len() {
        let (close_ch, close_len, close_can_open, close_can_close) = match atoms[close_idx] {
            Atom::Delim {
                ch,
                len,
                can_open,
                can_close,
            } => (ch, len, can_open, can_close),
            Atom::Text(_) => continue,
        };
        if !close_can_close {
            continue;
        }
        // 往前找最近的可开 run
        for open_idx in (0..close_idx).rev() {
            if consumed[open_idx] {
                continue;
            }
            let (open_ch, open_len, open_can_open, open_can_close) = match atoms[open_idx] {
                Atom::Delim {
                    ch,
                    len,
                    can_open,
                    can_close,
                } => (ch, len, can_open, can_close),
                Atom::Text(_) => continue,
            };
            if open_ch != close_ch || !open_can_open {
                continue;
            }
            // CommonMark 的「三一律」：两侧长度之和是 3 的倍数、且各自不都是 3 的倍数时
            // 不能配对（`*foo**bar*` 那类歧义的消解规则）。`~` 不在其中。
            if close_ch != '~'
                && (close_can_open || open_can_close)
                && (open_len + close_len) % 3 == 0
                && !(open_len % 3 == 0 && close_len % 3 == 0)
            {
                continue;
            }
            consumed[open_idx] = true;
            consumed[close_idx] = true;
            break;
        }
    }
    let mut out = String::new();
    for (idx, atom) in atoms.iter().enumerate() {
        match atom {
            Atom::Text(s) => out.push_str(s),
            Atom::Delim { ch, len, .. } => {
                if !consumed[idx] {
                    for _ in 0..*len {
                        out.push(*ch);
                    }
                }
            }
        }
    }
    out
}

/// 解析 `[text](url)` / `[text](<url> "title")` / `[text][ref]`，返回（内文, 下一位置）。
fn parse_link(chars: &[char], at: usize, depth: u8) -> Option<(String, usize)> {
    debug_assert_eq!(chars[at], '[');
    let close = match_bracket(chars, at)?;
    let inner: String = chars[at + 1..close].iter().collect();
    let text = if depth >= MAX_NEST {
        inner
    } else {
        strip_inline(&inner, depth + 1)
    };
    let after = close + 1;
    match chars.get(after) {
        // 行内链接：跳过 (…) 整段（其中可能有括号，按配对算）
        Some('(') => {
            let end = match_paren(chars, after)?;
            Some((text, end + 1))
        }
        // 引用式链接：跳过 [ref]（空 [] 也算）
        Some('[') => {
            let end = match_bracket(chars, after)?;
            Some((text, end + 1))
        }
        _ => None,
    }
}

/// 从 `at`（必须是 `[`）找到配对的 `]`，跳过转义与嵌套。
fn match_bracket(chars: &[char], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = at;
    while i < chars.len() {
        match chars[i] {
            '\\' if chars.get(i + 1).is_some_and(|c| is_ascii_punct(*c)) => {
                i += 2;
                continue;
            }
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 从 `at`（必须是 `(`）找到配对的 `)`。
fn match_paren(chars: &[char], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = at;
    while i < chars.len() {
        match chars[i] {
            '\\' if chars.get(i + 1).is_some_and(|c| is_ascii_punct(*c)) => {
                i += 2;
                continue;
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// `<…>` 的两种形态：
/// - 自动链接 `<https://x>` → 文本就是里面的 URL（不能当标签删掉）；
/// - 行内 HTML 标签 → 删掉（`<br>` 一族换成一个空格，它渲染出来就是断行）。
fn parse_angle(chars: &[char], at: usize) -> Option<(String, usize)> {
    let end = chars[at + 1..].iter().position(|&c| c == '>')? + at + 1;
    let inner: String = chars[at + 1..end].iter().collect();
    if inner.is_empty() {
        return None;
    }
    // 自动链接：不含空白、含 `:`、不以 `/` 打头（`</strong>` 是闭合标签）
    if !inner.contains(is_ws) && inner.contains(':') && !inner.starts_with('/') {
        return Some((inner, end + 1));
    }
    let is_tag = inner.starts_with('/') || inner.starts_with('!') || is_tag_name_start(&inner);
    if !is_tag {
        return None;
    }
    let name: String = inner
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    // 断行类标签渲染出来确实有分隔作用，用一个空格代替；其余标签直接去掉
    let repl = if matches!(name.to_ascii_lowercase().as_str(), "br" | "p" | "div") {
        " "
    } else {
        ""
    };
    Some((repl.to_string(), end + 1))
}

fn is_tag_name_start(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

/// HTML 实体：`&amp;` / `&#65;` / `&#x41;`。只覆盖常用具名实体 + 全部数字实体。
fn parse_entity(chars: &[char], at: usize) -> Option<(String, usize)> {
    let rel = chars[at + 1..].iter().take(32).position(|&c| c == ';')?;
    let end = at + 1 + rel;
    let body: String = chars[at + 1..end].iter().collect();
    let decoded = if let Some(num) = body.strip_prefix('#') {
        let cp = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse::<u32>().ok()?,
        };
        char::from_u32(cp)?.to_string()
    } else {
        match body.as_str() {
            "amp" => "&".to_string(),
            "lt" => "<".to_string(),
            "gt" => ">".to_string(),
            "quot" => "\"".to_string(),
            "apos" => "'".to_string(),
            "nbsp" => " ".to_string(),
            "hellip" => "…".to_string(),
            "mdash" => "—".to_string(),
            "ndash" => "–".to_string(),
            "copy" => "©".to_string(),
            "reg" => "®".to_string(),
            "trade" => "™".to_string(),
            _ => return None,
        }
    };
    Some((decoded, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 转义（默认口径）----

    #[test]
    fn 转义还原_只处理标点前的反斜杠() {
        assert_eq!(unescape(r"a\|b"), "a|b");
        assert_eq!(unescape(r"\*not emph\*"), "*not emph*");
        assert_eq!(unescape(r"\_"), "_");
        assert_eq!(unescape(r"\\"), "\\");
        // 非标点前的反斜杠是字面反斜杠（GFM：`\a` 渲染成 `\a`）
        assert_eq!(unescape(r"\a"), r"\a");
        assert_eq!(unescape(r"C:\dir"), r"C:\dir");
    }

    #[test]
    fn 转义还原_默认口径保留标记与代码段定界符() {
        assert_eq!(unescape(r"**bold**"), "**bold**");
        assert_eq!(unescape(r"`code`"), "`code`");
        assert_eq!(unescape("[a](b)"), "[a](b)");
    }

    #[test]
    fn 代码段内部不做转义_但管道转义已在前处理里还原() {
        // GFM 示例 200：`\|` 在代码段里也是 `|`
        assert_eq!(unescape(r"`\|`"), "`|`");
        // 代码段里的 `\*` 保持字面（行内解析不进去）
        assert_eq!(unescape(r"`\*`"), r"`\*`");
        assert_eq!(unescape(r"`a\b`"), r"`a\b`");
        // 默认口径不得改掉代码段内部的首尾空格（只有 --plain 渲染才按 CommonMark 去 padding）
        assert_eq!(unescape("` a `"), "` a `");
        assert_eq!(strip("` a `"), "a");
        assert_eq!(unescape("`  a  `"), "`  a  `");
    }

    #[test]
    fn 双反斜杠后跟管道_按参照实现先并后转义() {
        // cmark-gfm 的 unescape_pipes 把 `\\|` 变成 `\|`，行内解析再还原成 `|`
        assert_eq!(unescape(r"\\|"), "|");
        assert_eq!(unescape(r"\\"), "\\");
    }

    #[test]
    fn 不成段的孤立反引号按字面保留() {
        assert_eq!(unescape("`abc"), "`abc");
        assert_eq!(unescape("a`b"), "a`b");
        // 开段 2 个、闭段只有 1 个 ⇒ 不成段，整段按字面保留
        assert_eq!(unescape("``a`b``"), "``a`b``");
    }

    #[test]
    fn 双反引号代码段的两端定界符都保留() {
        assert_eq!(unescape("``a`b``"), "``a`b``");
        assert_eq!(unescape("``a b``"), "``a b``");
    }

    // ---- 渲染文本（--plain）----

    #[test]
    fn 剥掉成对强调标记() {
        assert_eq!(strip("**bold**"), "bold");
        assert_eq!(strip("_it_"), "it");
        assert_eq!(strip("__bold__"), "bold");
        assert_eq!(strip("~~gone~~"), "gone");
        assert_eq!(strip("***both***"), "both");
        assert_eq!(strip("a **b** c"), "a b c");
    }

    #[test]
    fn 落单的标记字符原样保留() {
        assert_eq!(strip("2 * 3 * 4"), "2 * 3 * 4");
        assert_eq!(strip("snake_case_name"), "snake_case_name");
        assert_eq!(strip("a * b"), "a * b");
        assert_eq!(strip("H*"), "H*");
        assert_eq!(strip("**unclosed"), "**unclosed");
    }

    #[test]
    fn 被转义的标记不参与配对() {
        assert_eq!(strip(r"\*x\*"), "*x*");
        assert_eq!(strip(r"a \_b\_ c"), "a _b_ c");
        assert_eq!(strip(r"\**x**"), "*x");
    }

    #[test]
    fn 代码段的标记与反引号都去掉() {
        assert_eq!(strip("`code`"), "code");
        assert_eq!(strip("use `*` here"), "use * here");
        assert_eq!(strip("``a`b``"), "a`b");
        // 代码段里的 `\*` 不做转义还原（行内解析不进去）
        assert_eq!(strip(r"`\*`"), r"\*");
    }

    #[test]
    fn 链接只留内文() {
        assert_eq!(strip("[text](http://x/y)"), "text");
        assert_eq!(strip("[**b**](u)"), "b");
        assert_eq!(strip("![alt](img.png)"), "alt");
        assert_eq!(strip("[a][ref]"), "a");
        assert_eq!(strip("[a][]"), "a");
        // 不是链接的方括号原样保留
        assert_eq!(strip("[not a link]"), "[not a link]");
        assert_eq!(strip(r"\[literal\]"), "[literal]");
    }

    #[test]
    fn 自动链接保留_url_行内标签删掉() {
        assert_eq!(strip("<https://x>"), "https://x");
        assert_eq!(strip("<strong>hello</strong>"), "hello");
        assert_eq!(strip("ok <br> sure"), "ok   sure");
        // 不像标签的尖括号原样保留（`a < b` 不能在剥标记时被吃掉）
        assert_eq!(strip("a < b > c"), "a < b > c");
    }

    #[test]
    fn 实体解码() {
        assert_eq!(strip("a &amp; b"), "a & b");
        assert_eq!(strip("&lt;tag&gt;"), "<tag>");
        assert_eq!(strip("&#65;&#x42;"), "AB");
        // 不认识的实体原样保留
        assert_eq!(strip("&unknown;"), "&unknown;");
    }

    #[test]
    fn 嵌套链接不会爆栈() {
        let deep = format!("{}x{}", "[".repeat(2000), "](u)".repeat(2000));
        let out = strip(&deep);
        assert!(out.contains('x'), "{out}");
    }

    #[test]
    fn 中文邻近的强调也能剥掉() {
        assert_eq!(strip("中文**加粗**中文"), "中文加粗中文");
        assert_eq!(strip("前后*emphasis*紧跟"), "前后emphasis紧跟");
    }
}
