//! `limit` 的回归用例：预算语义、UTF-8 边界、续读提示的三种情形。
//!
//! 反向对照（都实测过）：把 [`fit`] 的 `truncated` 判定从「恰好等于上限也算」改回只在
//! `by_lines || by_bytes` 时置位，`fit_恰好触到行数上限也报截断` 即红；
//! 把 [`hint_for`] 的 `by_bytes` 分支删掉、改为无条件建议调大行数，
//! `fit_字节预算先到时不建议调大行数` 即红。

use super::*;

/// 行数与字节都在预算内：原样返回、不出提示、`truncated=false`。
#[test]
fn fit_未超预算不改动() {
    let text = "a\nb\nc";
    let f = fit(text, 10, 1024, Slice::Head, Some("max_lines"), None, None);
    assert!(!f.truncated);
    assert_eq!(f.lines, text);
    assert_eq!((f.total_lines, f.shown_lines), (3, 3));
    assert_eq!(f.note("头 3 行"), "", "未裁剪时不得追加任何尾巴");
}

/// Head/Tail 各自保对方向：命令输出保尾（报错在最后），文件读取保头（入口在最前）。
#[test]
fn fit_两个方向各自保对位置() {
    let text = (0..10)
        .map(|i| format!("L{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let head = fit(&text, 3, 1024, Slice::Head, Some("max_lines"), None, None);
    assert_eq!(head.lines, "L0\nL1\nL2");
    assert!(head.truncated && head.total_lines == 10);

    let tail = fit(&text, 3, 1024, Slice::Tail, Some("max_lines"), None, None);
    assert_eq!(tail.lines, "L7\nL8\nL9", "尾部模式必须给出最后三行");
}

/// 字节预算从 **Tail 模式的下游**切：保尾而不是保头。
///
/// 反向对照：把 `Slice::Tail` 分支改回 `truncate_bytes`（保头），本用例的红点在于
/// `last` 不再出现在结果里。
#[test]
fn fit_尾模式字节预算保尾部() {
    let text = (0..5)
        .map(|i| format!("{i}:{}", "x".repeat(99)))
        .collect::<Vec<_>>()
        .join("\n");
    let f = fit(&text, 100, 200, Slice::Tail, None, None, None);
    assert!(f.truncated);
    assert!(
        f.shown_bytes <= 200,
        "字节预算必须真的生效: {}",
        f.shown_bytes
    );
    assert!(
        f.lines.contains("4:"),
        "尾模式的字节切分必须保住最后一行（报错所在）: {:.60}",
        f.lines
    );
    assert!(!f.lines.contains("0:"), "头部应被切掉: {:.60}", f.lines);
}

/// 字节预算不得切出半个 UTF-8 字符（切在字符中间会让整个结果变成 U+FFFD 或被截断）。
#[test]
fn fit_字节预算落在字符边界() {
    let text = "中文中文中文中文中文";
    for max in 1..=text.len() {
        let f = fit(text, 1, max, Slice::Tail, None, None, None);
        // 结果必须是合法 UTF-8（能被构造出来即已满足，这里再断言非空且不 panic 的往返）
        assert!(
            std::str::from_utf8(f.lines.as_bytes()).is_ok(),
            "max={max} 切出了非法 UTF-8"
        );
    }
    // 定点：只给 4 字节 = 最多一个汉字（3 字节），不能是半截
    let f = fit(text, 1, 4, Slice::Tail, None, None, None);
    assert_eq!(
        f.lines, "文",
        "4 字节预算只能放下一个完整汉字: {:?}",
        f.lines
    );
}

/// **恰好**等于行数上限也要报截断：否则「目录就 500 个」与「后面还有」同形。
///
/// 反向对照：把 `truncated` 改回按 `by_lines || by_bytes` 判，本用例即红。
#[test]
fn fit_恰好触到行数上限也报截断() {
    let text = "a\nb\nc";
    let f = fit(text, 3, 1 << 20, Slice::Head, Some("max_lines"), None, None);
    assert!(f.truncated, "行数恰好等于上限时必须仍标记截断");
    assert_eq!(f.lines, text, "内容本身不该被改");
    assert!(f.total_lines == 3);
}

/// 行数先到时，续读提示必须是「调大行数」且给出具体数字。
#[test]
fn fit_行数先到建议调大行数() {
    let text = (0..100)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let f = fit(
        &text,
        10,
        1 << 20,
        Slice::Head,
        Some("max_lines"),
        None,
        None,
    );
    let hint = f
        .next_hint
        .as_ref()
        .expect("还有 90 行未给，必须给续读提示");
    assert!(
        hint.contains("max_lines 调到 20"),
        "续读提示要给出具体参数值: {hint}"
    );
    assert!(hint.contains("90"), "要报出还剩多少行: {hint}");
    assert!(f.note("头 10 行").contains("max_lines 调到 20"));
}

/// `start_line` 是行号起点：续读提示必须给 `shown_lines + 1`，不能套 `max_lines` 的翻倍口径。
///
/// 反向对照：把 `hint_for` 的 `start_line` 特判删掉 → 提示变成 `start_line 调到 20`，本用例红。
#[test]
fn fit_start_line续读提示给下一行而不是翻倍() {
    let text = (1..=100)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let f = fit(
        &text,
        10,
        1 << 20,
        Slice::Head,
        Some("start_line"),
        None,
        None,
    );
    let hint = f.next_hint.as_ref().expect("还有 90 行未给");
    assert!(
        hint.contains("start_line 调到 11"),
        "下一次应从第 11 行开始: {hint}"
    );
    assert!(!hint.contains("调到 20"), "不得翻倍跳过中间内容: {hint}");
}

/// 字节预算先到而**行数还有富余**时，绝不能建议调大行数——那是一句注定失败的建议。
///
/// 反向对照：删掉 `hint_for` 的 `by_bytes` 分支，本用例即红。
#[test]
fn fit_字节预算先到时不建议调大行数() {
    let long = "y".repeat(500);
    let text = (0..5).map(|_| long.as_str()).collect::<Vec<_>>().join("\n");
    let f = fit(&text, 100, 1000, Slice::Tail, Some("max_lines"), None, None);
    assert!(f.truncated);
    assert!(f.shown_lines < f.total_lines, "前置条件：行数还有富余");
    let hint = f.next_hint.as_ref().expect("有内容被切掉就必须给提示");
    assert!(
        !hint.contains("调到"),
        "字节预算先到时不得建议调大行数（行数没到上限）: {hint}"
    );
    assert!(hint.contains("字节上限"), "要说清是谁先到的: {hint}");
}

/// 已给完全部行且无内容被切时不产生续读提示，`note` 明确写「这就是全部」。
#[test]
fn fit_到底了不给续读提示() {
    let text = "a\nb";
    let f = fit(text, 10, 2, Slice::Tail, Some("max_lines"), None, None);
    assert!(f.truncated, "字节预算挡住了");
    assert!(f.next_hint.is_none(), "已到全文末尾，不该再给续读办法");
    assert!(f.line_clipped, "行数没少、字节少了 = 有行被切短");
    let note = f.note("尾 2 行");
    assert!(
        !note.contains("这就是全部"),
        "有行被切短时不得声称这就是全部: {note}"
    );
    assert!(note.contains("截短"), "要说清半截不在: {note}");
}

/// 真正的「到底且完整」才写「这就是全部」。
#[test]
fn fit_真正到底才说这就是全部() {
    // 行数恰好等于上限、内容完整无裁剪：只标记截断（可能还有下一页），
    // 但不该声称「这就是全部可给内容」。
    let f = fit(
        "a\nb\nc",
        3,
        1 << 20,
        Slice::Head,
        Some("max_lines"),
        None,
        None,
    );
    assert!(f.truncated);
    assert!(!f.line_clipped);
    assert!(f.next_hint.is_none());
    // 行与字节都完整：note 不得提「截短」
    assert!(!f.note("头 3 行").contains("截短"));
}

/// 没有续读参数的工具（`next_param: None`）不该收到一条「改参数」的建议。
#[test]
fn fit_无续读参数时不给参数建议() {
    let text = (0..50)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let f = fit(&text, 5, 1 << 20, Slice::Head, None, None, None);
    assert!(f.next_hint.is_none());
}

/// `clamp_line` 按**字符**计（不是字节），且要报出自己截过。
#[test]
fn clamp_line_按字符截断并报出() {
    let (s, t) = clamp_line("abcdef", 3);
    assert_eq!(s, "abc…");
    assert!(t);
    let (s2, t2) = clamp_line("中文中文", 2);
    assert_eq!(s2, "中文…", "按字符计，不按字节");
    assert!(t2);
    let (s3, t3) = clamp_line("abc", 3);
    assert_eq!(s3, "abc");
    assert!(!t3, "恰好等于上限不算截断（单行没有续读语义）");
}

/// `fmt_size` 的三档与 `tail_bytes` 的基本行为。
#[test]
fn fmt_size与tail_bytes() {
    assert_eq!(fmt_size(512), "512B");
    assert_eq!(fmt_size(1024), "1.0KB");
    assert_eq!(fmt_size(12 * 1024), "12.0KB");
    assert_eq!(fmt_size(3 * 1024 * 1024), "3.0MB");
    assert_eq!(tail_bytes("abcdef", 3), "def");
    assert_eq!(tail_bytes("abc", 10), "abc");
    // 起点落在多字节字符中间：退到该字符起点（4 字节预算装得下「中」）。
    assert_eq!(tail_bytes("a中中", 1), "");
    assert_eq!(tail_bytes("中中中", 4), "中");
    // 预算连一个字符都装不下（2 字节 < 单个汉字 3 字节）：返回空串，
    // **不得**违返预算把整个字符塞回去。
    assert_eq!(tail_bytes("a中", 2), "");
}

/// `fit_result`：超预算的结果**落盘**而不是丢掉，且路径写进摘要。
///
/// 反向对照：把 `fit_result` 里那句 `spill::write_full` 改成返回 `None`，
/// `fit_result_超预算落盘并给出路径` 即红（摘要里会变成「落盘失败」）。
#[test]
fn fit_result_超预算落盘并给出路径() {
    let body = "第一行内容第一行内容第一行内容\n".repeat(3000);
    assert!(body.len() > MAX_RESULT_BYTES);
    let f = fit_result(
        &body,
        "mcp__probe__big",
        Some("start_line"),
        Wire::JsonValue { prefix: 0 },
    );
    let p = f.stored.clone().expect("超预算必须落盘");
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        body,
        "落盘的必须是完整原文"
    );
    assert!(f.text.contains(&p), "摘要里必须写出路径");
    assert!(f.text.contains("完整内容未丢弃"), "必须说明没丢内容");
    assert!(f.text.contains("start_line"), "必须给出续读参数");
    assert!(f.text.len() < body.len(), "交给模型的摘要必须比原文小");
    let _ = std::fs::remove_file(p);
}

/// 未超预算：逐字节原样，不落盘、不加尾巴。
#[test]
fn fit_result_未超预算不改动() {
    let text = "ok\n第二行";
    let f = fit_result(
        text,
        "mcp__probe__small",
        Some("start_line"),
        Wire::JsonValue { prefix: 0 },
    );
    assert_eq!(f.text, text);
    assert!(f.stored.is_none(), "未超预算不得落盘");
}

/// 行数先到（字节没到）时也要落盘：丢掉的是**整行**，调行数才拿得回。
///
/// 反向对照：把 `fit_result` 的判据从 `f.truncated` 改成「字节超了才落盘」，
/// 本用例的红点是 `stored.is_none()`。
#[test]
fn fit_result_行数先到也落盘() {
    let body = (0..MAX_RESULT_LINES + 500)
        .map(|i| format!("L{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(body.len() < MAX_RESULT_BYTES, "本用例要求字节预算未到");
    let f = fit_result(
        &body,
        "mcp__probe__lines",
        Some("start_line"),
        Wire::JsonValue { prefix: 0 },
    );
    let p = f.stored.expect("行数超预算也必须落盘");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), body);
    let _ = std::fs::remove_file(p);
}

/// **字节预算按模型读到的体积计**，不是原文长度。
///
/// 工具结果被塞进 JSON 文档时，`serde_json` 把 `"` 写成 `\"`、换行写成 `\n`。
/// **引号密集的单行正文**（MCP 返回的 JSON）实测可到原文的 1.3~1.5 倍；多行正文的差额
/// 只有每行 1 字节（行数预算 2000 行封顶 ≈ 2 KB）。按原文长度判「未超预算」的结果，
/// 在引号密集那种形态下实际占位会超出预算。
///
/// 样本必须**落在两个口径之间**（原文 ≤ 预算 < 转义后），否则两种实现给出同样的判决，
/// 断言就是恒绿的——第一版样本（20000 行单字符）正是栽在这里：行数预算先触发，
/// 两种口径都裁，改坏判据也不红。
///
/// | 口径 | 体积 |
/// | --- | --- |
/// | `text.len()` | 49974（未超预算 → 旧实现不裁） |
/// | `wire_bytes` | 51973（超预算 → 新实现裁 + 落盘） |
///
/// 反向对照（已实测）：把 [`Wire::JsonValue`] 分支的体积函数换成 `verbatim_bytes`，
/// 本用例红在「必须落盘」那一条。
#[test]
fn fit_result_字节预算按模型读到的体积计() {
    // 2000 行 × 24 字符：原文 49999（未超预算），转义后 51999（超预算）。
    // 行数必须 ≤ `MAX_RESULT_LINES`，否则行数预算先触发，两种口径给出同样判决。
    let line = "z".repeat(24);
    let body = (0..MAX_RESULT_LINES - 1)
        .map(|_| line.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.len() < MAX_RESULT_BYTES,
        "本用例要求原文未超预算（{}）",
        body.len()
    );
    assert!(
        wire_bytes(&body) > MAX_RESULT_BYTES,
        "本用例要求转义后超预算（原文 {}，转义后 {}）",
        body.len(),
        wire_bytes(&body)
    );

    let f = fit_result(
        &body,
        "mcp__probe__nl",
        Some("start_line"),
        Wire::JsonValue { prefix: 0 },
    );
    let p = f
        .stored
        .clone()
        .expect("按模型读到的体积已超预算，必须落盘（否则上下文实际占用是预算的两倍）");
    // 交出去的那份（不含提示语）的转义后体积必须在预算内——「预算真的生效」的意思。
    let body_part = f.text.split("\n\n⚠").next().unwrap_or_default();
    assert!(
        wire_bytes(body_part) <= MAX_RESULT_BYTES,
        "摘要正文的转义后体积必须落在预算内：{} > {}",
        wire_bytes(body_part),
        MAX_RESULT_BYTES
    );
    let _ = std::fs::remove_file(p);
}

/// 同一条正文，两种口径必须给出**不同**判决——否则 `Wire` 参数本身就是摆设。
///
/// 样本必须同时满足「行数不越线」（否则行数预算先触发，两种口径都一样）与
/// 「原文 ≤ 预算 < 转义后」：2000 行 × 24 字符 → 原文 49999、转义后 51999。
///
/// 反向对照：把 `Wire::Read` 与 `Wire::JsonValue` 都实现成同一个体积函数，本用例红。
#[test]
fn 两种体积口径对同一正文判决不同() {
    let line = "z".repeat(24);
    let body = (0..MAX_RESULT_LINES - 1)
        .map(|_| line.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.len() < MAX_RESULT_BYTES,
        "未超行数/字节预算：{}",
        body.len()
    );
    assert!(
        wire_bytes(&body) > MAX_RESULT_BYTES,
        "本用例要求转义后超预算（原文 {}，转义后 {}）",
        body.len(),
        wire_bytes(&body)
    );

    let read = fit_result(&body, "probe", Some("start_line"), Wire::Read);
    assert!(
        read.stored.is_none(),
        "按原文体积未超预算：不该裁、不该落盘"
    );

    let json = fit_result(
        &body,
        "probe",
        Some("start_line"),
        Wire::JsonValue { prefix: 0 },
    );
    assert!(
        json.stored.is_some(),
        "同一段内容塞进 JSON 文档后超预算：必须裁并落盘"
    );
    if let Some(p) = json.stored {
        let _ = std::fs::remove_file(p);
    }
}

/// `fit_result`：行数**恰好等于**上限但那就是全文时，不得谎称「上文只是开头」、也不该落盘。
///
/// 为何必须有（2026-12 审查 P3）：`fit` 的 fast-path 把「行数 == 上限」判为 `truncated`（这一条
/// 本身是对的），但 `fit_result` 随即无条件落盘 + 写「上文只是开头，完整内容未丢弃」。
/// 而那种情形下一行也没丢（`next_hint` 为 `None`），模型会据此再发一次 `read_file` 白跑一轮，
/// 临时目录还多留一份完整副本。触发很常见：`background_output {max_lines: 2000}` 恰好拿到 2000 行。
///
/// 反向对照：把 `fit_result` 里那段「恰好触顶」分支删掉 → 本条红（会落盘且文案说「开头」）。
#[test]
fn fit_result_恰好触顶时不得谎称只是开头() {
    // 正好 MAX_RESULT_LINES 行、每行很短：字节预算宽裕，没有下一段可续。
    let body = (0..MAX_RESULT_LINES)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(body.len() < MAX_RESULT_BYTES, "前提：字节预算宽裕");

    let f = fit_result(&body, "probe", Some("start_line"), Wire::Read);
    assert!(
        f.stored.is_none(),
        "全文都在时不得落盘（白多一份副本，还会让模型以为要回读）"
    );
    assert!(
        !f.text.contains("上文只是开头"),
        "一行也没丢，不得说成只给了开头: {}…",
        &f.text[..f.text.len().min(120)]
    );
    assert!(
        f.text.contains("这就是全部"),
        "必须如实说清这就是全部: {}…",
        &f.text[..f.text.len().min(120)]
    );
}

/// 外层 JSON 已占的字节要扣掉：预算是「整个结果」的，不是「只有 output 字段」的。
///
/// 反向对照：把 `Wire::JsonValue { prefix }` 里的 `saturating_sub(prefix)` 去掉，
/// 本用例红（摘要会把预算用满，加上外层后整体越线）。
#[test]
fn fit_result_外层前缀占用从预算里扣() {
    // 正文按**转义后**体积越过「总预算 − 外层」这条线（而不是越过总预算）：
    // 这样「扣了外层」与「没扣外层」两种实现的判决不同——这才叫有区分度的样本。
    let body = "y".repeat(MAX_RESULT_BYTES * 3 / 4);
    let prefix = MAX_RESULT_BYTES / 2;
    assert!(
        wire_bytes(&body) < MAX_RESULT_BYTES,
        "本用例要求：不扣外层时判「未超预算」"
    );
    let f = fit_result(
        &body,
        "mcp__probe__prefix",
        Some("start_line"),
        Wire::JsonValue { prefix },
    );
    assert!(
        f.stored.is_some(),
        "扣除外层后余下的预算装不下它，必须落盘（不扣外层就会放过一条越线 50% 的结果）"
    );
    // 预算保证的是「正文」不越线；提示文案（路径 + 续读办法）按设计写在预算之外——
    // 它是让模型能续读的**唯一**手段，压它就会把「完整内容未丢弃」变成一句空话。
    // 所以这里的宽松量取「提示文案的合理占比」，不是「任意大」。
    assert!(
        wire_bytes(&f.text) <= MAX_RESULT_BYTES - prefix + MAX_RESULT_BYTES / 4,
        "摘要体积必须落在扣除外层后的预算内（允许提示文案的有限溢出）：{} > {}",
        wire_bytes(&f.text),
        MAX_RESULT_BYTES - prefix + MAX_RESULT_BYTES / 4
    );
    if let Some(p) = f.stored {
        let _ = std::fs::remove_file(p);
    }
}

/// `Wire::Read`：不经 JSON 转义时体积就是原长度（差异必须可观测，否则两种口径
/// 之间就没有任何区别，`Wire` 这个参数也就没有存在意义）。
#[test]
fn fit_result_纯文本口径按原长度计() {
    let body = "y".repeat(MAX_RESULT_BYTES + 100);
    let f = fit_result(&body, "probe", Some("start_line"), Wire::Read);
    assert!(f.stored.is_some(), "原文超预算就必须落盘");
    if let Some(p) = f.stored {
        let _ = std::fs::remove_file(p);
    }
}

/// `wire_bytes` 自身：转义确实会让体积变大，且非 ASCII 不改变这个结论。
#[test]
fn wire_bytes_含转义开销() {
    assert_eq!(wire_bytes("abc"), "\"abc\"".len());
    // 换行 1 字节 → `\n` 2 字节；引号 1 字节 → `\"` 2 字节。
    assert_eq!(wire_bytes("\n"), "\"\\n\"".len());
    assert_eq!(wire_bytes("\""), "\"\\\"\"".len());
    assert!(wire_bytes(&"a\n".repeat(1000)) > 2000);
}
