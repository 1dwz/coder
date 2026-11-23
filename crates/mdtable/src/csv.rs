//! RFC 4180 记录写出。
//!
//! 只做一件事：把一个记录的各个字段拼成一行。规范要点（RFC 4180 §2）：
//! - 字段含分隔符、双引号、CR 或 LF 时**必须**整体加双引号；
//! - 字段内的双引号写成两个双引号；
//! - 记录之间用 CRLF 分隔（本工具的默认值，可用 `--eol lf` 改成 LF）。
//!
//! 有意**不**做的两件事，理由写在下面各自的注释里：不加 BOM（那是 `--bom` 的事）、
//! 不对「看起来像数字」的字段做任何加工（CSV 没有类型，加工只会让 round-trip 失真）。

/// 一个字段是否需要加引号。
fn needs_quote(field: &str, delimiter: u8) -> bool {
    if field
        .bytes()
        .any(|b| b == delimiter || b == b'"' || b == b'\r' || b == b'\n')
    {
        return true;
    }
    // 首尾空白也加引号：多数 CSV 读取器会 trim 未加引号的字段，
    // 不加引号的 ` a` 读回来就变成 `a`，round-trip 失真且没人会注意。
    // 只判首尾——中间的空白（`a b`）不需要引号，加了一堆没必要的引号会让人以为数据脏。
    field.starts_with([' ', '\t']) || field.ends_with([' ', '\t'])
}

/// 单个字段的编码。
pub fn field(raw: &str, delimiter: u8) -> String {
    if !needs_quote(raw, delimiter) {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for c in raw.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// 一条记录（不含行尾）。
pub fn record(fields: &[String], delimiter: u8, eol: &str) -> String {
    let delim = delimiter as char;
    let mut out = String::new();
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(delim);
        }
        out.push_str(&field(f, delimiter));
    }
    out.push_str(eol);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 需要引号的情形都加上() {
        assert_eq!(field("plain", b','), "plain");
        assert_eq!(field("a,b", b','), "\"a,b\"");
        assert_eq!(field("say \"hi\"", b','), "\"say \"\"hi\"\"\"");
        assert_eq!(field("a\nb", b','), "\"a\nb\"");
        assert_eq!(field("a\rb", b','), "\"a\rb\"");
        // 分隔符换了以后，逗号不再是分隔符——不必加引号，但引号与换行仍要加
        assert_eq!(field("a,b", b';'), "a,b");
        assert_eq!(field("a;b", b';'), "\"a;b\"");
    }

    #[test]
    fn 首尾空白也加引号_否则读取器会_trim_掉() {
        assert_eq!(field(" a", b','), "\" a\"");
        assert_eq!(field("a\t", b','), "\"a\t\"");
        assert_eq!(field("a b", b','), "a b");
    }

    #[test]
    fn 记录按顺序拼接并带行尾() {
        let rec = record(&["a".into(), "b,c".into(), "".into()], b',', "\r\n");
        assert_eq!(rec, "a,\"b,c\",\r\n");
    }
}
