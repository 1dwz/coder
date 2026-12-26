//! `edit` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

#[test]
fn matching_modes() {
    assert_eq!(count("a\nb", "a"), vec![0]);
    assert_eq!(norm("a\r\nb ", Fuzzy::Auto), "a\nb");
}
#[tokio::test]
async fn batch_and_occurrence() {
    let d = std::env::temp_dir().join(format!("coder-edit-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("a.txt"), "x\nx\ny\n").unwrap();
    let r=run(&d,&json!({"path":"a.txt","edits":[{"oldText":"x","newText":"a","occurrence":2},{"oldText":"y","newText":"b"}]})).await;
    assert!(r.ok);
    assert_eq!(
        std::fs::read_to_string(d.join("a.txt")).unwrap(),
        "x\na\nb\n"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// 混合行尾必须逐行保留：对存在 CRLF 的文件做一次与行尾无关的编辑，
/// 不得把其中纯 LF 的行也改成 CRLF（旧实现全局 replace 会静默整篇改写）。
#[tokio::test]
async fn 混合行尾编辑不整篇改写() {
    let d = std::env::temp_dir().join(format!("coder-edit-eol-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // 第 1、3 行 CRLF，第 2 行纯 LF
    std::fs::write(d.join("m.txt"), "a\r\nb\nc\r\n").unwrap();
    let r = run(
        &d,
        &json!({"path":"m.txt","old_string":"b","new_string":"B"}),
    )
    .await;
    assert!(r.ok, "编辑应成功: {:?}", r.error);
    assert_eq!(
        std::fs::read_to_string(d.join("m.txt")).unwrap(),
        "a\r\nB\nc\r\n",
        "只应改 B，纯 LF 行不得被改成 CRLF"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// 插入文本内部的多行换行应被转换为文件的行尾风格（保持一致性）。
#[tokio::test]
async fn 多行插入换行转为文件行尾() {
    let d = std::env::temp_dir().join(format!("coder-edit-eol2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("w.txt"), "x\r\ny\r\n").unwrap();
    let r = run(
        &d,
        &json!({"path":"w.txt","old_string":"y","new_string":"p\nq"}),
    )
    .await;
    assert!(r.ok, "编辑应成功: {:?}", r.error);
    assert_eq!(
        std::fs::read_to_string(d.join("w.txt")).unwrap(),
        "x\r\np\r\nq\r\n",
        "插入文本内的 \\n 应转为 CRLF，且不产生 \\r\\r\\n"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// 旧实现：对每个字符位置重新 norm 整个前缀（O(n²)），作为行为基准。
fn original_offset_reference(
    original: &str,
    normalized_offset: usize,
    fuzzy: Fuzzy,
) -> Option<usize> {
    if fuzzy == Fuzzy::Off {
        return Some(normalized_offset);
    }
    for (i, _) in original.char_indices() {
        if norm(&original[..i], fuzzy).len() == normalized_offset {
            return Some(i);
        }
    }
    if norm(original, fuzzy).len() == normalized_offset {
        Some(original.len())
    } else {
        None
    }
}

/// 写入失败时报告必须自洽：整体为失败态，并指明该文件未落盘（不能只留逐条 ✓ 行）。
/// 用只读文件制造确定性写入失败。
#[cfg(windows)]
#[tokio::test]
async fn 写入失败时报告整体失败() {
    let d = std::env::temp_dir().join(format!("coder-edit-ro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("ro.txt");
    std::fs::write(&f, "hello world\n").unwrap();
    // 置只读属性 → tokio::fs::write 打开失败
    let mut perms = std::fs::metadata(&f).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&f, perms).unwrap();

    let r = run(
        &d,
        &json!({"path": "ro.txt", "old_string": "hello", "new_string": "HELLO"}),
    )
    .await;
    assert!(!r.ok, "只读文件写入应失败");
    let text = r.error.as_deref().unwrap_or("");
    assert!(
        text.starts_with("✗ edit failed") || text.starts_with("✗ edit aborted"),
        "整体文案应为失败态: {text}"
    );
    // 必须明确「未落盘」，避免只报路径与 IO 错误、让模型以为改动已生效
    assert!(text.contains("未落盘"), "应明确说明该文件未落盘: {text}");
    // 文件内容未改变
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "hello world\n");

    // 清理（先解除只读才能删除）
    // Windows 测试清理：解除本测试自己设置的只读属性才能删目录。
    // 本项目仅面向 Windows（`set_readonly(false)` 在 Unix 上等价于 world-writable，
    // 但该分支在 Unix 上不会执行到——只读文件语义不同，测试前提不成立）。
    let mut perms = std::fs::metadata(&f).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    let _ = std::fs::set_permissions(&f, perms);
    let _ = std::fs::remove_dir_all(&d);
}

/// 优化后的单遍映射必须与旧实现逐点一致（含 CRLF / 行尾空白 / Unicode 标点 / 大小写）。
#[test]
fn original_offset_matches_reference() {
    let samples = [
        "hello world\nsecond line\n",
        "let x = 1;\r\nlet y = 2;\r\n",
        "行尾空白   \n下一行\t\n",
        "中文内容：你好，世界！\n第二段  mixed English.\n",
        " “智能引号” and – dash — em\n",
        "MixedCase Content\nALLCAPS LINE\n",
        "no trailing newline",
        "tabs\t\tand   spaces   \n",
        // 追加的对抗样本：孤立 CR / 混合行尾 / 行内空白后再接内容 / 空行 / 仅标点
        "a\rb\r\nc\nd\r",
        "\n\n\n",
        "line1  \nline2\t\t\nline3 \n",
        "  leading and trailing spaces   \n",
        "“quoted” ‘single’ – en — em − minus\n",
        "中文  mixed\t content\r\n第二行   \n第三\r",
        "a \t \n \t \r\n b",
        // 大小写展开（Aggressive 增量映射必须与逐前缀参考实现等价）
        "İstanbul ß ẞ Straße\nMIXED İ\n",
    ];
    for fuzzy in [Fuzzy::Auto, Fuzzy::Aggressive] {
        for s in samples {
            let norm_len = norm(s, fuzzy).len();
            for off in 0..=norm_len {
                assert_eq!(
                    original_offset(s, off, fuzzy),
                    original_offset_reference(s, off, fuzzy),
                    "fuzzy={fuzzy:?} offset={off} text={s:?}"
                );
            }
        }
    }
}

/// `Fuzzy::Off` 的归一化边界：**换行符始终归一化**（读取路径已统一 CRLF→LF，属基础行为），
/// 而**行尾空白 / 智能标点 / 大小写**才由 `fuzzy` 把关。
///
/// 界定这条边界很重要：`off` 不等于「零归一化」，否则 `run()` 先用 `norm(Off)` 建基准串
/// （`base`）再与 `norm(Off)` 后的 needle 比较的既定流程就会自相矛盾。
#[test]
fn fuzzy_off_仅归一化换行其余保持原样() {
    // 换行：所有模式都统一为 LF
    assert_eq!(norm("a\r\nb\r\n", Fuzzy::Off), "a\nb\n");
    assert_eq!(norm("a\rb", Fuzzy::Off), "a\nb");
    // 行尾空白：off 保留，auto 去除
    assert_eq!(norm("a  \nb\t\n", Fuzzy::Off), "a  \nb\t\n");
    assert_eq!(norm("a  \nb\t\n", Fuzzy::Auto), "a\nb");
    // 智能标点：off 保留，auto 折叠为 ASCII
    assert_eq!(norm("“x” – y", Fuzzy::Off), "“x” – y");
    assert_eq!(norm("“x” – y", Fuzzy::Auto), "\"x\" - y");
    // 大小写：off/auto 保留，aggressive 折叠
    assert_eq!(norm("AbC", Fuzzy::Off), "AbC");
    assert_eq!(norm("AbC", Fuzzy::Auto), "AbC");
    assert_eq!(norm("AbC", Fuzzy::Aggressive), "abc");
}

/// `fuzzy=off` 的偏移映射是恒等映射（不做重算），因此精确匹配路径无需回映射。
#[test]
fn fuzzy_off_偏移为恒等映射() {
    assert_eq!(original_offset("a\r\nb  \n", 3, Fuzzy::Off), Some(3));
    assert_eq!(original_offset("任意文本", 0, Fuzzy::Off), Some(0));
    // 与「按 Off 归一化后」的长度一致（因为 Off 只折叠换行，长度变化可预期）
    let s = "a\r\nb\r\n";
    assert_eq!(norm(s, Fuzzy::Off).len(), 4);
    assert_eq!(original_offset(s, 4, Fuzzy::Off), Some(4));
}

/// 精确匹配是**子串**匹配：off 模式下不因行尾空白差异而失败，
/// 但替换只覆盖匹配到的那一段，行尾空白原样留在文件里。
#[tokio::test]
async fn 精确匹配为子串且不动行尾空白() {
    let d = std::env::temp_dir().join(format!("coder-edit-sub-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("t.txt"), "hello world   \nnext line\n").unwrap();

    let r = run(
        &d,
        &json!({
            "path": "t.txt",
            "old_string": "hello world",
            "new_string": "hi",
            "options": {"fuzzy": "off"}
        }),
    )
    .await;
    assert!(r.ok, "子串匹配应成功: {:?}", r.error);
    assert_eq!(
        std::fs::read_to_string(d.join("t.txt")).unwrap(),
        "hi   \nnext line\n",
        "只替换匹配片段，行尾空白应原样保留"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// 同一次调用里的多条编辑必须**按位置**应用，不能按 `edits[]` 的书写顺序倒着应用。
///
/// 事故形态（生产日志实测 5 次 `编辑范围非法`，2026-11-30 ~ 12-01）：`replacements` 从不排序，
/// 应用循环只做 `.iter().rev()`——那是「按**书写顺序**倒过来」，不是「按**位置**倒过来」。
/// 模型自上而下写两条编辑、前一条会改变长度时，后一条的偏移就落在被改写过的另一处：
/// 轻则撞字符边界被整份拒写（用户看到的是「编辑失败」），重则**改错位置且不报错**。
///
/// 反向对照：删掉 `apply_file` 里那句 `replacements.sort_by_key` → 本用例内容断言红
/// （实测得到 `A-bb---b`，期望 `A---bbbb`）。
#[tokio::test]
async fn 多条编辑按位置而非书写顺序应用() {
    let d = std::env::temp_dir().join(format!("coder-edit-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("t.txt"), "aaaa-bbbb\n").unwrap();

    let r = run(
        &d,
        &json!({
            "path": "t.txt",
            "edits": [
                // 书写顺序 = 文档顺序（先改靠后的 `-`，再改靠前的 `aaaa`）
                {"oldText": "-", "newText": "---"},
                {"oldText": "aaaa", "newText": "A"}
            ]
        }),
    )
    .await;
    assert!(r.ok, "两条编辑都应成功: {:?}", r.error);
    assert_eq!(
        std::fs::read_to_string(d.join("t.txt")).unwrap(),
        "A---bbbb\n",
        "两条编辑都必须落在各自原来的位置（顺序错误会把 `---` 插进 bbbb 中间）"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// `similar`：匹配失败时要指出「最相似的第几行」，这是模型自我纠错的关键线索。
/// 此前该分支从未被执行过（所有测试的 oldText 都能匹配上）。
#[test]
fn similar_给出最相似行() {
    let base = "alpha\nbeta\ngamma\ndelta\n";
    // 「gama」少了一个 m —— 最相似的是第 3 行 gamma
    let (line_no, text) = similar(base, "gama").expect("应找到相似行");
    assert_eq!(line_no, 3, "应指向 gamma 所在行（1-based）");
    assert_eq!(text.trim(), "gamma");

    // 完全无关的内容也可能命中「首个字符相同」的行，但不应 panic
    // （原来这里写成 `is_none() || is_some()`，是恒真式：任何实现都通过，零信息量）
    let _ = similar(base, "zzz");
    // 空 base / 空 old 不应 panic
    let _ = similar("", "x");
    let _ = similar(base, "");
}

/// 未命中时的错误报告**不得把模型给的整段片段原样回显**。
///
/// 为何必须有（2026-12 审查 P1）：`old_string` 常常是从文件里拄来的，可能几十到几百 KB。
/// 旧实现把它整段写进失败行（`shown` 只转义、不裁剪），而 `edit_file` 当时还在
/// `limit::self_truncating` 白名单里，于是这段原文**绕过统一预算**直揞上下文。
/// `similar()` 回显的「最相似那一行」同理（一条 min.js / 单行 JSON 可达数百 KB）。
///
/// 反向对照：把 `shown` 改回「只转义不裁剪」→ 本条红（报告长度 ≥ 片段长度）。
#[tokio::test]
async fn 未命中报告不得回显整段片段() {
    let d = std::env::temp_dir().join(format!("coder-edit-huge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // 文件里有一条极长的单行（模拟 min.js）：`similar()` 会把它当成「最相似行」回显。
    let long_line = "x".repeat(120_000);
    std::fs::write(d.join("m.js"), format!("{long_line}\nlet a = 1;\n")).unwrap();
    // 模型给了一段同样巨大、但未命中的片段
    let huge_old = "y".repeat(80_000);

    let r = run(
        &d,
        &json!({"path": "m.js", "old_string": huge_old, "new_string": "z"}),
    )
    .await;
    assert!(!r.ok, "不可匹配的 oldText 必须失败");
    let e = r.error.unwrap();
    assert!(
        e.contains("未找到"),
        "仍要说清是未命中: {}",
        &e[..e.len().min(200)]
    );
    assert!(
        e.len() < 1000,
        "失败报告必须被裁剪，实际 {} 字节（会把整段原文铺进上下文）",
        e.len()
    );
    assert!(e.contains("已截断"), "被截掉的部分要如实报出来: {e}");

    let _ = std::fs::remove_dir_all(&d);
}

/// 匹配失败时的错误报告必须含「最相似行」提示与行内容，便于模型重新读取后修正。
#[tokio::test]
async fn 匹配失败报告含相似行线索() {
    let d = std::env::temp_dir().join(format!("coder-edit-hint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("h.txt"),
        "fn main() {\n    println!(\"hello\");\n}\n",
    )
    .unwrap();

    let r = run(
        &d,
        &json!({"path": "h.txt", "old_string": "fn main()  {", "new_string": "x"}),
    )
    .await;
    assert!(!r.ok, "不可匹配的 oldText 必须失败");
    let e = r.error.unwrap();
    assert!(e.contains("未找到"), "应说明未找到: {e}");
    assert!(
        e.contains("最相似第") && e.contains("fn main() {"),
        "应给出最相似行内容作为线索: {e}"
    );
    assert!(e.contains("read_file"), "应提示重新读取原文: {e}"); // 文件未被改动
    assert_eq!(
        std::fs::read_to_string(d.join("h.txt")).unwrap(),
        "fn main() {\n    println!(\"hello\");\n}\n"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// files[] 多文件批量编辑：一次调用改多个文件，且各有各的逐条报告。
#[tokio::test]
async fn 多文件批量编辑() {
    let d = std::env::temp_dir().join(format!("coder-edit-multi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("a.txt"), "old-a\n").unwrap();
    std::fs::write(d.join("b.txt"), "old-b\n").unwrap();

    let r = run(
        &d,
        &json!({"files": [
            {"path": "a.txt", "edits": [{"oldText": "old-a", "newText": "new-a"}]},
            {"path": "b.txt", "edits": [{"oldText": "old-b", "newText": "new-b"}]}
        ]}),
    )
    .await;
    assert!(r.ok, "批量编辑应成功: {:?}", r.error);
    let out = r.output.unwrap();
    assert!(
        out.contains("a.txt") && out.contains("b.txt"),
        "应逐文件报告: {out}"
    );
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "new-a\n");
    assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "new-b\n");
    let _ = std::fs::remove_dir_all(&d);
}

/// `requireAll=true`：任一编辑失败则**整批不写入**，文件保持原样。
#[tokio::test]
async fn require_all_一个失败则全不写入() {
    let d = std::env::temp_dir().join(format!("coder-edit-all-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let original = "keep me\n";
    std::fs::write(d.join("r.txt"), original).unwrap();

    let r = run(
        &d,
        &json!({
            "path": "r.txt",
            "edits": [
                {"oldText": "keep", "newText": "KEEP"},
                {"oldText": "no-such-text", "newText": "x"}
            ],
            "options": {"requireAll": true}
        }),
    )
    .await;
    assert!(!r.ok, "requireAll 有失败项应整体失败");
    let e = r.error.unwrap();
    assert!(e.contains("aborted"), "应明确是 aborted: {e}");
    assert!(e.contains("未写入"), "应说明未写入: {e}");
    assert_eq!(
        std::fs::read_to_string(d.join("r.txt")).unwrap(),
        original,
        "requireAll 失败时文件必须保持原样"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// `dryRun=true`：报告「将应用」但**不落盘**。
#[tokio::test]
async fn dry_run_只预览不写入() {
    let d = std::env::temp_dir().join(format!("coder-edit-dry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let original = "preview only\n";
    std::fs::write(d.join("d.txt"), original).unwrap();

    let r = run(
        &d,
        &json!({
            "path": "d.txt",
            "old_string": "preview",
            "new_string": "PREVIEW",
            "options": {"dryRun": true}
        }),
    )
    .await;
    assert!(r.ok, "dryRun 应返回成功: {:?}", r.error);
    let out = r.output.unwrap();
    assert!(out.contains("DRY RUN"), "应标注 DRY RUN: {out}");
    assert!(out.contains("未写入"), "应说明未写入: {out}");
    assert_eq!(
        std::fs::read_to_string(d.join("d.txt")).unwrap(),
        original,
        "dryRun 不得改动文件"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// 重叠编辑必须被拒绝（否则两个替换会错位拼接成乱码）。
///
/// 契约细节：默认是「部分成功仍写入」——重叠的那条失败、成功的那条照常落盘，
/// 整体 `ok=false` 并逐条报告。这里同时钉住这两件事，避免以后误改成
/// 「一条冲突就整文件回滚」（那与工具描述不符）或「冲突也照样应用」。
#[tokio::test]
async fn 重叠编辑被拒绝且已成功项仍落盘() {
    let d = std::env::temp_dir().join(format!("coder-edit-overlap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("o.txt"), "abcdef\n").unwrap();

    let r = run(
        &d,
        &json!({
            "path": "o.txt",
            "edits": [
                {"oldText": "abcd", "newText": "X"},
                {"oldText": "cdef", "newText": "Y"}
            ]
        }),
    )
    .await;
    // 整体失败并明确指出重叠
    assert!(!r.ok, "存在重叠编辑时整体应为失败态");
    let e = r.error.unwrap();
    assert!(e.contains("重叠"), "应说明是重叠冲突: {e}");
    assert!(e.contains("edit failed"), "应给整体失败文案: {e}");
    // 默认部分成功语义：第 1 条已落盘、第 2 条被拒（结果不是错位拼接的乱码）
    assert_eq!(
        std::fs::read_to_string(d.join("o.txt")).unwrap(),
        "Xef\n",
        "默认语义下已成功的编辑仍写入，且不得产生错位拼接"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// **一段「未找到」若能用「去掉行首制表符」解释，报错必须点出来。**
///
/// 反向对照：删掉 `tab_prefix_explains` 的调用（`sep_tip` 恒为空串），本用例红。
///
/// 为什么（2026-11-05 生产库实测）：某会话里 `edit_file` 失败 18 次，失败样本的
/// `oldText` **全部以 `\\t` 开头**——`read_file` 的输出格式正是 `{no:>5}\t{text}`，
/// 模型复制时把行号后的分隔制表符当成了缩进。而 `fuzzy=auto` 救不了它（`norm` 只做
/// `trim_end`，行尾）。旧报错只说「请复制 read_file 原文或重新读取」——模型照着做
/// 又带上同一列，于是同一句错误反复出现。
///
/// **只诊断、不自动改**：直接按剥完的片段去改会命中文件里另一处的中间部分
/// （「改错位置」会静默损坏代码，见记忆里那条被推翻的修法）。所以这里断言的是
/// 「报错说了这件事」**且**「磁盘零改动」。
#[tokio::test]
async fn 行首多带制表符时报错要点明() {
    let d = std::env::temp_dir().join(format!("coder-edit-tabtip-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // 文件用**空格**缩进；模型抄来的片段每行都以制表符开头。
    std::fs::write(d.join("t.ts"), "function f() {\n  return 1;\n}\n").unwrap();

    let r = run(
        &d,
        &json!({
            "path": "t.ts",
            "edits": [{"oldText": "\t  return 1;", "newText": "  return 2;"}]
        }),
    )
    .await;
    assert!(!r.ok, "这段确实不在文件里，必须是失败态");
    let e = r.error.unwrap();
    assert!(
        e.contains("制表符") && e.contains("行号"),
        "报错必须点明「行号后的制表符被一起抄进来了」这个具体成因（否则模型只会再读一遍、再失败一次）: {e}"
    );
    assert_eq!(
        std::fs::read_to_string(d.join("t.ts")).unwrap(),
        "function f() {\n  return 1;\n}\n",
        "只诊断，不得改盘"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// 提示不得误报：片段多带制表符、但**去掉也找不到**时，不出现这个提示。
#[tokio::test]
async fn 去掉制表符也找不到时不提制表符() {
    let d = std::env::temp_dir().join(format!("coder-edit-tabtip-neg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("t.ts"), "完全无关的内容\n").unwrap();
    let r = run(
        &d,
        &json!({"path": "t.ts", "edits": [{"oldText": "\t不存在的片段", "newText": "X"}]}),
    )
    .await;
    let e = r.error.unwrap();
    assert!(
        !e.contains("行号"),
        "去掉制表符也找不到时，提「行号分隔符」只会把模型带偏: {e}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// **一处都没应用成功时，回执不能说「已应用的编辑已写入」。**
///
/// 反向对照：把 `total_fail > 0` 那个分支改回原样（永远拼「已应用的编辑已写入」），
/// 本用例红。
///
/// 为什么（2026-11-05 生产库实测）：同一个会话里这条文案出现了 **33 次**，形状都是
/// `✗ edit failed：0 个应用，1 个失败；已应用的编辑已写入`。前半句说零处成功，
/// 后半句说「应用了的已写入」——0 个应用的情况下后半句是**空话**，却让整句读起来
/// 自相矛盾。模型看到「已写入」会怀疑文件已改，进而重新读文件确认、或不敢重试，
/// 而真相很简单：这段原文没找到，**磁盘零改动**。
/// 说清「什么都没写」比补充一句恒真的安慰话有用得多。
#[tokio::test]
async fn 零处应用成功时不说已写入() {
    let d = std::env::temp_dir().join(format!("coder-edit-zero-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("z.txt"), "原文\n").unwrap();

    let r = run(
        &d,
        &json!({"path": "z.txt", "edits": [{"oldText": "找不到的片段", "newText": "X"}]}),
    )
    .await;
    assert!(!r.ok, "一处都没成功时必须是失败态");
    let e = r.error.unwrap();
    assert!(
        !e.contains("已应用的编辑已写入"),
        "0 个应用时不得说「已应用的编辑已写入」（自相矛盾，模型会怀疑文件被改）: {e}"
    );
    assert!(
        e.contains("未改动") || e.contains("没有写") || e.contains("零"),
        "必须明确说磁盘零改动: {e}"
    );
    assert_eq!(
        std::fs::read_to_string(d.join("z.txt")).unwrap(),
        "原文\n",
        "前提：磁盘确实没变"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// 重叠冲突 + `requireAll=true`：整批回滚，文件保持原样。
#[tokio::test]
async fn 重叠编辑加requireAll时整批回滚() {
    let d = std::env::temp_dir().join(format!("coder-edit-ovall-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let original = "abcdef\n";
    std::fs::write(d.join("o2.txt"), original).unwrap();

    let r = run(
        &d,
        &json!({
            "path": "o2.txt",
            "edits": [
                {"oldText": "abcd", "newText": "X"},
                {"oldText": "cdef", "newText": "Y"}
            ],
            "options": {"requireAll": true}
        }),
    )
    .await;
    assert!(!r.ok);
    assert!(r.error.as_deref().unwrap_or("").contains("aborted"));
    assert_eq!(
        std::fs::read_to_string(d.join("o2.txt")).unwrap(),
        original,
        "requireAll 时冲突必须导致整批不写入"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// **回归（2026-10-28 实测）**：`old_string` 命中多处时**不得静默只改第一处**。
///
/// 旧行为：`old_string="alpha"`、文件里有 3 处 `alpha` → 只改第 1 处，返回
/// `✓ 已应用 1 个编辑`（`ok=true`）。模型明明看见 3 处、拿到的却是「成功」，
/// 两处改动静默丢失。同一情形下 `edits[]` 形式反而会报「出现 N 次」，两种入参口径不一致。
///
/// 断言同时盯住三件事：① 不得判成功；② 必须报出「出现 3 次」这个数字；
/// ③ 必须给出旧式形式**真的有**的两条出路（`replace_all` / `occurrence`）。
/// 反向对照：把 `parse` 里的 `None` 改回 `Some(1)`，本用例即红（文件被改且返回 ok）。
#[tokio::test]
async fn old_string命中多处时拒改并给出出路() {
    let d = crate::test_support::fresh_temp_dir("coder-edit-ambig");
    let original = "alpha\nbeta\nalpha\ngamma\nalpha\n";
    std::fs::write(d.join("a.txt"), original).unwrap();

    let r = run(
        &d,
        &json!({"path":"a.txt","old_string":"alpha","new_string":"X"}),
    )
    .await;
    assert!(!r.ok, "歧义应判失败而不是静默改第一处");
    let e = r.error.as_deref().unwrap_or("");
    assert!(e.contains("出现 3 次"), "必须报出命中次数: {e}");
    assert!(e.contains("replace_all"), "应给出 replace_all 出路: {e}");
    assert!(e.contains("occurrence"), "应给出 occurrence 出路: {e}");
    assert_eq!(
        std::fs::read_to_string(d.join("a.txt")).unwrap(),
        original,
        "拒改时文件必须一字不变"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// **回归（2026-10-28 实测）**：`replace_all=true` 必须**全部**替换。
///
/// 旧行为：`Some(0)` 被当成「取第 0 处」直接落成 `pos[0]`，于是
/// `replace_all:true` 只改第一处（实测：三处 `alpha` 的文件改完后另两处仍在原样），
/// 返回却是 `✓` —— 一个声明了却不生效的开关比没有它更糟。
/// 反向对照：把 `targets` 里 `n == 0` 分支的 `pos.clone()` 改回 `vec![pos[0]]`，本用例即红。
#[tokio::test]
async fn replace_all全部替换而不是只改第一处() {
    let d = crate::test_support::fresh_temp_dir("coder-edit-replaceall");
    std::fs::write(d.join("r.txt"), "alpha\nbeta\nalpha\nalpha\n").unwrap();
    let r = run(
        &d,
        &json!({"path":"r.txt","old_string":"alpha","new_string":"X","replace_all":true}),
    )
    .await;
    assert!(r.ok, "replace_all 应成功: {:?}", r.error);
    assert_eq!(
        std::fs::read_to_string(d.join("r.txt")).unwrap(),
        "X\nbeta\nX\nX\n",
        "三处 alpha 必须全部被替换"
    );
    let out = r.output.unwrap_or_default();
    assert!(out.contains("3"), "报告应写出替换了几处: {out}");
    let _ = std::fs::remove_dir_all(&d);
}

/// `edits[]` 形式命中多处（且未给 occurrence）时必须报错而不是取第一处。
///
/// 它与 `old_string命中多处时拒改并给出出路` 是**两种入参**同一条纪律：
/// 不论走哪条入口，歧义都不能被静默解释。
#[tokio::test]
async fn edits中的歧义也拒改() {
    let d = crate::test_support::fresh_temp_dir("coder-edit-ambig-edits");
    let original = "dup\ndup\n";
    std::fs::write(d.join("m.txt"), original).unwrap();
    let r = run(
        &d,
        &json!({"path":"m.txt","edits":[{"oldText":"dup","newText":"Z"}]}),
    )
    .await;
    assert!(!r.ok, "edits 形式歧义也应失败");
    let e = r.error.as_deref().unwrap_or("");
    assert!(e.contains("出现 2 次"), "应报命中次数: {e}");
    assert!(e.contains("occurrence"), "edits 形式应指向 occurrence: {e}");
    assert_eq!(std::fs::read_to_string(d.join("m.txt")).unwrap(), original);
    let _ = std::fs::remove_dir_all(&d);
}

/// **回归（2026-10-28 实测）**：`edit_file` 传目录时必须点名类型错配。
///
/// 旧行为：与 `read_file` 同一条读取路径，落到 Windows 的
/// `文件读取失败: 拒绝访问。 (os error 5)` —— 读起来是权限问题。
/// 这一条是修 `read_file` 时**漏掉的同源分支**（round-02 复跑时发现），
/// 单独留用例防止下次又只修一半。
/// 反向对照：把 `apply_file` 里那段 `path.is_dir()` 判断删掉，本用例即红。
#[tokio::test]
async fn 目录被拒绝并指出改用list_dir() {
    let d = crate::test_support::fresh_temp_dir("coder-edit-dir");
    std::fs::create_dir_all(d.join("sub")).unwrap();
    let r = run(&d, &json!({"path":"sub","old_string":"x","new_string":"y"})).await;
    assert!(!r.ok, "编辑目录应失败");
    let e = r.error.as_deref().unwrap_or("");
    assert!(e.contains("是目录"), "应说明这是目录: {e}");
    assert!(e.contains("list_dir"), "应给出正确工具: {e}");
    assert!(!e.contains("os error 5"), "不得只剩一句权限错误: {e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// 空 oldText 必须被拒绝：它会在每个位置匹配，语义上无意义且极易误改全文。
#[tokio::test]
async fn 空oldText被拒绝() {
    let d = std::env::temp_dir().join(format!("coder-edit-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("e.txt"), "content\n").unwrap();

    let r = run(
        &d,
        &json!({"path": "e.txt", "edits": [{"oldText": "", "newText": "X"}]}),
    )
    .await;
    assert!(!r.ok, "空 oldText 应被拒绝");
    assert!(r.error.as_deref().unwrap_or("").contains("不能为空"));
    assert_eq!(
        std::fs::read_to_string(d.join("e.txt")).unwrap(),
        "content\n"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// 二进制 / 空文件必须被明确拒绝并给出替代方案（与 read_file 同一口径）。
#[tokio::test]
async fn 二进制与空文件被拒绝() {
    let d = std::env::temp_dir().join(format!("coder-edit-bin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("bin.dat"), [0u8, 1, 2, 3, 0]).unwrap();
    std::fs::write(d.join("empty.txt"), "").unwrap();

    let bin = run(
        &d,
        &json!({"path": "bin.dat", "old_string": "a", "new_string": "b"}),
    )
    .await;
    assert!(!bin.ok, "二进制文件应被拒绝");
    assert!(bin.error.as_deref().unwrap_or("").contains("二进制"));

    let empty = run(
        &d,
        &json!({"path": "empty.txt", "old_string": "a", "new_string": "b"}),
    )
    .await;
    assert!(!empty.ok, "空文件应被拒绝");
    assert!(
        empty.error.as_deref().unwrap_or("").contains("write_file"),
        "空文件应引导改用 write_file"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// 文件不存在时读取失败必须给出可读错误，不得 panic。
#[tokio::test]
async fn 文件不存在给出错误() {
    let d = std::env::temp_dir().join(format!("coder-edit-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();

    let r = run(
        &d,
        &json!({"path": "nope.txt", "old_string": "a", "new_string": "b"}),
    )
    .await;
    assert!(!r.ok);
    assert!(r.error.as_deref().unwrap_or("").contains("读取失败"));
    let _ = std::fs::remove_dir_all(&d);
}

/// 缺 path 参数必须报错（参数校验路径不得 panic）。
#[tokio::test]
async fn 缺少path报错() {
    let d = std::env::temp_dir().join(format!("coder-edit-nopath-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let r = run(&d, &json!({"old_string": "a", "new_string": "b"})).await;
    assert!(!r.ok);
    assert!(r.error.as_deref().unwrap_or("").contains("缺少 path"));
    let _ = std::fs::remove_dir_all(&d);
}

/// 单独 CR（老式 Mac 行尾）作为主导行尾时必须被识别并保留，
/// 不得被当成 LF 处理而产生整篇伪 diff。
#[test]
fn detect_line_endings_识别孤立CR() {
    // 纯 CR 文件
    let (ending, mixed, endings) = detect_line_endings("a\rb\rc\r");
    assert_eq!(ending, "\r", "纯 CR 文件主导行尾应为 \\r");
    assert!(!mixed, "风格一致不应判为混合: {endings:?}");
    assert_eq!(endings, vec!["\r", "\r", "\r"]);

    // 纯 LF
    let (e2, m2, _) = detect_line_endings("a\nb\n");
    assert_eq!(e2, "\n");
    assert!(!m2);

    // 纯 CRLF
    let (e3, m3, _) = detect_line_endings("a\r\nb\r\n");
    assert_eq!(e3, "\r\n");
    assert!(!m3);

    // 混合：CRLF 与其他风格并存
    let (_, m4, _) = detect_line_endings("a\r\nb\n");
    assert!(m4, "CRLF 与 LF 并存应判为混合");

    // 无换行：默认 LF，且不误判为混合
    let (e5, m5, endings5) = detect_line_endings("single line");
    assert_eq!(e5, "\n");
    assert!(!m5);
    assert!(endings5.is_empty());
}

/// 缺失 `newText` / `new_string` 不得静默默认空串把原文删掉。
///
/// 反向对照：把 `edits()` / 旧式分支的 `ok_or_else` 改回 `unwrap_or_default()` →
/// 文件被改成空串、`r.ok` 为 true，本用例红。
#[tokio::test]
async fn 缺少newText不得默认空串删除原文() {
    let d = std::env::temp_dir().join(format!("coder-edit-nonew-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("a.txt"), "hello").unwrap();

    let r = run(&d, &json!({"path":"a.txt","edits":[{"oldText":"hello"}]})).await;
    assert!(!r.ok, "缺 newText 必须拒绝: {:?}", r.output);
    assert!(
        r.error.as_deref().unwrap_or("").contains("newText"),
        "错误要指明缺 newText: {:?}",
        r.error
    );
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "hello");

    let r = run(&d, &json!({"path":"a.txt","old_string":"hello"})).await;
    assert!(!r.ok, "旧式缺 new_string 必须拒绝: {:?}", r.output);
    assert!(
        r.error.as_deref().unwrap_or("").contains("new_string"),
        "错误要指明缺 new_string: {:?}",
        r.error
    );
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "hello");
    let _ = std::fs::remove_dir_all(&d);
}

/// `files[]` 里同一路径写两次（含 `./` 变体）必须拒绝，不能后一条静默覆盖前一条。
///
/// 反向对照：删掉 `run()` 开头的查重循环 → 两条都报告成功但第一条编辑丢失，本用例红。
#[tokio::test]
async fn files数组重复路径必须拒绝() {
    let d = std::env::temp_dir().join(format!("coder-edit-dup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("a.txt"), "abc").unwrap();
    let r = run(
        &d,
        &json!({"files":[
            {"path":"a.txt","edits":[{"oldText":"a","newText":"X"}]},
            {"path":"./a.txt","edits":[{"oldText":"b","newText":"Y"}]}
        ]}),
    )
    .await;
    assert!(!r.ok, "重复路径必须拒绝: {:?}", r.output);
    assert!(
        r.error.as_deref().unwrap_or("").contains("多次"),
        "错误要点名重复: {:?}",
        r.error
    );
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "abc");
    let _ = std::fs::remove_dir_all(&d);
}

/// UTF-16LE + CRLF 文件编辑后必须保留 CRLF（旧实现按原始字节扫描把 0D 00 0A 00 误判混合）。
///
/// 反向对照：把 `detect_line_endings` 改回扫 `&raw` → 解析出混合行尾、整篇转 LF，本用例红。
#[tokio::test]
async fn utf16文件编辑保留crlf行尾() {
    let d = std::env::temp_dir().join(format!("coder-edit-utf16-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let mut raw: Vec<u8> = vec![0xFF, 0xFE];
    for u in "a\r\nb\r\n".encode_utf16() {
        raw.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(d.join("w.txt"), raw).unwrap();

    let r = run(
        &d,
        &json!({"path":"w.txt","old_string":"b","new_string":"B"}),
    )
    .await;
    assert!(r.ok, "UTF-16 编辑应成功: {:?}", r.error);
    let out = crate::platform::encoding::decode_text_preserving_newlines(
        &std::fs::read(d.join("w.txt")).unwrap(),
    );
    assert_eq!(out, "a\r\nB\r\n", "UTF-16 CRLF 文件不得被改成 LF");
    let _ = std::fs::remove_dir_all(&d);
}

/// 混合行尾文件的两种处理路径必须区分清楚（此前该分支无覆盖）：
///
/// - 行尾数量与原文一致 → 逐行还原原有风格（保住混合行尾，不产生伪 diff）；
/// - 行尾数量不一致（编辑增删了行）→ 逐行序列对不齐，退化为全篇主导风格。
///
/// 注意判据是「行尾个数」而非「行数」：`split('\n')` 的段数比行尾数多 1。
#[test]
fn restore_line_endings_混合时按行尾数量决定是否退化() {
    let original_endings = vec!["\r\n", "\n", "\r\n"]; // 原文 3 个行尾

    // 数量一致（3 个行尾，形态 = 3 段 + 末尾一行无换行）→ 逐行还原
    let per_line = restore_line_endings("l1\nl2\nl3\nl4", "\r\n", true, &original_endings);
    assert_eq!(
        per_line, "l1\r\nl2\nl3\r\nl4",
        "行尾数量一致时应逐行还原原有风格（保留混合）"
    );

    // 数量不一致（编辑多插入了一行 → 4 个行尾 vs 原文 3 个）→ 退化为主导风格
    let fallback = restore_line_endings("a\nb\nc\nd\ne", "\r\n", true, &original_endings);
    assert_eq!(
        fallback, "a\r\nb\r\nc\r\nd\r\ne",
        "行尾数量不一致时应退化为主导风格（全部统一）"
    );

    // 数量不一致（编辑删了行 → 2 个行尾）同样退化
    let fewer = restore_line_endings("x\ny\nz", "\r\n", true, &original_endings);
    assert_eq!(fewer, "x\r\ny\r\nz", "行数减少也应退化为主导风格");
}

/// 非混合文件：插入文本内的换行必须全部转成文件的主导风格（含孤立 CR 文件）。
#[test]
fn restore_line_endings_非混合全部统一() {
    // CRLF 文件
    assert_eq!(restore_line_endings("a\nb", "\r\n", false, &[]), "a\r\nb");
    // 孤立 CR 文件
    assert_eq!(restore_line_endings("a\nb", "\r", false, &[]), "a\rb");
    // LF 文件：原样
    assert_eq!(restore_line_endings("a\nb", "\n", false, &[]), "a\nb");
}

/// **回归护栏（实测线上事故）**：`oldText` 含 CRLF 时，精确匹配的长度必须按
/// **归一化后**的文本算。
///
/// 旧实现用 `e.old.len()`（未折叠的原始字节长）作为替换长度，而匹配是在
/// `norm(.., Fuzzy::Off)` 折叠过 `\r\n`→`\n` 的文本上做的——每处 CRLF 多算 1 字节，
/// 范围右端被推出匹配区间；当它落在多字节字符（汉字）内部时
/// `replace_range` 直接 panic（`end of range should be a character boundary`）。
///
/// 实测：线上 6 个 run 因该 panic 被杀，落库均为上述文案；真实数据形态是
/// 「oldText 含 CRLF（模型从 CRLF 文件直接复制）」且其后紧邻汉字。
#[tokio::test]
async fn CRLF老文本的长度按归一化算不得panic() {
    let d = std::env::temp_dir().join(format!("coder-edit-crlf-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // 被匹配段落之后**紧跟汉字**（无换行）：偏移差 1 字节就会切进「中」字内部。
    // oldText 含 2 个 CRLF → 折叠后短 2 字节；右端多走 2 字节即落入汉字中间。
    std::fs::write(d.join("c.txt"), "a\r\nb\r\nc中文尾部\r\n").unwrap();
    let r = run(
        &d,
        &json!({
            "path": "c.txt",
            "old_string": "a\r\nb\r\nc",
            "new_string": "X"
        }),
    )
    .await;
    // 修复前：此处 `replace_range` 直接 panic（宿主整个任务被杀）
    assert!(
        r.ok,
        "含 CRLF 的 oldText 不得 panic，应正常应用: {:?}",
        r.error
    );
    let after = std::fs::read_to_string(d.join("c.txt")).unwrap();
    assert!(after.starts_with('X'), "替换应生效，实际: {after:?}");
    assert!(
        after.contains("中文尾部"),
        "替换后的尾部必须完整保留，实际: {after:?}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// `edit_file` 必须走**原子写**：落盘后不残留 `.tmp`，且目标文件内容完整。
///
/// 守的真缺陷：`edit_file` 原先直接 `tokio::fs::write`。断电 / 看门狗强杀 / 磁盘满时
/// 目标文件会被截成 0 字节或半截源码，且无从回滚——它是改源码的主入口，代价是用户的
/// 工程本身。`write_file` 一直用原子写，两个写工具在这一点上必须同口径。
///
/// 为什么断言「无 `.tmp` 残留」：原子写的临时文件必须由 rename 生效或被清理。
/// 若只在 rename 失败时清理、成功路径忘了，目录里就会长期堆积 `.tmp` 垃圾
/// （每次编辑一个），既污染工作区又会被 `list_files` 当成候选文件列出来。
///
/// 反向对照：把落盘循环改回 `tokio::fs::write`，本条**不会**立刻变红（裸写同样不留
/// `.tmp`）——所以它守的是「不能退化回会留垃圾/半截文件的实现」，真正的半截文件
/// 只能靠进程中断复现，不宜在单测里造假崩溃。这里同时断言内容完整与目录干净。
#[tokio::test]
async fn edit_file_落盘不留临时文件且内容完整() {
    let d = crate::test_support::fresh_temp_dir("edit-atomic");
    let target = d.join("a.txt");
    std::fs::write(&target, "第一行\n第二行\n").unwrap();

    let r = super::run(
        &d,
        &json!({"path": "a.txt", "old_string": "第二行", "new_string": "改过的第二行"}),
    )
    .await;
    assert!(r.ok, "编辑应成功: {:?}", r.error);
    let after = std::fs::read_to_string(&target).unwrap();
    assert_eq!(after, "第一行\n改过的第二行\n", "内容必须完整落盘");

    // 目录里只应剩目标文件本身：原子写的临时文件必须已被 rename 消费掉
    let leftovers: Vec<String> = std::fs::read_dir(&d)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "原子写成功后不得残留临时文件: {leftovers:?}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// **回归（2026-11-17）**：`edits[].occurrence: 0` 的语义必须明确，不能被静默改写。
///
/// 现状：`edits()` 用 `.filter(|&n| n > 0)` 把 `Some(0)` 变成 `None`（= 要求唯一），
/// 而应用层 `Some(0)` 的语义是 **replace_all（全部）**。于是「我想全改」被静默读成
/// 「必须唯一」：文件里有多处命中时报「出现 N 次」并**拒绝修改**，而用户/模型
/// 以为自己已经说了「全改」。
///
/// 这是 `代码质量基线.md` 里那一族：一个字段的取值被另一层悄悄换成**另一种含义**，
/// 两层都给不出错误，只在行为上相反。
///
/// 修法：`occurrence: 0` 直接报错并指出两条正确写法（`replace_all: true` 或
/// `occurrence: 1`）。不把它当成 replace_all 的别名——那会让「0」有两个含义，
/// 而 schema 已声明 `minimum: 1`。
#[tokio::test]
async fn edit_file的occurrence零必须报错而不是变成要求唯一() {
    let dir = std::env::temp_dir().join(format!("coder-edit-occ0-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "alpha\nbeta\nalpha\n").unwrap();

    // occurrence: 0 —— 必须报错，且说清两条正确写法
    let r = super::run(
        &dir,
        &serde_json::json!({
            "path": "a.txt",
            "edits": [{"oldText": "alpha", "newText": "ALPHA", "occurrence": 0}]
        }),
    )
    .await;
    // 解析期错误走 `ExecuteResponse::err`（`r.error`），不是 `r.output`。
    assert!(
        !r.ok,
        "occurrence: 0 必须被判为失败，不能静默按「要求唯一」处理"
    );
    let text = format!(
        "{}{}",
        r.output.unwrap_or_default(),
        r.error.unwrap_or_default()
    );
    assert!(
        text.contains("replace_all") && text.contains("occurrence"),
        "报错必须指出正确写法（replace_all 与 occurrence 都要提到）: {text}"
    );

    // 文件必须一字未改（失败的编辑不得落盘）
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "alpha\nbeta\nalpha\n",
        "被拒的编辑不得改动文件"
    );

    // 正确写法仍工作：replace_all 改全部
    let ok = super::run(
        &dir,
        &serde_json::json!({
            "path": "a.txt",
            "old_string": "alpha",
            "new_string": "ALPHA",
            "replace_all": true
        }),
    )
    .await;
    assert!(ok.ok, "replace_all 必须可用");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "ALPHA\nbeta\nALPHA\n",
        "replace_all 应改全部两处"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 超大文件必须**在读之前**就被拒（2026-12 对抗审查第十七轮 P1）。
///
/// 守的失败模式：编辑引擎要把整份正文归一化成一份 `base`（匹配用），fuzzy 档再来一份，
/// 加上原始字节与解码后的 `String`，一个大文件至少 4 份全量副本——宿主是 7×24 不重启的
/// 常驻进程，一次分配失败就是 abort，所有会话一起停。旧实现在 `read` 之后什么都没查。
///
/// 断言三条：被拒、理由点名上限并指向 write_file、文件一个字节都没变。
///
/// 反向对照：把 `metadata` 那段大小检查删掉 → 第 1 条断言红（会真的去读并尝试编辑）。
#[tokio::test]
async fn 超过上限的文件在读之前就拒绝() {
    let d = std::env::temp_dir().join(format!("coder-edit-big-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let path = d.join("big.txt");
    // 上限 + 1 MiB：真写盘（不靠稀疏文件，避免 metadata 与 read 的读数不一致）
    let body = "a".repeat(MAX_EDIT_FILE_BYTES as usize + 1024 * 1024);
    std::fs::write(&path, &body).unwrap();
    let before_len = std::fs::metadata(&path).unwrap().len();

    let r = run(
        &d,
        &json!({"path": "big.txt", "edits": [{"oldText": "aaa", "newText": "b"}]}),
    )
    .await;

    let out = r
        .error
        .clone()
        .unwrap_or_else(|| r.output.clone().unwrap_or_default());
    assert!(!r.ok, "超过上限必须失败，实际: {out}");
    assert!(
        out.contains("超过 edit_file 的上限"),
        "拒绝理由必须点名上限（用户才知道换个办法而不是原样重试）: {out}"
    );
    assert!(out.contains("write_file"), "必须指出可用的替代办法: {out}");
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        before_len,
        "被拒时文件必须一个字节都没变"
    );

    let _ = std::fs::remove_dir_all(&d);
}

/// `requireAll=true` 且**写盘阶段**失败时，文案不得说「未写入任何文件」
/// （2026-12 对抗审查第十七轮 P1）。
///
/// 守的失败模式：`requireAll` 只在**匹配阶段**做「有一个失败就全不写」的兜底；
/// 一旦进入写盘循环，前面的文件已经落盘且**没有回滚机制**。旧实现在写盘失败后
/// `total_fail > 0` 走的是同一句 `requireAll=true … 未写入任何文件`——
/// 与磁盘状态正相反，模型据此会以为「什么都没改，重来一遍就好」，或者放弃核对
/// 已经被改掉的那个文件。
///
/// 构造：两个文件，第一个可写、第二个设成只读（Windows 上 rename 覆盖只读目标失败，
/// 子代理已实测）。断言：第一个真的被改了、第二个没变、文案说「部分修改」。
///
/// 反向对照：把 `if write_failed_files > 0` 那一支删掉 → 第二条断言红（文案变回
/// 「未写入任何文件」）。
#[tokio::test]
async fn 写盘阶段失败时不得说成未写入任何文件() {
    // 目录名必须与本文件里其它用例**互不相同**：前缀重复 ⇒ 两个并行用例共用同一个目录，
    // 各自的 `remove_dir_all` 会把对方正在用的文件删掉（实测 `require_all_一个失败则全不写入`
    // 因此偶发 `NotFound`）。
    let d = std::env::temp_dir().join(format!("coder-edit-partial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("a.txt"), "alpha\n").unwrap();
    std::fs::write(d.join("b.txt"), "beta\n").unwrap();
    // 只读：Windows 上 rename 覆盖只读目标会失败
    let mut perm = std::fs::metadata(d.join("b.txt")).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(d.join("b.txt"), perm).unwrap();

    let r = run(
        &d,
        &json!({
            "options": {"requireAll": true},
            "files": [
                {"path": "a.txt", "edits": [{"oldText": "alpha", "newText": "ALPHA"}]},
                {"path": "b.txt", "edits": [{"oldText": "beta", "newText": "BETA"}]}
            ]
        }),
    )
    .await;

    let out = r
        .error
        .clone()
        .unwrap_or_else(|| r.output.clone().unwrap_or_default());
    assert!(
        std::fs::read_to_string(d.join("a.txt"))
            .unwrap()
            .contains("ALPHA"),
        "前置条件：第一个文件必须真的被写进去了（否则本用例测的不是「部分落盘」这条路径）"
    );
    assert!(
        std::fs::read_to_string(d.join("b.txt"))
            .unwrap()
            .contains("beta"),
        "只读文件必须保持原样"
    );
    assert!(
        !out.contains("未写入任何文件"),
        "写盘阶段失败时磁盘已部分修改，不得说成未写入任何文件: {out}"
    );
    assert!(
        out.contains("部分修改"),
        "必须如实说明磁盘处于部分修改状态: {out}"
    );

    // 还原只读，否则删不掉（`PermissionsExt` 的位操作代替 `set_readonly(false)`：
    // clippy 的 `permissions_set_readonly_false` 明确指出后者在 Unix 上会把权限放宽成 0666）
    let mut perm = std::fs::metadata(d.join("b.txt")).unwrap().permissions();
    #[cfg(windows)]
    {
        // 临时目录要能删掉，必须还原只读位。clippy 提醒「Unix 上 set_readonly(false)
        // 会放宽成 0666」——这里只在 Windows 分支执行，那条警告不适用。
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        perm.set_mode(0o644);
    }
    std::fs::set_permissions(d.join("b.txt"), perm).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}
