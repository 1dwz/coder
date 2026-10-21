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
    let _pin = crate::test_support::pin_data_dir("rules-sorted");
    let ws = make_ws("sorted");
    let rules = collect(&ws);
    // AGENTS.md + 2 个规则文件（子目录/隐藏文件忽略），规则按文件名排序 a < b
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[0].name, "AGENTS.md");
    // 工作区规则名取文件名去扩展名（无 frontmatter name 时）
    assert_eq!(rules[1].name, "a-git");
    assert_eq!(rules[2].name, "b-style");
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
    let rendered = render_for_prompt(&[]);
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
/// 不得经 from_utf8_lossy 变成 U+FFFD 乱码后注入提示词（identity.rs 已用
/// decode_file_bytes 处理身份文件，规则文件此前是唯一遗漏的注入来源）。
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
    // 中文每字 3 字节，写超过 PER_RULE_MAX_BYTES 的内容（标 full 才展开正文）
    let body = "则".repeat(PER_RULE_MAX_BYTES / 3 + 10);
    let content = format!("---\ninject: full\n---\n{body}");
    std::fs::write(dir.join(".coder").join("rules").join("big.md"), &content).unwrap();
    let rules = collect(&dir.to_string_lossy());
    assert_eq!(rules.len(), 1);
    assert!(rules[0].truncated);
    assert!(rules[0].body.len() <= PER_RULE_MAX_BYTES);
    assert!(rules[0].body.ends_with('\u{5219}')); // 未切出乱码
    assert!(render_for_prompt(&rules).contains("已截断"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn render_for_prompt_contains_agents_builtin_and_workspace() {
    let ws = make_ws("render");
    let out = render_for_prompt(&collect(&ws));
    // AGENTS.md 全文（无 ### 标题，直接正文）
    assert!(out.contains("总是用中文注释。"));
    assert!(out.contains("## 内置规则"));
    assert!(out.contains("## 工作区规则"));
    // index 内置规则（写法指南）只给介绍行 + 可直接读取的落盘路径；正文不得进提示词
    assert!(
        out.contains("如何写模式"),
        "index 内置规则要有介绍行: {out}"
    );
    assert!(out.contains("how-to-write-mode.md"), "介绍行要带读取路径");
    assert!(
        !out.contains("read_only"),
        "index 规则正文不得展开（应留在落盘副本里按需读取）"
    );
    // full 内置规则正文在场
    assert!(out.contains("先读懂，再动手"), "全量内置规则正文必须在场");
    // 工作区规则默认 index：只给一行介绍（名称 + 描述 + 相对路径），不给正文
    assert!(out.contains("- a-git: 提交信息用祈使句。（.coder/rules/a-git.md）"));
    assert!(!out.contains("### a-git"));
    // 顺序：a-git 在 b-style 之前
    assert!(out.find("a-git").unwrap() < out.find("b-style").unwrap());
    let _ = std::fs::remove_dir_all(&ws);
}

/// 内置规则落盘：`inject: index` 的正文不在提示词里，磁盘上必须有一份可读副本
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
        "how-to-write-mode",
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
        .find(|r| r.name == "如何写模式")
        .unwrap();
    let text = std::fs::read_to_string(&guide.source).expect("source 路径必须可读");
    assert!(text.contains("# 如何写模式"), "读到的应是该规则全文");

    // 幂等：再落一次不报错、数量一致
    assert_eq!(materialize_builtin_rules(), 6);

    match prev {
        Some(v) => std::env::set_var("CODER_DATA_DIR", v),
        None => std::env::remove_var("CODER_DATA_DIR"),
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// frontmatter：`name` / `description` / `inject` 生效；缺省 name=文件名、description=首行、inject=index。
#[test]
fn rule_frontmatter_fields_and_defaults() {
    let dir = std::env::temp_dir().join("coder-rules-fm");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
    std::fs::write(
        dir.join(".coder").join("rules").join("with-fm.md"),
        "---\nname: 提交规范\ndescription: 前缀与粒度\ninject: full\n---\n正文第一行。\n更多内容。",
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
    assert_eq!(with_fm.inject, RuleInject::Full);
    // 正文取 frontmatter 之后的部分（不含 `---` 头）
    assert!(with_fm.body.starts_with("正文第一行。"));
    assert!(!with_fm.body.contains("inject"));

    let no_fm = rules
        .iter()
        .find(|r| r.name == "no-fm")
        .expect("缺省 name 用文件名");
    assert_eq!(
        no_fm.description, "这行就是描述。",
        "缺省 description 用正文首行"
    );
    assert_eq!(no_fm.inject, RuleInject::Index, "缺省 inject = index");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 内置规则随版本内嵌、**按各自 frontmatter 区分注入**；AGENTS.md 不解析 frontmatter。
#[test]
fn builtin_rules_inject_by_frontmatter_and_agents_keeps_literal() {
    let bi = builtin();
    assert_eq!(bi.len(), 6);
    assert!(bi.iter().all(|r| r.is_builtin()));
    assert!(
        bi.iter()
            .all(|r| !r.name.trim().is_empty() && !r.description.trim().is_empty()),
        "名字与介绍都不得为空（介绍行是 index 规则在提示词里的全部内容）"
    );
    assert!(bi.iter().all(|r| !r.body.trim().is_empty()));

    let by_name = |n: &str| {
        bi.iter()
            .find(|r| r.name == n)
            .unwrap_or_else(|| panic!("缺内置规则 {n}"))
    };
    // 每轮都必须遵守的硬约束 → 全量注入；写法指南类 → 仅介绍（正文按需 read_file）。
    for full in ["行事准则", "工程事实", "工具调用纪律", "规则与记忆维护"] {
        assert_eq!(by_name(full).inject, RuleInject::Full, "{full} 应全量注入");
    }
    for index in ["如何写模式", "如何写子代理"] {
        assert_eq!(
            by_name(index).inject,
            RuleInject::Index,
            "{index} 应只注入介绍"
        );
        assert!(
            by_name(index).source.ends_with(".md"),
            "{index} 的 source 必须是落盘读取路径（模型按它 read_file）"
        );
    }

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
    assert_eq!(agents.inject, RuleInject::Full);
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
// 项目宪法（`.specify/memory/constitution.md`）
// ---------------------------------------------------------------------------

/// 临时工作区标签：**刻意不含 `constitution` 字样**。
///
/// 踩过的坑：渲染出的规则会带**来源路径**，若标签叫 `...-constitution-absent`，
/// 则 `rendered.contains("constitution")` 命中的是路径而非法条——断言变成恒真。
fn constitution_dir(tag: &str) -> String {
    make_ws(&format!("cst-{tag}"))
}

/// 宪法块的小节标题（断言用：比裸词精确，不会被路径里的同名字样骗到）。
fn constitution_heading() -> String {
    format!("### {CONSTITUTION_NAME}")
}

/// 在临时工作区里放入一份宪法。
fn write_constitution(ws: &str, body: &str) {
    let path = std::path::Path::new(ws).join(CONSTITUTION_REL);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// 建一个含宪法的临时工作区（同时有 AGENTS.md 与一条工作区规则，供「零影响」对照用）。
fn make_ws_with_constitution(tag: &str, constitution: &str) -> String {
    let ws = constitution_dir(tag);
    write_constitution(&ws, constitution);
    ws
}

/// 宪法进 `collect` 且**恒全量**（`inject = Full`、`builtin = false`）。
///
/// 反向对照（已实测会红）：把 `collect` 里读宪法的那段注释掉，本用例与下面几条
/// （渲染位置、零影响、装配链）一起变红。
#[test]
fn 宪法进规则采集且恒全量() {
    let ws = make_ws_with_constitution(
        "basic",
        "# 项目宪法\n\n### I. 代码与实测是唯一事实源\n\n**核对方式**：能指出在哪个文件看到的。\n",
    );
    let rules = collect(&ws);
    let c = rules
        .iter()
        .find(|r| r.name == CONSTITUTION_NAME)
        .expect("宪法必须进 collect");
    assert_eq!(c.inject, RuleInject::Full, "宪法恒全量，没有只给介绍那一档");
    assert!(!c.is_builtin(), "宪法是项目文件，不是宿主随附的内置规则");
    assert!(c.body.contains("代码与实测是唯一事实源"));
    assert!(
        c.source.replace('\\', "/").ends_with(CONSTITUTION_REL),
        "source 应指向宪法路径: {}",
        c.source
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// 宪法**读在 `.coder/rules/` 之前**：条数上限被工作区规则占满时，宪法仍必须在场。
///
/// 这一条守的是优先级的**实现**（读入顺序），不是文档里的一句话——
/// 把宪法那段挪到 `.coder/rules/` 循环之后，本用例即红。
#[test]
fn 宪法先于工作区规则读入不被预算挤掉() {
    let ws = make_ws_with_constitution("priority", "# 项目宪法\n宪法正文。\n");
    // 塞满工作区规则（超过 MAX_RULE_COUNT），使后面的规则必然被丢弃。
    let dir = std::path::Path::new(&ws).join(".coder").join("rules");
    for i in 0..(MAX_RULE_COUNT + 5) {
        std::fs::write(dir.join(format!("zz-{i:03}.md")), "规则正文。").unwrap();
    }
    let rules = collect(&ws);
    assert!(
        rules.iter().any(|r| r.name == CONSTITUTION_NAME),
        "宪法不得因工作区规则触顶而被丢弃"
    );
    assert!(
        rules.len() <= MAX_RULE_COUNT,
        "总量仍受上限约束，实际 {}",
        rules.len()
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// 无宪法时**零影响**：不报错、不产生空段、其它规则的条数与正文逐字节不变。
///
/// **必须 pin 数据目录**（2026-10-15 补）：本用例把两次 `collect` 的**条数**拿来比较
/// （`with.len() == without.len() + 1`），而 `collect` 还会读**全局层**
/// （`<数据目录>/rules/`，取决于进程级 `CODER_DATA_DIR`）。两次调用之间若有别的用例
/// 把它 Drop 回真实数据目录，第二次就会多出全局规则 → 「只应多出宪法一条」红。
/// 实测：未 pin 时过滤跑 30 次红 2 次（约 7%），报 `left: 6, right: 4`
/// （3 条本地 + 0 全局 vs 4 条本地 + 2 全局——正是该竞态的特征读数）。
/// 本文件其它读全局层的用例不跨两次调用比条数，故不受影响；
/// 判据记在 `.coder/memory/代码质量基线.md`「预览用例的间歇红」一节。
#[test]
fn 无宪法时零影响() {
    let _pin = crate::test_support::pin_data_dir("rules-cst-absent");
    let ws = constitution_dir("absent");
    let without = collect(&ws);
    assert!(
        !without.iter().any(|r| r.name == CONSTITUTION_NAME),
        "没放宪法就不该出现这个规则名"
    );
    // 加了宪法之后，除多出宪法本身，其余逐字节不变。
    write_constitution(&ws, "# 项目宪法\n");
    let with = collect(&ws);
    assert_eq!(with.len(), without.len() + 1, "只应多出宪法一条");
    for prev in &without {
        let now = with
            .iter()
            .find(|r| r.name == prev.name)
            .unwrap_or_else(|| panic!("规则 {} 丢了", prev.name));
        assert_eq!(now.body, prev.body, "规则 {} 的正文被改了", prev.name);
        assert_eq!(
            now.inject, prev.inject,
            "规则 {} 的注入强度被改了",
            prev.name
        );
    }
    let rendered = render_for_prompt(&without);
    assert!(
        !rendered.contains(&constitution_heading()),
        "无宪法时渲染不得出现宪法块: {rendered}"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// 带 frontmatter 的宪法仍**整份**注入（不被当作元数据剥掉）——与 `AGENTS.md` 同口径。
///
/// 反向对照（已实测会红）：把 `collect` 里宪法那行的 `always_full` 改成 `false`，
/// 第一、二两条断言即红（`inject` 变成 index、正文被切掉头部）。
#[test]
fn 宪法带frontmatter也整份注入() {
    let ws = make_ws_with_constitution(
        "frontmatter",
        "---\ninject: index\nname: 不应被解析\n---\n# 项目宪法\n宪法正文。\n",
    );
    let rules = collect(&ws);
    let c = rules.iter().find(|r| r.name == CONSTITUTION_NAME).unwrap();
    assert_eq!(c.inject, RuleInject::Full, "宪法不接受 index 档");
    assert!(
        c.body.contains("inject: index"),
        "frontmatter 行应作为正文保留（不解析、不剥离）: {}",
        c.body
    );
    assert!(c.body.contains("宪法正文"));
    let _ = std::fs::remove_dir_all(&ws);
}

/// 渲染位置：`AGENTS.md` → **宪法** → 内置规则 → 工作区规则（顺序即层级）。
#[test]
fn 渲染顺序为agents后宪法前内置规则() {
    let ws = make_ws_with_constitution(
        "order",
        "# 项目宪法\n
宪法标记行。\n",
    );
    let rules = collect(&ws);
    let rendered = render_for_prompt(&rules);
    let at_agents = rendered
        .find("总是用中文注释")
        .expect("AGENTS.md 正文应在场");
    let at_const = rendered.find("宪法标记行").expect("宪法正文应在场");
    let at_builtin = rendered.find("## 内置规则").expect("内置规则段应在场");
    assert!(
        at_agents < at_const,
        "宪法应在 AGENTS.md 之后（工作区硬约束先于项目宪法）"
    );
    assert!(
        at_const < at_builtin,
        "宪法应在内置规则之前（项目自己的原则压过宿主通用纪律）"
    );
    // 工作区规则里**不得**再重复一份（排除判据漏写会让宪法注入两遍）。
    assert_eq!(
        rendered.matches("宪法标记行").count(),
        1,
        "宪法只应出现一次"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// 只有宪法也能注入（场景 4 的姊妹用例）：**GBK 编码的宪法**同样正确解码，不出现乱码。
///
/// 读的不是 UTF-8：走 `tools::encoding::decode_file_bytes`（与其它规则同一口径）。
/// 这条补的是 001 收敛时标注的未验证项——当时只覆盖了「二进制跳过」，没覆盖「非 UTF-8 编码」。
#[test]
fn 宪法非utf8编码也能正确解码() {
    let ws = constitution_dir("gbk");
    // “总是用中文注释” 的 GBK 字节（与 gbk_rule_decoded_not_mojibake 同一串）
    let gbk: Vec<u8> = vec![
        0xD7, 0xDC, 0xCA, 0xC7, 0xD3, 0xC3, 0xD6, 0xD0, 0xCE, 0xC4, 0xD7, 0xA2, 0xCA, 0xCD,
    ];
    let path = std::path::Path::new(&ws).join(CONSTITUTION_REL);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &gbk).unwrap();

    let rules = collect(&ws);
    let c = rules
        .iter()
        .find(|r| r.name == CONSTITUTION_NAME)
        .expect("GBK 宪法应被载入");
    assert_eq!(c.body.trim(), "总是用中文注释");
    assert!(
        !c.body.contains('\u{FFFD}'),
        "不得含 U+FFFD 乱码: {:?}",
        c.body
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// 宪法内容疑似二进制时跳过并告警，不影响其余规则（与其它规则同一退路）。
#[test]
fn 宪法为二进制时跳过不影响其余() {
    let ws = make_ws_with_constitution("binary", "x");
    let path = std::path::Path::new(&ws).join(CONSTITUTION_REL);
    std::fs::write(&path, [0u8, 1, 2, 3, 0, 4, 5]).unwrap();
    let rules = collect(&ws);
    assert!(
        !rules.iter().any(|r| r.name == CONSTITUTION_NAME),
        "二进制宪法应被跳过"
    );
    assert!(
        rules.iter().any(|r| r.name == AGENTS_FILE),
        "其余规则不受影响"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// **只有宪法**的工作区（无 `AGENTS.md`、无 `.coder/rules/`）：宪法照常注入，不报错。
///
/// 对应 spec 的 US1-场景 4。单独钉的理由：其余用例都建在 `make_ws`（带 AGENTS.md 与两条规则）
/// 之上，因此「宪法是唯一来源时能否独立成立」在别处测不到——那正是最容易被忽略的一档。
#[test]
fn 只有宪法也能注入() {
    let _pin = crate::test_support::pin_data_dir("rules-cst-only");
    let dir = std::env::temp_dir().join("coder-rules-cst-only");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("constitution.md"), "---\nname: 不应被解析\n---\n").ok(); // 根目录同名文件不应被读（只认 .specify 约定路径）
    let ws = dir.to_string_lossy().into_owned();
    write_constitution(&ws, "# 项目宪法\n\n只有宪法的标记行。\n");

    let rules = collect(&ws);
    assert_eq!(rules.len(), 1, "只应有宪法一条: {rules:?}");
    assert_eq!(rules[0].name, CONSTITUTION_NAME);
    assert!(
        !rules.iter().any(|r| r.name == AGENTS_FILE),
        "本工作区没有 AGENTS.md"
    );

    let rendered = render_for_prompt(&rules);
    assert!(rendered.contains("只有宪法的标记行"));
    assert!(
        !rendered.contains("## 工作区规则"),
        "无工作区规则时不得产生空段: {rendered}"
    );
    assert!(
        rendered.contains(&constitution_heading()),
        "宪法块标题应在场: {rendered}"
    );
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
    write_global_rule("g-only.md", "全局层独有。");
    write_global_rule("same.md", "全局层的版本。");

    let ws = make_ws("global");
    std::fs::write(
        std::path::Path::new(&ws)
            .join(".coder")
            .join("rules")
            .join("same.md"),
        "工作区层的版本。",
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
    let out = render_for_prompt(&rules);
    assert!(out.contains("## 全局规则"), "{out}");
    assert!(out.contains("- g-only: 全局层独有。"), "{out}");
    assert!(out.contains("## 工作区规则"), "{out}");
    assert!(
        !out.contains("全局层的版本。"),
        "被覆盖那份不得进提示词: {out}"
    );

    let _ = std::fs::remove_dir_all(&ws);
}

/// 同名自定义规则（不论哪一层）**压掉内置那条**——交付给模型的清单里不得同时出现两份同名规则。
#[test]
fn 自定义规则同名覆盖内置() {
    let _pin = crate::test_support::pin_data_dir("rules-shadow");
    let ws = make_ws("shadow");
    // 挑一条 `inject: full` 的内置规则（它的正文会以 `### 名称` 小节出现，便于断言它没了）
    let target = builtin()
        .into_iter()
        .find(|r| r.inject == RuleInject::Full)
        .expect("内置规则里应有 full 档");

    std::fs::write(
        std::path::Path::new(&ws)
            .join(".coder")
            .join("rules")
            .join("shadow.md"),
        format!("---\nname: {}\n---\n自定义的版本。\n", target.name),
    )
    .unwrap();

    let out = render_for_prompt(&collect(&ws));
    assert!(out.contains("自定义的版本。"), "自定义那份必须在场: {out}");
    assert!(
        !out.contains(&format!("### {}", target.name)),
        "同名内置那节不得再出现: {out}"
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

    let both = render_project_context(&rules, std::slice::from_ref(&item));
    let at_rules = both.find("## 工作区规则").expect("规则段应在场");
    let at_mem = both.find("## 记忆库").expect("记忆段应在场");
    assert!(at_rules < at_mem, "记忆应接在规则之后: {both}");
    // 介绍行按层分组：层目录在组头，条目只写相对文件名（2026-10-20 起的渲染形态）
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
        render_project_context(&rules, &[]),
        render_for_prompt(&rules)
    );
    // 无自定义规则但有记忆：记忆仍要在场（内置规则段恒在，因此判据是「接在它之后」而不是开头）
    let only_mem = render_project_context(&[], &[item]);
    let at_builtin = only_mem.find("## 内置规则").expect("内置规则段恒在");
    let at_mem = only_mem.find("## 记忆库").expect("记忆段应在场");
    assert!(at_builtin < at_mem, "记忆接在规则之后: {only_mem}");

    let _ = std::fs::remove_dir_all(&ws);
}
