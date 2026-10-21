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
        description: "结束当前任务。只有调用本工具后会话才会正常收尾；\
                      只输出正文、不调用本工具时任务会继续。\
                      已交付完整结果、简单问答或确实无法继续时才调用；\
                      还有未完成的查证/编码/测试/关联改动时禁止调用。\
                      正文里只写简短的过场话：本轮正文会被折叠成一行「过程叙述」（用户仍可展开），\
                      不要把 conclusion 在正文里再说一遍，两边说同一件事只是浪费。\
                      \
                      summary 是本次任务**唯一**的交付结论，会渲染成一张结论卡显示在对话末尾，\
                      用 **HTML** 写（不是 Markdown）观感更好。\
                      可用内联 style 配主题变量，配色随主题自适应：\
                      var(--text) / var(--text-dim) / var(--text-faint) / var(--accent) / var(--accent-2) / \
                      var(--ok) / var(--err) / var(--panel) / var(--panel-2) / var(--panel-3) / \
                      var(--border) / var(--border-soft)。\
                      另有一套预定义类名（已内置样式，直接用即可）：\
                      fcon-section 配 fcon-h 分节；fcon-kpis 容器配 fcon-kpi 指标项、\
                      fcon-kpi-v 指标值、fcon-kpi-k 指标说明；fcon-badge 徽标（可加 fcon-ok / \
                      fcon-warn / fcon-err）；fcon-note 提示块（可加 fcon-warn / fcon-err）；\
                      fcon-list 配 fcon-li 紧凑清单；fcon-file 文件路径；fcon-grid 两栏；fcon-mono 等宽。\
                      表格用标准 <table>（已有样式）。\
                      **必须闭合每一个标签**：漏写 </div> / </p> 会让卡片末尾结构残缺\
                      （浏览器虽会容错补全、内容不会丢，但界面会提示「标签未闭合」）。\
                      不要把块级元素（如 fcon-section 的 <div>）嵌在 <p> 里面——\
                      那在 HTML 里是非法嵌套，必须用 </p> 先收尾。\
                      不要写 <style> / <script> / <link> / <iframe>；\
                      不要用 position / top / left / inset / z-index / float / transform 等\
                      会脱离卡片布局的属性（写了会被剥掉）。\
                      结构建议：一句话结论 → 关键指标与证据 → 未验证项与假设 → 下一步。"
            .into(),
        parameters: params_object(&[(
            "summary",
            string().desc("给用户看的最终结论，**HTML** 全文（唯一交付结论；正文里不要再复述一遍）"),
            false,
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
        }),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// `parse_summary` 的产物：截断后的正文 + 是否真的发生过截断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSummary {
    pub text: String,
    pub truncated: bool,
}

/// 抽出摘要：缺省 / null / 非字符串都视为空串；超长截断。
pub fn parse_summary(args: &Value) -> Result<ParsedSummary, String> {
    let raw = match args.get("summary") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("summary 必须是字符串".into()),
    };
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_SUMMARY_CHARS {
        return Ok(ParsedSummary {
            text: trimmed.to_string(),
            truncated: false,
        });
    }
    Ok(ParsedSummary {
        text: truncate_at_boundary(trimmed),
        truncated: true,
    })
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
    fn 缺省摘要视为空() {
        for (args, want) in [
            (json!({}), ""),
            (json!({"summary": null}), ""),
            (json!({"summary": "  hi  "}), "hi"),
        ] {
            let out = parse_summary(&args).unwrap();
            assert_eq!(out.text, want);
            assert!(!out.truncated, "未超限的摘要不得被标记为已截断");
        }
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
        assert_eq!(out.text.chars().count(), MAX_SUMMARY_CHARS);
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

    /// 纯文本（无标签）超限时按字符截断即可——没有标签也就没有「不闭合」问题。
    #[test]
    fn 纯文本超限按字符截断() {
        let raw = "中".repeat(MAX_SUMMARY_CHARS + 100);
        let out = parse_summary(&json!({ "summary": raw })).unwrap();
        assert_eq!(out.text.chars().count(), MAX_SUMMARY_CHARS);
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
        let exact = "中".repeat(MAX_SUMMARY_CHARS);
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
