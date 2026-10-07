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
pub fn execute(args: &Value) -> Value {
    match parse_summary(args) {
        Ok(summary) => json!({"ok": true, "finished": true, "summary": summary}),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// 抽出摘要：缺省 / null / 非字符串都视为空串；超长截断。
pub fn parse_summary(args: &Value) -> Result<String, String> {
    let raw = match args.get("summary") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("summary 必须是字符串".into()),
    };
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_SUMMARY_CHARS {
        return Ok(trimmed.to_string());
    }
    let cut: String = trimmed.chars().take(MAX_SUMMARY_CHARS).collect();
    Ok(cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 缺省摘要视为空() {
        assert_eq!(parse_summary(&json!({})).unwrap(), "");
        assert_eq!(parse_summary(&json!({"summary": null})).unwrap(), "");
        assert_eq!(parse_summary(&json!({"summary": "  hi  "})).unwrap(), "hi");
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
        assert_eq!(out.chars().count(), MAX_SUMMARY_CHARS);
        assert!(!out.contains('\u{FFFD}'));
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
