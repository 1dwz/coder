//! `edit` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

/// 历史用例的运行入口：一律按**缺省档**（`WriteSandbox::Off`）跑。
///
/// 同名的本地定义会遮蔽 `use super::*` 带进来的那个 `run`，于是二十多个既有调用点一字不改、
/// 语义也不变——路径策略的用例单独显式调 `super::run(.., Workspace, ..)`，两种档位各有各的
/// 断言，不会出现「顺手加一道路径校验，把历史用例的语义悄悄改掉」。
async fn run(cwd: &Path, args: &Value) -> ExecuteResponse {
    super::run(cwd, WriteSandbox::Off, args).await
}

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
    assert!(e.contains("read_file"), "应提示重新读取原文: {e}");
    // 文件未被改动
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
    let (ending, mixed, endings) = detect_line_endings(b"a\rb\rc\r");
    assert_eq!(ending, "\r", "纯 CR 文件主导行尾应为 \\r");
    assert!(!mixed, "风格一致不应判为混合: {endings:?}");
    assert_eq!(endings, vec!["\r", "\r", "\r"]);

    // 纯 LF
    let (e2, m2, _) = detect_line_endings(b"a\nb\n");
    assert_eq!(e2, "\n");
    assert!(!m2);

    // 纯 CRLF
    let (e3, m3, _) = detect_line_endings(b"a\r\nb\r\n");
    assert_eq!(e3, "\r\n");
    assert!(!m3);

    // 混合：CRLF 与其他风格并存
    let (_, m4, _) = detect_line_endings(b"a\r\nb\n");
    assert!(m4, "CRLF 与 LF 并存应判为混合");

    // 无换行：默认 LF，且不误判为混合
    let (e5, m5, endings5) = detect_line_endings(b"single line");
    assert_eq!(e5, "\n");
    assert!(!m5);
    assert!(endings5.is_empty());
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

/// `edit_file` 的写路径档位接线：workspace 档下区外目标被拒**且原文件不变**，
/// 区内目标照常可写。
///
/// 为什么「原文件不变」必须单独断言：`edit_file` 是新内容先算完、再统一落盘的两段式，
/// 若只在落盘循环里加校验，报告会先打出 `✓ edit #1` 才失败——模型会以为改动生效了。
/// 校验放在 [`apply_file`] 开头（读文件之前）才是「拒绝 = 零动作」。
///
/// 反向对照：把 `apply_file` 的判定改成恒 `Ok` → 区外那条即红（会真的写进去）。
#[tokio::test]
async fn edit_file_按档位拒区外写入且原文件不变() {
    let ws = crate::test_support::fresh_temp_dir("edit-sandbox-ws");
    let out = crate::test_support::fresh_temp_dir("edit-sandbox-out");
    let target = out.join("t.txt");
    std::fs::write(&target, "before\n").unwrap();

    let r = super::run(
        &ws,
        WriteSandbox::Workspace,
        &json!({"path": target, "old_string": "before", "new_string": "after"}),
    )
    .await;
    assert!(!r.ok, "workspace 档必须拒绝改区外文件");
    let text = r.error.unwrap_or_default();
    assert!(text.contains("允许的根"), "拒绝文案要可操作: {text}");
    assert!(
        !text.contains("✓ edit #1"),
        "被拒时不得先打出成功行（模型会以为改动生效了）: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "before\n",
        "拒绝必须零动作"
    );

    // 对照：区内照常可写（拒绝不能来自「edit_file 一律失败」）
    std::fs::write(ws.join("t.txt"), "before\n").unwrap();
    let ok = super::run(
        &ws,
        WriteSandbox::Workspace,
        &json!({"path": "t.txt", "old_string": "before", "new_string": "after"}),
    )
    .await;
    assert!(ok.ok, "区内必须可写: {:?}", ok.error);
    assert_eq!(
        std::fs::read_to_string(ws.join("t.txt")).unwrap(),
        "after\n"
    );

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&out);
}
