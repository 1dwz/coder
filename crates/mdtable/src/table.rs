//! GFM 表格解析：行切分、分隔行判定、表格边界与多表收集。
//!
//! 语法以 GitHub Flavored Markdown 的 Tables 扩展为准（规范：
//! <https://github.github.com/gfm/#tables-extension->，参照实现 `cmark-gfm` 的
//! `extensions/table.c`）。下面每条判据后面都注了它对应规范/参照实现的哪一处，
//! 改动前先读那一处——这里的坑几乎全是「看着像表格、其实不是」。
//!
//! 四条最容易被写错的规范：
//! 1. **表头行与分隔行的单元格数必须相等**，否则根本不构成表格（示例 203）。
//! 2. **正文行可以少（补空单元格）也可以多（多余的被丢弃）**（示例 204）。
//! 3. 表格在**第一个空行或另一个块级结构的起点**处结束（示例 201/202）——
//!    因此「一行里没有管道」不等于表格结束：没有管道的行照样是一个单单元格的行。
//! 4. 围栏代码块（```` ``` ```` / `~~~`）里的内容是字面量，**里面的表格不是表格**。
//!    这条在真实文档里最常被抓到：说明文档里放一张示例表格，转出来就凭空多一张表。

/// 一列的对齐方式（分隔行里的冒号位置）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

impl Align {
    /// 给 `--list` 用的短标签。
    pub fn as_str(self) -> &'static str {
        match self {
            Align::None => "none",
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
        }
    }

    /// 分隔行单元格语法：若干 `-`，两端各可有**一个**冒号（`:-:`, `:--`, `--:`, `---`）。
    fn from_delim_cell(cell: &str) -> Option<Align> {
        let left = cell.starts_with(':');
        let right = cell.len() > usize::from(left) && cell.ends_with(':');
        let mut core = cell;
        if left {
            core = &core[1..];
        }
        if right {
            core = &core[..core.len() - 1];
        }
        // 剥完还必须是纯 `-`：`::` / `:-::` 这类要拒掉（`scan_table_start` 的同一判据）
        if core.is_empty() || !core.bytes().all(|b| b == b'-') {
            return None;
        }
        Some(match (left, right) {
            (true, true) => Align::Center,
            (true, false) => Align::Left,
            (false, true) => Align::Right,
            (false, false) => Align::None,
        })
    }
}

/// 一张表。`start_line` 是**表头行**在输入里的行号（1 起），用来给 `--list` 定位。
pub struct Table {
    pub start_line: usize,
    pub header: Vec<String>,
    pub align: Vec<Align>,
    pub rows: Vec<Vec<String>>,
}

/// 从整份文本里按文档顺序收集全部表格。
pub fn parse_tables(text: &str) -> Vec<Table> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let fenced = fenced_lines(&lines);
    let mut out = Vec::new();
    let mut i = 1usize; // 至少要有一行表头在它前面
    while i < lines.len() {
        // 围栏代码块内部（含开闭围栏本身）一律不看
        if fenced[i] || fenced[i - 1] {
            i += 1;
            continue;
        }
        let Some(align) = delimiter_aligns(lines[i]) else {
            i += 1;
            continue;
        };
        // 表头 = 紧邻的上一行，且必须是个像样的行（不是块级结构、缩进合法），
        // 单元格数还要与分隔行相等——否则这不是表格，继续往后找。
        let header_line = lines[i - 1];
        let header = split_row(header_line);
        if !row_shaped(header_line) || header.len() != align.len() {
            i += 1;
            continue;
        }

        // 正文：一直吃到第一个不是表格行的行（空行 / 块级结构 / 缩进 ≥4 / 围栏）。
        let mut rows = Vec::new();
        let mut j = i + 1;
        while j < lines.len() && !fenced[j] && row_shaped(lines[j]) {
            let mut cells = split_row(lines[j]);
            if cells.is_empty() {
                break;
            }
            // 少了补空、多了丢弃（示例 204）
            cells.resize(align.len(), String::new());
            rows.push(cells);
            j += 1;
        }

        out.push(Table {
            // 分隔行在 0 基下标 i 处 ⇒ 表头在 i-1 ⇒ 1 基行号正是 i
            start_line: i,
            header,
            align,
            rows,
        });
        // 跳过整张表：`i = j` 既避免把正文行当成下一张表的表头，也不会漏掉 `j`
        // 那一行（它可能是下一张表的表头）。
        i = j.max(i + 1);
    }
    out
}

/// 标记哪些行位于围栏代码块内部（含开闭围栏本身）。
///
/// 为什么必须有：文档里用围栏块放「示例表格」是常态，不排除就会把示例当成真表。
/// 判定按 CommonMark：开围栏 ≤3 空格缩进 + ≥3 个 `` ` `` 或 `~`（反引号围栏的 info
/// string 里不得再有反引号）；闭围栏是**同一字符**且长度不小于开围栏、其后只有空白。
fn fenced_lines(lines: &[&str]) -> Vec<bool> {
    let mut inside = vec![false; lines.len()];
    let mut open: Option<(u8, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        if indentation(line) >= 4 && open.is_none() {
            continue; // 缩进代码块不是围栏；它自己由 row_shaped 的缩进判据挡掉
        }
        let t = line.trim_start_matches([' ', '\t']);
        let b = t.as_bytes();
        let ch = b.first().copied();
        let run = b.iter().take_while(|&&c| Some(c) == ch).count();
        match open {
            Some((oc, olen)) => {
                inside[i] = true;
                if ch == Some(oc) && run >= olen && t[run..].trim().is_empty() {
                    open = None;
                }
            }
            None => {
                let is_fence = matches!(ch, Some(b'`') | Some(b'~')) && run >= 3;
                // 反引号围栏的 info string 不能含反引号（否则那是行内代码，不是围栏）
                let ok = is_fence && !(ch == Some(b'`') && t[run..].contains('`'));
                if ok {
                    open = Some((ch.unwrap(), run));
                    inside[i] = true;
                }
            }
        }
    }
    inside
}

/// 该行是分隔行时返回各列对齐，否则 `None`。
pub fn delimiter_aligns(line: &str) -> Option<Vec<Align>> {
    if indentation(line) >= 4 {
        return None;
    }
    let t = line.trim_matches([' ', '\t']);
    if t.is_empty() {
        return None;
    }
    // setext 标题优先于表格：`abc` 后面紧跟 `---` 是 h2，不是单列表格。
    if is_setext_underline(t) {
        return None;
    }
    // 分隔行只可能由这五种字节组成（`scan_table_start` 的字符集），其余一律不是分隔行；
    // 这一条同时负责在长文档里快速否掉绝大多数行。
    if !t
        .bytes()
        .all(|b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t'))
    {
        return None;
    }
    let cells = split_row(t);
    if cells.is_empty() {
        return None;
    }
    cells.iter().map(|c| Align::from_delim_cell(c)).collect()
}

/// 把一行切成单元格：转义保持原样（交给 [`crate::markup`]），两端空白去掉。
///
/// 切分规则（与 `row_from_string` + `scan_table_cell` 一致）：
/// - 前导 `|` 可有可无；末尾 `|` 之后不再产生单元格（`| a | b |` 是 2 格，不是 3 格）。
/// - 相邻两个 `|` 之间是**一个空单元格**（`| d || e |` 是 3 格，中间那格为空）。
/// - `\|` 不切分。反斜杠一律「吃掉下一个字符」——切分阶段多保留一个字节不影响结果，
///   反斜杠的语义留给 [`crate::markup`]（它只对 ASCII 标点生效）。
pub fn split_row(line: &str) -> Vec<String> {
    let s = line.trim_end_matches([' ', '\t']);
    let mut chars = s.chars().peekable();

    // 前导空白 + 可选的前导管道
    while matches!(chars.peek(), Some(' ') | Some('\t')) {
        chars.next();
    }
    if chars.peek() == Some(&'|') {
        chars.next();
    }

    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut pending_pipe = false; // 上一个字符是分隔符 ⇒ 行尾那个空段不算单元格
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                pending_pipe = false;
                cur.push('\\');
                if let Some(&n) = chars.peek() {
                    cur.push(n);
                    chars.next();
                }
            }
            '|' => {
                cells.push(trim_cell(&cur));
                cur.clear();
                pending_pipe = true;
            }
            _ => {
                pending_pipe = false;
                cur.push(c);
            }
        }
    }
    if !pending_pipe && (!cells.is_empty() || !trim_cell(&cur).is_empty()) {
        cells.push(trim_cell(&cur));
    }
    cells
}

/// 单元格两端只去空格与制表符：GFM 说的是「管道与内容之间的空格」，
/// 顺手把全角空格也吃掉会让 `| 　x　 |` 这种内容静默变形。
fn trim_cell(s: &str) -> String {
    s.trim_matches([' ', '\t']).to_string()
}

/// 该行能否作为表格的一行（表头或正文）。空行、缩进 ≥4 的行、以及块级结构的起点都不行。
fn row_shaped(line: &str) -> bool {
    let t = line.trim_matches([' ', '\t']);
    if t.is_empty() {
        return false;
    }
    if indentation(line) >= 4 {
        return false;
    }
    if split_row(line).is_empty() {
        return false;
    }
    // 以管道开头就没有歧义：块级结构没有一个以 `|` 打头。其余形态要让位给块级结构——
    // cmark 的内置块级开块先于扩展尝试，所以 `> bar` / `- x` / `# h` / ```` ``` ```` 都会
    // 结束表格（示例 201 的 `> bar` 就是这个原因）。
    if t.starts_with('|') {
        return true;
    }
    !is_block_start(t)
}

/// 前导缩进宽度（宽度达到 4 即视为代码块）：空格记 1，制表符记 4（cmark 的 tab 展开口径）。
fn indentation(line: &str) -> usize {
    let mut w = 0;
    for c in line.chars() {
        match c {
            ' ' => w += 1,
            '\t' => w += 4,
            _ => break,
        }
        if w >= 4 {
            break;
        }
    }
    w
}

/// setext 标题的下划线：只由 `=` 只或由 `-` 组成（可带尾部空白）。
fn is_setext_underline(t: &str) -> bool {
    let body = t.trim_end_matches([' ', '\t']);
    let mut it = body.chars();
    let Some(first) = it.next() else {
        return false;
    };
    if first != '=' && first != '-' {
        return false;
    }
    body.chars().all(|c| c == first)
}

/// 是否是某个块级结构的起点（表格应当在此结束）。
///
/// 有意只覆盖**常见且判定确定**的那些：宁可多留一行在表格里，也不要因为误判把一个
/// 正常的单元格当成分块边界——后者会让整张表后半截消失，而前者只是多出一行。
fn is_block_start(t: &str) -> bool {
    let b = t.as_bytes();
    // 引用块 `>`
    if b.first() == Some(&b'>') {
        return true;
    }
    // ATX 标题 `#`..`######`（后面必须是空白或行尾，`#tag` 不是标题）
    let hashes = b.iter().take_while(|&&c| c == b'#').count();
    if (1..=6).contains(&hashes) && matches!(b.get(hashes), None | Some(b' ') | Some(b'\t')) {
        return true;
    }
    // 围栏代码块 ``` / ~~~
    for fence in *b"`~" {
        let n = b.iter().take_while(|&&c| c == fence).count();
        if n >= 3 {
            return true;
        }
    }
    // 分隔线（thematic break）：`---` `***` `___`（≥3，中间只允许空白）
    for mark in *b"-*_" {
        let mut cnt = 0;
        let mut only = true;
        for &c in b {
            if c == mark {
                cnt += 1;
            } else if c != b' ' && c != b'\t' {
                only = false;
                break;
            }
        }
        if only && cnt >= 3 {
            return true;
        }
    }
    // 列表项：`-`/`+`/`*` 后跟空白或行尾；数字 + `.`/`)` 后跟空白或行尾
    if matches!(b.first(), Some(b'-') | Some(b'+') | Some(b'*'))
        && matches!(b.get(1), None | Some(b' ') | Some(b'\t'))
    {
        return true;
    }
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if (1..=9).contains(&digits)
        && matches!(b.get(digits), Some(b'.') | Some(b')'))
        && matches!(b.get(digits + 1), None | Some(b' ') | Some(b'\t'))
    {
        return true;
    }
    // HTML 块：注释 / 处理指令 / 声明，或**已知块级标签名**的开闭标签。
    // 只认白名单里的标签名，避免把单元格内容里的 `<br>` `<strong>` 误判成 HTML 块。
    if t.starts_with("<!--") || t.starts_with("<?") || t.starts_with("<!") {
        return true;
    }
    if let Some(rest) = t.strip_prefix('<') {
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if HTML_BLOCK_TAGS.contains(&name.to_ascii_lowercase().as_str()) {
            return true;
        }
    }
    false
}

/// CommonMark 的 HTML 块起始标签白名单（规范 §HTML blocks 的条件 6）。
const HTML_BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "base",
    "basefont",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "html",
    "iframe",
    "legend",
    "li",
    "link",
    "main",
    "menu",
    "menuitem",
    "nav",
    "noframes",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "section",
    "source",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
];

#[cfg(test)]
mod tests;
