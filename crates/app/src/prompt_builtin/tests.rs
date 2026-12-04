use super::*;

/// 注入规则的载体：宿主规则目录里剩下的那几份（`build-in-rules/coder-*.md`）。
///
/// 2026-11 的沿革：事实先住内置技能正文（`builtin_skills::BODY`），技能删除后搬到按需的
/// `coder-config-facts.md`，随后操作者把那份速查与模型列表页删掉了（规则/记忆上限这类读数
/// 不再进提示词）。现在事实分散在几份 alwaysApply 规则里，判据跟着剩下的文本走。
const CONFIG_FACTS: &str = concat!(
    include_str!("../../../common/build-in-rules/coder-rules-architecture.md"),
    "\n",
    include_str!("../../../common/build-in-rules/coder-memory-authoring.md"),
);

/// 常量清单：改文案时这张表就是「哪些正文随版本发布」的唯一出处。
///
/// `MECHANISM_FACTS` 已不在表里（2026-11 下沉，2026-11-26 又并入规则系统）：
/// 规则与记忆的机制说明现在是 `crates/common/build-in-rules/coder-*.md` 里的**普通规则**，
/// 带 `description` 就只留一行介绍、正文按需读。守它的两道护栏（键白名单、条数上限）
/// 见 `prompt_builtin/tests.rs` 的 `记忆元数据事实与解析器一致` / `记忆条数上限事实与常量一致`。
fn all() -> Vec<(&'static str, &'static str)> {
    vec![("DEFAULT_ROLE", DEFAULT_ROLE)]
}

/// 硬红线：非空、无反斜杠、无时间词、无包裹标签。
///
/// 反斜杠那条不是洁癖：提示词里的 Windows 路径一律写正斜杠，写成 `D:\a\b` 会让模型
/// 照抄到 shell 里时被转义吃掉。
#[test]
fn 内置正文无红线() {
    for (name, body) in all() {
        assert!(!body.trim().is_empty(), "{name} 不得为空");
        assert!(!body.contains('\\'), "{name} 含反斜杠——路径一律写正斜杠");
        assert!(
            !body.contains("<instructions>") && !body.contains("</instructions>"),
            "{name} 不得用 <instructions> 包裹层"
        );
        for bad in ["当前时间", "今天", "2024-", "2025-", "2026-"] {
            assert!(!body.contains(bad), "{name} 不得含时间词: {bad}");
        }
    }
}

/// 模板必须引用每一个内置变量：漏掉一个就等于那段正文写了却不下发。
///
/// 反向对照：把 `{{ memory }}` 从 [`SYSTEM_TEMPLATE`] 里删掉，本用例即红。
#[test]
fn 模板引用全部变量() {
    for var in [
        "role",
        "role_source",
        "rules",
        "memory",
        "memory_root",
        "capabilities",
        "env",
        "cwd",
        "os",
        "arch",
        "model_name",
        "vision",
    ] {
        assert!(
            SYSTEM_TEMPLATE.contains(&format!("{{{{ {var} }}}}")),
            "模板缺变量 {{{{{var}}}}}"
        );
    }
}

/// 骨架标签集合固定：**加内容不许加标签，要加就加文件**。
///
/// # 为什么这道门禁值得存在
///
/// 「模块化」一旦退化成「每次要加东西就再开一个标签」，system 又会长回十几段平铺的
/// Markdown，而那时没有任何东西会提醒你走偏了。标签数是这套结构唯一的硬指标。
///
/// 反向对照（已实测）：往模板里加一行 `<notes>…</notes>`，本用例精确点名 `notes`。
///
/// 2026-11-20 起 `<instructions>` 已从集合中移除（它承载的内置契约整段删除）；
/// 2026-11-26 起 `<index>` 也移除了（宿主说明并入规则系统，不再有文档索引段）。
/// 本用例同时守着「不许把它们加回来」：加回去就多一个未登记标签，当场点名。
#[test]
fn 骨架标签集合固定() {
    const ALLOWED: [&str; 5] = ["role", "rules", "memory", "capabilities", "env"];
    let mut seen: Vec<String> = Vec::new();
    let mut rest = SYSTEM_TEMPLATE;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        // 结束标签跳过
        if let Some(r) = rest.strip_prefix('/') {
            rest = r;
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || *c == '-')
            .collect();
        if name.is_empty() {
            continue;
        }
        if !seen.contains(&name) {
            seen.push(name);
        }
    }
    let extra: Vec<&String> = seen
        .iter()
        .filter(|n| !ALLOWED.contains(&n.as_str()))
        .collect();
    assert!(
        extra.is_empty(),
        "模板里出现了未登记的标签 {extra:?}：加内容应当写成规则文件（`.coder/rules/` 或\
         `<数据目录>/rules/`），而不是新增一个标签。当前标签集合：{seen:?}"
    );
    let missing: Vec<&str> = ALLOWED
        .iter()
        .copied()
        .filter(|n| !seen.iter().any(|s| s == n))
        .collect();
    assert!(
        missing.is_empty(),
        "模板缺标签 {missing:?}——少一个都等于那段内容整段不下发"
    );
}

/// 身份段只说「我是谁」：不得写任何拒绝口径或段头指针。
///
/// 2026-11-20：`<instructions>` 与 `DEFAULT_INSTRUCTIONS` 已整段删除，身份段现在是
/// 内置正文的唯一一份。本用例因此只守一条真事：**身份里不得出现 `【…】` 段头引用**——
/// 内置 Default 正文就是 `DEFAULT_ROLE`；它不承载段头引用。
///
/// 反向对照（已实测）：往 `DEFAULT_ROLE` 末尾拼一句 `See 【Answer Directly】.`，本用例即红。
#[test]
fn 身份段不含段头引用() {
    // 身份段里不得出现任何段头引用：契约段已整段删除，身份里再留一句 `see 【…】`
    // 就是指向空处的指针。
    assert!(
        !DEFAULT_ROLE.contains('【'),
        "身份段里不得出现 `【…】` 段头引用（引用会成死指针）：\n{DEFAULT_ROLE}"
    );
}

#[test]
fn 身份正文不再引用已删除的工作区身份文件() {
    let body = include_str!("Default.md");
    for gone in [".coder/system.md", ".pi", "system.md"] {
        assert!(
            !body.contains(gone),
            "Default.md 仍在提已删除的工作区身份文件 `{gone}`：模型会以为它还有效，\
             写了却发现不生效。工作区身份文件已整份删除（`.coder/append_system.md` 追加段仍在）"
        );
    }
}

/// 载体与路径必须是真实的：写着不存在的目录，模型就会照它去创建。
///
/// # 载体：注入规则（`build-in-rules/coder-*.md`）
///
/// 「东西在哪」的说明住注入规则里（`coder-rules-architecture.md` 的路径表 +
/// `coder-memory-authoring.md` 的记忆位置）。反向对照：把 `.coder\memory` 改成
/// `.Pi/memory`，本用例即红。
#[test]
fn 契约引用的载体与仓库实况一致() {
    let body = CONFIG_FACTS;
    for needle in [
        "<工作区>\\.coder\\rules\\*.md",
        "<工作区>\\AGENTS.md",
        "<数据目录>\\rules\\coder-*.md",
        "%APPDATA%\\coder\\memory\\*.md",
    ] {
        assert!(
            body.contains(needle),
            "载体说明缺 {needle}（少了它模型不知道该往哪写）"
        );
    }
    // Pi 时代的载体名不得残留：它们在本仓不存在，模型会照样去创建
    for gone in [".Pi/memory", "INDEX.md", "mode document", "launcher"] {
        assert!(
            !body.contains(gone),
            "载体说明里残留了本仓不存在的名字 {gone}"
        );
    }
}

/// 身份正文的位置与归属：`Default.md` 是整份移植的正文，`DEFAULT_ROLE` 只加一段 Coder 开篇。
///
/// 文件名跟着内置显示名走（2026-11 显示名由 Worker 改为 Default），只改文件名与引用，
/// 正文一个字没动——身份正文换名字不该换人格。
///
/// 这一组的目的是让「身份换掉 = 执行纪律也换掉」这件事在改动时立刻可见：
/// 移植来源是另一套 agent 的系统提示词（Pi `APPEND_SYSTEM.md`），残留它的名字、
/// 段头记号 `【…】` 或反斜杠路径，都会让模型去读本机不存在的东西。
///
/// 反向对照（已实测）：把 `Default.md` 里任何一处 `Coder` 改回 `Pi` → 第一条红；
/// 把 `## Role Anchoring` 改成 `【Role Anchoring】` → 第二条红（`身份段不含段头引用` 也会红）。
#[test]
fn 身份正文来自移植后的Default且无上游残留() {
    let body = include_str!("Default.md");
    for bad in ["Pi", "【", "】", "\\"] {
        assert!(
            !body.contains(bad),
            "Default.md 里残留了 `{bad}`——身份正文必须只说本机的 Coder"
        );
    }
    // 顶层标题由 `DEFAULT_ROLE` 的开篇提供。`Default.md` 再自带一个 `# Coder`，
    // 渲染后 `<role>` 里就是两个同名标题——实测读起来像两段身份。
    assert!(
        !body.trim_start().starts_with('#'),
        "Default.md 不得自带 `#` 标题：顶层标题是 `DEFAULT_ROLE` 的开篇"
    );
    assert!(
        DEFAULT_ROLE.starts_with("# Coder\n\n"),
        "DEFAULT_ROLE 的开篇必须是 `# Coder`"
    );
    assert!(
        DEFAULT_ROLE.ends_with(body),
        "DEFAULT_ROLE 必须整份包含 Default.md，而不是另写一份"
    );
    assert_eq!(
        DEFAULT_ROLE.matches("\n# Coder\n").count(),
        0,
        "`<role>` 里只许有一个 `# Coder` 标题"
    );
}

/// 拆出来的操作性条款必须真的随宿主规则下发。
///
/// 为什么不能只断言文件存在：`common` 的内嵌清单是**编译期快照**，只改 md 不重编，
/// 仓库里文件齐全而二进制里没有——现象是「规则写了等于没写」。这里对着编译进本 crate
/// 的内嵌资源断言，正是为了把那种状态判红。
#[test]
fn 身份拆出的规则都随宿主下发() {
    let rules: [(&str, bool); 5] = [
        ("coder-task-commitment.md", true),
        ("coder-blast-radius.md", true),
        ("coder-evidence-and-limits.md", true),
        ("coder-tool-acquisition-and-chain.md", false),
        ("coder-memory-distillation.md", false),
    ];
    for (name, always) in rules {
        let src = crate::rules::host::embedded(name)
            .unwrap_or_else(|| panic!("{name} 不在宿主内嵌清单里——重编 `common` 后再跑"));
        assert!(src.starts_with("---"), "{name} 首部必须是 frontmatter");
        let has_always = src.lines().any(|l| l.trim() == "alwaysApply: true");
        assert_eq!(
            has_always, always,
            "{name} 的档位变了：每轮注入的条款必须 alwaysApply: true，按需的保持 description 档"
        );
    }
}

/// 要求使用 `todo_write` 这条指令必须落在 `todo_write` 自己的说明里。
/// 记忆分层判据必须随宿主下发，且**默认层是工作区**。
///
/// 为什么需要这道护栏：这条判据只活在文本里——没有任何代码能判定「这条事实属于哪个项目」。
/// 而它被删掉或改回去的症状是**静默**的：模型又开始把项目事实写进全局层，全局库被所有
/// 无关工作区读到，既污染检索又挤占条数上限，两边都不报错，也没有任何用例会红。
/// 探针取小节标题而不是整句措辞：措辞会被重写，标题代表「这一节还在」。
/// 反向对照（已实测）：把标题 `## 先分层，再落笔` 改名 → 本用例红。
#[test]
fn 记忆分层判据随宿主下发且默认工作区层() {
    let body = crate::rules::host::embedded("coder-memory-authoring.md").unwrap_or_else(|| {
        panic!("coder-memory-authoring.md 不在宿主内嵌清单里——重编 `common` 后再跑")
    });
    for needle in ["## 先分层，再落笔", "**默认层是工作区。**"] {
        assert!(
            body.contains(needle),
            "记忆分层判据缺 {needle}：模型会照「哪个目录活得更久」挑层，项目事实又写进全局层"
        );
    }
}

#[test]
fn 待办工具说明含强制使用要求() {
    let d = crate::todo::tool_def().description;
    for needle in ["必须", "三步"] {
        assert!(d.contains(needle), "todo_write 说明缺少: {needle}\n{d}");
    }
}

/// 机制事实里写的「记忆元数据只有这几个键」必须与解析器实际读的键**逐字一致**。
///
/// 为什么需要这道门禁：这句话是模型写记忆时的唯一依据，而它描述的是一个**代码事实**
/// （`memory.rs::read_item` 里几次 `frontmatter::value(head, "…")`）。两者分开改、
/// 没有任何编译器或测试会发现它们不一致——症状是「按事实写的键被静默忽略」，
/// 与「按事实写的键生效」在模型侧不可区分，是最难发现的那类漂移。
///
/// # 载体已搬到 docs（2026-11 下沉）
///
/// 那段正文不再是常量，而是 `crates/common/build-in-docs/coder-MECHANISM-MEMORY.md`。
/// **判据一字不改，只是换了读的地方**——这正是不许把护栏删掉的理由：漂移风险跟载体搬家无关。
///
/// 判据是**数出来的**而不是手写清单：从 `memory.rs` 的源码里抽全部
/// `frontmatter::value(` 的第二个实参，再逐个到那份文件里找 `` `键` ``。
/// 因此新增/删除一个解析键而忘了改事实，本用例立刻红。反向对照（已实测）：
/// 把 `summary` 那次读取注释掉 → 本用例报「事实里写了但解析器不读」。
/// 载体现为宿主规则 `coder-config-facts.md`（曾住内置技能正文）。
/// 2026-11 两次搬家：先 `ENGINEERING_FACTS` → 技能正文（它不再每轮注入），再 `MECHANISM_FACTS`
/// → 内嵌文档；内置技能删除后，剩下的那份事实住宿主规则里。
#[test]
fn 记忆元数据事实与解析器一致() {
    let facts = CONFIG_FACTS;
    // 解析键的唯一来源：memory.rs 源码本身（不在测试里复制一份清单）。
    let src = include_str!("../memory.rs");
    let mut parsed: Vec<&str> = Vec::new();
    let mut rest = src;
    let needle = "frontmatter::value(";
    while let Some(i) = rest.find(needle) {
        rest = &rest[i + needle.len()..];
        // 形如 `fm.head, "name")` —— 取首个引号对之间的内容。
        let Some(open) = rest.find('"') else { continue };
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else {
            continue;
        };
        let key = &after[..close];
        // `head` 是变量名不是引号串，因此这里取到的必然是键名。
        if !parsed.contains(&key) {
            parsed.push(key);
        }
    }
    assert!(
        parsed.len() >= 3,
        "没从 memory.rs 里抽出记忆元数据的键（实得 {parsed:?}）——抽取逻辑失联了，\
         这道门禁已变成假绿"
    );

    // ① 解析器读的每个键，文档里都要点名，否则模型不知道能写它。
    let missing: Vec<&&str> = parsed
        .iter()
        .filter(|k| !facts.contains(&format!("`{k}`")) && !facts.contains(&format!("{k}:")))
        .collect();
    assert!(
        missing.is_empty(),
        "这些键解析器会读、但注入规则里没写（模型不知道能写它们）：{missing:?}"
    );

    // ② 文档里点名的键，解析器必须真的读——否则就是「写了进黑洞」的指导。
    //
    //    扫描面是**行首 `key:`** 的写法（frontmatter 模板块本身就是这种形状）。
    //    只认全小写标识符：常量名（`MAX_MEMORY_ITEMS`）也是合法标识符，
    //    不区分就会把它当成一个键收进来，于是判据对着它假红（实测）。
    let is_key = |s: &str| {
        !s.is_empty()
            && s.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    let claimed: Vec<String> = facts
        .lines()
        .filter_map(|l| {
            let (k, _) = l.split_once(':')?;
            let k = k.trim();
            is_key(k).then(|| k.to_string())
        })
        .collect();
    assert!(
        !claimed.is_empty(),
        "没从注入规则里认出任何 `key:` 形式的记忆键——文案被改写，判据已失联"
    );
    let bogus: Vec<&String> = claimed
        .iter()
        .filter(|k| !parsed.contains(&k.as_str()))
        .collect();
    assert!(
        bogus.is_empty(),
        "文档里写了这些记忆键，但解析器不读它们（写进去等于被静默忽略）：{bogus:?}"
    );
}

// 2026-11 删掉的两道护栏：`记忆条数上限事实与常量一致` 与 `检索入口事实与工具定义一致`。
//
// 它们守的是「注入规则里写的读数 / 工具名与代码一致」。操作者把那份配置事实页
// （`coder-config-facts.md`，含记忆条数上限与 MCP 命名空间）连同模型列表页一并删掉了，
// 这两条事实不再出现在任何注入文本里——没有载体就没有可比的第二份，硬留会变成
// 「对着不存在的段落判红」的假红。**读数本身仍以代码为准**（`memory.rs::MAX_MEMORY_ITEMS`）。
// 将来若把这类事实重新写进注入规则，这两道判据要跟着一起回来。
