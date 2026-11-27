use super::*;

/// 配置事实的载体：宿主规则 `coder-config-facts.md`。
///
/// 2026-11 内置技能整族删除（`builtin_skills::BODY` → 本文件）：事实从 `use_skill` 按需加载的
/// 技能正文搬到按 `description` 触发的宿主规则，**判据一条没改**——漂移风险跟载体搬家无关。
const CONFIG_FACTS: &str = include_str!("../../../common/build-in-rules/coder-config-facts.md");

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
/// `models::seed_default` 把身份落成一份 `system.md`，引用没有对应定义就成死指针
/// （`models::tests` 也守这条，但等到那里才红要跑磁盘 IO，这里先红更早）。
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

/// 载体与路径必须是本仓真实的：写着不存在的目录，模型就会照它去创建。
///
/// # 载体：宿主规则 `coder-config-facts.md`
///
/// 「东西在哪」的说明住宿主规则 `crates/common/build-in-rules/coder-config-facts.md`
/// （按 `description` 触发，模型按需 `read_file`）。2026-11 内置技能整族删除后，
/// 事实从技能正文搬到这份规则里，**判据一条没改**——漂移风险跟载体搬家无关。
///
/// 反向对照：把规则里的 `.coder/memory/` 改成 `.Pi/memory/`，本用例即红。
#[test]
fn 契约引用的载体与仓库实况一致() {
    let body = CONFIG_FACTS;
    for needle in [
        "`<cwd>/.coder/system.md`",
        "`<cwd>/.coder/memory/`",
        "`<数据目录>/memory/`",
        "`<cwd>/AGENTS.md`",
        "`<cwd>/.coder/rules/*.md`",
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

/// 要求使用 `todo_write` 这条指令必须落在 `todo_write` 自己的说明里。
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

    // ① 解析器读的每个键，事实里都要点名，否则模型不知道能写它。
    let missing: Vec<&&str> = parsed
        .iter()
        .filter(|k| !facts.contains(&format!("`{k}`")))
        .collect();
    assert!(
        missing.is_empty(),
        "这些键解析器会读、但内置技能正文里没写（模型不知道能写它们）：{missing:?}"
    );

    // ② 事实里点名的键，解析器必须真的读——否则就是「写了进黑洞」的指导。
    //
    //    只收**紧跟白名单标题行之后的几行**（现版是三键一张缩进列表）。
    //    `TAKE` 取 8：三键清单本身占 1 标题 + 3 项，后面还有一行「上限」说明；
    //    多取的几行靠下面的 `is_key`（小写标识符）过滤掉，`MAX_MEMORY_ITEMS` 这类常量名不进集合。
    let lines: Vec<&str> = facts.lines().collect();
    let head = lines
        .iter()
        .position(|l| l.contains("三个键") || l.contains("解析白名单") || l.contains("写成什么"))
        .expect("内置技能正文里找不到记忆 frontmatter 白名单标题——文案被改写，判据已失联");
    let block: String = lines
        .iter()
        .skip(head + 1)
        .take(8)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !block.is_empty(),
        "白名单标题行后没有内容——键名清单没了，模型不知道能写哪些键"
    );
    // **全小写**才算键：常量名（`MAX_MEMORY_ITEMS`）也是合法标识符，
    // 只按「像标识符」过滤会把它当成一个键收进来，于是判据对着它假红（实测）。
    let is_key = |s: &str| {
        !s.is_empty()
            && s.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    let claimed: Vec<&str> = block
        .split('`')
        .skip(1)
        .step_by(2) // 奇数段 = 反引号内的内容
        .filter(|s| is_key(s))
        .collect();
    assert!(
        !claimed.is_empty(),
        "没从事实那一块里认出任何键名——文案被改写，判据已失联"
    );
    let bogus: Vec<&&str> = claimed.iter().filter(|k| !parsed.contains(k)).collect();
    assert!(
        bogus.is_empty(),
        "文档里写了这些记忆键，但解析器不读它们（写进去等于被静默忽略）：{bogus:?}"
    );
}

/// 机制事实里写的**记忆条数上限**必须与 `memory.rs` 的常量逐字一致。
///
/// 为什么需要：这一句是模型判断「还能不能新增一条」的唯一依据，而它描述的是一
/// 个代码事实（`MAX_MEMORY_ITEMS`）。两者分开改没有任何编译器会报错，症状是
/// 「事实说 60，代码其实 80」——模型据此提前合并，或反过来照写导致静默驱逐。
///
/// 载体是宿主规则 `coder-config-facts.md`。它跟着机制事实一起搬过两次，
/// 但「上限多少」这个读数始终只有它一份——判据不变，只是换了读的地方。
///
/// 判据是**数出来的**：从 `memory.rs` 源码里抽 `MAX_MEMORY_ITEMS: usize = N;` 的 N，
/// 再要求事实里出现同一个数字。反向对照：把常量改成 61 而事实仍写 60，本用例即红。
#[test]
fn 记忆条数上限事实与常量一致() {
    let facts = CONFIG_FACTS;
    let src = include_str!("../memory.rs");
    let marker = "pub const MAX_MEMORY_ITEMS: usize =";
    let start = src
        .find(marker)
        .expect("memory.rs 里找不到 MAX_MEMORY_ITEMS——常量名漂移，判据已失联");
    let rest = &src[start + marker.len()..];
    let digits: String = rest
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(char::is_ascii_digit)
        .collect();
    assert!(
        !digits.is_empty(),
        "MAX_MEMORY_ITEMS 后面没解析到数字，判据已失联"
    );

    let line = facts
        .lines()
        .find(|l| l.contains("MAX_MEMORY_ITEMS"))
        .expect("文档里没有提 MAX_MEMORY_ITEMS 的那条——文案被删掉了，判据已失联");
    assert!(
        line.contains(&digits),
        "事实里写的条数上限与常量不一致：常量是 {digits}，事实那一行是「{line}」"
    );
    // 「静默丢弃」这条要求在**紧接着的几行**里找，不钉同一行：文案排版会换行，而判据
    // 要守的是「说过这件事」，不是「挤在多少字符以内」。钉死一行会让一次纯排版调整
    // 变成假红（2026-11 实测踩到）。
    let para_start = facts
        .lines()
        .position(|l| l.contains("MAX_MEMORY_ITEMS"))
        .unwrap_or(0);
    let para: String = facts
        .lines()
        .skip(para_start)
        .take(3)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        para.contains("静默") || para.contains("丢弃"),
        "事实必须写明超限是**静默丢弃**（不写的话模型会以为超限会报错）：{para}"
    );
}

/// 工程事实里提到的 MCP 工具前缀与「按需连接」工具名必须在本仓真实存在。
///
/// 判据同样是数出来的：前缀取自 `mcp::TOOL_PREFIX`，工具名取自 `mcp_reconnect`
/// 的工具定义。反向对照：把事实里的 `mcp_reconnect` 改成别的名字，本用例即红
/// ——那句指导会指向一个模型调不出来的工具（「提示词叫他调、tools 里却没有」）。
///
/// **判据用「反引号包住的完整词」而不是 `contains(名字)`**：实测 `contains` 在
/// 名字后多写一个后缀（`mcp_reconnect_now`）时**仍然通过**——那就是一次假绿，
/// 而假绿会让人以为这句指导是可信的。所以这里要求事实里出现 `` `名字` `` 的整段。
#[test]
fn 检索入口事实与工具定义一致() {
    let prefix = crate::mcp::TOOL_PREFIX;
    let reconnect = crate::tools::mcp_reconnect::mcp_reconnect_tool_def_def().name;
    let quoted = |s: &str| format!("`{s}`");
    assert!(
        CONFIG_FACTS.contains(&quoted(prefix)) || CONFIG_FACTS.contains(prefix),
        "事实里没提 MCP 工具前缀 `{prefix}`——模型无从判断哪些工具来自 MCP"
    );
    assert!(
        CONFIG_FACTS.contains(&quoted(&reconnect)),
        "事实里没有以反引号包住的 `{reconnect}`——写成一个更长的词（例如加后缀）时，\
         模型照抄的会是那个不存在的工具名。原文里找的是 {}",
        quoted(&reconnect)
    );
    assert!(
        CONFIG_FACTS.contains("eager"),
        "事实必须点明哪个 server 是 eager（启动即连）——否则「工具在哪」无从判断"
    );
}
