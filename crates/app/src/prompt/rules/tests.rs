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

/// 子目录 `AGENTS.md`：按子树作用域增量加载，根文件仍然恒全量，噪声目录不参与。
///
/// 守的行为：`sub/**` 命中时只注入 `sub/AGENTS.md`；未命中时它只出现在介绍行里。
/// 同时验证噪声目录（`node_modules`）里的同名文件不会被当成项目指令。
///
/// 反向对照：把 `collect_subdir_agents` 里 `rule.globs` 的赋值删掉 → `wants_body(&[])`
/// 恒为 false、`wants_body(&["sub/a.rs"])` 也为 false，本用例红。
#[test]
fn 子目录AGENTS按子树作用域增量加载() {
    let _pin = crate::test_support::pin_data_dir("rules-subdir-agents");
    let dir = std::env::temp_dir().join("coder-rules-subdir-agents");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "ROOT_MARKER").unwrap();
    // 首行是介绍行，正文标记在空行之后：未命中时只应看到介绍行，看不到正文标记。
    std::fs::write(dir.join("sub/AGENTS.md"), "子目录规则\n\nSUB_MARKER").unwrap();
    std::fs::write(dir.join("node_modules/pkg/AGENTS.md"), "NOISE_MARKER").unwrap();

    let ws = dir.to_string_lossy().to_string();
    let rules = collect(&ws);
    let root = rules.iter().find(|r| r.name == AGENTS_FILE).unwrap();
    assert!(root.wants_body(&[]), "根 AGENTS.md 必须恒全量");

    let sub = rules
        .iter()
        .find(|r| r.name == "AGENTS.md (sub)")
        .expect("子目录 AGENTS.md 应被收集");
    assert_eq!(sub.globs, vec!["sub/**".to_string()]);
    assert_eq!(sub.apply(), RuleApply::Glob);
    assert!(!sub.wants_body(&[]), "没碰子树时只列介绍行");
    assert!(
        sub.wants_body(&["sub/a.rs".to_string()]),
        "子树里的文件命中后必须展开正文"
    );
    assert!(
        !rules.iter().any(|r| r.body.contains("NOISE_MARKER")),
        "依赖目录里的 AGENTS.md 不得被当成项目指令"
    );

    let cold = render_for_prompt(&rules, &[]);
    assert!(cold.contains("ROOT_MARKER"), "根文件恒全量: {cold}");
    assert!(
        !cold.contains("SUB_MARKER"),
        "未命中子树时正文不得进场: {cold}"
    );
    let warm = render_for_prompt(&rules, &["sub/a.rs".to_string()]);
    assert!(
        warm.contains("SUB_MARKER"),
        "命中子树后正文必须进场: {warm}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn collect_empty_workspace() {
    let _pin = crate::test_support::pin_data_dir("rules-empty");
    let dir = std::env::temp_dir().join("coder-rules-empty");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(collect(&dir.to_string_lossy()).is_empty());
    // 空工作区：无 AGENTS.md 与任一规则块。内置基础规则**不在规则变量里**——它由
    // system 模板的 base 段独立下发（`rules::builtin::BASE_SYSTEM_RULES`），先于角色。
    let rendered = render_for_prompt(&[], &[]);
    assert!(
        rendered.is_empty(),
        "规则变量只装项目规则；基础规则属于 base 段，不得混进来: {rendered}"
    );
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

/// 规则正文**不设体积上限**：远超旧上限的正文必须原样到达装配结果。
///
/// 旧实现有两档字节上限（单条 `PER_RULE_MAX_BYTES` = 64 KiB 截断、全部规则合计
/// `TOTAL_MAX_BYTES` = 256 KiB 之后忽略后续文件），操作者要求整族删除。
///
/// 判据取「远大于旧上限的内容**逐字**在场」，而不是断言某个常量不存在——后者在
/// 「换个名字继续截」时仍然全绿。样本：4 条规则各约 100 KiB（合计远超旧总量上限），
/// 每条尾部带唯一标记，因此任何一档上限回填都会让本用例变红。
///
/// 反向对照（已实测）：把 `read_rule` 里的 `text::truncate_bytes` 恢复成旧上限，本用例即红。
#[test]
fn 超长规则正文原样进入提示词() {
    let _pin = crate::test_support::pin_data_dir("rules-nolimit");
    let dir = std::env::temp_dir().join("coder-rules-nolimit");
    let _ = std::fs::remove_dir_all(&dir);
    let rules_dir = dir.join(".coder").join("rules");
    std::fs::create_dir_all(&rules_dir).unwrap();

    // 每条约 100 KiB（中文每字 3 字节），4 条合计约 400 KiB > 旧总量上限 256 KiB。
    const CHARS: usize = 34_000;
    let mut expected: Vec<(String, usize)> = Vec::new();
    for i in 0..4 {
        let marker = format!("RULE_TAIL_MARKER_{i}");
        let body = format!("{}{marker}", "则".repeat(CHARS));
        let content = format!("---\nalwaysApply: true\n---\n{body}");
        std::fs::write(rules_dir.join(format!("big{i}.md")), &content).unwrap();
        expected.push((marker, body.len()));
    }

    let rules = collect(&dir.to_string_lossy());
    assert_eq!(
        rules.len(),
        4,
        "四条规则都必须被载入（总量上限会丢掉后面的）"
    );
    for (marker, len) in &expected {
        let hit = rules
            .iter()
            .find(|r| r.body.contains(marker.as_str()))
            .unwrap_or_else(|| panic!("{marker} 不在任何规则正文里——正文被截断了"));
        assert_eq!(
            hit.body.len(),
            *len,
            "正文必须逐字保留（期望 {len} 字节，实得 {}）",
            hit.body.len()
        );
    }

    let rendered = render_for_prompt(&rules, &[]);
    for (marker, _) in &expected {
        assert!(
            rendered.contains(marker.as_str()),
            "{marker} 没有进入渲染结果——装配链路仍然在截断"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 规则**条数不设上限**：目录里有多少份就注入多少份。
///
/// 旧实现有 `MAX_RULE_COUNT = 50`：超过就不再 `push`，还 `break` 掉整层剩下的文件——
/// 现象是「写了却不生效」，而日志里只有一行 `warn`。2026-12 按要求整族删除。
///
/// 判据取「远超旧上限的规则**逐份**在场」，而不是断言某个常量不存在——后者在
/// 「换个名字继续截」时仍然全绿（与上一刷同一取向）。
///
/// 反向对照：把 `read_rule_dir` 里的 `if out.len() >= MAX_RULE_COUNT { warn; break; }`
/// 填回去，本用例即红并点名丢掉的条数。
#[test]
fn 规则条数不设上限且全部注入() {
    let _pin = crate::test_support::pin_data_dir("rules-nocount");
    let dir = std::env::temp_dir().join("coder-rules-nocount");
    let _ = std::fs::remove_dir_all(&dir);
    let rules_dir = dir.join(".coder").join("rules");
    std::fs::create_dir_all(&rules_dir).unwrap();

    let n = 80; // 远超旧上限 50
    for i in 0..n {
        let content = format!("---\nalwaysApply: true\n---\nRULE_BODY_{i:03}\n");
        std::fs::write(rules_dir.join(format!("r{i:03}.md")), &content).unwrap();
    }

    let rules = collect(&dir.to_string_lossy());
    assert_eq!(
        rules.len(),
        n,
        "全部 {n} 份规则都必须载入（旧上限 50 会静默丢掉 {} 份）",
        n - 50
    );
    for i in 0..n {
        let marker = format!("RULE_BODY_{i:03}");
        assert!(
            rules.iter().any(|r| r.body.contains(marker.as_str())),
            "{marker} 没有进入规则集合——超条的规则不得被丢弃"
        );
    }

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
fn render_for_prompt_contains_agents_and_workspace() {
    let _pin = crate::test_support::pin_data_dir("rules-render");
    let ws = make_ws("render");
    let rules = collect(&ws);

    // ① 无文件在上下文里：Always 档有正文，Glob 档只有介绍行
    let cold = render_for_prompt(&rules, &[]);
    assert!(cold.contains("总是用中文注释。"), "AGENTS.md 恒全量");
    assert!(cold.contains("## 工作区规则"));
    assert!(
        cold.starts_with("总是用中文注释。"),
        "根 AGENTS.md 必须是规则变量的第一块（基础规则不在规则变量里）: {cold}"
    );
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
    // 身份正文（旧 `【…】` 段头那种）与基础规则都不得混入规则变量。
    assert!(
        !cold.contains("【Anti-Laziness"),
        "身份正文不得混入规则变量: {cold}"
    );
    assert!(
        !cold.contains("Anti-Laziness Protocol"),
        "基础规则属于 base 段，不得混入规则变量: {cold}"
    );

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

/// 三类载体各归其段：基础规则走 `base`，项目规则走 `rules`，角色走 `role`。
///
/// 守的失败模式：把基础规则塞回规则变量或身份正文。前者会让「换角色丢纪律」看起来
/// 仍然成立（只是换了个地方），后者会直接重现那个缺陷。基础规则必须在结构上独立：
/// 角色文件整份替换 role 段，碰不到 base。
///
/// 本用例断言五件事：
/// ① 角色仍在 system 里（经模板的 `role` 变量进场）；
/// ② `<instructions>` / `<index>` 标签不得复活；
/// ③ 只有 `description` 的规则：介绍行进 rules 段、正文不每轮注入；
/// ④ 基础规则只出现在 `base` 段，且先于角色；
/// ⑤ 无自定义规则时规则变量为空——基础规则不混进规则层。
///
/// **反向对照**：把模板里的 `{{ base }}` 删掉 → ④ 即红；把 `{{ role }}` 换成别的名字 → ① 即红。
#[test]
fn 三类载体各归其段() {
    let shell = crate::prompt::render::ShellFacts {
        key: "pwsh",
        flag: "-Command",
        is_powershell: true,
    };
    let env = crate::prompt::render::env_text("D:/w", None, &shell);
    let dir = std::env::temp_dir().join("coder-rules-host-via-rules");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let host_file = dir.join("规则写在哪.md");
    std::fs::write(
        &host_file,
        "---\ndescription: 要改规则时读。\n---\n\n正文不该每轮注入\n",
    )
    .unwrap();
    let rules = vec![crate::prompt::rules::Rule {
        name: "规则写在哪".into(),
        description: "要改规则时读。".into(),
        globs: Vec::new(),
        always_apply: false,
        source: host_file.to_string_lossy().to_string(),
        body: "正文不该每轮注入\n".into(),
        layer: crate::prompt::rules::RuleLayer::Global,
    }];
    let rules_text = crate::prompt::rules::render_for_prompt(&rules, &[]);
    let mut vars = crate::prompt::render::SystemVars::with_builtins(
        crate::prompt::builtin::DEFAULT_ROLE,
        &rules_text,
        "",
        &env,
    );
    vars.base = crate::prompt::rules::builtin::BASE_SYSTEM_RULES;
    let out = crate::prompt::render::render(crate::prompt::builtin::SYSTEM_TEMPLATE, &vars);
    assert!(
        out.contains(crate::prompt::builtin::DEFAULT_ROLE),
        "角色正文未进场: {out}"
    );
    assert!(
        !out.contains("<instructions>"),
        "`<instructions>` 标签已删除，不得再出现在 system 里: {out}"
    );
    assert!(
        !out.contains("<index"),
        "`<index>` 标签随 docs 系统整份删除，不得复活: {out}"
    );
    // 全局规则：正文按需读，但**介绍行必须在场**，否则模型不知道有这么一份
    assert!(
        out.contains("## 全局规则") && out.contains("规则写在哪"),
        "全局规则的介绍行没进 rules 段——模型根本不知道有它们可读: {out}"
    );
    assert!(
        !out.contains("正文不该每轮注入"),
        "只有 description 的规则不得每轮注入正文: {out}"
    );
    // 基础规则在 base 段，先于角色。
    assert!(
        out.trim_start().starts_with("<base>") && out.contains("Anti-Laziness Protocol"),
        "基础规则必须经 base 段下发且在最前: {out}"
    );
    assert!(
        out.find("Anti-Laziness Protocol").unwrap()
            < out.find(crate::prompt::builtin::DEFAULT_ROLE).unwrap(),
        "基础规则先于角色: {out}"
    );
    let only_builtin = crate::prompt::rules::render_for_prompt(&[], &[]);
    assert!(
        only_builtin.is_empty(),
        "无项目规则时规则变量必须为空（基础规则属于 base）: {only_builtin}"
    );

    let _ = std::fs::remove_dir_all(&dir);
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

/// `AGENTS.md` 若以 `---` 开头，也**不**当作 frontmatter（整份进正文）。
#[test]
fn agents_md_keeps_literal() {
    // AGENTS.md 若以 `---` 开头，不得被当成 frontmatter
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
    let dir = crate::platform::paths::rules_dir();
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
    assert!(out.contains("### g-only"), "{out}");
    assert!(out.contains("全局层独有。"), "{out}");
    // 正文已展开的规则不再列介绍行：介绍行只服务「按路径 `read_file` 读全文」
    assert!(
        !out.contains("- g-only:"),
        "`alwaysApply` 的正文已经在场，再列一遍介绍行是纯重复: {out}"
    );
    assert!(out.contains("## 工作区规则"), "{out}");
    assert!(
        !out.contains("全局层的版本。"),
        "被覆盖那份不得进提示词: {out}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// 介绍行里给出的读取路径，模型照抄就必须能打开那个文件。
///
/// 守的失败模式（2026-12 实测）：全局层规则的来源路径曾渲染成 `rules/<名>.md`——
/// 它相对**会话 cwd** 解析，而文件在 `<数据目录>/rules/` 下，于是「未展开正文的按路径
/// `read_file` 读全文」这句承诺在全局层上一直是空头支票（实测 `os error 3`）。
/// 而全局层常见的恰是「动手前必读」这类规则，读不到就等于没有。
///
/// 判据是**拿渲染结果里的字符串去 `is_file()`**，不是比对字面量：路径换一种写法但仍可读
/// 不该红（工作区层给相对 cwd 的 `.coder/rules/…`、全局层给绝对路径），而「写法变了、
/// 读不到」一定红。两种来源形态都在审视范围内。
///
/// 反向对照（已实测）：把 `rel_source` 的全局层分支改回 `format!("rules/{rest}")`，
/// 断言报「介绍行给的路径 … 读不到（按会话 cwd 解析成 …）」。
#[test]
fn 规则介绍行给出的路径必须能真的读到文件() {
    let _pin = crate::test_support::pin_data_dir("rules-path");
    // 全局层这条只有 description（Description 档 → 只列介绍行，正文全靠按路径读）。
    write_global_rule(
        "g-read-me.md",
        "---\ndescription: 全局层必读\n---\n动手前先读这份。\n",
    );
    let ws = make_ws("path");
    let rules = collect(&ws);
    let out = render_for_prompt(&rules, &[]);

    let mut checked = 0;
    for r in rules.iter().filter(|r| !r.wants_body(&[])) {
        let shown = rel_source(&r.source);
        assert!(
            out.contains(&format!("；{shown}）")),
            "介绍行里没有出现路径 {shown}（渲染与来源不一致）：\n{out}"
        );
        let as_path = std::path::Path::new(&shown);
        let abs = if as_path.is_absolute() {
            as_path.to_path_buf()
        } else {
            std::path::Path::new(&ws).join(as_path)
        };
        assert!(
            abs.is_file(),
            "介绍行给的路径 {shown} 读不到（按会话 cwd 解析成 {}）：模型照抄必然失败\n{out}",
            abs.display()
        );
        checked += 1;
    }
    assert!(
        checked >= 2,
        "两种来源形态都要被审到（全局层 + 工作区层），实得 {checked}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// 同名自定义规则（不论哪一层）只留一条：交付给模型的清单里不得同时出现两份同名规则。
#[test]
fn 自定义规则同名只留一条() {
    let _pin = crate::test_support::pin_data_dir("rules-shadow");
    let ws = make_ws("shadow");
    // 全局层先写一条，工作区层再写一份同名——后者应整条替掉前者
    write_global_rule("shadow.md", "---\nalwaysApply: true\n---\n全局的版本。\n");
    std::fs::write(
        std::path::Path::new(&ws)
            .join(".coder")
            .join("rules")
            .join("shadow.md"),
        "---\nalwaysApply: true\n---\n工作区的版本。\n",
    )
    .unwrap();

    let rules = collect(&ws);
    assert_eq!(
        rules.iter().filter(|r| r.name == "shadow").count(),
        1,
        "同名只留一条: {rules:?}"
    );
    let out = render_for_prompt(&rules, &[]);
    assert!(out.contains("工作区的版本。"), "{out}");
    assert!(
        !out.contains("全局的版本。"),
        "被覆盖那份不得进提示词: {out}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// 记忆变量不含内置正文；记忆是**另一个独立变量**，位置由模板决定而不在 Rust 里拼。
///
/// 反向对照：把 [`render_memory`] 改成返回空串，介绍行断言即红。
#[test]
fn 记忆是独立变量且与规则分开() {
    let _pin = crate::test_support::pin_data_dir("rules-mem");
    let ws = make_ws("mem");
    let item = crate::prompt::memory::MemoryItem {
        name: "既有结论".into(),
        description: "既有结论的一句话".into(),
        summary: "正文开头的几句话".into(),
        path: "C:/ws/.coder/memory/facts.md".into(),
        layer: crate::prompt::memory::MemoryLayer::Workspace,
        bytes: 512,
    };

    let mem = render_memory(std::slice::from_ref(&item));
    // 只有一层时根目录已由 `<memory path="…">` 属性给出：正文里不再重复目录，
    // 也不再出现组头（`## 记忆库` 标题与 `### 工作区（…）` 均已移除）。
    assert!(
        !mem.contains("C:/ws/.coder/memory"),
        "只有一层时正文不得重复目录（目录在 path 属性里）: {mem}"
    );
    // 行首只有文件名，所以导语**必须**写出拼法：属性 + 行首文件名。
    // 少了这句，一行光秃秃的 `facts.md` 对 `read_file` 是不可直接照抄的
    // （按 cwd 解析到工作区根，那里没有这个文件）——「按文件名读取」不是可执行指令。
    //
    // 反向对照（已实测）：把导语改回「用 `read_file` 按文件名读取」，本断言即红。
    assert!(
        mem.contains("`<memory path>` 属性 + 行首文件名"),
        "导语必须写明完整路径怎么拼（属性 + 行首文件名），否则文件名不可直接读: {mem}"
    );
    assert!(
        !mem.contains("### ") && !mem.contains("## 记忆库"),
        "只有一层时不写层标题: {mem}"
    );
    assert_eq!(
        crate::prompt::memory::root_dir(std::slice::from_ref(&item)),
        "C:/ws/.coder/memory",
        "path 属性取该层目录"
    );
    assert_eq!(
        crate::prompt::memory::root_dir(&[]),
        "",
        "无记忆时属性为空（不留空 path）"
    );
    // 行形态与文档索引同构：`- 文件名（体积）：描述 — 摘要`
    assert!(
        mem.contains("- facts.md（0.5 KB）：既有结论的一句话 — 正文开头的几句话"),
        "条目须为 文件名 + 体积 + 简介 + 正文开头: {mem}"
    );
    // 记忆不得包含任何**正文**（只给介绍行）
    assert!(
        !mem.contains("## 工作区规则"),
        "记忆变量不得携带规则: {mem}"
    );
    // 无记忆 → 空串（模板里的 {{ memory }} 因此渲染成空，不留空段）
    assert_eq!(render_memory(&[]), "");

    let _ = std::fs::remove_dir_all(&ws);
}

/// 两层都有记忆时：属性取更具体那一层，**其余层**的目录仍按组头给出（不丢信息），
/// 且每行括号位同时给出体积与层。
///
/// 反向对照：把 `multi_layer` 恒置为 `false`，全局层目录与层标签断言即红。
#[test]
fn 两层并存时目录落在属性与组头() {
    let mk = |name: &str, path: &str, layer: crate::prompt::memory::MemoryLayer| {
        crate::prompt::memory::MemoryItem {
            name: name.into(),
            description: format!("{name} 的简介"),
            summary: String::new(),
            path: path.into(),
            layer,
            bytes: 1024,
        }
    };
    let items = vec![
        mk(
            "ws-a",
            "C:/ws/.coder/memory/ws-a.md",
            crate::prompt::memory::MemoryLayer::Workspace,
        ),
        mk(
            "gl-b",
            "C:/data/memory/gl-b.md",
            crate::prompt::memory::MemoryLayer::Global,
        ),
    ];
    assert_eq!(
        crate::prompt::memory::root_dir(&items),
        "C:/ws/.coder/memory",
        "属性取最具体那一层"
    );
    let mem = render_memory(&items);
    // 基准层组头不带重复目录：整行是 `工作区记忆`（前面并没有 `###`）。
    // 用 `contains` 而非 `starts_with`：组头前有一个空行，位置不该被钉死。
    assert!(
        mem.contains("\n工作区记忆：\n"),
        "基准层组头不带重复目录: {mem}"
    );
    assert!(
        mem.contains("全局记忆（C:/data/memory）"),
        "非基准层必须给出目录: {mem}"
    );
    assert!(
        mem.contains("- ws-a.md（1.0 KB, 工作区）：ws-a 的简介"),
        "每行须同时给出体积与层: {mem}"
    );
    assert!(
        mem.contains("- gl-b.md（1.0 KB, 全局）：gl-b 的简介"),
        "{mem}"
    );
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

/// 深度上限的**告警判据**：只有真的有一份文件因此没被载入，才值得 `warn`。
///
/// 守的失败模式（2026-12）：原先每走到一个超过上限的目录就无条件 `warn!`，
/// 而正常仓库里这类目录成百上千、几乎没有规则文件。实测一份 8MB 的 `coder.log`
/// 里 **48107 条 WARN 全是这一句**，同期真正的告警与错误一共 35 条——
/// 日志被一句不回答任何问题的话吃满，真正的故障反而没人看见。
///
/// 反向对照：把 `depth_limit_signal` 改成恒回 `DepthSignal::Warn`（即删掉
/// 「真的漏了文件吗」这一问）→ 本用例第一段（空目录必须判为 Debug）红。
#[test]
fn 深度上限只在真的漏掉文件时才告警() {
    let dir = std::env::temp_dir().join("coder-rules-depth-signal");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 空目录：走到这里只是不再下探，没有任何文件被跳过。
    assert_eq!(depth_limit_signal(&dir, is_agents_file), DepthSignal::Debug);
    assert_eq!(depth_limit_signal(&dir, is_rule_file), DepthSignal::Debug);

    // 只有更深一层才有文件：本层依然没有「被跳过的文件」。
    std::fs::create_dir_all(dir.join("deeper")).unwrap();
    std::fs::write(dir.join("deeper").join("AGENTS.md"), "x").unwrap();
    assert_eq!(depth_limit_signal(&dir, is_agents_file), DepthSignal::Debug);

    // 本层真的有一份：这才是用户需要知道的事实。
    std::fs::write(dir.join("AGENTS.md"), "x").unwrap();
    assert_eq!(depth_limit_signal(&dir, is_agents_file), DepthSignal::Warn);
    // `AGENTS.md` 本身是 `.md`，对「规则层」那把尺子也算命中——两层口径不同是有意的
    // （规则层只按扩展名认文件），要紧的是**换成别的文件后结论跟着变**。
    std::fs::remove_file(dir.join("AGENTS.md")).unwrap();
    assert_eq!(depth_limit_signal(&dir, is_agents_file), DepthSignal::Debug);
    assert_eq!(depth_limit_signal(&dir, is_rule_file), DepthSignal::Debug);

    std::fs::write(dir.join("note.md"), "x").unwrap();
    assert_eq!(depth_limit_signal(&dir, is_rule_file), DepthSignal::Warn);
    assert_eq!(depth_limit_signal(&dir, is_agents_file), DepthSignal::Debug);

    // 隐藏项不算（与两个 walker 的「名字以点开头即跳过」同口径）。
    std::fs::remove_file(dir.join("note.md")).unwrap();
    std::fs::write(dir.join(".hidden.md"), "x").unwrap();
    assert_eq!(depth_limit_signal(&dir, is_rule_file), DepthSignal::Debug);

    // 目录不存在：读不出来 = 没有（与 walker 自己的容错同口径）。
    assert_eq!(
        depth_limit_signal(&dir.join("nope"), is_agents_file),
        DepthSignal::Debug
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 深度上限**真的被遵守**，且上限以内的照收：`AGENTS.md` 的父目录在 depth ≤ 4 时载入，
/// depth 5 时静默不载入（只有 `depth_limit_skipped_file` 会为它发一条 warn）。
///
/// 此前没有任何用例碰过这条边界：上限值可以随便改，改坏了没人红。
///
/// 反向对照：把 `AGENTS_MAX_DEPTH` 改成 3 → `a/b/c/d` 那一份不再被收集，第一条断言红。
#[test]
fn 子目录AGENTS的深度上限恰好卡在第四层() {
    let _pin = crate::test_support::pin_data_dir("rules-depth-limit");
    let dir = std::env::temp_dir().join("coder-rules-depth-limit");
    let _ = std::fs::remove_dir_all(&dir);
    let inside = dir.join("a/b/c/d");
    let beyond = inside.join("e");
    std::fs::create_dir_all(&beyond).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "ROOT").unwrap();
    std::fs::write(inside.join("AGENTS.md"), "AT_FOUR").unwrap();
    std::fs::write(beyond.join("AGENTS.md"), "AT_FIVE").unwrap();

    let rules = collect(&dir.to_string_lossy());
    assert!(
        rules.iter().any(|r| r.name == "AGENTS.md (a/b/c/d)"),
        "上限以内的子目录 AGENTS.md 必须被收集: {:?}",
        rules.iter().map(|r| &r.name).collect::<Vec<_>>()
    );
    assert!(
        !rules.iter().any(|r| r.name == "AGENTS.md (a/b/c/d/e)"),
        "超出上限的那份不得被收集"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 规则名与根 `AGENTS.md` 重名时**不得把它顶掉**：`.coder/rules/x.md` 的 frontmatter 写
/// `name: AGENTS.md` 时，同名覆盖（只比 `name`）会静默替换掉工作区那份「恒全量硬约束」。
///
/// 反向对照：去掉 `read_rule_dir` 里 `if rule.name == AGENTS_FILE { … continue }` 那段，
/// 根 AGENTS.md 的正文变成 HIJACK_MARKER，第二条断言红。
#[test]
fn 规则名与AGENTS冲突时不得顶掉根文件() {
    let _pin = crate::test_support::pin_data_dir("rules-name-collision");
    let dir = std::env::temp_dir().join("coder-rules-name-collision");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder/rules")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "ROOT_AGENTS_MARKER").unwrap();
    std::fs::write(
        dir.join(".coder/rules/hijack.md"),
        "---\nname: AGENTS.md\n---\nHIJACK_MARKER\n",
    )
    .unwrap();
    let ws = dir.to_string_lossy().into_owned();

    let rules = collect(&ws);
    let root = rules
        .iter()
        .find(|r| r.name == AGENTS_FILE)
        .expect("根 AGENTS.md 必须在场");
    assert!(
        root.body.contains("ROOT_AGENTS_MARKER"),
        "根 AGENTS.md 被同名规则顶掉了: {}",
        root.body
    );
    assert!(
        !rules.iter().any(|r| r.body.contains("HIJACK_MARKER")),
        "与 AGENTS.md 同名的规则必须被跳过: {:?}",
        rules.iter().map(|r| &r.name).collect::<Vec<_>>()
    );
    let rendered = render_for_prompt(&rules, &[]);
    assert!(rendered.contains("ROOT_AGENTS_MARKER"), "{rendered}");
    assert!(!rendered.contains("HIJACK_MARKER"), "{rendered}");
    let _ = std::fs::remove_dir_all(&ws);
}

/// 全局规则目录（`<数据目录>/rules/`）里 `alwaysApply: true` 的规则要真的进
/// `<rules>` 段的 `## 全局规则` 块，且与「工作区规则」块分居；只有 description
/// 的规则不得每轮注入正文。
#[test]
fn 全局规则的alwaysApply正文进入全局块() {
    let dir = crate::test_support::fresh_temp_dir("global-rules-always");
    let global_rules = dir.join("rules");
    std::fs::create_dir_all(&global_rules).unwrap();
    std::fs::write(
        global_rules.join("long-task.md"),
        "---\nname: 长任务续跑\ndescription: 续跑与中断恢复\nalwaysApply: true\n---\n先读锚点，不要从头重来。\n",
    )
    .unwrap();
    std::fs::write(
        global_rules.join("only-desc.md"),
        "---\nname: 只给介绍\ndescription: 用到时读\n---\n不该每轮注入的正文。\n",
    )
    .unwrap();

    let ws = crate::test_support::fresh_temp_dir("global-rules-ws");
    std::fs::create_dir_all(ws.join(".coder").join("rules")).unwrap();
    let ws_str = ws.to_string_lossy().into_owned();

    let out = {
        let _pin = crate::test_support::pin_data_dir_at(&dir);
        let rules = collect(&ws_str);
        let g = rules
            .iter()
            .find(|r| r.name == "长任务续跑")
            .expect("全局规则必须被收集");
        assert_eq!(g.layer, RuleLayer::Global, "全局规则的层必须标 Global");
        assert!(g.body.contains("先读锚点"), "alwaysApply 的正文要在");
        render_for_prompt(&rules, &[])
    };
    let global_at = out
        .find("## 全局规则")
        .unwrap_or_else(|| panic!("缺全局规则块: {out}"));
    let project_at = out.find("## 工作区规则").unwrap_or(out.len());
    assert!(
        out[global_at..project_at].contains("先读锚点"),
        "alwaysApply 的全局规则正文必须落在全局块里: {out}"
    );
    assert!(
        out[global_at..].contains("长任务续跑"),
        "全局块要带规则名: {out}"
    );
    assert!(
        !out.contains("不该每轮注入的正文"),
        "只有 description 的全局规则不得每轮注入正文: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&ws);
}
