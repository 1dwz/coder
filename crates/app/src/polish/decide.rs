//! 「把选择丢回用户」的**唯一判据**与确定性删除（`polish.rs` 撞 1200 行上限后整段搬来）。
//!
//! 搬出来**语义一行未改**：判据、常量、切分方式全部照搬，只把 `super::` 前缀调过来。
//! 为什么单独一个文件：`polish.rs` 主体是「一次调用的生命周期」，本节只回答一个问题——
//! **成品里哪几句该删**。两者的改动理由完全不同（判据会因误伤调整，生命周期基本不动）。

/// 结尾那个问号属于**代码**吗（两种情况：整段像代码 / 落在未闭合的行内代码段里）。
///
/// 第二种是那一行被写进反引号时的形态：`…错误：`let v = load()?`。判据是「结尾问号之前的
/// 反引号个数为奇数」——闭合的行内代码段总是成对出现，奇数说明这个 `?` 还在代码段内部。
/// 这条只在**行尾问号**这一档上跑，不影响其余判据。
fn question_belongs_to_code(s: &str) -> bool {
    looks_like_code(s) || s.matches('`').count() % 2 == 1
}

/// 这一段更像**代码**而不是人话吗（只用于保护 `?` 运算符不被当成问句）。
///
/// 判据取「代码符号 + 代码开头关键词」，不取「有没有中文」：草稿里中文句子夹一行 Rust
/// 是最常见的形态（本仓自己的草稿就这样），而英文提问（`Should I use Redis?`）一个
/// 标记都不含、仍会被判成待决。
///
/// 只列**不可能出现在自然语言句尾**的符号：`;` `{` `}` `=>` `->` `::` `==` `//`。
/// 刻意不含 `(` `)` `=` 单独出现——`Should I call foo(x)?` 是问句而不是代码，
/// 把它当代码放过去只会多留一句问句，代价远小于删掉一行代码。
fn looks_like_code(s: &str) -> bool {
    const MARKERS: [&str; 8] = ["=>", "->", "::", "==", ";", "{", "}", "//"];
    if MARKERS.iter().any(|m| s.contains(m)) {
        return true;
    }
    const HEADS: [&str; 8] = [
        "let ", "fn ", "pub ", "use ", "impl ", "struct ", "enum ", "#",
    ];
    let head = s.trim_start();
    HEADS.iter().any(|k| head.starts_with(k))
}

/// 一个句子是否「把选择丢回用户」（待决语句）——**唯一判据**。
///
/// 三条命中其一即算：
/// ① 去掉尾部空白与收尾括号/引号后**以 `？` / `?` 结束**；
/// ② 句子里含「把选择丢回用户」的措辞（`由你决定` / `任选其一` / `请你选择` …）；
/// ③ 句子以确认请求开头（`待确认` / `请确认` / `是否需要` / `需要我` …）。
///
/// **刻意不按「含『是否』」判**：`验收是否通过以 cargo test 为准` 是一条事实要求，
/// 按词删会把内容改坏（那比多说一句更糟）。
fn is_pending_sentence(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    // 问号常被收尾括号包着：`…吗？」`、`…吗？」）`
    let core = t.trim_end_matches(|c: char| "」』”\"')）】 \t\u{3000}".contains(c));
    if core.ends_with('？') || core.ends_with('?') {
        // **代码里的 `?` 不是问号**，两种形态都要挡：
        // - 代码行就地结尾（Rust 的 `?` 运算符：`let v = load()?;`）；
        // - 那一行被写进了**行内代码段**（`` `let v = load()? `` 断在半句里）。
        // 实测（部署后真打 `/polish` 端点）：模型把草稿原样抄成「…错误：`let v = load()?;`」，
        // 前半句里一个句末问号都不缺、`looks_like_code` 也看不见（`let` 不在句首），
        // 于是整句被当问句删掉，结果以「`;`，由该行透传错误。」开头。
        // 取舍与下面「刻意不按『是否』判」一致：宁可漏删一句真问句，也不能删掉代码。
        if !question_belongs_to_code(core) {
            return true;
        }
    }
    const HANDS_BACK: [&str; 8] = [
        "由你决定",
        "由你来定",
        "由你选择",
        "请你选择",
        "请自行选择",
        "任选其一",
        "你来定",
        "你来选",
    ];
    if HANDS_BACK.iter().any(|k| t.contains(k)) {
        return true;
    }
    const ASK: [&str; 6] = [
        "待确认",
        "请确认",
        "请你确认",
        "是否需要",
        "需要我",
        "要不要",
    ];
    ASK.iter()
        .any(|k| t.starts_with(k) || t.contains(&format!("{k}：")) || t.contains(&format!("{k}:")))
}

/// 删掉产物里「把选择丢回用户」的句子，并回答删了几处。
///
/// 为什么是「删」而不是「改写」：把问句改写成一句结论需要理解语义，机械改写只会编出
/// 一个与草稿无关的假定；而这类句子本来就是「用户还得自己填的空白」，删掉后剩余正文
/// 仍是可执行的。交付时把删除数报给调用方（[`super::Optimized::removed_pending`]），
/// 用户至少知道模型原本想问什么。
///
/// 按行 → 按句切分，**保留其它句子的原样**（包括行结构）：用户可能已经在草稿里写了多条要求。
pub fn decide(text: &str) -> (String, usize) {
    let (out, removed) = decide_with_removed(text);
    (out, removed.len())
}

/// 同 [`decide`]，但把删掉的句子原样交出来。
///
/// 为什么要交出原文：只报条数时，一旦判据误伤（把一行代码当成问句删掉），日志里唯一的
/// 痕迹是「删了 N 处」——N 看不出删的是什么。部署后真打 `/polish` 端点实测就撞过一次：
/// `removed_pending=1`、产物以「`;`，由该行透传错误。」开头，而日志无从判断被删的是哪句。
/// 调用方把前几段写进 warn，下次误伤能当场定位。
pub fn decide_with_removed(text: &str) -> (String, Vec<String>) {
    let mut out: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let mut kept = String::new();
        let mut buf = String::new();
        let mut line_removed = 0usize;
        for ch in line.chars() {
            buf.push(ch);
            if matches!(ch, '。' | '？' | '！' | '?' | '!') {
                if is_pending_sentence(&buf) {
                    line_removed += 1;
                    removed.push(buf.trim().to_string());
                } else {
                    kept.push_str(&buf);
                }
                buf.clear();
            }
        }
        if !buf.is_empty() {
            if is_pending_sentence(&buf) {
                line_removed += 1;
                removed.push(buf.trim().to_string());
            } else {
                kept.push_str(&buf);
            }
        }
        // 整行都是待询问句时不保留空行（模型常把「待确认：…？」单独写一行）
        if line_removed > 0 && kept.trim().is_empty() {
            continue;
        }
        out.push(kept.trim_end().to_string());
    }
    (out.join("\n").trim().to_string(), removed)
}
