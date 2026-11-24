use super::*;

#[test]
fn 星号不跨目录而双星跨() {
    assert!(matches("*.rs", "main.rs"));
    assert!(!matches("*.rs", "src/main.rs"), "单星不得跨 /");
    assert!(matches("src/*.rs", "src/main.rs"));
    assert!(!matches("src/*.rs", "src/a/main.rs"));
    assert!(matches("src/**/*.rs", "src/a/b/main.rs"));
    assert!(matches("src/**", "src/a/b/x.txt"));
}

#[test]
fn 双星可吞零层目录() {
    // `src/**/*.rs` 的适用场景含「src 下直接放的那层」
    assert!(matches("src/**/*.rs", "src/main.rs"), "`**/` 必须允许零层");
    assert!(matches("**/*.rs", "main.rs"), "开头的 `**/` 也要允许零层");
    // 末尾的 `**` 要求至少一层：它匹配的是**文件**路径，不是目录名自身。
    assert!(matches("src/**", "src/a.rs"));
    assert!(
        !matches("src/**", "src"),
        "globs 比对的是文件路径，不列目录自身"
    );
    // 同一个事实的另外两面（旧注释曾把这里说反，见 `match_from` 里的说明）：
    assert!(matches("**", "a"), "单独的 ** 匹配任意非空路径");
    assert!(matches("a/**", "a/b/c"), "末尾 ** 匹配多层的最后一段");
    assert!(
        !matches("a/**", "a"),
        "末尾 ** 对目录自身不匹配（与 `src/**` 同一条判据）"
    );
}

#[test]
fn 问号与多模式() {
    assert!(matches("a?.rs", "ab.rs"));
    assert!(!matches("a?.rs", "abc.rs"));
    assert!(!matches("a?.rs", "a/.rs"));
    // 逗号分隔的多个模式由调用方拆分；这里验按模式逐个判定
    assert!(matches("docs/**/*.md", "docs/a/b.md"));
    assert!(matches("**/*.ts", "a/b/c.ts"));
}

#[test]
fn 空模式与字面量() {
    assert!(!matches("", "任何东西"), "空模式必须恒不匹配");
    assert!(!matches("   ", "x"));
    assert!(matches("Cargo.toml", "Cargo.toml"));
    assert!(!matches("Cargo.toml", "Cargo.lock"));
    // `tailwind.config.*` 形态
    assert!(matches("tailwind.config.*", "tailwind.config.ts"));
    assert!(!matches("tailwind.config.*", "sub/tailwind.config.ts"));
}

/// **Windows 反斜杠路径必须先归一**——`glob::matches` 只认 `/` 作分隔符。
///
/// 为什么值得钉（2026-11-24）：本仓在 Windows 上跑，而 `std::path` 给的
/// `to_string_lossy()` 带 `\`。`matches` 的实现里单星「不跨 `/`」——于是
/// `*.rs` 对 `src\main.rs` 会**误判为命中**（`\` 对它是普通字符，单星照样吞）。
///
/// 目前只有一个调用点（`tools::search::include_matches`），它已经做了
/// `.replace('\\', "/")` 归一。本用例把「归一前后行为不同」钉下来，
/// 让将来新增调用点时能看见这个约束。
///
/// 反向对照：把 `include_matches` 里的 `.replace('\\', "/")` 删掉 →
/// `search_code` 按 `*.rs` 过滤在 Windows 上会把 `src\a\b.rs` 也放进来。
#[test]
fn 反斜杠路径必须归一再交给matches() {
    // 归一后：正确
    assert!(matches("*.rs", "main.rs"));
    assert!(!matches("*.rs", "src/main.rs"), "单星不跨 /");
    assert!(matches("src/**/*.rs", "src/a/b/main.rs"));

    // 未归一（`\` 当普通字符）：单星会跨过去——这正是必须先归一的理由
    assert!(
        matches("*.rs", "src\\main.rs"),
        "未归一时 `*.rs` 会命中 `src\\main.rs`——`\\` 对单星是普通字符。\
         所以任何传给 matches() 的路径都必须先 replace('\\\\', \"/\")"
    );
}
