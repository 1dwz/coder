//! `ahk_lsp` 的用例：判据（扩展名 / 路径提取 / 目录收集）与呈现（报告文案）。
//!
//! # 反向对照（写在这里，改判据时照着做一遍）
//!
//! | 改坏什么 | 哪条会红 |
//! | --- | --- |
//! | `is_ahk` 去掉 `to_ascii_lowercase` | `扩展名判据不区分大小写` |
//! | `touched_ahk_paths` 对 `dryRun` 不早退 | `dryRun 不诊断` |
//! | `walk` 去掉 `SKIP_DIRS` 判断 | `目录收集跳过噪声目录` |
//! | `walk` 去掉深度上限 | `目录收集…` 里那条「第三层的文件不在结果里」 |
//! | `collect` 不 truncate / 不报 skipped | `目录收集…` 的条数与 skipped 断言 |
//! | `push_body` 把 `timed_out` 分支删掉 | `超时未判定不得渲染成无诊断` |
//! | `push_hidden` 直接不写 | `报告写明被隐藏的条数` |
//! | `after_write` 去掉 `!resp.ok` 早退 | `写入失败时不追加诊断` |

use std::path::{Path, PathBuf};

use super::*;
use crate::test_support::fresh_temp_dir;
use crate::tools::ToolContext;

fn write(dir: &Path, rel: &str, body: &str) -> PathBuf {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).expect("建目录失败");
    }
    std::fs::write(&p, body).expect("写文件失败");
    p
}

fn diag(line: u32, col: u32, severity: u8, message: &str) -> Diag {
    Diag {
        line,
        col,
        severity,
        code: None,
        message: message.to_string(),
    }
}

/// 三种扩展名都要认，且大小写不敏感（真实文件名 `Hotkey.AHK` 很常见）。
#[test]
fn 扩展名判据不区分大小写() {
    for ok in ["a.ahk", "a.ah2", "a.ahk2", "A.AHK", "x/a.Ahk2"] {
        assert!(is_ahk(Path::new(ok)), "{ok} 应认作 AHK 脚本");
    }
    for no in ["a.ps1", "a.ahk.bak", "ahk", "a.txt", "a.ahkx"] {
        assert!(!is_ahk(Path::new(no)), "{no} 不应认作 AHK 脚本");
    }
}

/// 写类工具的参数形状 → 要诊断的绝对路径集合。
///
/// 覆盖四种真实形状：`write_file` 的 `path`、`edit_file` 的单 `path`、`files[]` 的多文件、
/// 以及 `@` 前缀（`edit_file` 允许 `@path`）。
#[test]
fn 写类工具取出要诊断的AHK路径() {
    let dir = fresh_temp_dir("ahk-lsp-paths");

    let one = touched_ahk_paths(
        &dir,
        "write_file",
        &serde_json::json!({ "path": "sub/a.AHK", "content": "x" }),
    );
    assert_eq!(one, vec![dir.join("sub/a.AHK")], "相对路径按 cwd 解析");

    let abs = dir.join("b.ahk");
    let one = touched_ahk_paths(
        &dir,
        "edit_file",
        &serde_json::json!({ "path": abs.to_string_lossy() }),
    );
    assert_eq!(one, vec![abs.clone()], "绝对路径原样使用");

    let many = touched_ahk_paths(
        &dir,
        "edit_file",
        &serde_json::json!({
            "files": [
                { "path": "@c.ahk", "edits": [] },
                { "path": "notes.txt", "edits": [] },
                { "path": "c.ahk", "edits": [] }
            ]
        }),
    );
    assert_eq!(
        many,
        vec![dir.join("c.ahk")],
        "`@` 前缀要剥掉、非 AHK 要跳过、重复路径只留一份"
    );

    let dry = touched_ahk_paths(
        &dir,
        "edit_file",
        &serde_json::json!({ "path": "d.ahk", "options": { "dryRun": true } }),
    );
    assert!(dry.is_empty(), "dryRun 没有落盘，不该诊断");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 目录收集：只认 AHK、跳过噪声目录与隐藏目录、深度有上限、条数有上限且报出被截掉多少。
#[test]
fn 目录收集跳过噪声目录且有上限() {
    let dir = fresh_temp_dir("ahk-lsp-collect");
    write(&dir, "top.ahk", "");
    write(&dir, "sub/one.ahk", "");
    write(&dir, "sub/deep/two.ahk", "");
    // 深度 3：不该被扫到（MAX_DIR_DEPTH = 2）
    write(&dir, "sub/deep/deeper/three.ahk", "");
    // 噪声目录与隐藏目录：都不该被扫到
    write(&dir, "node_modules/lib.ahk", "");
    write(&dir, ".git/hook.ahk", "");
    write(&dir, "notes.txt", "");

    let (files, skipped) = collect(&dir, MAX_FILES_HARD).expect("收集目录");
    let names: Vec<String> = files
        .iter()
        .map(|p| {
            p.strip_prefix(&dir)
                .unwrap_or(p)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert_eq!(
        names,
        vec!["sub/deep/two.ahk", "sub/one.ahk", "top.ahk"],
        "深度 ≤ 2、不碰 node_modules/.git、不认 .txt"
    );
    assert_eq!(skipped, 0);

    // 上限生效：截到 1 个，并报出「还有 2 个没纳入」。
    let (files, skipped) = collect(&dir, 1).expect("收集目录（上限 1）");
    assert_eq!(files.len(), 1);
    assert_eq!(
        skipped, 2,
        "被上限截掉的个数必须报出来，否则用户以为全查过了"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 单个文件：不检查扩展名（模型明确点名了就照做），且原样返回。
#[test]
fn 单文件收集按名点做() {
    let dir = fresh_temp_dir("ahk-lsp-single");
    let p = write(&dir, "weird.txt", "");
    let (files, skipped) = collect(&p, MAX_FILES_HARD).expect("收集单文件");
    assert_eq!(files, vec![p.clone()]);
    assert_eq!(skipped, 0);
    // 不存在的路径要如实报错，而不是返回空清单（否则上层会报「没有找到 AHK 脚本」，
    // 把「路径打错了」说成「这里没有脚本」）。
    let err = collect(&dir.join("nope.ahk"), MAX_FILES_HARD).unwrap_err();
    assert!(err.contains("路径不存在"), "实际: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 报告：错误与警告分开计数、按行列升序列出、隐藏条数写明。
#[test]
fn 报告写明错误警告与被隐藏的条数() {
    let reports = vec![FileReport {
        path: PathBuf::from(r"D:\p\a.ahk"),
        diags: vec![
            diag(
                3,
                1,
                SEV_WARNING,
                "Variable 'x' appears to never be assigned a value",
            ),
            diag(12, 5, SEV_ERROR, "Missing ')'"),
        ],
        hidden: 8,
        timed_out: false,
        dep_diags: 3,
    }];
    let text = render(&reports, SEV_WARNING, 0);
    assert!(text.contains("1 个错误、1 个警告"), "{text}");
    assert!(text.contains("── a.ahk ──"), "{text}");
    assert!(text.contains("12:5"), "行列都要给出来：{text}");
    assert!(
        text.contains("另有 8 条 hint 已隐藏"),
        "隐藏条数必须写明（否则模型以为只有 2 条）：{text}"
    );
    // 顺序：呈现只按传入顺序输出（真正排序的地方是 `client::check_file`，按行列升序）。
    let i3 = text.find("3:1").expect("含第 3 行");
    let i12 = text.find("12:5").expect("含第 12 行");
    assert!(i3 < i12, "呈现顺序必须与传入顺序一致：{text}");
}

/// 「超时未判定」不得渲染成「无诊断」——这两件事的下一步动作完全不同。
#[test]
fn 超时未判定不得渲染成无诊断() {
    let reports = vec![FileReport {
        path: PathBuf::from("b.ahk"),
        diags: Vec::new(),
        hidden: 0,
        timed_out: true,
        dep_diags: 0,
    }];
    let text = render(&reports, SEV_WARNING, 0);
    assert!(text.contains("未判定"), "{text}");
    assert!(
        text.contains("这不等于「没有错误」"),
        "必须点明它不代表干净：{text}"
    );
    assert!(!text.contains("无诊断"), "超时不能写成无诊断：{text}");
    // 汇总行也要点出「N 个文件未判定」。
    assert!(text.contains("1 个文件**未判定**"), "{text}");
}

/// 逐条列出的条数有上限，但**计数仍算全部**。
///
/// 反向对照：删掉 `take(MAX_LISTED)` 与那段省略提示 → 本用例在「列出条数」与
/// 「另有 N 条」两处同时红。
#[test]
fn 诊断逐条列出有上限() {
    let total = MAX_LISTED + 5;
    let reports = vec![FileReport {
        path: PathBuf::from("big.ahk"),
        diags: (1..=total as u32)
            .map(|i| diag(i, 1, SEV_ERROR, "boom"))
            .collect(),
        hidden: 0,
        timed_out: false,
        dep_diags: 0,
    }];
    let text = render(&reports, SEV_WARNING, 0);
    let listed = text.lines().filter(|l| l.contains("boom")).count();
    assert_eq!(listed, MAX_LISTED, "逐条列出必须有上界：{text}");
    assert!(
        text.contains("…另有 5 条未逐条列出"),
        "被截掉的条数必须写明：{text}"
    );
    assert!(
        text.contains(&format!("{total} 个错误")),
        "计数必须算全部而不是只算列出的：{text}"
    );
}

/// 干净文件：写「无诊断」，并且被跳过的脚本数如实写出。
#[test]
fn 干净文件与跳过数如实呈现() {
    let reports = vec![FileReport {
        path: PathBuf::from("c.ahk"),
        diags: Vec::new(),
        hidden: 0,
        timed_out: false,
        dep_diags: 0,
    }];
    let text = render(&reports, SEV_WARNING, 2);
    assert!(text.contains("无诊断"), "{text}");
    assert!(
        text.contains("另有 2 个脚本因 max_files 上限未纳入"),
        "{text}"
    );
}

/// 写入失败（`ok:false`）时不追加任何诊断：磁盘没变，诊断的是旧内容。
///
/// 这条同时证明自动那一路**不会**在失败的写入上浪费一次 1.3 s 的进程启动。
#[tokio::test]
async fn 写入失败时不追加诊断() {
    let dir = fresh_temp_dir("ahk-lsp-after-fail");
    let ctx = ToolContext::new(&dir, false);
    let args = serde_json::json!({ "path": "a.ahk", "content": "x" });
    let mut resp = ExecuteResponse::err("写入失败: 磁盘满");
    assert!(!after_write(&ctx, "write_file", &args, &mut resp).await);
    assert_eq!(resp.output, None, "失败结果不该被追加任何内容");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 非 AHK / 非写类工具 / dryRun 三条都不触发自动诊断（也因此不会启动 node）。
#[tokio::test]
async fn 自动诊断只在写AHK时触发() {
    let dir = fresh_temp_dir("ahk-lsp-after-skip");
    let ctx = ToolContext::new(&dir, false);
    let cases = [
        ("write_file", serde_json::json!({ "path": "a.txt" })),
        ("read_file", serde_json::json!({ "path": "a.ahk" })),
        (
            "edit_file",
            serde_json::json!({ "path": "a.ahk", "options": { "dryRun": true } }),
        ),
    ];
    for (tool, args) in cases {
        let mut resp = ExecuteResponse::ok("已写入");
        assert!(
            !after_write(&ctx, tool, &args, &mut resp).await,
            "{tool} + {args} 不该触发自动诊断"
        );
        assert_eq!(resp.output.as_deref(), Some("已写入"), "结果不得被改动");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 真实跑一次内置语言服务：脏文件必须报错、干净文件必须判「无诊断」。
///
/// 标记 `#[ignore]`：要 Node ≥ 18。跑法：
/// `cargo test -p app --lib -- --ignored ahk_lsp`
///
/// 它守两件事：
/// 1. **上游产物能用**——bundle 版本换了、解包坏了、协议细节变了，都只有真跑才能发现
///    （纯函数用例全绿也说明不了）；
/// 2. **文件之间不串味**——夹具故意让脏文件排在干净文件**前面**。共享一个会话时，
///    这种顺序会往干净文件上报一条假警告（`Variable 'MsgBox' appears to never be
///    assigned a value`，2026-12-05 实测）；「一个文件一个进程」就是为了让它不出现。
#[tokio::test]
#[ignore = "需要 Node ≥ 18：真实启动内置 AHK 语言服务"]
async fn 真实语言服务能报语法错误且干净文件判无诊断() {
    let dir = fresh_temp_dir("ahk-lsp-real");
    let bad = write(
        &dir,
        "bad.ahk",
        "#Requires AutoHotkey v2.0\nif (1 {\n    MsgBox \"x\"\n}\n",
    );
    // 夹具要**真的干净**：`MsgBox(x)` 不是干净写法（v2 把它当成对变量 MsgBox 的调用），
    // 语言服务会报 `Variable 'MsgBox' appears to never be assigned a value`。
    let good = write(
        &dir,
        "good.ahk",
        "#Requires AutoHotkey v2.0\nx := 1\nMsgBox \"x=\" x\n",
    );

    let server = assets::ensure_bundle().await.expect("解包语言服务");
    let opts = Options {
        min_severity: SEV_HINT,
        ..Options::default()
    };
    let reports = client::diagnose(&server, &[bad.clone(), good.clone()], &opts)
        .await
        .expect("诊断");
    assert_eq!(reports.len(), 2, "与入参同长同序");

    let bad_r = &reports[0];
    assert!(!bad_r.timed_out, "脏文件不该超时");
    assert!(bad_r.has_error(), "语法错误必须报出来：{:?}", bad_r.diags);

    let good_r = &reports[1];
    assert!(!good_r.timed_out, "干净文件必须被判为「已诊断」而不是超时");
    assert!(
        good_r
            .diags
            .iter()
            .filter(|d| d.severity <= SEV_WARNING)
            .count()
            == 0,
        "干净文件不该有错误/警告：{:?}",
        good_r.diags
    );
    // 文件之间不串味：脏文件排在前面时，干净文件也不能被带出一条假警告（实测过的形态）。
    assert!(
        good_r.diags.iter().all(|d| !d.message.contains("MsgBox")),
        "干净文件被上一个会话的解析状态污染：{:?}",
        good_r.diags
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **自动那一路的端到端**：经 `BuiltinTools::execute` 写一个 `.ahk`，工具结果里必须带上诊断。
///
/// 这条守的是「接线」而不是判据：上面几条都只测了 `after_write` 本身，不经过 `execute`
/// 就不知道它到底被不被调——而那正是「实现了但没接上」的典型形态（本仓最高频的真实事故）。
///
/// 同时验证反向：写 `.txt` 不得多出诊断段落。
#[tokio::test]
#[ignore = "需要 Node ≥ 18：真实启动内置 AHK 语言服务"]
async fn 写入AHK后工具结果自动带诊断() {
    use crate::tools::BuiltinTools;

    let dir = fresh_temp_dir("ahk-lsp-auto-e2e");
    let tools = BuiltinTools::new();
    let ctx = ToolContext::new(&dir, false);

    let out = tools
        .execute(
            "write_file",
            serde_json::json!({
                "path": "broken.ahk",
                "content": "#Requires AutoHotkey v2.0\nif (1 {\n}\n"
            }),
            &ctx,
        )
        .await;
    assert_eq!(out.get("ok").and_then(|v| v.as_bool()), Some(true), "{out}");
    let text = out
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    assert!(text.contains("已写入"), "写入结论必须还在：{text}");
    assert!(
        text.contains("AHK 诊断（自动，LSP）"),
        "写 .ahk 后必须自动附诊断：{text}"
    );
    assert!(
        text.contains("个文件有错误"),
        "标题必须直接点名有错误：{text}"
    );
    assert!(text.contains("error"), "明细里要有严重级：{text}");

    // 干净脚本：也要附一行结论（证明检查真的跑过），但不得报错误。
    let out = tools
        .execute(
            "write_file",
            serde_json::json!({
                "path": "clean.ahk",
                "content": "#Requires AutoHotkey v2.0\nMsgBox \"hi\"\n"
            }),
            &ctx,
        )
        .await;
    let text = out
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    assert!(text.contains("AHK 诊断（自动，LSP）：无错误"), "{text}");

    // 非 AHK 文件：一个字都不该多。
    let out = tools
        .execute(
            "write_file",
            serde_json::json!({ "path": "notes.txt", "content": "hello" }),
            &ctx,
        )
        .await;
    let text = out
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    assert!(
        !text.contains("AHK 诊断"),
        "写 .txt 不得附 AHK 诊断：{text}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
