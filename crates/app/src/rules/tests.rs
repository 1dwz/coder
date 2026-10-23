//! `rules` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

/// 建临时工作区：写根 AGENTS.md 与 `.coder/rules/` 下的三个规则文件（三种档位各一条）+ 应被忽略的项。
fn make_ws(tag: &str) -> String {
    let dir = std::env::temp_dir().join(format!("coder-rules-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let rules = dir.join(".coder").join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "总是用中文注释。").unwrap();
    // Description 档：只有 description → 只列介绍行
    std::fs::write(rules.join("b-style.md"), "缩进用 4 空格。").unwrap();
    // Always 档
    std::fs::write(
        rules.join("a-git.md"),
        "---\ndescription: 提交信息用祈使句\nalwaysApply: true\n---\n提交信息用祈使句。\n",
    )
    .unwrap();
    // Glob 档
    std::fs::write(
        rules.join("c-rust.md"),
        "---\ndescription: Rust 约定\nglobs: src/**/*.rs, **/*.rs\n---\n新文件一律写单元测试。\n",
    )
    .unwrap();
    // 非 .md 扩展名、隐藏文件、子目录
    std::fs::create_dir_all(rules.join("sub")).unwrap();
    std::fs::write(rules.join("sub").join("nested.md"), "子目录也收。").unwrap();
    std::fs::write(rules.join("notes.txt"), "ignore").unwrap();
    std::fs::write(rules.join(".hidden.md"), "ignore").unwrap();
    dir.to_string_lossy().into_owned()
}

#[test]
fn collect_agents_md_and_sorted_rules() {
    let _pin = crate::test_support::pin_data_dir("rules-sorted");
    let ws = make_ws("sorted");
    let rules = collect(&ws);
    // AGENTS.md + 4 个 .md（子目录那条算一个；.txt 与隐藏文件忽略），按相对路径排序
    assert_eq!(rules.len(), 5, "{rules:?}");
    assert_eq!(rules[0].name, "AGENTS.md");
    // 工作区规则名取文件名去扩展名（无 frontmatter name 时）
    assert_eq!(rules[1].name, "a-git");
    assert_eq!(rules[2].name, "b-style");
    assert_eq!(rules[3].name, "c-rust");
    assert_eq!(rules[4].name, "nested", "子目录规则也收（Cursor 同口径）");
    assert!(rules[0].body.contains("中文注释"));
    assert!(!rules.iter().any(|r| r.body == "ignore"));
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn collect_empty_workspace() {
    let _pin = crate::test_support::pin_data_dir("rules-empty");
    let dir = std::env::temp_dir().join("coder-rules-empty");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(collect(&dir.to_string_lossy()).is_empty());
    // 空工作区：无 AGENTS.md 与工作区规则段落；内置规则恒在（宿主随附）
    let rendered = render_for_prompt(&[], &[]);
    assert!(!rendered.contains("## 工作区规则"));
    assert!(rendered.contains("## 内置规则"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn binary_rule_skipped() {
    let _pin = crate::test_support::pin_data_dir("rules-bin");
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
/// 不得经 from_utf8_lossy 变成 U+FFFD 乱码后注入提示词。
#[test]
fn gbk_rule_decoded_not_mojibake() {
    let _pin = crate::test_support::pin_data_dir("rules-gbk");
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
    let _pin = crate::test_support::pin_data_dir("rules-trunc");
    let dir = std::env::temp_dir().join("coder-rules-trunc");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
    // 中文每字 3 字节，写超过 PER_RULE_MAX_BYTES 的内容（alwaysApply 才会展开正文）
    let body = "则".repeat(PER_RULE_MAX_BYTES / 3 + 10);
    let content = format!("---\nalwaysApply: true\n---\n{body}");
    std::fs::write(dir.join(".coder").join("rules").join("big.md"), &content).unwrap();
    let rules = collect(&dir.to_string_lossy());
    assert_eq!(rules.len(), 1);
    assert!(rules[0].truncated);
    assert!(rules[0].body.len() <= PER_RULE_MAX_BYTES);
    assert!(rules[0].body.ends_with('\u{5219}')); // 未切出乱码
    assert!(render_for_prompt(&rules, &[]).contains("已截断"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cursor 三字段交互表的**四档判定**（唯一实现在 `Rule::apply`）。
///
/// 反向对照：把 `apply()` 里的 `always_apply` 判断挪到 `globs` 之后，
/// 「alwaysApply 压过 globs」那条即红。
#[test]
fn 四档生效方式按cursor口径判定() {
    let mk = |always: bool, globs: Vec<&str>, desc: &str| Rule {
        name: "x".into(),
        description: desc.into(),
        globs: globs.into_iter().map(str::to_string).collect(),
        always_apply: always,
        source: "x.md".into(),
        body: "b".into(),
        truncated: false,
        layer: RuleLayer::Project,
    };
    // alwaysApply: true 压过一切（Cursor：globs 与 description 被忽略）
    assert_eq!(mk(true, vec!["src/**"], "d").apply(), RuleApply::Always);
    assert_eq!(mk(true, vec![], "").apply(), RuleApply::Always);
    // 无 alwaysApply 但有 globs → Glob
    assert_eq!(mk(false, vec!["src/**"], "d").apply(), RuleApply::Glob);
    // 两者都无 → Description（缺省描述取正文首行，因此实际很少为空）
    assert_eq!(mk(false, vec![], "d").apply(), RuleApply::Description);
    // 三者都没有 → Manual
    assert_eq!(mk(false, vec![], "").apply(), RuleApply::Manual);
}

/// `globs` 命中才给正文；`alwaysApply` 不看 touched；其余两档永远只给介绍行。
///
/// 反向对照：把 `wants_body` 的 `Glob` 分支改成恒 `true`，
/// 「无命中时不展开」那条即红。
#[test]
fn 正文只在命中时展开() {
    let _pin = crate::test_support::pin_data_dir("rules-apply");
    let ws = make_ws("apply");
    let rules = collect(&ws);
    let by = |n: &str| rules.iter().find(|r| r.name == n).unwrap();

    // Always：touched 为空也给正文
    assert!(by("a-git").wants_body(&[]));
    // Glob：无文件 → 不给；命中 `**/*.rs` → 给
    assert!(!by("c-rust").wants_body(&[]));
    assert!(by("c-rust").wants_body(&["src/lib.rs".to_string()]));
    assert!(
        by("c-rust").wants_body(&["crates/app/src/main.rs".to_string()]),
        "`**/*.rs` 必须命中任意层的 .rs"
    );
    assert!(
        !by("c-rust").wants_body(&["README.md".to_string()]),
        "不相关扩展名不得命中"
    );
    // Description：即使 touched 命中也不给正文（它没有 globs）
    assert!(!by("b-style").wants_body(&["src/lib.rs".to_string()]));
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn render_for_prompt_contains_agents_builtin_and_workspace() {
    let _pin = crate::test_support::pin_data_dir("rules-render");
    let ws = make_ws("render");
    let rules = collect(&ws);

    // ① 无文件在上下文里：Always 档有正文，Glob 档只有介绍行
    let cold = render_for_prompt(&rules, &[]);
    assert!(cold.contains("总是用中文注释。"), "AGENTS.md 恒全量");
    assert!(cold.contains("## 内置规则"));
    assert!(cold.contains("## 工作区规则"));
    assert!(cold.contains("### a-git"), "alwaysApply: true 必须展开正文");
    assert!(
        cold.contains(
            "- c-rust: Rust 约定（按文件匹配；globs: src/**/*.rs, **/*.rs；.coder/rules/c-rust.md）"
        ),
        "介绍行要写出档位、globs 与读取路径: {cold}"
    );
    assert!(
        !cold.contains("新文件一律写单元测试"),
        "Glob 档未命中时正文不得在场: {cold}"
    );
    // index 内置规则（写法指南）只给介绍行 + 可直接读取的落盘路径
    assert!(cold.contains("如何写子代理"), "介绍行必须在场: {cold}");
    assert!(cold.contains("how-to-write-agent.md"), "介绍行要带读取路径");
    assert!(
        !cold.contains("read_only"),
        "未展开的内置规则正文不得展开（应留在落盘副本里按需读取）"
    );
    // Always 档内置规则正文在场
    assert!(cold.contains("先读懂，再动手"), "全量内置规则正文必须在场");

    // ② 上下文里有 `.rs`：Glob 档正文出现（Cursor「Apply to Specific Files」语义）
    let warm = render_for_prompt(&rules, &["src/lib.rs".to_string()]);
    assert!(
        warm.contains("### c-rust") && warm.contains("新文件一律写单元测试"),
        "命中 globs 后正文必须进场: {warm}"
    );
    assert!(warm.contains("### a-git"), "Always 档不受影响");
    assert!(
        !warm.contains("### b-style"),
        "Description 档命中也不展开正文: {warm}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// 内置规则的正文不在提示词里时，磁盘上必须有一份可读副本
/// （模型按提示词里的路径 `read_file` 取全文）；重复落盘幂等。
///
/// 反向对照：把 `materialize_builtin_rules` 的写入删掉（只建目录），本用例即红。
#[test]
fn materialize_builtin_rules_writes_readable_copies() {
    use crate::paths::ENV_LOCK;
    let data = crate::test_support::fresh_temp_dir("rules-builtin-data");
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", &data);

    let written = materialize_builtin_rules();
    assert_eq!(written, builtin().len(), "每个内置规则都要落盘");
    for stem in [
        "working-principles",
        "engineering-facts",
        "tool-discipline",
        "rule-maintenance",
        "how-to-write-agent",
    ] {
        let p = crate::paths::builtin_rules_dir().join(format!("{stem}.md"));
        let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{stem} 未落盘: {e}"));
        assert!(
            text.contains("---"),
            "{stem} 副本应与内嵌原文一致（含 frontmatter）"
        );
    }
    // Rule.source 就是落盘路径——提示词里给模型的读取路径必须能真的读到全文
    let guide = builtin()
        .into_iter()
        .find(|r| r.name == "如何写子代理")
        .unwrap();
    let text = std::fs::read_to_string(&guide.source).expect("source 路径必须可读");
    assert!(text.contains("# 如何写子代理"), "读到的应是该规则全文");

    // 幂等：再落一次不报错、数量一致
    assert_eq!(materialize_builtin_rules(), 5);

    match prev {
        Some(v) => std::env::set_var("CODER_DATA_DIR", v),
        None => std::env::remove_var("CODER_DATA_DIR"),
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// frontmatter：`name` / `description` / `globs` / `alwaysApply` 生效与缺省值。
#[test]
fn rule_frontmatter_fields_and_defaults() {
    let dir = std::env::temp_dir().join("coder-rules-fm");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join("with-fm.md"),
        "---\nname: 提交规范\ndescription: 前缀与粒度\nglobs: [src/**/*.rs, docs/*.md]\nalwaysApply: true\n---\n正文第一行。\n更多内容。",
    )
    .unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join("no-fm.md"),
        "这行就是描述。\n正文。",
    )
    .unwrap();

    let rules = collect(&dir.to_string_lossy());
    let with_fm = rules
        .iter()
        .find(|r| r.name == "提交规范")
        .expect("frontmatter name 生效");
    assert_eq!(with_fm.description, "前缀与粒度");
    assert!(with_fm.always_apply);
    assert_eq!(with_fm.globs, vec!["src/**/*.rs", "docs/*.md"]);
    // 正文取 frontmatter 之后的部分（不含 `---` 头）
    assert!(with_fm.body.starts_with("正文第一行。"));
    assert!(!with_fm.body.contains("alwaysApply"));

    let no_fm = rules
        .iter()
        .find(|r| r.name == "no-fm")
        .expect("缺省 name 用文件名");
    assert_eq!(
        no_fm.description, "这行就是描述。",
        "缺省 description 用正文首行"
    );
    assert!(!no_fm.always_apply, "缺省 alwaysApply = false");
    assert!(no_fm.globs.is_empty());
    assert_eq!(
        no_fm.apply(),
        RuleApply::Description,
        "有描述、无 globs、非 always → 按需读取档"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 内置规则随版本内嵌、**按各自 frontmatter 分档**；`AGENTS.md` 不解析 frontmatter。
#[test]
fn builtin_rules_classified_by_frontmatter_and_agents_keeps_literal() {
    let bi = builtin();
    assert_eq!(bi.len(), 5);
    assert!(bi.iter().all(|r| r.is_builtin()));
    assert!(
        bi.iter()
            .all(|r| !r.name.trim().is_empty() && !r.description.trim().is_empty()),
        "名字与介绍都不得为空（介绍行是未展开规则在提示词里的全部内容）"
    );
    assert!(bi.iter().all(|r| !r.body.trim().is_empty()));

    let by_name = |n: &str| {
        bi.iter()
            .find(|r| r.name == n)
            .unwrap_or_else(|| panic!("缺内置规则 {n}"))
    };
    // 每轮都必须遵守的硬约束 → alwaysApply: true
    for always in ["行事准则", "工程事实", "工具调用纪律", "规则与记忆维护"] {
        assert_eq!(
            by_name(always).apply(),
            RuleApply::Always,
            "{always} 应恒生效"
        );
    }
    // 写法指南类 → 只给介绍行，正文按需 read_file
    let guide = "如何写子代理";
    assert_eq!(by_name(guide).apply(), RuleApply::Description);
    assert!(
        by_name(guide).source.ends_with(".md"),
        "{guide} 的 source 必须是落盘读取路径（模型按它 read_file）"
    );

    // AGENTS.md 若以 `---` 开头，也**不**当作 frontmatter（整份进正文）
    let dir = std::env::temp_dir().join("coder-rules-agents-fm");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("AGENTS.md"),
        "---\ndescription: 不应被解析\n---\n正文。",
    )
    .unwrap();
    let rules = collect(&dir.to_string_lossy());
    let agents = rules.iter().find(|r| r.name == "AGENTS.md").unwrap();
    assert_eq!(agents.apply(), RuleApply::Always);
    assert!(
        agents.body.contains("description: 不应被解析"),
        "AGENTS.md 不得被 frontmatter 切分"
    );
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

// ---------------------------------------------------------------------------
// 全局层规则（`<数据目录>/rules/`）与层叠覆盖
// ---------------------------------------------------------------------------

/// 在钉住的数据目录下写一条**全局层**规则（需要 [`crate::test_support::pin_data_dir`] 已生效）。
fn write_global_rule(file: &str, content: &str) {
    let dir = crate::paths::rules_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(file), content).unwrap();
}

/// 全局层规则参与注入，且**工作区同名覆盖它**（层叠：内置 < 全局 < 工作区）。
///
/// 反向对照（已实测会红）：把 `collect` 里读全局层那一行去掉，「全局层规则应被载入」即红；
/// 把 `read_rule_dir` 的同名替换改成直接 `push`，「同名只留一条」即红。
#[test]
fn 全局层规则参与注入且工作区同名覆盖() {
    let _pin = crate::test_support::pin_data_dir("rules-global");
    write_global_rule(
        "g-only.md",
        "---\ndescription: 全局层独有\nalwaysApply: true\n---\n全局层独有。\n",
    );
    write_global_rule("same.md", "---\nalwaysApply: true\n---\n全局层的版本。\n");

    let ws = make_ws("global");
    std::fs::write(
        std::path::Path::new(&ws)
            .join(".coder")
            .join("rules")
            .join("same.md"),
        "---\nalwaysApply: true\n---\n工作区层的版本。\n",
    )
    .unwrap();

    let rules = collect(&ws);
    let by = |n: &str| {
        rules
            .iter()
            .find(|r| r.name == n)
            .unwrap_or_else(|| panic!("缺 {n}"))
    };
    assert_eq!(by("g-only").layer, RuleLayer::Global, "{rules:?}");
    assert_eq!(by("same").layer, RuleLayer::Project, "同名时工作区层胜出");
    assert_eq!(by("same").body.trim(), "工作区层的版本。");
    assert_eq!(
        rules.iter().filter(|r| r.name == "same").count(),
        1,
        "同名只留一条: {rules:?}"
    );

    // 渲染：两块各自成段，全局块只列全局那条（被覆盖那条不得再出现）
    let out = render_for_prompt(&rules, &[]);
    assert!(out.contains("## 全局规则"), "{out}");
    assert!(out.contains("- g-only: 全局层独有"), "{out}");
    assert!(out.contains("## 工作区规则"), "{out}");
    assert!(
        !out.contains("全局层的版本。"),
        "被覆盖那份不得进提示词: {out}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// 同名自定义规则（不论哪一层）**压掉内置那条**——交付给模型的清单里不得同时出现两份同名规则。
///
/// 判据是**内置那份的正文不在**，不是「标题不在」：两者同名，出现在场的那个小节标题
/// 必然也是同一行（属于自定义那份）。用标题当判据会把正确行为判成缺陷。
#[test]
fn 自定义规则同名覆盖内置() {
    let _pin = crate::test_support::pin_data_dir("rules-shadow");
    let ws = make_ws("shadow");
    // 挑一条会展开正文的内置规则（它的正文以 `### 名称` 小节出现，便于断言它没了）
    let target = builtin()
        .into_iter()
        .find(|r| r.apply() == RuleApply::Always)
        .expect("内置规则里应有 Always 档");
    // 内置正文的独有首句：同名自定义规则在场时这句话必须消失
    let builtin_body_first_line = target
        .body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .expect("内置规则正文非空")
        .to_string();

    std::fs::write(
        std::path::Path::new(&ws)
            .join(".coder")
            .join("rules")
            .join("shadow.md"),
        format!(
            "---\nname: {}\nalwaysApply: true\n---\n自定义的版本。\n",
            target.name
        ),
    )
    .unwrap();

    let out = render_for_prompt(&collect(&ws), &[]);
    assert!(out.contains("自定义的版本。"), "自定义那份必须在场: {out}");
    assert!(
        !out.contains(&builtin_body_first_line),
        "同名内置规则的正文不得再出现（被自定义那份整条覆盖）: {out}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// `render_project_context`：规则之后追加记忆库介绍行；两侧任一为空时不产生多余空段。
#[test]
fn 渲染把记忆接在规则之后() {
    let _pin = crate::test_support::pin_data_dir("rules-mem");
    let ws = make_ws("mem");
    let rules = collect(&ws);
    let item = crate::memory::MemoryItem {
        name: "facts".into(),
        description: "既有结论".into(),
        path: "C:/ws/.coder/memory/facts.md".into(),
        layer: crate::memory::MemoryLayer::Workspace,
    };

    let both = render_project_context(&rules, std::slice::from_ref(&item), &[]);
    let at_rules = both.find("## 工作区规则").expect("规则段应在场");
    let at_mem = both.find("## 记忆库").expect("记忆段应在场");
    assert!(at_rules < at_mem, "记忆应接在规则之后: {both}");
    // 介绍行按层分组：层目录在组头，条目只写相对文件名
    assert!(
        both.contains("### 工作区（C:/ws/.coder/memory）"),
        "组头须给出该层目录: {both}"
    );
    assert!(
        both.contains("- facts: 既有结论（facts.md）"),
        "条目须只为相对文件名 + 名称 + 描述: {both}"
    );

    // 无记忆：与只渲染规则逐字节一致（不得多出空行或空段）
    assert_eq!(
        render_project_context(&rules, &[], &[]),
        render_for_prompt(&rules, &[])
    );
    // 无自定义规则但有记忆：记忆仍要在场（内置规则段恒在，因此判据是「接在它之后」而不是开头）
    let only_mem = render_project_context(&[], &[item], &[]);
    let at_builtin = only_mem.find("## 内置规则").expect("内置规则段恒在");
    let at_mem = only_mem.find("## 记忆库").expect("记忆段应在场");
    assert!(at_builtin < at_mem, "记忆接在规则之后: {only_mem}");

    let _ = std::fs::remove_dir_all(&ws);
}

/// 路径归一：绝对路径缩成相对工作区，反斜杠归一为正斜杠，`./` 去掉。
///
/// 这是 `globs` 命中的**前置**判据——归一错一处，规则就静默不命中。
#[test]
fn 路径归一为相对工作区() {
    let cwd = "D:\\MyFiles\\proj";
    assert_eq!(
        rel_path(cwd, "D:\\MyFiles\\proj\\src\\lib.rs").as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(
        rel_path(cwd, "src/lib.rs").as_deref(),
        Some("src/lib.rs"),
        "相对路径原样（只归一分隔符）"
    );
    assert_eq!(rel_path(cwd, "./src/lib.rs").as_deref(), Some("src/lib.rs"));
    assert_eq!(rel_path(cwd, "  "), None, "空路径不参与匹配");
    // 工作区外的绝对路径：保留（正斜杠），匹配不上相对模式是正确行为
    assert_eq!(
        rel_path(cwd, "E:/other/x.rs").as_deref(),
        Some("E:/other/x.rs")
    );
}

/// `body_rule_names`：只回答「哪些规则此刻会拿到正文」，且与 `render_for_prompt` 同判据。
///
/// 反向对照：把 `body_rule_names` 的 `wants_body` 过滤去掉（返回全部名字），
/// 「无文件时不含 Glob 档」即红。
#[test]
fn 命中集合与渲染一致() {
    let _pin = crate::test_support::pin_data_dir("rules-hits");
    let ws = make_ws("hits");
    let cold = body_rule_names(&ws, &[]);
    assert!(cold.contains(&"a-git".to_string()), "{cold:?}");
    assert!(
        !cold.contains(&"c-rust".to_string()),
        "无文件时不含 Glob 档: {cold:?}"
    );
    assert!(
        !cold.contains(&"b-style".to_string()),
        "Description 档永不展开"
    );

    let warm = body_rule_names(&ws, &["src/lib.rs".to_string()]);
    assert!(warm.contains(&"c-rust".to_string()), "{warm:?}");
    // 与渲染结果交叉核对：命中集合里的每条**非 AGENTS.md** 都真的以 `### 名字` 出现
    // （AGENTS.md 恒全量住在裸正文里、不是小节，它不在四档机制里）。
    let out = render_for_prompt(&collect(&ws), &["src/lib.rs".to_string()]);
    for name in warm.iter().filter(|n| n.as_str() != AGENTS_FILE) {
        assert!(
            out.contains(&format!("### {name}")),
            "{name} 声称命中却没展开: {out}"
        );
    }
    let _ = std::fs::remove_dir_all(&ws);
}
