//! `rules` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

/// 建临时工作区：写根 AGENTS.md 与 .coder/rules/ 规则文件
fn make_ws(tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("coder-rules-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "总是用中文注释。").unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join("b-style.md"),
        "缩进用 4 空格。",
    )
    .unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join("a-git.md"),
        "提交信息用祈使句。",
    )
    .unwrap();
    // 子目录与隐藏文件应被忽略
    std::fs::create_dir_all(dir.join(".coder").join("rules").join("sub")).unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join("sub").join("x.md"),
        "ignore",
    )
    .unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join(".hidden.md"),
        "ignore",
    )
    .unwrap();
    dir.to_string_lossy().into_owned()
}

#[test]
fn collect_agents_md_and_sorted_rules() {
    let ws = make_ws("sorted");
    let rules = collect(&ws);
    // AGENTS.md + 2 个规则文件（子目录/隐藏文件忽略），规则按文件名排序 a < b
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[0].name, "AGENTS.md");
    assert_eq!(rules[1].name, "a-git.md");
    assert_eq!(rules[2].name, "b-style.md");
    assert!(rules[0].body.contains("中文注释"));
    assert!(!rules.iter().any(|r| r.body == "ignore"));
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn collect_empty_workspace() {
    let dir = std::env::temp_dir().join("coder-rules-empty");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(collect(&dir.to_string_lossy()).is_empty());
    assert_eq!(render(&[]), "");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn binary_rule_skipped() {
    let dir = std::env::temp_dir().join("coder-rules-bin");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join("bin.md"),
        [0u8, 1, 2, 3],
    )
    .unwrap();
    assert!(collect(&dir.to_string_lossy()).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：GBK 编码的规则文件（Windows 简体中文环境常见）必须正确转码，
/// 不得经 from_utf8_lossy 变成 U+FFFD 乱码后注入提示词（identity.rs 已用
/// decode_file_bytes 处理身份文件，规则文件此前是唯一遗漏的注入来源）。
#[test]
fn gbk_rule_decoded_not_mojibake() {
    let dir = std::env::temp_dir().join("coder-rules-gbk");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
    // "总是用中文注释" 的 GBK 字节
    let gbk: Vec<u8> = vec![
        0xD7, 0xDC, 0xCA, 0xC7, 0xD3, 0xC3, 0xD6, 0xD0, 0xCE, 0xC4, 0xD7, 0xA2, 0xCA, 0xCD,
    ];
    std::fs::write(dir.join(".coder").join("rules").join("gbk.md"), &gbk).unwrap();
    let rules = collect(&dir.to_string_lossy());
    assert_eq!(rules.len(), 1, "GBK 规则应被载入");
    assert_eq!(rules[0].body, "总是用中文注释");
    assert!(
        !rules[0].body.contains('\u{FFFD}'),
        "不得含 U+FFFD 乱码: {:?}",
        rules[0].body
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn truncation_respects_utf8_boundary() {
    let dir = std::env::temp_dir().join("coder-rules-trunc");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
    // 中文每字 3 字节，写超过 PER_RULE_MAX_BYTES 的内容
    let content = "则".repeat(PER_RULE_MAX_BYTES / 3 + 10);
    std::fs::write(dir.join(".coder").join("rules").join("big.md"), &content).unwrap();
    let rules = collect(&dir.to_string_lossy());
    assert_eq!(rules.len(), 1);
    assert!(rules[0].truncated);
    assert!(rules[0].body.len() <= PER_RULE_MAX_BYTES);
    assert!(rules[0].body.ends_with('\u{5219}')); // 未切出乱码
    assert!(render(&rules).contains("已截断"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_contains_names_and_order() {
    let ws = make_ws("render");
    let out = render(&collect(&ws));
    assert!(out.contains("### AGENTS.md"));
    assert!(out.contains("### a-git.md"));
    assert!(out.starts_with("以下规则由工作区自动载入"));
    assert!(out.find("a-git.md").unwrap() < out.find("b-style.md").unwrap());
    let _ = std::fs::remove_dir_all(&ws);
}

/// 记忆索引：只认 `.coder/memory/` 顶层 md/txt，目录/隐藏/其它扩展名忽略，按名排序。
#[test]
fn memory_index_lists_md_txt_sorted() {
    let dir = std::env::temp_dir().join("coder-mem-idx");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("memory")).unwrap();
    std::fs::write(dir.join(".coder").join("memory").join("b-lessons.md"), "x").unwrap();
    std::fs::write(dir.join(".coder").join("memory").join("a-facts.md"), "y").unwrap();
    std::fs::write(dir.join(".coder").join("memory").join("note.txt"), "z").unwrap();
    // 应忽略：其它扩展名 / 隐藏文件 / 子目录
    std::fs::write(dir.join(".coder").join("memory").join("skip.json"), "{}").unwrap();
    std::fs::write(dir.join(".coder").join("memory").join(".hidden.md"), "h").unwrap();
    std::fs::create_dir_all(dir.join(".coder").join("memory").join("sub")).unwrap();

    let items = collect_memory_index(&dir.to_string_lossy());
    assert_eq!(items.len(), 3, "只应列 md/txt 顶层文件: {items:?}");
    assert_eq!(items[0].name, "a-facts.md");
    assert_eq!(items[1].name, "b-lessons.md");
    assert_eq!(items[2].name, "note.txt");
    // 修改时间格式 yyyy-MM-dd HH:mm
    assert!(items
        .iter()
        .all(|i| i.modified.len() == 16 && i.modified.contains('-')));

    let rendered = render_memory_index(&items);
    assert!(rendered.contains("a-facts.md"));
    assert!(rendered.contains("b-lessons.md"));
    assert!(rendered.contains("note.txt"));
    assert!(rendered.starts_with("工作区 `.coder/memory/`"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 记忆索引：目录不存在 → 空清单 + 空渲染。
#[test]
fn memory_index_empty_when_dir_missing() {
    let dir = std::env::temp_dir().join("coder-mem-idx-empty");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(collect_memory_index(&dir.to_string_lossy()).is_empty());
    assert_eq!(render_memory_index(&[]), "");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区根目录清单：一层条目（文件与目录都列、目录带尾随 `/`）、
/// 带点前缀的配置项排在最前、其余按名升序（同权内目录在文件前）、
/// 不存在的目录返回空清单（正常情况，不是错误）。
#[test]
fn root_files_sorted_and_dirs_marked() {
    let dir = std::env::temp_dir().join("coder-root-idx");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(dir.join("crates")).unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "x").unwrap();
    std::fs::write(dir.join("build.ps1"), "x").unwrap();
    std::fs::write(dir.join(".gitignore"), "x").unwrap();

    let names = collect_root_files(&dir.to_string_lossy());
    // 带点前缀项最前（目录 .git 先于文件 .gitignore），其余按名升序、目录在文件前
    assert_eq!(
        names,
        vec![".git/", ".gitignore", "crates/", "Cargo.toml", "build.ps1"]
    );
    assert!(
        names.contains(&"crates/".to_string()),
        "目录应带尾随 / 列出"
    );

    let rendered = render_root_files(&names);
    assert!(rendered.starts_with("工作区根目录下的一层条目"));
    assert!(rendered.contains("- Cargo.toml"));
    assert!(rendered.contains("- crates/"));
    assert_eq!(render_root_files(&[]), "");

    // 目录不存在 → 空清单（IO 错误不得 panic）
    assert!(collect_root_files(&dir.join("no-such-dir").to_string_lossy()).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 记忆目录条目清单：连非 md/txt 条目与子目录一并列出；记忆段补充行只列「非记忆条目」，
/// 不与 `## 工作区记忆` 清单重复。
#[test]
fn memory_files_lists_non_memory_entries_only_once() {
    let dir = std::env::temp_dir().join("coder-mem-files");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("memory")).unwrap();
    std::fs::write(dir.join(".coder").join("memory").join("facts.md"), "x").unwrap();
    std::fs::write(dir.join(".coder").join("memory").join("note.txt"), "y").unwrap();
    std::fs::write(dir.join(".coder").join("memory").join("state.json"), "{}").unwrap();
    std::fs::create_dir_all(dir.join(".coder").join("memory").join("archive")).unwrap();
    let cwd = dir.to_string_lossy().into_owned();

    let all = collect_memory_files(&cwd);
    assert_eq!(all, vec!["archive", "facts.md", "note.txt", "state.json"]);

    let extra = render_memory_other_files(&all);
    assert!(extra.contains("- state.json"), "非 md/txt 应列出: {extra}");
    assert!(extra.contains("- archive"), "子目录应列出: {extra}");
    assert!(!extra.contains("facts.md"), "记忆文件不应重复: {extra}");
    assert!(!extra.contains("note.txt"), "记忆文件不应重复: {extra}");
    // 全为记忆文件时无补充内容（不产生噪音）
    assert_eq!(render_memory_other_files(&["facts.md".into()]), "");

    // 目录不存在 → 空
    assert!(collect_memory_files(&dir.join("no-such-dir").to_string_lossy()).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
