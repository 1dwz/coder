//! Markdown frontmatter 解析（`---` 分隔的键值头）。
//!
//! 「用户可编辑的 Markdown 定义文件」用这套格式：技能（`SKILL.md`）。
//! 此前它与其它定义文件各写一份解析器，且**只有其中一份处理了换行与字符边界**，
//! 技能这份则用 `t == "---"` 逐行扫描——两份对「frontmatter 在哪里结束」的判定并不一致
//! （行内 `---` 的处理、`\r\n` 的行尾裁剪）。
//!
//! 这两处不一致是会出事的：旧解析器的注释里明确记录了**线上事故**——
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
/// 支持两种形态：
/// - **单行标量**（`key: 值`）—— 绝大多数定义文件的写法；
/// - **块标量**（`key: >` / `>-` / `|` / `|-` 加缩进续行）——YAML 的多行写法，
///   模型写长描述时会随手用它。
///
/// 为何必须支持块标量：不支持时返回的是字面量 `>`，描述就变 `- 某技能: >`——
/// 实际内容全部丢失且**没有任何报错**（2026-11 实测本机三个技能命中此缺陷）。
///
/// `-` / `+` 后缀只影响块尾空白，而 [`clean`] 与 [`join_block`] 本就会去掉
/// 两端空白，因此三档不必区分处理。
pub fn value(head: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    let lines: Vec<&str> = head.lines().collect();
    let at = lines.iter().position(|l| l.trim().starts_with(&prefix))?;
    let raw = lines[at]
        .trim()
        .strip_prefix(prefix.as_str())
        .unwrap_or("")
        .trim();
    match raw {
        ">" | ">-" | ">+" => Some(join_block(&lines[at + 1..], true)),
        "|" | "|-" | "|+" => Some(join_block(&lines[at + 1..], false)),
        // 块标量后面还跟着内容（`description: > 草稿`）不是合法 YAML，按单行处理：
        // 宁可把用户写的字显示出来，也不猜他想干什么。
        _ => Some(clean(raw)),
    }
}

/// 拼接块标量的续行。
///
/// 只收**空行或以空白开头**的行（YAML 的缩进规则），碰到第一个顶格非空行就停——
/// 那是下一个键。`fold` 为真对应 `>`（换行折成空格），为假对应 `|`（保留换行）。
///
/// 没有续行时返回空串：`description: >` 后面什么都不写 = 没有描述，
/// 不是「描述就是 `>`」。
fn join_block(rest: &[&str], fold: bool) -> String {
    let mut out: Vec<&str> = Vec::new();
    for l in rest {
        if l.trim().is_empty() {
            out.push("");
        } else if l.starts_with(|c: char| c.is_whitespace()) {
            out.push(l.trim());
        } else {
            break;
        }
    }
    while out.last().is_some_and(|s| s.is_empty()) {
        out.pop();
    }
    if fold {
        // `>` 把换行折成空格；段落分隔（空行）折完会留下连续空格，押成一个。
        out.join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        // `|` 是字面块：换行有含义（多行描述），**不得**折叠。
        out.join("\n").trim_end().to_string()
    }
}

/// 去空白 + 去两端成对引号（`"x"` / `'x'` → `x`）。
fn clean(v: &str) -> String {
    v.trim().trim_matches('"').trim_matches('\'').to_string()
}

#[cfg(test)]
mod tests;

/// 文件名去扩展名（`a.b.md` → `a.b`）。
///
/// 规则与记忆都拿它当「frontmatter 缺 `name` 时的回退名」——两处曾各持一份逐字相同的
/// 实现，其中一处改了判定、另一处没改的话，同一份文件在规则清单与记忆清单里会显示成
/// 两个不同的名字。
pub fn file_stem(file_name: &str) -> String {
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => file_name.to_string(),
    }
}
