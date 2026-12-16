//! 回复整形：从模型回复里取出正文，再清理成「可以直接回填输入框」的形态。
//!
//! 为什么单独一个文件：这里的判据（键名宽容 / 截断补救 / 围栏与前言剥离）随「弱模型
//! 实际交什么」持续调整，而 `polish.rs` 的主体是调用生命周期——两者改动理由不同。

use super::{MAX_OUTPUT_CHARS, TOOL_NAME};
use crate::model::llm::ChatReply;

/// 从一次回复里取出「可用的改写产物」，并回答它是不是从工具参数来的。
///
/// 优先级：工具参数 > 正文。两边跑的都是同一条 [`clean_output`]：降级（上游不认
/// `tool_choice`）后走的仍是正文路径，那边「剥围栏 / 剥前言」必须保留。
///
/// 旧实现只认「整份 JSON 能解析 + 只有一个固定键名」，于是**弱模型**（小参数量、输出易被
/// 截断、爱自己换键名）在参数形态上就会失败——用户看到的是「模型没有返回任何内容」，
/// 而模型其实已经把正文写完了。宽容判据见 [`instruction_from_arguments`]。
pub(crate) fn extract_output(reply: &ChatReply) -> (String, bool) {
    if let Some(args) = reply
        .message
        .tool_calls
        .as_ref()
        .and_then(|calls| calls.iter().find(|c| c.function.name == TOOL_NAME))
        .map(|c| c.function.arguments.as_str())
    {
        if let Some(text) = instruction_from_arguments(args) {
            if !text.trim().is_empty() {
                return (text, true);
            }
        }
        tracing::warn!(
            tool = TOOL_NAME,
            args_chars = args.chars().count(),
            "工具参数里没有可用的 instruction，回落正文"
        );
    }
    let content = reply.message.content.as_deref().unwrap_or_default();
    (instruction_from_content(content), false)
}

/// 产物可能出现的键名（按优先级）；旧实现只认第一个。
///
/// 为什么要兼容这些：小参数模型拿到 `{instruction: string}` 的 schema 后，实际输出里
/// 写成 `text` / `content` / `optimized_instruction` 的比例实测很高——它们交的是**正确内容**，
/// 只是键名不合契约。把它当「没有产物」丢掉，用户只能重试碰运气。
const INSTRUCTION_KEYS: [&str; 8] = [
    "instruction",
    "optimized_instruction",
    "optimizedInstruction",
    "text",
    "content",
    "result",
    "rewritten",
    "prompt",
];

/// 从工具 `arguments` 里取改写正文，**尽量宽容**。
///
/// 实测的三种不合契约形态（它们在旧实现里都等于「没有产物」）：
/// ① 参数被截断（`{"instruction": "把 A 改成 B`）：整份反序列化失败，但正文是完整的；
/// ② 键名写成 `text` / `content` / `optimized_instruction`；
/// ③ 直接把纯正文塞进 arguments（根本不写 JSON）。
///
/// 宽容的代价只是「多一轮尝试」，而反方向的代价是「用户重试一次、再花一次钱」。
pub(crate) fn instruction_from_arguments(args: &str) -> Option<String> {
    let raw = strip_whole_fence(args.trim());
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // ① 整份是合法 JSON
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        // 整份就是一个 JSON 字符串（`"把 A 改成 B"`）：去掉那对引号与转义。
        if let serde_json::Value::String(s) = &v {
            if !s.trim().is_empty() {
                return Some(s.clone());
            }
        }
        if let Some(t) = text_from_json(&v) {
            return Some(t);
        }
    }
    // ② 前后有垃圾（模型把 JSON 包在说明里）：只取第一个 `{` 到最后一个 `}`
    if let Some(t) = text_from_braced(raw) {
        return Some(t);
    }
    // ③ 括号都没闭合（被截断）：从键名后面把字符串读出来
    if let Some(t) = text_from_raw_key(raw) {
        return Some(t);
    }
    // ④ 完全不是 JSON：模型把正文直接写进了 arguments，那它就是产物
    if !raw.starts_with('{') {
        return Some(raw.to_string());
    }
    None
}

/// 从已解析的 JSON 里取正文：先按 [`INSTRUCTION_KEYS`] 找，再接受「只有一个字符串值」的对象。
fn text_from_json(v: &serde_json::Value) -> Option<String> {
    let obj = v.as_object()?;
    for key in INSTRUCTION_KEYS {
        if let Some(x) = obj.get(key) {
            match x {
                serde_json::Value::String(s) if !s.trim().is_empty() => return Some(s.clone()),
                serde_json::Value::String(_) | serde_json::Value::Null => {}
                // 非字符串（数组 / 对象）也算「上游形状不守契约」：to_string 出来的内容
                // 至少可读；直接丢掉会让用户以为模型什么都没交。
                other => return Some(other.to_string()),
            }
        }
    }
    // 只含一个字符串字段时（`{"value": "…"}`）也接受；多个时无法判断哪个是产物，放弃。
    let mut strings = obj
        .values()
        .filter_map(|v| v.as_str())
        .filter(|s| !s.trim().is_empty());
    let first = strings.next()?;
    if strings.next().is_none() {
        return Some(first.to_string());
    }
    None
}

/// 只取第一个 `{` 到最后一个 `}` 之间的那段再解析（容忍前后夹带说明文字）。
fn text_from_braced(raw: &str) -> Option<String> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&raw[start..=end]).ok()?;
    text_from_json(&v)
}

/// 从**未闭合**的 JSON 串里把 `"instruction": "…"` 读出来。
///
/// 弱模型最常见的硬失败是「输出被 max_tokens 或网关截断」：JSON 后半截没了，但正文本身
/// 完整。旧实现整份解析失败即放弃——把已经写好的正文连同用户的时间一起丢掉。
pub(crate) fn text_from_raw_key(raw: &str) -> Option<String> {
    for key in INSTRUCTION_KEYS {
        let needle = format!("\"{key}\"");
        let Some(i) = raw.find(&needle) else { continue };
        let rest = raw[i + needle.len()..].trim_start();
        let Some(rest) = rest.strip_prefix(':').map(str::trim_start) else {
            continue;
        };
        let Some(mut it) = rest.strip_prefix('"').map(str::chars) else {
            continue;
        };
        let mut out = String::new();
        while let Some(c) = it.next() {
            match c {
                '\\' => match it.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('/') => out.push('/'),
                    Some('u') => {
                        let hex: String = (0..4).filter_map(|_| it.next()).collect();
                        match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            Some(ch) => out.push(ch),
                            None => out.push_str(&format!("\\u{hex}")),
                        }
                    }
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => break,
                },
                '"' => return Some(out),
                c => out.push(c),
            }
        }
        // 被截断在半截：已读到的部分就是正文，别再丢掉
        if !out.trim().is_empty() {
            return Some(out);
        }
    }
    None
}

/// 正文整段就是那段 JSON 时，取 `instruction` 而不是把 JSON 当指令回填。
///
/// 有的模型不调工具，却把 `{"instruction": "…"}` 写进 `content`（实测于小参数模型）。
/// 直接回填那段 JSON，用户还得自己把壳剥掉。
fn instruction_from_content(content: &str) -> String {
    let trimmed = strip_whole_fence(content.trim()).trim();
    if trimmed.starts_with('{') {
        if let Some(text) = text_from_braced(trimmed) {
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    content.to_string()
}

/// 清理模型输出，得到「可以直接回填输入框」的正文。
///
/// 三件事，都是实测里模型真会做的事：
/// 1. **整段包在代码围栏里**（```…```）——回填后输入框里出现三个反引号，用户还得手删；
/// 2. **带一句前言**（「优化后的指令如下：」）——它不是指令的一部分；
/// 3. 末尾多余的空白行。
///
/// 只剥**整体**包裹的围栏：正文内部本来就可能含代码块，按行删围栏会把用户的示例代码破坏掉。
pub fn clean_output(raw: &str) -> String {
    let mut t = raw.trim();
    t = strip_leading_label(t);
    t = strip_whole_fence(t);
    t = strip_leading_label(t);
    let t = t.trim();
    // 三个以上连续空行压成两个（模型爱在段落之间留一大片）。
    let mut out: Vec<&str> = Vec::new();
    let mut blank = 0usize;
    for line in t.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 2 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push(line);
    }
    crate::platform::text::truncate_chars(out.join("\n").trim_end(), MAX_OUTPUT_CHARS)
}

/// 剥掉模型爱加的一行前言：`优化后的指令：` / `改写结果：` / `Here is ...:` 之类。
///
/// 判据收紧到「整行只有『标签 + 冒号』」：`目标：把 X 改成 Y` 这种**正文本身**就以冒号
/// 分节，绝不能当成前言剥掉——那会把用户真正的第一节整个删掉。
fn strip_leading_label(s: &str) -> &str {
    const LABELS: [&str; 7] = [
        "优化后的指令",
        "优化后",
        "改写后的指令",
        "改写后",
        "改写结果",
        "优化结果",
        "结果",
    ];
    let Some(first) = s.split_inclusive('\n').next() else {
        return s;
    };
    let head = first.trim();
    let is_label = LABELS.iter().any(|l| {
        ['：', ':']
            .iter()
            .any(|sep| head == format!("{l}{sep}") || head == format!("**{l}**{sep}"))
    });
    if is_label {
        &s[first.len()..]
    } else {
        s
    }
}

/// 剥掉**整体**包裹的 Markdown 代码围栏（首行 ```lang、末行 ```）。
pub(crate) fn strip_whole_fence(s: &str) -> &str {
    let t = s.trim();
    if !t.starts_with("```") {
        return t;
    }
    let after_open = match t.find('\n') {
        Some(i) => &t[i + 1..],
        None => return t,
    };
    let trimmed_end = after_open.trim_end();
    if !trimmed_end.ends_with("```") {
        return t;
    }
    let body = &trimmed_end[..trimmed_end.len() - 3];
    // 只有**一对**围栏时才剥：正文里还有 ``` 说明那是内容里的代码块。
    if body.contains("```") {
        return t;
    }
    body.trim()
}
