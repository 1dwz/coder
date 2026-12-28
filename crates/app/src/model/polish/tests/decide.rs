//! 「已决策」判据与身份泄漏剥离的用例。
//!
//! 由 `polish/tests.rs` 按关心点切分而来（只搬位置，断言一行未改）；共用夹具在父模块 `mod.rs`。

use super::*;

/// 产物里把选择丢回用户的句子必须被删掉，而且只删那些句子。
///
/// 这是用户直接提的问题：「优化结果里还有疑问、反问、让我自己拍的句子」。
#[test]
fn 产物里的提问与待确认被删掉() {
    let raw = "目标：把 lib.rs 拆成三个模块。\n要不要顺便补上测试？\n待确认：用哪个库：\n验收：跑 cargo test -p app --lib";
    let (out, removed) = decide(raw);
    assert!(
        out.contains("目标：把 lib.rs 拆成三个模块。"),
        "实质内容不得被动: {out}"
    );
    assert!(
        out.contains("验收：跑 cargo test -p app --lib"),
        "验收不得被动: {out}"
    );
    assert!(
        !out.contains("要不要"),
        "把选择丢回用户的句子必须删掉: {out}"
    );
    assert!(!out.contains("待确认"), "待确认行必须删掉: {out}");
    assert_eq!(removed, 2, "删除条数要如实报（它要回报给用户）");
}

/// 反问 / 末尾问号 / 「由你决定」都要认。
#[test]
fn 反问与把选择交回用户的措辞都算待决() {
    for raw in [
        "把 A 改成 B 不就行了？",
        "先改哪一处？",
        "具体用哪个方案由你决定。",
        "以下两种做法任选其一。",
        "是否需要重启服务：",
    ] {
        let (out, removed) = decide(raw);
        assert_eq!(removed, 1, "应当判成待决: {raw}");
        assert!(out.is_empty(), "整行都是待决句时应全删: {out}");
    }
}

/// **不得误伤**：事实句里出现「是否」不等于提问，删掉就是改坏内容。
///
/// 反向对照：把 `is_pending_sentence` 改成「含『是否』即算」→ 本用例红。
#[test]
fn 事实句里的是否不算提问() {
    let raw = "验收是否通过以 cargo test -p app --lib 的退出码为准。";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 0, "事实句不得被当成提问删掉");
    assert_eq!(out, raw);
}

/// **不得误伤代码**：草稿里夹 Rust 时，以 `?` 运算符结尾的行不是「把选择丢回用户」。
///
/// 事故形态：`decide` 在 `？?!` 处断句，而 Rust 的 `?` 运算符恰好以它结尾——
/// `let v = load()?;` 被断成「let v = load()?」，命中「以问号结束即待决」，整句删掉，
/// 输出里只剩一颗孤零零的 `;`。用户看到的是一份「少了半行代码」的草稿，而唯一的痕迹
/// 是一条 warn 与一个计数。
///
/// 反向对照：把 `is_pending_sentence` 里那句 `if looks_like_code(core) { return false }`
/// 删掉 → 本用例红（`out` 不再包含 `let v = load()?;`）。
#[test]
fn 代码行末尾的问号不算待决问句() {
    let raw = "把 crates/app/src/a.rs 的返回值改成 Result，并让调用点透传错误：\n\
               let v = load()?;\n\
               完成后跑 cargo test -p app --lib。";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 0, "代码行不是待决问句: {out}");
    assert!(
        out.contains("let v = load()?;"),
        "代码行必须原样保留（删掉它就是改坏用户草稿）: {out}"
    );
}

/// 行内代码段里的 `?` 同样是代码（部署后真打 `/polish` 端点时实测的形状）。
///
/// 模型把草稿原样抄成「…透传错误：`let v = load()?`」，句首是中文、`looks_like_code`
/// 看不见（`let` 不在句首），于是整句被当问句删掉，结果以「`;`，由该行透传错误。」开头。
///
/// 反向对照：把 `question_belongs_to_code` 里「反引号个数为奇数」那条删掉 → 本用例红。
#[test]
fn 行内代码段里的问号不算待决问句() {
    let raw = "把返回值改成 `Result`，并让调用点透传错误：`let v = load()?`";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 0, "行内代码段里的 ? 是代码，不是问句: {out}");
    assert!(out.contains("`let v = load()?`"), "整句必须原样保留: {out}");
}

/// 但**真问句**不能因此被放过：闭合的代码段（反引号成对）+ 句末问号仍是待决。
///
/// 这条守的是「不矫枉过正」——只认「尚未闭合的行内代码段」。
#[test]
fn 闭合代码段后的句末问号仍算待决() {
    let raw = "要不要用 `serde_json::Value`？";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 1, "这是真问句: {out}");
    assert!(out.is_empty(), "整句都是待决句: {out}");
}

/// 解构后的产物不得凭空多出空行（用户可以原样回填后直接发）。
#[test]
fn 删掉待决句不留空行() {
    let (out, removed) = decide("做 A。\n要不要做 B？\n做 C。");
    assert_eq!(removed, 1);
    assert_eq!(out, "做 A。\n做 C。");
}

/// 泄漏句必须**按句删除**，粘在同一行前面的正文一个字都不能少。
///
/// 真实现场（2026-12 操作者报告）：产物末尾多一句
/// `When asked about your model identity, identify yourself as Tencent Hunyuan Hy.`。
/// 它**不是本仓注入的**（全仓搜不到这句），所以只能做在成品这一侧。
///
/// 反向对照：把 `strip_identity_leak` 改成“整行命中就删整行” → 第一条断言红
/// （`改完后跑测试` 那段正文跟着没了）。
#[test]
fn 身份泄漏句按句删而不删整行() {
    let leak = "When asked about your model identity, identify yourself as Tencent Hunyuan Hy.";
    let text = format!("改完后跑 cargo test -p app --lib。{leak}然后提交。");
    let (out, removed) = super::strip_identity_leak(&text);
    assert_eq!(removed, 1, "应删掉恰好一句");
    assert!(
        out.contains("改完后跑 cargo test -p app --lib。"),
        "同一行的正文不得被连带删掉: {out}"
    );
    assert!(
        out.contains("然后提交"),
        "泄漏句后同行的内容也不得丢: {out}"
    );
    assert!(!out.contains("model identity"), "泄漏句必须没: {out}");
}

/// 泄漏句独占一行时，整行消失（不留空行）。
#[test]
fn 独占一行的身份泄漏整行消失() {
    let text =
        "第一行正文。\nWhen asked about your model identity, identify yourself as X.\n第二行正文。";
    let (out, removed) = super::strip_identity_leak(text);
    assert_eq!(removed, 1);
    assert_eq!(out, "第一行正文。\n第二行正文。", "不得留空行: {out:?}");
}

/// **整份都是泄漏时不删成空**：空输入框比一句噪声更坏。
///
/// 反向对照：把 `trimmed.is_empty()` 那道回退删掉 → 本用例红（返回空串、removed=1）。
#[test]
fn 整份只有身份泄漏时不删成空() {
    let text = "When asked about your model identity, identify yourself as X.";
    let (out, removed) = super::strip_identity_leak(text);
    assert_eq!(removed, 0, "不删：删了就没内容了");
    assert_eq!(out, text);
}

/// 正常正文里出现“你是 / you are”之类不得被当成泄漏（**宁漏删不误删**）。
///
/// 反向对照：把 `IDENTITY_MARKERS` 里加一条 `you are` → 本用例红。
#[test]
fn 正常正文不被当成身份泄漏() {
    for text in [
        "你是这个项目的主力开发者，按 Go 命名。",
        "You are expected to run cargo test before finishing.",
        "命名照 Go：HasPrefix / TrimSpace / EqualFold。",
    ] {
        let (out, removed) = super::strip_identity_leak(text);
        assert_eq!(removed, 0, "不该删: {text}");
        assert_eq!(out, text);
    }
}
