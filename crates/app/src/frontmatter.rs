//! Markdown frontmatter 解析（`---` 分隔的键值头）。
//!
//! 三种「用户可编辑的 Markdown 定义文件」都用同一套格式：技能（`SKILL.md`）、
//! 子代理（`.coder/agents/*.md`，及全局 `agents/`）。此前各自写了一份解析器，
//! 且**只有子代理那份处理了换行与字符边界**，技能那份则用 `t == "---"` 逐行扫描——
//! 两份对「frontmatter 在哪里结束」的判定并不一致（行内 `---` 的处理、`\r\n` 的行尾裁剪）。
//!
//! 这两处不一致是会出事的：子代理解析器的注释里明确记录了**线上事故**——
//! 用 `find("\n---")` + 固定偏移 4 会把 `\n---中` 这类行内 `---` 当成结束符，
//! 偏移落在多字节字符内部导致切片 panic（"start/end of range should be a character
//! boundary"），整个任务被强杀。把边界判定收敛到唯一实现，可避免第三个解析器再次踩坑。

/// frontmatter 与正文的切分结果。
pub struct Frontmatter<'a> {
    /// frontmatter 区段（不含两端的 `---` 行）；无 frontmatter 时为空。
    pub head: &'a str,
    /// 正文（frontmatter 之后的部分）；无 frontmatter 时是整个 `text`。
    pub body: &'a str,
}

/// 在 `after_open`（已剥掉开头 `---` 与其后换行的正文）中找 frontmatter 结束分隔行。
///
/// 返回 `(frontmatter_end, body_start)`，两个下标**保证落在字符边界上**（全部由
/// `str::find` 的返回值推导，不做任何手写算术偏移）。
///
/// 判定规则：某行 trim 后恰为 `---` 才算结束分隔行。因此正文里行内出现的 `---`
/// （如 `name: a---中`）不再被误判，也不会切出非字符边界的下标。
pub(crate) fn find_end(after_open: &str) -> Option<(usize, usize)> {
    let mut line_start = 0usize;
    while line_start <= after_open.len() {
        let rest = &after_open[line_start..];
        let line_end = match rest.find('\n') {
            Some(i) => line_start + i,
            None => after_open.len(),
        };
        if after_open[line_start..line_end].trim() == "---" {
            // 跳过该行及其换行：`line_end` 指向 `\n`（或字符串末尾）。
            let body_start = if line_end < after_open.len() {
                line_end + 1 // '\n' 是 ASCII，+1 必为字符边界
            } else {
                line_end
            };
            return Some((line_start, body_start));
        }
        if line_end >= after_open.len() {
            return None;
        }
        line_start = line_end + 1;
    }
    None
}

/// 把 `text` 切成 frontmatter 与正文。
///
/// - 文件不以 `---` 开头 → `head` 为空、`body` 为整个 `text`（保持原样，不 trim）。
/// - 有开头但找不到结束分隔行 → `head` 为开头之后的全部内容、`body` 为空
///   （与历史行为一致：当作「只有头没有正文」）。
pub fn split(text: &str) -> Frontmatter<'_> {
    let trimmed = text.trim_start();
    if !trimmed.starts_with("---") {
        return Frontmatter {
            head: "",
            body: text,
        };
    }
    // `"---"` 与 `"\r"` / `"\n"` 均为 ASCII，`starts_with` / `strip_prefix` 走的是
    // 前缀匹配，切出的位置必落在字符边界上，故这三行的切片安全。
    let after_open = &trimmed[3..];
    let after_open = after_open.strip_prefix('\r').unwrap_or(after_open);
    let after_open = after_open.strip_prefix('\n').unwrap_or(after_open);
    match find_end(after_open) {
        Some((head_end, body_start)) => Frontmatter {
            head: &after_open[..head_end],
            body: &after_open[body_start..],
        },
        None => Frontmatter {
            head: after_open,
            body: "",
        },
    }
}

/// 取 frontmatter 中某个键的字符串值（去空白、去两端成对引号）。
///
/// 只做**前缀匹配 + trim**，不是完整 YAML：本项目的定义文件只用「单行标量」这一子集，
/// 引入 YAML 依赖得不偿失。
pub fn value(head: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    head.lines()
        .find_map(|line| line.trim().strip_prefix(prefix.as_str()))
        .map(clean)
}

/// 取 frontmatter 中某个键的列表值（`[a, b]` 或 `a, b` 形式，去引号、丢空项）。
pub fn list(head: &str, key: &str) -> Vec<String> {
    let Some(raw) = value(head, key) else {
        return Vec::new();
    };
    raw.trim_matches('[')
        .trim_matches(']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 去空白 + 去两端成对引号（`"x"` / `'x'` → `x`）。
fn clean(v: &str) -> String {
    v.trim().trim_matches('"').trim_matches('\'').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 无frontmatter时正文原样() {
        let f = split("# 标题\n正文");
        assert_eq!(f.head, "");
        assert_eq!(f.body, "# 标题\n正文");
    }

    #[test]
    fn 切出头部与正文() {
        let f = split("---\nname: a\ndescription: d\n---\n正文");
        assert_eq!(f.head.trim_end(), "name: a\ndescription: d");
        assert_eq!(f.body, "正文");
    }

    /// 回归：行内出现的 `---` 不得被当成结束分隔行。
    ///
    /// 旧实现用 `find("\n---")` + 固定偏移 4，会把 `a---中` 切断在汉字中间并 panic
    /// （线上事故，见 `agent-iterations-and-终止取证.md`）。
    #[test]
    fn 行内三个连字符不是结束符() {
        let f = split("---\nname: a---中\n---\nbody");
        assert_eq!(f.head.trim_end(), "name: a---中");
        assert_eq!(f.body, "body");
    }

    /// CRLF 文件：`---\r\n` 开头与 `\r\n---\r\n` 结束都必须识别。
    #[test]
    fn 支持crlf() {
        let f = split("---\r\nname: a\r\n---\r\nbody");
        assert_eq!(f.head.trim(), "name: a");
        assert_eq!(f.body, "body");
    }

    /// 只有开头没有结束：按「全是头、无正文」处理，且不得 panic。
    #[test]
    fn 未闭合不panic() {
        let f = split("---\nname: a\nbody 但没有结束分隔");
        assert!(f.head.contains("name: a"));
        assert_eq!(f.body, "");
    }

    #[test]
    fn 取值去引号() {
        let f = split("---\nname: \"my-skill\"\ndescription: '中文 描述'\n---\n");
        assert_eq!(value(f.head, "name").as_deref(), Some("my-skill"));
        assert_eq!(value(f.head, "description").as_deref(), Some("中文 描述"));
        assert_eq!(value(f.head, "missing"), None);
    }

    #[test]
    fn 取列表含中括号与空项() {
        let f = split("---\ntools: [a, \"b\", , c]\n---\n");
        assert_eq!(list(f.head, "tools"), vec!["a", "b", "c"]);
        assert!(list(f.head, "nope").is_empty());
    }
}
