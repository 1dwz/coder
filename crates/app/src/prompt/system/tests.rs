use super::*;

fn sample_skills() -> Vec<(&'static str, &'static str)> {
    vec![("git-commit", "规范化提交代码")]
}

#[test]
fn 技能段含清单与加载指引() {
    let section = skills_section(sample_skills()).expect("非空清单必须产生段");
    let ctx = render_sections(std::slice::from_ref(&section));
    assert!(ctx.contains("## 可用知识库"));
    assert!(ctx.contains("- git-commit: 规范化提交代码"));
    assert!(ctx.contains("use_skill"), "段文必须给出加载入口: {ctx}");

    assert!(
        skills_section(Vec::<(&str, &str)>::new()).is_none(),
        "空清单不得产生段（工作区没有技能时不该多出这一段）"
    );
}

/// 超过 `MAX_SKILLS_IN_PROMPT` 时截断，且省略提示必须是**可执行的**。
///
/// 只写「此处仅列前 N 个」对模型没有下一步——它连第 N+1 个的名字都看不到。
/// 提示还必须说清按什么 name 取（条目 frontmatter 的 `name`，可与目录名不同）与全局层
/// 目录（默认 `<数据目录>/skills`，可被设置项 `skills_dir` 整目录覆盖）。
/// 反向对照：把省略提示那行改成只报计数（去掉 `use_skill` 字样），
/// 「省略提示必须给出取全的办法」断言即红；把 `skills_dir` 从提示里删掉 → 对应断言红。
#[test]
fn 技能段超限截断且省略提示可执行() {
    let many: Vec<(String, String)> = (0..crate::prompt::skills::MAX_SKILLS_IN_PROMPT + 3)
        .map(|i| (format!("skill-{i:03}"), "说明".to_string()))
        .collect();
    let section = skills_section(many).expect("非空清单必须产生段");
    let ctx = render_sections(std::slice::from_ref(&section));
    assert!(
        ctx.contains(&format!(
            "skill-{:03}",
            crate::prompt::skills::MAX_SKILLS_IN_PROMPT - 1
        )),
        "上限内的最后一条必须在场"
    );
    assert!(
        !ctx.contains(&format!(
            "skill-{:03}",
            crate::prompt::skills::MAX_SKILLS_IN_PROMPT
        )),
        "上限外的第一条不得出现"
    );
    let tail = ctx.lines().last().expect("必须有收尾行");
    assert!(
        tail.contains("共 43 个知识库条目"),
        "省略提示要说明总数: {tail}"
    );
    assert!(
        tail.contains("use_skill"),
        "省略提示必须给出取全的办法（不是只报一个计数）: {tail}"
    );
    assert!(
        tail.contains("frontmatter"),
        "省略提示要说明 name 取自条目 frontmatter（可与目录名不同）: {tail}"
    );
    assert!(
        tail.contains("skills_dir"),
        "省略提示要说明全局层可被设置项 skills_dir 整目录覆盖: {tail}"
    );
    assert!(
        tail.contains("<数据目录>/skills"),
        "省略提示要说明全局层默认目录: {tail}"
    );
}

/// 「可按需加载的 MCP 服务器」段：非空清单产生分段并含连接指引；空清单不产生分段。
///
/// 条目行三要素：名称、传输、配置里的 `whenUse` 提示（空那么不带尾巴）——
/// 工具不预先下发时，这句话是模型的**唯一选型依据**。
///
/// 反向对照：① 把 `mcp_servers_section` 的空清单提前返回删掉，空清单断言即红；
/// ② 把渲染里的提示拼接去掉，提示断言即红。
#[test]
fn mcp清单段且空清单不产生分段() {
    let section = mcp_servers_section(vec![
        ("rea", "stdio", "需要逆向已发布成品时"),
        ("github", "http", ""),
    ])
    .expect("非空清单必须产生段");
    let ctx = render_sections(std::slice::from_ref(&section));
    assert!(ctx.contains("## 可按需加载的 MCP 服务器"), "{ctx}");
    assert!(
        ctx.contains("- rea（stdio）：需要逆向已发布成品时"),
        "提示必须与名称、传输同行送达: {ctx}"
    );
    // 未配 whenUse 的条目不得多出一个空的「：」（否则模型会以为那里本该有信息）
    assert!(ctx.contains("- github（http）"), "{ctx}");
    assert!(
        !ctx.contains("（http）："),
        "未配置提示时不得留空尾巴: {ctx}"
    );
    // 必须给出可执行的下一步：模型据此知道用哪个工具加载、何时生效
    assert!(ctx.contains("mcp_reconnect"), "{ctx}");
    assert!(ctx.contains("下一轮"), "{ctx}");
    // 段首要说明末尾那句话是什么，否则模型可能当成普通注释
    assert!(ctx.contains("适用场景"), "段首必须说明提示的用途: {ctx}");

    assert!(
        mcp_servers_section(Vec::<(String, String, String)>::new()).is_none(),
        "无 MCP server 时不得产生段"
    );
}

/// `whenUse` 超长时按提示词预算截断：总长不超上限、以省略号收尾（UTF-8 安全）。
///
/// 反向对照：把渲染里的 `truncate_chars` 换成直接取原值，长度断言即红。
#[test]
fn mcp提示超长按上限截断() {
    let long: String = "逆".repeat(crate::integrations::mcp::MAX_WHEN_USE_CHARS + 50);
    assert_eq!(
        long.chars().count(),
        crate::integrations::mcp::MAX_WHEN_USE_CHARS + 50,
        "前提：样本确实超限"
    );
    let section = mcp_servers_section(vec![("long", "stdio", long.as_str())]).expect("必须产生段");
    let ctx = render_sections(std::slice::from_ref(&section));
    let line = ctx
        .lines()
        .find(|l| l.starts_with("- long（stdio）"))
        .expect("条目行必须在场");
    let hint = line.split('：').nth(1).expect("提示必须在场");
    assert!(hint.ends_with('…'), "截断必须带省略号: {line}");
    assert!(
        hint.chars().count() <= crate::integrations::mcp::MAX_WHEN_USE_CHARS,
        "提示长度必须在上限 {} 之内（实际 {}）",
        crate::integrations::mcp::MAX_WHEN_USE_CHARS,
        hint.chars().count()
    );
}

#[test]
fn 技能按名称去重() {
    let section = skills_section(vec![("dup", "第一次"), ("dup", "第二次")]).expect("必须产生段");
    let ctx = render_sections(std::slice::from_ref(&section));
    assert_eq!(ctx.matches("- dup: ").count(), 1);
    assert!(ctx.contains("- dup: 第一次"));
}

/// 名称前后空白视为同一个条目。
///
/// MCP 名称来自 JSON 配置，`" name "` 会被原样保留；若判据写成裸 `==`，
/// 同一个 server 写两遍（其中一遍带空格）就会进清单两行，而 `mcp_reconnect` 只认一种写法。
///
/// 反向对照：把 `dedup_by_first` 里的 `name.trim()` 换成 `name`，本用例即红。
#[test]
fn 名称去重前先剥空白() {
    let section = mcp_servers_section(vec![(" web ", "stdio", "甲"), ("web", "stdio", "乙")])
        .expect("必须产生段");
    let ctx = render_sections(std::slice::from_ref(&section));
    assert_eq!(
        ctx.matches("- web").count() + ctx.matches("-  web").count(),
        1,
        "带空白的同名条目必须被去重: {ctx}"
    );
    assert!(ctx.contains("甲"), "保留首次出现的那条: {ctx}");
}

#[test]
fn 空段被跳过() {
    let sections = vec![
        Section::new("项目规则", "总是用中文注释。"),
        Section::new("空正文", "   "),
        Section::new("   ", "有正文但没标题"),
        Section::new("正常", "正文"),
    ];
    let ctx = render_sections(&sections);
    assert!(ctx.contains("## 项目规则"));
    assert!(ctx.contains("总是用中文注释。"));
    assert!(!ctx.contains("## 空正文"), "空正文的段不得出现");
    // 空标题会渲染成 `## `（只有井号），比不出现更糟：它占位并暗示本该有内容。
    assert!(
        !ctx.lines().any(|l| l.trim() == "##"),
        "空标题的段不得出现: {ctx}"
    );
    assert!(ctx.contains("## 正常"));
}

/// 全是空段时返回空串（调用方据此**不发**这条消息）。
#[test]
fn 全空段渲染成空串() {
    assert_eq!(render_sections(&[]), "");
    assert_eq!(render_sections(&[Section::new("空", "  ")]), "");
}

/// 段顺序恒为调用方给的顺序。
///
/// **旧实现这条断言是假绿**：它先 push「先登记的」再 push「后登记的」，任何人写死
/// `甲在上乙在下` 都能过。现在改成先 push 乙再 push 甲，且反向对照实测过：
/// 把 `render_sections` 里的 `.filter(..)` 换成 `.rev()`，本用例即红。
#[test]
fn 段顺序恒为登记顺序() {
    let sections = vec![Section::new("乙段", "乙"), Section::new("甲段", "甲")];
    let ctx = render_sections(&sections);
    let yi = ctx.find("## 乙段").expect("乙段必须在场");
    let jia = ctx.find("## 甲段").expect("甲段必须在场");
    assert!(yi < jia, "段间顺序必须保持调用方给的顺序: {ctx}");
}

/// 超长正文**不得**被丢弃或截断：没有任何体积阀值，写多少就送出多少。
///
/// 旧实现在这里有 `CONTEXT_BUDGET_CHARS` + `Priority` 两档（超预算整段丢弃并在末尾追加
/// 「N 个较小的段已被省略」），已随体积上限整族删除。
///
/// 反向对照：把预算分支恢复，本用例即红（长段会消失或出现省略提示）。
#[test]
fn 超长上下文段全段保留() {
    let long = "长".repeat(300_000);
    let sections = vec![
        Section::new("核心", "核心内容"),
        Section::new("超长", &long),
    ];
    let ctx = render_sections(&sections);
    assert!(ctx.contains("## 核心"), "普通段不得被丢弃");
    assert!(ctx.contains(&long), "超长正文必须逐字在场（不得截断/丢弃）");
    assert!(
        !ctx.contains("因上下文预算"),
        "不得再出现预算丢弃提示: {}",
        &ctx[..ctx.len().min(200)]
    );
}

/// 同一输入多次渲染输出一致（逐字节稳定 = 不击穿上游前缀缓存）。
#[test]
fn 同一输入产出相同上下文() {
    let build = || {
        let section = skills_section(sample_skills()).expect("必须产生段");
        render_sections(std::slice::from_ref(&section))
    };
    assert_eq!(build(), build());
}
