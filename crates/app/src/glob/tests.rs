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
