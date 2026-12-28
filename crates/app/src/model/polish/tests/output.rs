//! 输出清理（clean_output）的用例。
//!
//! 由 `polish/tests.rs` 按关心点切分而来（只搬位置，断言一行未改）；共用夹具在父模块 `mod.rs`。

use super::*;

#[test]
fn 输出清理剥掉整体围栏() {
    let raw = "```markdown\n把 crates/app/src/lib.rs 的 mod polish 加上注释\n```";
    assert_eq!(
        clean_output(raw),
        "把 crates/app/src/lib.rs 的 mod polish 加上注释"
    );
}

/// 正文内部本来就有代码块（用户要求「写个脚本」）：**不得**把内层围栏当外层剥掉。
/// 反向对照：把 `strip_whole_fence` 里「body 不含 ``` 」那道判据删掉 → 本用例红。
#[test]
fn 输出清理保留正文内部的代码块() {
    let raw = "写一个脚本，内容如下：\n\n```sh\necho hi\n```\n\n放到 .tmp/x.sh";
    let out = clean_output(raw);
    assert!(out.contains("```sh"), "内部代码块必须原样保留: {out}");
    assert!(out.contains("echo hi"));
    assert!(!out.starts_with("```"), "外层没有围栏，不得剥内层: {out}");
}

#[test]
fn 输出清理剥掉独自占一行的前言() {
    for raw in [
        "优化后的指令：\n把 A 改成 B",
        "**优化后的指令**：\n把 A 改成 B",
        "改写结果:\n把 A 改成 B",
    ] {
        assert_eq!(clean_output(raw), "把 A 改成 B", "原文: {raw:?}");
    }
}

/// 正文本身以冒号分节（`目标：…`）时**不得**被当成前言剥掉——那会丢掉真正的第一节。
#[test]
fn 输出清理不误伤正文里的冒号分节() {
    let raw = "目标：把 A 改成 B\n验收：跑 cargo test -p app --lib";
    assert_eq!(clean_output(raw), raw.trim());
}

/// 空行压平口径：**3 行以上连续空行压成 2 个空行**（模型爱在段落间留一大片），
/// 末尾空白一律去掉。
#[test]
fn 输出清理压掉多余空行并去尾空白() {
    assert_eq!(
        clean_output("第一行\n\n\n\n\n第二行\n\n\n"),
        "第一行\n\n\n第二行"
    );
    // 只有 2 个空行时原样保留（那是有意的段落间隔，不该被吞掉）
    assert_eq!(clean_output("第一行\n\n\n第二行"), "第一行\n\n\n第二行");
}

#[test]
fn 输出清理对空串安全() {
    assert_eq!(clean_output(""), "");
    assert_eq!(clean_output("   \n\t\n"), "");
}
