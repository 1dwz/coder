//! 表格解析的行为锁定。每条用例都对应一条规范判据，注释里写了它的出处。

use super::*;

/// 只返回第一张表的简便取用（多数用例只关心一张）。
fn one(text: &str) -> Table {
    let mut t = parse_tables(text);
    assert!(!t.is_empty(), "应当解析出表格，输入:\n{text}");
    t.remove(0)
}

/// 把表格压成便于断言的字符串：每行 `a|b`，行之间 `\n`。
fn shape(t: &Table) -> String {
    let mut out = Vec::new();
    out.push(t.header.join("|"));
    for r in &t.rows {
        out.push(r.join("|"));
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// 基本形态
// ---------------------------------------------------------------------------

#[test]
fn 标准表格_带首尾管道() {
    let t = one("| abc | def |\n| --- | --- |\n| ghi | jkl |\n| mno | pqr |\n");
    assert_eq!(shape(&t), "abc|def\nghi|jkl\nmno|pqr");
    // 分隔行在第 2 行 ⇒ 表头在第 1 行；`start_line` 是表头行号
    assert_eq!(t.start_line, 1);
}

#[test]
fn 无首尾管道也能识别() {
    // GFM 示例 199 的形态：`abc | defghi` + `:-: | -----------:`
    let t = one("abc | defghi\n:-: | -----------:\nbar | baz\n");
    assert_eq!(shape(&t), "abc|defghi\nbar|baz");
    assert_eq!(t.align, vec![Align::Center, Align::Right]);
}

#[test]
fn 没有正文行的表格也算() {
    // 规范示例 205：表头 + 分隔行就结束
    let t = one("| abc | def |\n| --- | --- |\n");
    assert_eq!(shape(&t), "abc|def");
    assert!(t.rows.is_empty());
}

#[test]
fn 单个横线也算分隔行() {
    // 规范示例里 `|x|` + `|-|` 是合法表格（GitHub 的写作文档要求 3 个，规范不要求）
    let t = one("|x|\n|-|\n");
    assert_eq!(shape(&t), "x");
    assert_eq!(t.align, vec![Align::None]);
}

// ---------------------------------------------------------------------------
// 对齐
// ---------------------------------------------------------------------------

#[test]
fn 四种对齐() {
    let t = one("aaa | bbb | ccc | ddd\n:-- | :-: | --: | ---\n1 | 2 | 3 | 4\n");
    assert_eq!(
        t.align,
        vec![Align::Left, Align::Center, Align::Right, Align::None]
    );
}

#[test]
fn 分隔行两端空白无关() {
    let t = one("| a | b |\n|  :---   |   ---:  |\n| 1 | 2 |\n");
    assert_eq!(t.align, vec![Align::Left, Align::Right]);
}

#[test]
fn 分隔行里的双冒号不是合法单元格() {
    // `::` 去掉冒号后没有 `-`，整个分隔行不成立
    assert!(delimiter_aligns("| :: | --- |").is_none());
    assert!(delimiter_aligns("| :-:: | --- |").is_none());
    assert!(delimiter_aligns("| :-: |").is_some());
}

#[test]
fn 分隔行里出现字母就不是分隔行() {
    assert!(delimiter_aligns("| -a- | --- |").is_none());
    assert!(delimiter_aligns("| --- | 3 |").is_none());
}

// ---------------------------------------------------------------------------
// 单元格数：表头必须相等，正文可多可少
// ---------------------------------------------------------------------------

#[test]
fn 表头与分隔行单元格数不等则不是表格() {
    // 规范示例 203
    let tables = parse_tables("| abc | def |\n| --- |\n| bar |\n");
    assert!(tables.is_empty(), "表头 2 格 / 分隔行 1 格，不该被识别");
}

#[test]
fn 正文行少于表头时补空单元格() {
    // 规范示例 204
    let t = one("| abc | def |\n| --- | --- |\n| bar |\n| bar | baz | boo |\n");
    assert_eq!(shape(&t), "abc|def\nbar|\nbar|baz");
}

#[test]
fn 正文行里的连续管道产生空单元格() {
    // 「Sequential cells」用例：`| d || e |` 是 3 格，中间为空
    let t = one("| a | b | c |\n| --- | --- | --- |\n| d || e |\n");
    assert_eq!(t.rows[0], vec!["d", "", "e"]);
}

#[test]
fn 空单元格与空表格行() {
    let t = one("| a | b |\n|---|---|\n|   |   |\n");
    assert_eq!(t.rows[0], vec!["", ""]);
}

#[test]
fn 只有表头一条管道也算单列表头() {
    // `| xyz |` + `| --- |`
    let t = one("| xyz |\n| --- |\n");
    assert_eq!(t.header, vec!["xyz"]);
}

// ---------------------------------------------------------------------------
// 边界：什么会结束表格
// ---------------------------------------------------------------------------

#[test]
fn 空行结束表格() {
    let t = one("| a |\n| - |\n| 1 |\n\n| 2 |\n");
    assert_eq!(shape(&t), "a\n1");
}

#[test]
fn 引用块结束表格() {
    // 规范示例 201：`> bar` 另起一个块，表格在这一行之前结束
    let t = one("| abc | def |\n| --- | --- |\n| bar | baz |\n> bar\n");
    assert_eq!(shape(&t), "abc|def\nbar|baz");
}

#[test]
fn 没有管道的行不结束表格_它是一格的行() {
    // 规范示例 202：`bar` 这一行成为「一个单元格」的正文行，后面才是段落
    let t = one("| abc | def |\n| --- | --- |\n| bar | baz |\nbar\n\nbar\n");
    assert_eq!(shape(&t), "abc|def\nbar|baz\nbar|");
}

#[test]
fn 标题行结束表格() {
    let t = one("| a |\n| - |\n| 1 |\n## 标题\n");
    assert_eq!(shape(&t), "a\n1");
}

#[test]
fn 列表项结束表格() {
    for line in ["- item", "+ item", "* item", "1. item", "2) item"] {
        let src = format!("| a |\n| - |\n| 1 |\n{line}\n");
        let t = one(&src);
        assert_eq!(shape(&t), "a\n1", "行 `{line}` 应当结束表格");
    }
}

#[test]
fn 围栏代码块结束表格() {
    let t = one("| a |\n| - |\n| 1 |\n```\ncode\n```\n");
    assert_eq!(shape(&t), "a\n1");
}

#[test]
fn 以管道开头的行即使像块级结构也是表格行() {
    // `| - x |` 以 `|` 打头就没有歧义：它是表格行，不是列表项
    let t = one("| a |\n| - |\n| - x |\n");
    assert_eq!(shape(&t), "a\n- x");
}

#[test]
fn 缩进四空格的行不算表格行() {
    let t = one("| a |\n| - |\n| 1 |\n    缩进\n");
    assert_eq!(shape(&t), "a\n1");
}

// ---------------------------------------------------------------------------
// 表格之前：表头行的合法性
// ---------------------------------------------------------------------------

#[test]
fn 没有表头时不认表格() {
    // 分隔行在文件第一行，它前面没有行
    assert!(parse_tables("| --- | --- |\n| a | b |\n").is_empty());
}

#[test]
fn 行内标记与空白原样保留在单元格里() {
    // 表格解析不管行内语法：`_abc_` / `**bold**` 都原样切出来，剥不剥是 markup 的事
    let t = one("| _abc_ | セン |\n| ----- | ---- |\n| 1. Block elements | |\n");
    assert_eq!(t.header, vec!["_abc_", "セン"]);
    assert_eq!(t.rows[0], vec!["1. Block elements", ""]);
}

#[test]
fn 表格可以紧贴段落没有空行() {
    // 「a table can be recognised when separated from a paragraph of text without an empty line」
    let t = one("123\n456\n| a | b |\n| ---| --- |\nd | e\n");
    assert_eq!(shape(&t), "a|b\nd|e");
    assert_eq!(t.start_line, 3);
}

#[test]
fn setext_标题优先于单列表格() {
    // `abc` + `---` 是 h2；把它当单列表格会凭空吞掉一个标题
    let tables = parse_tables("标题\n---\n正文\n");
    assert!(tables.is_empty(), "`---` 是 setext 下划线，不是表格分隔行");
}

// ---------------------------------------------------------------------------
// 转义
// ---------------------------------------------------------------------------

#[test]
fn 转义管道不切分() {
    let t = one("| a | b |\n| --- | --- |\n| x \\| y | z |\n");
    assert_eq!(t.rows[0], vec![r"x \| y", "z"]);
}

#[test]
fn 转义反斜杠不影响切分() {
    // `\\` 是两个字面反斜杠，紧随其后的 `|` 是分隔符（与 cmark-gfm 的逐字节处理一致）
    let t = one("| a | b |\n| --- | --- |\n| \\\\ | x |\n");
    assert_eq!(t.rows[0], vec![r"\\", "x"]);
}

#[test]
fn 表格内的标记形态按字面切分() {
    let t = one("| a | b |\n| --- | --- |\n|***(a)***|\n");
    assert_eq!(t.rows[0], vec!["***(a)***", ""]);
}

// ---------------------------------------------------------------------------
// 多张表
// ---------------------------------------------------------------------------

#[test]
fn 两张表被正确分开() {
    let src = "| a |\n| - |\n| 1 |\n\n文本\n\n| b | c |\n| - | - |\n| 2 | 3 |\n";
    let tables = parse_tables(src);
    assert_eq!(tables.len(), 2);
    assert_eq!(shape(&tables[0]), "a\n1");
    assert_eq!(shape(&tables[1]), "b|c\n2|3");
    // `start_line` 是**表头**行号（1 起）；表 2 的表头是第 7 行
    assert_eq!(tables[0].start_line, 1);
    assert_eq!(tables[1].start_line, 7);
}

#[test]
fn 第一张表的正文行不会被当成第二张表的表头() {
    // 两张表之间只隔一个空行；表1 的最后一行既不能变成表2 的表头，
    // 也不能让表2 的第一行被跳过。
    let src = "| a |\n| - |\n| 1 |\n\n| b |\n| - |\n| 2 |\n";
    let tables = parse_tables(src);
    assert_eq!(tables.len(), 2);
    assert_eq!(shape(&tables[0]), "a\n1");
    assert_eq!(shape(&tables[1]), "b\n2");
}

#[test]
fn 被拒绝的候选表格后面还能找到真表格() {
    // 第一个「表头 + 分隔行」单元格数不等 → 不是表格；但后面的表要能找到
    let src = "| a | b |\n| --- |\n\n| c |\n| --- |\n| 1 |\n";
    let tables = parse_tables(src);
    assert_eq!(tables.len(), 1);
    assert_eq!(shape(&tables[0]), "c\n1");
}

#[test]
fn 空输入与无表格输入() {
    assert!(parse_tables("").is_empty());
    assert!(parse_tables("只有文字\n\n没有表格\n").is_empty());
}

// ---------------------------------------------------------------------------
// split_row 的直接用例
// ---------------------------------------------------------------------------

#[test]
fn split_row_的边界() {
    assert_eq!(split_row("| a | b |"), vec!["a", "b"]);
    assert_eq!(split_row("a | b"), vec!["a", "b"]);
    assert_eq!(split_row("|a|b|"), vec!["a", "b"]);
    assert_eq!(split_row("| a | b"), vec!["a", "b"]);
    assert_eq!(split_row("|a||b|"), vec!["a", "", "b"]);
    assert_eq!(split_row("||"), vec![""]);
    assert_eq!(split_row("|"), Vec::<String>::new());
    assert_eq!(split_row(""), Vec::<String>::new());
    assert_eq!(split_row("   "), Vec::<String>::new());
    assert_eq!(split_row("|   |"), vec![""]);
    // 行尾空白不属于最后一个单元格
    assert_eq!(split_row("| a | b |   "), vec!["a", "b"]);
}
