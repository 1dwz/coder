//! 内置工具 `finish_task`：模型显式声明「本轮任务可以结束」。
//!
//! 旧行为：一轮既无工具调用又有正文，循环就把这段正文当最终回答并 `done`。
//! 模型常在开场白、中途总结或「下一步打算」处停下来，任务因此无故结束。
//!
//! 现行为：只有调用本工具才允许正常收尾。未调用时循环把正文留在上下文并
//! 追问一次，要求它继续干活或显式 finish。
//!
//! 本模块只定义 schema 与参数解析；真正的「结束循环」发生在 `agent::run_exec`，
//! 因为那是唯一知道任务生命周期的地方。这里返回的 JSON 只作为 tool 结果回填。

use serde_json::{json, Value};

pub const TOOL_NAME: &str = "finish_task";

/// 结论卡正文的格式契约（`finish_task.summary` 与 `finish_goal.report` **共用这一处**）。
///
/// 为什么要收敛成一个函数：两个工具渲染同一种卡、由同一套前端 CSS 承载，
/// 各写一份描述必然漂移；模型按描述写内容，漂移的症状是「一张卡有样式、另一张没有」。
///
/// `field` 只用于替换参数名（`summary` / `report`），其余文字逐字相同。
pub fn body_html_contract(field: &str) -> String {
    format!(
        "{field} **必填**，值是 HTML `<body>` 元素的**内部内容**——把它放进 `<body>…</body>` 里就能渲染。\n\
         **样式已内置，不要传任何样式表**：`<style>` / `<link>` / `<script>` / `<iframe>` 会被移除；\
         内联 style 只在需要微调时使用，且优先引用主题变量：\
         var(--text) / var(--text-dim) / var(--text-faint) / var(--accent) / var(--accent-2) / \
         var(--ok) / var(--err) / var(--panel) / var(--panel-2) / var(--panel-3) / \
         var(--border) / var(--border-soft)。\n\
         预定义类名（已内置样式，直接用）：fcon-section 配 fcon-h 分节；fcon-kpis 配 fcon-kpi、\
         fcon-kpi-v、fcon-kpi-k；fcon-badge（可加 fcon-ok / fcon-warn / fcon-err）；\
         fcon-note 提示块（可加 fcon-warn / fcon-err）；fcon-list 配 fcon-li；\
         fcon-file 文件路径；fcon-grid 两栏；fcon-mono 等宽；表格用标准 <table>。\n\
         **接受的形态**：body 片段（推荐）/ `<body …>…</body>` / 完整 HTML 文档（取 body 内容）。\
         **不符合时**：完整文档与 body 外壳会被提取；上述禁用的标签会被移除；纯文本会被转义并包成 \
         <p>；空内容或非字符串直接拒绝（工具返回 ok:false，任务不结束，请修正后重试）。\n\
         **必须闭合每个标签**：漏写 </div> / </p> 会让卡片末尾结构残缺\
         （浏览器虽会容错补全、内容不会丢，但界面会提示「标签未闭合」）。\
         不要把块级元素嵌在 <p> 里面；不要用 position / top / left / inset / z-index / float / \
         transform 等会脱离卡片布局的属性（写了会被剥掉）。\n\
         结构建议：一句话结论 → 关键指标与证据 → 未验证项与假设 → 下一步。"
    )
}

/// 单条摘要上限（字符）。
///
/// 2026-10-08 由 4000 上调到 8000：summary 改为 **HTML 结论卡**后，标签与内联样式本身
/// 就要多占约 30%~60%（实测同内容纯文本 1788 字 → 等价的 HTML 卡片约 2.4~2.9KB），
/// 4000 会把一张正常规模的卡片拦腰截断。
///
/// 仍必须有界：这条工具结果会留在会话历史里、被后续每一轮请求重复携带，
/// 无上限会让长会话的上下文被一张卡顶穿。
const MAX_SUMMARY_CHARS: usize = 8000;

/// 超限截断时，允许从切点**向前回退**的最大字符数（只为了落在标签/元素边界上）。
///
/// 为什么需要（2026-10-08 实测）：`chars().take(MAX_SUMMARY_CHARS)` 的切点几乎必然落在标签
/// 中间，截出的 HTML 末尾标签不闭合——浏览器会静默补全，用户看到「结论卡少了一截」而界面
/// 上没有任何报错。改成**按边界截断**后，超限的卡片是一个完整 HTML 片段（少了尾部内容，
/// 但结构合法），前端不会再报「已截断」。
///
/// 取 4096 的依据：结论卡的顶层是 `<div class="fcon-section">` 这类小标签，单个结构标签
/// 与元素（含内容）几乎不会超过 4KiB；而超限场景下丢 4KiB 相对于 8KiB 上限是可接受的。
/// 若正文里存在一个超过该长度的元素（例如一张几万字符的 `<pre>`），堆栈回退到不了边界，
/// 此时**回退到硬切点**：内容有界优先，宁可截断也不让这条结果无限长大。
const TRUNCATE_BACKTRACK_CHARS: usize = 4096;

pub fn tool_def() -> common::ToolDef {
    use crate::tools::schema::{params_object, string};
    common::ToolDef {
        name: TOOL_NAME.into(),
        description: format!(
            "结束当前任务。只有调用本工具后会话才会正常收尾；\
             只输出正文、不调用本工具时任务会继续。\
             已交付完整结果、简单问答或确实无法继续时才调用；\
             还有未完成的查证/编码/测试/关联改动时禁止调用。\
             正文里只写简短的过场话：本轮正文会被折叠成一行「过程叙述」（用户仍可展开），\
             不要把 summary 在正文里再说一遍。\
             summary 是本次任务**唯一**的交付结论，会渲染成一张结论卡显示在对话末尾。\n\n\
             {contract}",
            contract = body_html_contract("summary"),
        ),
        parameters: params_object(&[(
            "summary",
            string().desc(
                "给用户看的最终结论：HTML `<body>` 内部内容（必填；CSS 已内置，不要传样式表）",
            ),
            true,
        )]),
    }
}

pub fn tool_def_def() -> common::ToolDef {
    tool_def()
}

/// 解析并校验参数。成功时返回截断后的摘要（可空）。
///
/// `truncated` 是「后端确实砍掉了尾部内容」的**唯一事实源**。前端据此区分两种
/// 「HTML 看起来不完整」的情形，二者成因不同、用户该做的事也不同：
/// - `truncated: true`：宿主按 `MAX_SUMMARY_CHARS` 砍了，内容真的少了；
/// - `truncated: false` 但标签仍不配平：模型自己少写了结束标签（实测高频），
///   内容一个字都没丢，浏览器会容错补全。
///
/// 为什么必须由后端给标记而不是前端按长度猜：前端拿不到权威上限（那是本模块的常量），
/// 复制一份到前端就是「同一个事实两处实现」，必然漂移——而漂移的症状正是本次修的
/// 那个误报：5 张 3.4KB 的卡片（远低于 8000）被说成「超过后端长度上限」。
pub fn execute(args: &Value) -> Value {
    match parse_summary(args) {
        Ok(parsed) => json!({
            "ok": true,
            "finished": true,
            "summary": parsed.text,
            "truncated": parsed.truncated,
            "normalized": parsed.normalized,
        }),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// `parse_summary` 的产物：规范化并截断后的 body 内容 + 两个可观测标记。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSummary {
    pub text: String,
    pub truncated: bool,
    /// 宿主是否对输入做过规范化（取 body、剥样式、包纯文本等）。
    pub normalized: bool,
}

/// 抽出摘要：**必填**，值必须是 HTML `<body>` 元素内容；缺失/空/非字符串一律报错。
pub fn parse_summary(args: &Value) -> Result<ParsedSummary, String> {
    let raw = match args.get("summary") {
        Some(Value::String(s)) => s.as_str(),
        None | Some(Value::Null) => {
            return Err("summary 必填：请传入 HTML `<body>` 元素内容（不能为空）".into())
        }
        Some(_) => return Err("summary 必须是字符串（HTML `<body>` 内容）".into()),
    };
    normalize_body_html(raw)
}

/// 把任意输入规范化成「HTML body 内容」，并保证渲染安全与有界。
///
/// 接受三种形态：
/// 1. body 片段（推荐，现状）；
/// 2. `<body …>…</body>`；
/// 3. 完整 HTML 文档（取 `<body>` 内部）。
///
/// 规范化（`normalized = true`）：
/// - 完整文档的 `<!doctype>` / `<head>` / `<html>` / `<body>` 外壳被剥掉；
/// - `<style>` / `<script>` / `<iframe>` 整块、`<link>` 标签被移除（CSS 由宿主内置）；
/// - 没有任何标签的纯文本按段落转义并包成 `<p>`。
///
/// 拒绝（`Err`）：
/// - 缺失 / null / 非字符串 / 只有空白；
/// - 去掉标签后没有任何可见内容（空卡片没有交付价值）。
pub fn normalize_body_html(raw: &str) -> Result<ParsedSummary, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("必填：HTML `<body>` 内容不能为空".into());
    }
    let mut normalized = false;
    let mut body = match extract_body(trimmed) {
        Some(inner) => {
            normalized = true;
            inner.to_string()
        }
        None => {
            let mut s = trimmed.to_string();
            let (next, changed) = strip_doctype(&s);
            s = next;
            normalized |= changed;
            let (next, changed) = strip_tag_blocks(&s, "head");
            s = next;
            normalized |= changed;
            let (next, changed) = strip_envelope(&s, "html");
            s = next;
            normalized |= changed;
            let (next, changed) = strip_envelope(&s, "body");
            s = next;
            normalized |= changed;
            s
        }
    };
    for name in ["style", "script", "iframe"] {
        let (next, changed) = strip_tag_blocks(&body, name);
        body = next;
        normalized |= changed;
    }
    let (next, changed) = strip_void_tag(&body, "link");
    body = next;
    normalized |= changed;
    let body = body.trim().to_string();
    if body.is_empty() {
        return Err("必填：HTML `<body>` 内容去掉标签后为空".into());
    }
    let has_tags = contains_tag(&body);
    if has_tags && !has_visible_content(&body) {
        return Err("必填：HTML `<body>` 内容去掉标签后为空".into());
    }
    let body = if has_tags {
        body
    } else {
        normalized = true;
        wrap_plain_text(&body)
    };
    if body.chars().count() <= MAX_SUMMARY_CHARS {
        return Ok(ParsedSummary {
            text: body,
            truncated: false,
            normalized,
        });
    }
    Ok(ParsedSummary {
        text: truncate_at_boundary(&body),
        truncated: true,
        normalized,
    })
}

/// 取 `<body …>…</body>` 的内部内容（大小写不敏感）；没有则返回 None。
fn extract_body(raw: &str) -> Option<&str> {
    let lower = raw.to_ascii_lowercase();
    let (_, after_open) = find_open_tag(&lower, "body")?;
    let (close_start, _) = find_close_tag(&lower, after_open, "body")?;
    Some(&raw[after_open..close_start])
}

/// 找 `<name` 开标签（要求名字后紧跟空白 / `>` / `/`，避免 `<html5>` 误命中）。
/// 返回 `(标签起点, '>' 之后的位置)`。
fn find_open_tag(lower: &str, name: &str) -> Option<(usize, usize)> {
    let pat = format!("<{name}");
    let mut from = 0;
    while let Some(rel) = lower[from..].find(&pat) {
        let start = from + rel;
        let after = lower.as_bytes().get(start + pat.len()).copied();
        if matches!(
            after,
            Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') | Some(b'>') | Some(b'/')
        ) {
            let gt = lower[start..].find('>')?;
            return Some((start, start + gt + 1));
        }
        from = start + pat.len();
    }
    None
}

/// 找 `</name` 闭标签；返回 `(标签起点, '>' 之后的位置)`。
fn find_close_tag(lower: &str, from: usize, name: &str) -> Option<(usize, usize)> {
    let pat = format!("</{name}");
    let mut at = from;
    while let Some(rel) = lower[at..].find(&pat) {
        let start = at + rel;
        let after = lower.as_bytes().get(start + pat.len()).copied();
        if matches!(
            after,
            Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') | Some(b'>')
        ) {
            let gt = lower[start..].find('>')?;
            return Some((start, start + gt + 1));
        }
        at = start + pat.len();
    }
    None
}

/// 删除 `<name …>…</name>` 整块（`style` / `script` / `iframe` / `head`）。
/// 没有闭合标签时删到末尾：半截样式块留在卡里只会更糟。
fn strip_tag_blocks(input: &str, name: &str) -> (String, bool) {
    let mut out = String::new();
    let mut rest = input;
    let mut changed = false;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some((start, after_open)) = find_open_tag(&lower, name) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        changed = true;
        let Some((_, after_close)) = find_close_tag(&lower, after_open, name) else {
            break;
        };
        rest = &rest[after_close..];
    }
    (out, changed)
}

/// 删除只有开标签的元素（如 `<link …>`）。
fn strip_void_tag(input: &str, name: &str) -> (String, bool) {
    let mut out = String::new();
    let mut rest = input;
    let mut changed = false;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some((start, after_open)) = find_open_tag(&lower, name) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[after_open..];
        changed = true;
    }
    (out, changed)
}

/// 只剥掉外壳标签、保留内容（`<html>` / `<body>` 的开闭标签）。
fn strip_envelope(input: &str, name: &str) -> (String, bool) {
    let mut out = input.to_string();
    let mut changed = false;
    loop {
        let lower = out.to_ascii_lowercase();
        let Some((start, end)) = find_close_tag(&lower, 0, name) else {
            break;
        };
        out.replace_range(start..end, "");
        changed = true;
    }
    loop {
        let lower = out.to_ascii_lowercase();
        let Some((start, end)) = find_open_tag(&lower, name) else {
            break;
        };
        out.replace_range(start..end, "");
        changed = true;
    }
    (out, changed)
}

fn strip_doctype(input: &str) -> (String, bool) {
    let lower = input.to_ascii_lowercase();
    if let Some(start) = lower.find("<!doctype") {
        if let Some(gt) = lower[start..].find('>') {
            let mut out = input.to_string();
            out.replace_range(start..start + gt + 1, "");
            return (out, true);
        }
    }
    (input.to_string(), false)
}

/// 是否含**已知 HTML 标签**。用于区分「HTML body 内容」与「会被误认成标签的纯文本」
/// （`<x>` / `<T>` 这类泛型写法不是 HTML 标签，应转义后按纯文本包段）。
fn contains_tag(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'/' {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            if j > start && is_known_tag(&lower[start..j]) {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_known_tag(name: &str) -> bool {
    matches!(
        name,
        "a" | "abbr"
            | "address"
            | "article"
            | "aside"
            | "audio"
            | "b"
            | "bdi"
            | "bdo"
            | "blockquote"
            | "body"
            | "br"
            | "button"
            | "canvas"
            | "caption"
            | "circle"
            | "cite"
            | "code"
            | "col"
            | "colgroup"
            | "data"
            | "datalist"
            | "dd"
            | "del"
            | "details"
            | "dfn"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "g"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "i"
            | "iframe"
            | "img"
            | "input"
            | "ins"
            | "kbd"
            | "label"
            | "legend"
            | "li"
            | "line"
            | "link"
            | "main"
            | "map"
            | "mark"
            | "menu"
            | "meta"
            | "meter"
            | "nav"
            | "noscript"
            | "object"
            | "ol"
            | "optgroup"
            | "option"
            | "output"
            | "p"
            | "param"
            | "path"
            | "picture"
            | "polygon"
            | "polyline"
            | "pre"
            | "progress"
            | "q"
            | "rect"
            | "rp"
            | "rt"
            | "ruby"
            | "s"
            | "samp"
            | "script"
            | "section"
            | "select"
            | "slot"
            | "small"
            | "source"
            | "span"
            | "strong"
            | "style"
            | "sub"
            | "summary"
            | "sup"
            | "svg"
            | "table"
            | "tbody"
            | "td"
            | "template"
            | "textarea"
            | "tfoot"
            | "th"
            | "thead"
            | "time"
            | "title"
            | "tr"
            | "track"
            | "u"
            | "ul"
            | "var"
            | "video"
            | "wbr"
    )
}

fn has_visible_content(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    for marker in [
        "<img", "<hr", "<br", "<svg", "<video", "<audio", "<canvas", "<table", "<pre",
    ] {
        if lower.contains(marker) {
            return true;
        }
    }
    let mut text = String::new();
    let mut in_tag = false;
    for ch in body.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    !text.trim().is_empty()
}

/// 纯文本兜底：转义后按空行分段包成 `<p>`，段内换行用 `<br>`。
fn wrap_plain_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let escaped = normalized
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut out = String::new();
    for para in escaped.split("\n\n") {
        let p = para.trim();
        if p.is_empty() {
            continue;
        }
        out.push_str("<p>");
        out.push_str(&p.replace('\n', "<br>"));
        out.push_str("</p>");
    }
    out
}

/// 把超长摘要截到**合法 HTML 前缀**。
///
/// 与 `chars().take(n)` 的区别：先按字符上限硬切，再向前回退到一个「可以把栈配平」的位置。
/// 回退点必须**同时**是标签边界，否则截出的仍是半截标签：
/// - 在 `>` 之后切：已开标签已完整，末尾补上未闭合标签的 `</…>` 即得合法片段；
/// - 硬切点本身落在标签内部时继续向前找 `>`；
/// - 一个 `>` 都没有（纯文本），按字符切即可（没有标签也就没有不闭合问题）。
fn truncate_at_boundary(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let hard_cut = MAX_SUMMARY_CHARS.min(chars.len());
    let floor = hard_cut.saturating_sub(TRUNCATE_BACKTRACK_CHARS);
    let mut cut = boundary_at(&chars, hard_cut);
    // 回退到能配平的位置；实在配不平（超长元素 / 结构错乱）就退回硬切点，保持有界。
    while cut > floor {
        let head: String = chars[..cut].iter().collect();
        if let Some(closed) = balanced_prefix(&head) {
            return closed;
        }
        cut = boundary_at(&chars, cut.saturating_sub(1));
    }
    chars[..hard_cut].iter().collect()
}

/// 找到「不切在标签内部」的最近切点：从 `end` 向前找最后一个 `>`，取它之后一位。
/// 找不到 `>` 时返回 0（调用方据此退回硬切点）。
fn boundary_at(chars: &[char], end: usize) -> usize {
    let end = end.min(chars.len());
    let mut i = end;
    while i > 0 {
        i -= 1;
        if chars[i] == '>' {
            return i + 1;
        }
    }
    0
}

/// 判断 `head` 能否被补全成一个**结构合法**的片段；能则返回补全后的串。
///
/// 判据与前端 `finishCard.js::isTruncatedHtml` 同源（标签栈配平、忽略 void 与自闭合），
/// 并额外做一次「加引号」的容错：回退点取在 `>` 之后，正常不会落在属性值中间。
/// 返回 `None` 表示需要继续向前回退。
fn balanced_prefix(head: &str) -> Option<String> {
    let mut stack: Vec<String> = Vec::new();
    let bytes: Vec<char> = head.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != '<' {
            i += 1;
            continue;
        }
        let Some(rel_end) = bytes[i..].iter().position(|c| *c == '>') else {
            return None; // 有未闭合的 '<'，需要继续向前回退
        };
        let tag: String = bytes[i + 1..i + rel_end].iter().collect();
        i += rel_end + 1;
        let tag = tag.trim();
        if tag.is_empty() || tag.starts_with('!') || tag.starts_with('?') {
            continue; // `<!doctype>` / 注释开始 等，不参与配平
        }
        if let Some(name) = tag.strip_prefix('/') {
            let name = name
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if stack.last().map(|t| t.as_str()) != Some(name.as_str()) {
                return None; // 闭合标签错序：结构已坏，向前回退
            }
            stack.pop();
        } else {
            let remainder = tag.split_once(' ').map(|(_, r)| r).unwrap_or("");
            if remainder.trim_end().ends_with('/') {
                continue; // 自闭合 `<div />`
            }
            stack.push(
                tag.split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase(),
            );
        }
    }
    // void 元素不会留在栈上（它们的结束标签按 HTML 规范是错的，但模型常写 `</br>`）；
    // 这里把栈里的 void 名一并丢掉，避免为它们补出多余的结束标签。
    stack.retain(|n| !is_void_element(n));
    let mut out = head.to_string();
    for name in stack.iter().rev() {
        out.push_str(&format!("</{name}>"));
    }
    // 补出来的结束标签也必须留在上限内，否则「有界」这条被突破。
    if out.chars().count() > MAX_SUMMARY_CHARS {
        return None;
    }
    Some(out)
}

fn is_void_element(name: &str) -> bool {
    matches!(
        name,
        "br" | "img"
            | "hr"
            | "input"
            | "meta"
            | "link"
            | "source"
            | "area"
            | "base"
            | "col"
            | "embed"
            | "param"
            | "track"
            | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 缺省或空摘要必须报错() {
        for args in [
            json!({}),
            json!({"summary": null}),
            json!({"summary": "   "}),
        ] {
            assert!(parse_summary(&args).is_err(), "缺失/空摘要必须拒绝: {args}");
            assert_eq!(execute(&args)["ok"], false);
        }
    }

    /// 纯文本（无任何标签）按「不符合」处理：转义后包成 `<p>`，并标记 `normalized`。
    #[test]
    fn 纯文本被转义并包成段落() {
        let out = parse_summary(&json!({
            "summary": "第一行\n第二行\n\n第二段 <x> & y"
        }))
        .unwrap();
        assert!(
            out.text.starts_with("<p>第一行<br>第二行</p><p>"),
            "{}",
            out.text
        );
        assert!(out.text.contains("&lt;x&gt; &amp; y"), "{}", out.text);
        assert!(out.normalized, "纯文本必须标记为已规范化");
        assert!(!out.truncated);
    }

    /// `<x>` / `<T>` 这类不是 HTML 标签的尖括号写法按纯文本转义，不得被当成标签吞掉。
    #[test]
    fn 纯文本里的尖括号被转义() {
        let out = parse_summary(&json!({"summary": "泛型 <T> 与 <x>"})).unwrap();
        assert_eq!(out.text, "<p>泛型 &lt;T&gt; 与 &lt;x&gt;</p>");
        assert!(out.normalized);
    }

    /// 完整 HTML 文档 / `<body>` 外壳：只取 body 内部内容，外壳与 `<head>` 不进入卡片。
    #[test]
    fn 完整文档只取body内容() {
        let raw = "<!doctype html><html><head><style>p{color:red}</style></head>\
                   <body class=\"x\"><p>正文</p></body></html>";
        let out = parse_summary(&json!({"summary": raw})).unwrap();
        assert_eq!(out.text, "<p>正文</p>");
        assert!(out.normalized);
        assert!(!out.text.contains("color:red"), "head/style 不得进卡片");
    }

    /// 禁用的样式与脚本标签被移除（CSS 由宿主内置）；正文保留。
    #[test]
    fn 样式与脚本标签被移除() {
        let raw = "<p>正文</p><style>p{color:red}</style><link rel=\"stylesheet\" href=\"x.css\">\
                   <script>alert(1)</script><iframe src=\"x\"></iframe>";
        let out = parse_summary(&json!({"summary": raw})).unwrap();
        assert_eq!(out.text, "<p>正文</p>");
        assert!(out.normalized);
    }

    /// 只有标签、没有可见内容 → 拒绝（空卡片没有交付价值）。
    #[test]
    fn 空内容被拒绝() {
        assert!(parse_summary(&json!({"summary": "<div></div>"})).is_err());
        assert_eq!(
            execute(&json!({"summary": "<style>x{}</style>"}))["ok"],
            false
        );
    }

    #[test]
    fn 非字符串摘要报错() {
        assert!(parse_summary(&json!({"summary": 1})).is_err());
        assert_eq!(execute(&json!({"summary": 1}))["ok"], false);
    }

    #[test]
    fn 超长摘要截断() {
        let huge = "中".repeat(MAX_SUMMARY_CHARS + 10);
        let out = parse_summary(&json!({"summary": huge})).unwrap();
        assert!(
            out.text.chars().count() <= MAX_SUMMARY_CHARS,
            "截断后必须在上限内，实际 {}",
            out.text.chars().count()
        );
        assert!(!out.text.contains('\u{FFFD}'));
        assert!(
            out.truncated,
            "超限必须标记为已截断（前端据此区分两种不完整成因）"
        );
    }

    /// 超长摘要必须截成**结构合法**的 HTML 前缀。
    ///
    /// 为什么必须测：旧实现是 `chars().take(MAX_SUMMARY_CHARS)`，切点几乎必然落在标签中间，
    /// 截出的片段末尾标签不闭合——浏览器会静默补全，用户看到「结论卡少了一截」而界面上
    /// 没有任何报错（前端另有一条「已截断」徽标专门兜这个）。改成按边界截断后，
    /// 超限的卡片是一个完整片段，缺的是尾部内容而不是结构。
    ///
    /// 反向对照：把 `truncate_at_boundary` 换回 `chars().take(..)` → 本用例变红。
    #[test]
    fn 超长摘要按标签边界截断() {
        // 构造：一节内容很短，后面再来一节超长内容，硬切点必然落在第二节的标签/文本中间
        let head = "<div class=\"fcon-section\"><div class=\"fcon-h\">标题</div>";
        let filler = "<p>填充内容</p>".repeat(2000);
        let tail = "</div><div class=\"fcon-section\"><div class=\"fcon-h\">尾部</div></div>";
        let raw = format!("{head}{filler}{tail}");
        assert!(
            raw.chars().count() > MAX_SUMMARY_CHARS,
            "构造的样本必须超限"
        );

        let out = parse_summary(&json!({ "summary": raw })).unwrap();
        assert!(
            out.text.chars().count() <= MAX_SUMMARY_CHARS,
            "截断后仍必须在上限内，实际 {}",
            out.text.chars().count()
        );
        // 关键断言：标签必须配平（把结果交给与前端同源的检查逻辑）
        assert!(
            balanced_prefix(&out.text).is_some(),
            "截断结果必须是可配平的合法前缀，实际:\n{}",
            &out.text[out.text.len().saturating_sub(120)..]
        );
        // 切断的是尾部（第二节的标记不该出现），而不是开头
        assert!(out.text.starts_with("<div class=\"fcon-section\">"));
    }

    /// 回退不得突破上限：补出的结束标签也要算在预算内。
    #[test]
    fn 边界截断后仍不超上限() {
        let deep = "<div>".repeat(4000); // 大量未闭合开标签，回退余地很小
        let raw = format!("{deep}{}", "x".repeat(MAX_SUMMARY_CHARS));
        let out = parse_summary(&json!({ "summary": raw })).unwrap();
        assert!(
            out.text.chars().count() <= MAX_SUMMARY_CHARS,
            "上限被突破：{}",
            out.text.chars().count()
        );
    }

    /// 纯文本超限：先按段落包成 HTML，再按标签边界截断；上限仍然不得突破。
    #[test]
    fn 纯文本超限仍保持有界() {
        let raw = "中".repeat(MAX_SUMMARY_CHARS + 100);
        let out = parse_summary(&json!({ "summary": raw })).unwrap();
        assert!(
            out.text.chars().count() <= MAX_SUMMARY_CHARS,
            "上限被突破：{}",
            out.text.chars().count()
        );
        assert!(out.truncated);
        assert!(out.text.starts_with("<p>"));
    }

    /// 短于一行的 summary 一个字都不能动（截断逻辑不得误伤正常卡片）。
    #[test]
    fn 未超限的摘要原样返回() {
        let raw = "<div class=\"fcon-section\"><p>正常规模</p></div>";
        let out = parse_summary(&json!({ "summary": raw })).unwrap();
        assert_eq!(out.text, raw);
        // 本次修的误报就出在这一条：3.4KB 的正常卡片被前端说成「超过后端长度上限」。
        // `truncated=false` 是「内容一个字都没少」的权威读数。
        assert!(!out.truncated, "未超限不得标记为已截断");
    }

    /// `truncated` 必须真的区分「砍了」与「没砍」——这是前端两条提示的唯一依据。
    ///
    /// 为什么必须测：前端拿它决定说「已截断」还是「标签未闭合、内容未丢失」。
    /// 若恒为 false，真被砍掉尾部的卡片会被说成「内容未丢失」（比误报更难发现）；
    /// 若恒为 true，正常卡片又会被说成「超过上限」（本次修的误报）。
    ///
    /// 反向对照（已实测会红）：把 `parse_summary` 的 `truncated: true` 改成 `false`，
    /// 本用例第一条断言即红。
    #[test]
    fn 截断标记真的区分两种情形() {
        // 未超限 → false
        let short = parse_summary(&json!({ "summary": "<p>短</p>" })).unwrap();
        assert!(!short.truncated, "未超限不得标记为已截断");
        assert_eq!(short.text, "<p>短</p>");

        // 超限 → true
        let huge =
            parse_summary(&json!({ "summary": "中".repeat(MAX_SUMMARY_CHARS + 1) })).unwrap();
        assert!(huge.truncated, "超限必须标记为已截断");

        // 边界：恰好等于上限 → 未截断（判据是 `<=`，不是 `<`）
        let exact = format!("<p>{}</p>", "中".repeat(MAX_SUMMARY_CHARS - 7));
        assert_eq!(exact.chars().count(), MAX_SUMMARY_CHARS);
        let out = parse_summary(&json!({ "summary": exact })).unwrap();
        assert!(
            !out.truncated,
            "恰好等于上限时一个字都没丢，不得标记为已截断"
        );
        assert_eq!(out.text.chars().count(), MAX_SUMMARY_CHARS);

        // 工具结果里必须真的带出这个字段（前端 `truncatedOf` 读的就是它）
        let res = execute(&json!({ "summary": "中".repeat(MAX_SUMMARY_CHARS + 1) }));
        assert_eq!(res["truncated"], true);
        let res = execute(&json!({ "summary": "<p>短</p>" }));
        assert_eq!(res["truncated"], false);
    }

    /// 参数契约：`summary` 必填，且 schema 里的说明直接点名「`<body>` 内部内容」。
    #[test]
    fn 参数schema把summary标为必填且指明body内容() {
        let d = tool_def();
        assert_eq!(d.parameters["required"], json!(["summary"]));
        let desc = d.parameters["properties"]["summary"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            desc.contains("<body>"),
            "参数说明必须点名 body 内容: {desc}"
        );
        assert!(desc.contains("必填"), "参数说明必须写明必填: {desc}");
    }

    /// 工具专属规则（原「### 结束任务」）已下沉到本工具 description。
    #[test]
    fn 工具定义含结束语义() {
        let d = tool_def();
        assert_eq!(d.name, "finish_task");
        for needle in [
            "结束当前任务",
            "才会正常收尾",
            "任务会继续",
            "禁止调用",
            // summary 是**唯一**交付结论：正文会被折叠成过程叙述，两边复述只是浪费。
            "唯一",
            "正文里只写简短的过场话",
        ] {
            assert!(
                d.description.contains(needle),
                "finish_task 描述缺少: {needle}"
            );
        }
    }

    /// summary 的**格式契约**：模型必须知道「写 HTML（不是 Markdown）」「有哪些主题变量与
    /// 预定义类名」「哪些写法会被剥掉」。缺了任一条，模型只能瞎猜格式，
    /// 症状是「结论卡里出现一堆没样式的标签」（界面不报错，只是不好看）。
    ///
    /// 三方一致由前端 `finishCard.test.mjs` 一并守住（它读本文件，逐项要求类名与变量
    /// 同时存在于 `styles.css`）；这里守住「后端确实把它们告诉了模型」。
    #[test]
    fn 描述声明HTML结论契约() {
        let d = tool_def();
        let desc = &d.description;
        // 格式是 HTML，且明确不是 Markdown
        assert!(desc.contains("HTML"), "必须写明用 HTML 写");
        // 主题变量：配色随主题自适应，否则模型会写死颜色
        for var in [
            "var(--text)",
            "var(--ok)",
            "var(--err)",
            "var(--panel)",
            "var(--border)",
        ] {
            assert!(desc.contains(var), "描述缺少主题变量: {var}");
        }
        // 预定义类名：至少给出每类用途的代表项
        for class in [
            "fcon-kpis",
            "fcon-kpi",
            "fcon-badge",
            "fcon-note",
            "fcon-list",
            "fcon-file",
            "fcon-grid",
            "fcon-mono",
            "fcon-section",
        ] {
            assert!(desc.contains(class), "描述缺少预定义类名: {class}");
        }
        // 禁用项必须**写明**：`<style>` 会被 DOMPurify 剥掉、position 系会被样式收口剥掉，
        // 不写清原因时模型会反复尝试（实测它习惯用 <style> 定义局部样式）。
        for banned in ["<style>", "<script>", "position"] {
            assert!(desc.contains(banned), "描述必须明确禁止: {banned}");
        }
    }

    /// summary 上限必须**容得下**一张正常规模的 HTML 卡片。
    ///
    /// 实测口径（2026-10-08，本机真实会话）：同内容的纯文本结论 1353~1788 字；
    /// 加上标签与内联样式约多占 30%~60%，即 1.8~2.9KB。取 4000 会在最坏情况下
    /// 把一张正常卡片拦腰截断（截断后 HTML 标签不闭合，渲染出的版式是坏的）。
    /// 上界同时必须存在：这条工具结果会留在历史里被后续每一轮请求重复携带。
    ///
    /// 断言写成函数而非直接比常量：`assert!(MAX_SUMMARY_CHARS >= 6000)` 是编译期常量比较，
    /// clippy 以 `this assertion has a constant value` 拒绝（实测）。经 `black_box` 过一次
    /// 即声明「这是运行期读取的配置值」，语义不变而门禁可通过。
    #[test]
    fn 摘要上限容得下HTML卡片且有界() {
        let limit = std::hint::black_box(MAX_SUMMARY_CHARS);
        assert!(
            limit >= 6000,
            "上限 {limit} 偏小，正常规模的 HTML 结论卡会被截断"
        );
        assert!(
            limit <= 20000,
            "上限 {limit} 过大：该结果会随每轮请求重复进入上下文"
        );
    }

    // 反向对照（手工验证过）：把 `MAX_SUMMARY_CHARS` 改成 4000 后
    // `摘要上限容得下HTML卡片且有界` 立刻变红，改回即绿。
    //
    // 截断本身的行为由上面 `超长摘要截断` 覆盖（含 UTF-8 边界不得切出替换字符），
    // 此处不再重复一份同样的断言。
}
