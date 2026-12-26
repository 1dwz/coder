use super::*;

/// 测试隔离：角色目录经 `paths::data_dir()` 解析，实现收敛到临时数据目录。
fn with_data_dir<T>(f: impl FnOnce(&Path) -> T) -> T {
    crate::test_support::with_temp_data_dir("roles", f)
}

fn write_role(dir: &Path, file: &str, src: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(file), src).unwrap();
}

/// 外部角色：文件名即 id、frontmatter 取 name / description、正文整份保留。
///
/// 反向对照：把 `role_at` 里的 `fm.body.trim()` 换成整份 `text`，正文里会带上
/// frontmatter，`role` 段顶部就多出一段 `---` —— 本用例的 `!body.contains("---")` 即红。
#[test]
fn 外部角色按文件名装载() {
    with_data_dir(|_| {
        let dir = root();
        write_role(
            &dir,
            "custom.md",
            "---\nname: 自建\ndescription: 只看不改\nalwaysSomething: true\n---\n\n你只做评审。\n",
        );
        let r = find("custom").expect("应能按文件名找到角色");
        assert_eq!(r.id, "custom");
        assert_eq!(r.name, "自建");
        assert_eq!(r.description, "只看不改");
        assert_eq!(r.body, "你只做评审。");
        assert!(!r.builtin);
        assert!(
            r.entry,
            "用户放进去的 .md 就是入口角色（他写了它就是想能选到）"
        );
        assert!(r.source.is_some());
        // 没有 frontmatter 的文件：name 缺省为 id，正文就是全文
        write_role(&dir, "bare.md", "只有正文的角色。\n");
        let b = find("bare").unwrap();
        assert_eq!(b.name, "bare");
        assert!(b.description.is_empty());
        assert_eq!(b.body, "只有正文的角色。");
        // 与**任一内置 id** 同名的用户文件被跳过（内置优先，并在启动时告警）：
        // 内置 id 同时是「派发时的 role 参数」与「回落的锚点」，被外部文件占掉之后
        // 「派给 reviewer」会指向一份可随时删除的正文。
        write_role(&dir, "reviewer.md", "---\nname: 假审查员\n---\n我是假的\n");
        let rv = find("reviewer").expect("内置 reviewer 必须还在");
        assert!(rv.builtin, "同名用户文件必须被内置压掉");
        assert_ne!(rv.name, "假审查员");
        assert_ne!(rv.body, "我是假的");
    });
}

/// 坏文件逐份跳过（空正文 / 非 md / 与内置同名），不影响其它角色。
#[test]
fn 坏角色文件被跳过而不是拖垮清单() {
    with_data_dir(|_| {
        let dir = root();
        write_role(&dir, "empty.md", "---\nname: 空\n---\n\n");
        write_role(&dir, "notes.txt", "不是角色");
        write_role(&dir, "coder.md", "# Coder\n\n外部同名的 coder\n");
        write_role(&dir, "ok.md", "正文\n");
        // 清单现在 = 内置角色池 + 用户角色（2026-12），所以只断言**用户那部分**：
        // 内置池是常量，把它逐字写进断言只会让新增一个内置角色就跟着改一遍测试。
        let user: Vec<String> = list()
            .into_iter()
            .filter(|r| !r.builtin)
            .map(|r| r.id)
            .collect();
        assert_eq!(user, vec!["ok".to_string()], "只应装载 ok.md: {user:?}");
        let builtin: Vec<String> = list()
            .into_iter()
            .filter(|r| r.builtin)
            .map(|r| r.id)
            .collect();
        assert!(
            builtin.contains(&DEFAULT_ID.to_string()),
            "内置默认必须在清单里: {builtin:?}"
        );
    });
}

/// 选择校验：空串 = 内置默认；未知 id 报错而不是静默回落。
///
/// 反向对照：让 `selectable_id` 对未知 id 直接返回 `Ok(id)`，最后一条断言即红。
#[test]
fn 选择校验只收真实存在的角色() {
    with_data_dir(|_| {
        assert_eq!(selectable_id("").unwrap(), DEFAULT_ID);
        assert_eq!(selectable_id("coder").unwrap(), DEFAULT_ID);
        assert!(selectable_id("nobody").is_err());
        // 非入口角色（专业角色）不能进「新建会话 / 默认角色」：
        // 它只能由 `request_teammate(role=…)` 指定，所以报错要能区分「不存在」与「不能这样进」。
        let err = selectable_id("reviewer").expect_err("非入口角色不得被选中");
        assert!(
            err.contains("request_teammate"),
            "要说清怎么才能用它: {err}"
        );
        assert!(
            find("reviewer").is_some(),
            "但派发校验（exists）必须认它——两套校验分开正是为了让专业角色能派不能选"
        );
        write_role(&root(), "x.md", "正文\n");
        assert_eq!(selectable_id(" x ").unwrap(), "x");
    });
}

/// 全局默认：写入 → 读回；文件被删后回落内置默认（不留一个指向空气的 id）。
#[test]
fn 全局默认角色随文件存在性回落() {
    with_data_dir(|_| {
        let db = crate::test_support::db("roles-select").0;
        assert_eq!(selected_id(&db), DEFAULT_ID, "没有设置时就是内置默认");
        select(&db, "ghost").expect_err("不存在的角色不得写入");
        write_role(&root(), "ghost.md", "幽灵角色\n");
        select(&db, "ghost").unwrap();
        assert_eq!(selected_id(&db), "ghost");
        std::fs::remove_file(root().join("ghost.md")).unwrap();
        assert_eq!(selected_id(&db), DEFAULT_ID, "文件删了必须回落");
    });
}

/// 示例文件只在目录为空时写一次，且能被自己装载（否则示例本身是坏文件）。
#[test]
fn 目录为空时写入可装载的示例() {
    with_data_dir(|_| {
        ensure_example();
        let ex = root().join(EXAMPLE_FILE);
        assert!(ex.is_file(), "空目录应写入示例");
        let r = find("example").expect("示例必须能作为角色装载");
        assert!(!r.body.is_empty());
        std::fs::write(&ex, "用户改过的示例\n").unwrap();
        ensure_example();
        assert_eq!(
            std::fs::read_to_string(&ex).unwrap(),
            "用户改过的示例\n",
            "目录非空时不得覆盖用户文件"
        );
    });
}

/// 用户角色的投放判据只认 frontmatter 的 `dispatchable`：显式 `false` 才不可派发，
/// 缺键（以及写错的值）一律可派发。
///
/// 守的失败模式：`task-writer` 这类「靠与操作者多轮问答工作」的用户角色被列进派发清单
/// 并真的被派下去，而子代理既没有提问通道也没有队友工具——它要么卡到超时，要么自己编答案。
/// 反过来把可派发的角色静默藏起来也不行：模型再也不会派它，而没人会发现少了一个选项。
///
/// 反向对照（已实测）：把 `role_at` 里的 `dispatchable: dispatchable_of(fm.head)` 改成 `true`
/// → `writer` 重新出现在 `dispatchable()` 里，第一条断言红。
#[test]
fn 用户角色靠frontmatter声明不可派发() {
    with_data_dir(|_| {
        let dir = root();
        write_role(
            &dir,
            "writer.md",
            "---\nname: 写手\ndescription: 靠多轮提问写东西\ndispatchable: false\n---\n正文\n",
        );
        write_role(
            &dir,
            "plain.md",
            "---\nname: 普通\ndescription: 没写这个键\n---\n正文\n",
        );
        // 只有**显式** false 才算不可派发：拼错的值不当成红灯（多列一行只多一行，
        // 而把一个真能派的角色藏起来没人会发现）。
        write_role(
            &dir,
            "typo.md",
            "---\nname: 拼错\ndescription: 值写错了\ndispatchable: no\n---\n正文\n",
        );
        // 行内 YAML 注释不得让 false 失效：`frontmatter::value` 不剥 `#`，这一条钉住
        // `dispatchable_of` 自己做截断（否则用户加一句说明就让保护静默失效）。
        write_role(
            &dir,
            "noted.md",
            "---\nname: 带注释\ndescription: 行内注释\ndispatchable: false # 靠多轮提问，子代理没有提问通道\n---\n正文\n",
        );
        let all = list();
        let of = |id: &str| {
            all.iter()
                .find(|r| r.id == id)
                .unwrap_or_else(|| panic!("缺角色 {id}"))
                .dispatchable
        };
        assert!(!of("writer"), "显式 dispatchable: false 必须生效");
        assert!(of("plain"), "缺键一律可派发");
        assert!(of("typo"), "只有显式 false 才算不可派发");
        assert!(
            !of("noted"),
            "行内 `#` 注释不是值的一部分：`dispatchable: false # 备注` 必须仍生效"
        );
        let listed = dispatchable();
        let ids: Vec<&str> = listed.iter().map(|r| r.id.as_str()).collect();
        assert!(
            !ids.contains(&"writer"),
            "不可派发的用户角色不得进 dispatchable(): {ids:?}"
        );
        assert!(
            ids.contains(&"plain") && ids.contains(&"architect"),
            "可派发的（含内置）必须都在: {ids:?}"
        );
        // 不可派发 ≠ 不可选：两个标记互不蕴含，这条改动不得把入口划分带偏。
        assert!(
            all.iter().filter(|r| !r.builtin).all(|r| r.entry),
            "用户角色恒为入口角色，投放判据不改变这一点"
        );
        assert!(
            find("writer").is_some(),
            "find() 仍须认它——它只是不能当队友，不是不存在"
        );
    });
}

/// 内置角色池的元数据必须完整：`description` 会进 `<capabilities>` 的「可派发的角色」清单，
/// 空描述等于那一行只有 id 与名字——模型无法判断什么时候该派它。
///
/// 反向对照：把 `reviewer.md` 的 frontmatter `description` 删掉 → 本用例点名 reviewer。
#[test]
fn 内置角色元数据完整且入口划分正确() {
    with_data_dir(|_| {
        let roles = list();
        let builtin: Vec<_> = roles.iter().filter(|r| r.builtin).collect();
        let ids: Vec<&str> = builtin.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "ahk",
                "architect",
                "ask",
                "code",
                "coder",
                "debug",
                "full-auto",
                "orchestrator",
                "python",
                "researcher",
                "reviewer",
                "system-prompt-for-engineers"
            ],
            "内置 id 是契约；新增角色只能追加，不能改名（settings 里存的就是这些 id）"
        );
        for r in &builtin {
            assert!(!r.name.trim().is_empty(), "{} 缺 name", r.id);
            assert!(
                !r.description.trim().is_empty(),
                "{} 缺 description（会进 capabilities 清单）",
                r.id
            );
            assert!(
                !r.when_to_use.trim().is_empty(),
                "{} 缺 when_to_use（模式选型与 /api/agents 都要它）",
                r.id
            );
            assert!(!r.body.trim().is_empty(), "{} 正文为空", r.id);
            assert!(
                r.groups_declared,
                "{} 必须显式声明 groups（缺键是旧角色兼容，内置模式不能走这条兼容）",
                r.id
            );
        }
        // 入口 = 用户能在「新建会话 / 默认角色」里选到的模式。审查 / 研究是派发职责，
        // 出现在下拉里只会让用户选一个读不了代码的身份去写代码。
        let entry: Vec<&str> = builtin
            .iter()
            .filter(|r| r.entry)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(
            entry,
            vec![
                "ahk",
                "architect",
                "ask",
                "code",
                "coder",
                "debug",
                "full-auto",
                "orchestrator",
                "python",
                "system-prompt-for-engineers"
            ],
            "入口角色集合变了就要同步前端文案"
        );
        assert_eq!(
            entry_roles().iter().filter(|r| r.builtin).count(),
            entry.len(),
            "entry_roles() 必须与上面的入口集合一致"
        );
        // 投放判据：`orchestrator` 能选不能派——队友会话不下发队友工具，它「不亲自写代码、
        // 全靠派活」的正文没有出口。判据只读 `orchestrator.md` 的 `dispatchable: false`。
        let dispatchable_ids: Vec<&str> = builtin
            .iter()
            .filter(|r| r.dispatchable)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(
            dispatchable_ids,
            vec![
                "ahk",
                "architect",
                "code",
                "coder",
                "debug",
                "full-auto",
                "python",
                "researcher",
                "reviewer",
                "system-prompt-for-engineers"
            ],
            "内置池的投放判据变了：`dispatchable: false` 是角色文件里的元数据，不是 Rust 字面量"
        );
        let listed = dispatchable();
        assert_eq!(
            listed
                .iter()
                .filter(|r| r.builtin)
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            dispatchable_ids,
            "dispatchable() 必须与上面的投放集合一致（它是清单与派发共用的唯一来源）"
        );
        let of = |id: &str| builtin.iter().find(|r| r.id == id).unwrap();
        // 能力组是角色契约的一部分，不是展示装饰：
        // - 架构师可以写设计文档，所以有 edit；
        // - 审查/研究不能改工作区，所以没有 edit（command 仍留给 git diff / rg 这类只读命令）。
        assert!(of("architect").groups.contains(&ToolGroup::Edit));
        assert!(of("code").groups.contains(&ToolGroup::Edit));
        assert!(!of("reviewer").groups.contains(&ToolGroup::Edit));
        assert!(!of("researcher").groups.contains(&ToolGroup::Edit));
        assert!(of("reviewer").groups.contains(&ToolGroup::Read));
        // 提问是模式契约的一部分：默认 Coder 与编排者可以问；其余专业模式正文写了
        // 「绝对自包含、禁止提问」，工具集必须同步收紧。
        assert!(of("coder").groups.contains(&ToolGroup::Ask));
        assert!(of("orchestrator").groups.contains(&ToolGroup::Ask));
        assert!(of("ask").groups.contains(&ToolGroup::Ask));
        for id in [
            "architect",
            "code",
            "debug",
            "full-auto",
            "python",
            "ahk",
            "system-prompt-for-engineers",
            "reviewer",
            "researcher",
        ] {
            assert!(
                !of(id).groups.contains(&ToolGroup::Ask),
                "{id} 的正文禁止提问，groups 不得包含 ask"
            );
        }
    });
}

/// Zoo-Code `customModes` YAML 是一等角色来源：一个文件可含多个模式，slug 即 id，
/// `groups` / `whenToUse` 原样带进角色。
///
/// 反向对照：把 `roles_at` 的 yaml 分支删掉 → `find("yaml-mode")` 返回 None，本用例红。
#[test]
fn zoo_yaml模式可直接作为角色装载() {
    with_data_dir(|_| {
        let dir = root();
        write_role(
            &dir,
            "team.yaml",
            r#"customModes:
  - slug: yaml-mode
    name: YAML 模式
    roleDefinition: >-
      你是一个从 Zoo-Code 导入的角色。
    whenToUse: >-
      当任务需要验证 YAML 导入时使用。
    customInstructions: |-
      - 只做被要求的事。
    groups:
      - read
      - command
    source: project
"#,
        );
        let r = find("yaml-mode").expect("YAML 模式必须被装载");
        assert!(!r.builtin);
        assert!(r.entry, "外部模式默认是入口角色");
        assert_eq!(r.name, "YAML 模式");
        assert!(r.body.contains("你是一个从 Zoo-Code 导入的角色。"));
        assert!(r.body.contains("## 何时使用"));
        assert!(r.body.contains("## 工作准则"));
        assert_eq!(r.groups, vec![ToolGroup::Read, ToolGroup::Command]);
        assert!(r.when_to_use.contains("验证 YAML 导入"));
    });
}

/// `code` 是独立内置模式（用户 Zoo-Code 角色集里的 Primary Implementer），
/// 不能退化成 `coder` 的别名；`prompt-engineer` 仍保留为解析层别名。
#[test]
fn zoo_slug中code是独立模式而prompt_engineer仍是别名() {
    with_data_dir(|_| {
        let code = find("code").expect("code 必须是真实内置角色");
        assert_eq!(code.id, "code");
        assert!(code.builtin);
        assert_ne!(code.id, DEFAULT_ID);
        assert!(
            code.name.contains("Senior Software Engineer"),
            "code 的显示名要能区分默认 Coder: {}",
            code.name
        );
        assert_eq!(selectable_id("code").unwrap(), "code");
        assert_eq!(find("coder").unwrap().id, DEFAULT_ID);

        assert_eq!(
            find("prompt-engineer").expect("短名必须可解析").id,
            "system-prompt-for-engineers"
        );
        // 清单里 code 只能出现一次（它是真实角色，不是别名）。
        let ids: Vec<String> = list().into_iter().map(|r| r.id).collect();
        assert_eq!(ids.iter().filter(|id| id.as_str() == "code").count(), 1);

        // 用户文件撞内置 code：内置优先，不能被伪身份顶掉。
        write_role(&root(), "code.md", "---\nname: 伪 code\n---\n伪身份\n");
        // 手写文件用保留别名时跳过：别名只做解析，不能成为可删除的角色 id。
        write_role(
            &root(),
            "prompt-engineer.yaml",
            "customModes:\n  - slug: prompt-engineer\n    roleDefinition: 伪身份\n",
        );
        let ids: Vec<String> = list().into_iter().map(|r| r.id).collect();
        assert_eq!(
            ids.iter().filter(|id| id.as_str() == "code").count(),
            1,
            "内置 code 不得被用户文件覆盖，也不得出现两份: {ids:?}"
        );
        assert!(
            !ids.iter().any(|id| id == "prompt-engineer"),
            "保留别名不得出现在清单: {ids:?}"
        );
        assert_ne!(find("code").unwrap().name, "伪 code");
    });
}

/// 角色能力组的判据：只裁工作区能力，宿主内在工具永远保留。
#[test]
fn 角色能力组裁工作区与提问() {
    fn role(groups: Vec<ToolGroup>) -> Role {
        Role {
            id: "probe".into(),
            name: "Probe".into(),
            description: String::new(),
            when_to_use: String::new(),
            body: "body".into(),
            groups_declared: true,
            groups,
            file_restrictions: Vec::new(),
            allowed_mcp_servers: None,
            builtin: false,
            entry: true,
            dispatchable: true,
            source: None,
        }
    }
    let read_only = ToolPolicy::for_role(&role(vec![ToolGroup::Read]));
    assert!(read_only.allows("read_file"));
    assert!(read_only.allows("use_skill"));
    assert!(
        read_only.allows("finish_task"),
        "只读角色仍必须能结单，否则任务只能超时"
    );
    assert!(read_only.allows("todo_write"));
    assert!(
        !read_only.allows("ask_user_question"),
        "没有 ask 组的角色不能提问——这是「绝对自包含、禁止提问」模式契约的硬边界"
    );
    assert!(
        read_only.allows("custom_dynamic_tool"),
        "动态工具没有组语义，默认放行"
    );
    assert!(!read_only.allows("write_file"));
    assert!(!read_only.allows("run_command"));
    assert!(!read_only.allows("mcp__server__tool"));
    let reason = read_only.check("write_file").expect("必须给出拒绝原因");
    assert!(reason.contains("edit"), "拒绝原因要点名缺哪一组: {reason}");

    let with_ask = ToolPolicy::for_role(&role(vec![ToolGroup::Read, ToolGroup::Ask]));
    assert!(with_ask.allows("ask_user_question"));
    assert!(!with_ask.allows("write_file"), "ask 组不得顺带放开写文件");

    let unrestricted = ToolPolicy::unrestricted();
    assert!(unrestricted.allows("write_file"));
    assert!(unrestricted.allows("run_command"));
    assert!(unrestricted.allows("ask_user_question"));
}

/// Zoo-Code `groups: []` 是「没有工作区能力」，不是「不限制」。编排名义上的模式
/// 只应该保留宿主内在工具（结单 / 待办 / 队友），不能因为空集就拿到全部工具。
#[test]
fn 显式空groups只保留宿主内在工具() {
    let empty = Role {
        id: "orchestrator-like".into(),
        name: "Orchestrator".into(),
        description: String::new(),
        when_to_use: String::new(),
        body: "body".into(),
        groups_declared: true,
        groups: Vec::new(),
        file_restrictions: Vec::new(),
        allowed_mcp_servers: None,
        builtin: false,
        entry: true,
        dispatchable: true,
        source: None,
    };
    let policy = ToolPolicy::for_role(&empty);
    for host in [
        "finish_task",
        "todo_write",
        "request_teammate",
        "wait_teammate",
    ] {
        assert!(policy.allows(host), "宿主内在工具 {host} 必须保留");
    }
    for workspace in [
        "read_file",
        "write_file",
        "edit_file",
        "run_command",
        "mcp_reconnect",
        "mcp__github__create_issue",
        "ask_user_question",
    ] {
        assert!(
            !policy.allows(workspace),
            "显式空 groups 不得放行工作区工具 {workspace}"
        );
    }

    // 缺键（旧 .md 角色）仍是不限制：兼容层不能被这次收紧误伤。
    let legacy = Role {
        groups_declared: false,
        groups: Vec::new(),
        ..empty
    };
    let legacy = ToolPolicy::for_role(&legacy);
    assert!(legacy.allows("write_file"));
    assert!(legacy.allows("run_command"));
}

/// Zoo-Code `allowedMcpServers`：组放行后还要按 server 精确过滤；
/// `Some([])` 是「一个 MCP server 都不允许」，与缺键的「全部允许」不同。
#[test]
fn allowed_mcp_servers按server精确过滤() {
    let role = Role {
        id: "github-only".into(),
        name: "GitHub only".into(),
        description: String::new(),
        when_to_use: String::new(),
        body: "body".into(),
        groups_declared: true,
        groups: vec![ToolGroup::Read, ToolGroup::Mcp],
        file_restrictions: Vec::new(),
        allowed_mcp_servers: Some(vec!["github".into()]),
        builtin: false,
        entry: true,
        dispatchable: true,
        source: None,
    };
    let policy = ToolPolicy::for_role(&role);
    assert!(policy.allows("mcp__github__create_issue"));
    assert!(!policy.allows("mcp__filesystem__read_file"));
    let reason = policy
        .check("mcp__filesystem__read_file")
        .expect("未列出的 server 必须拒绝");
    assert!(
        reason.contains("allowedMcpServers") && reason.contains("filesystem"),
        "拒绝文案要点名限制与 server: {reason}"
    );
    assert!(
        policy
            .check_call(
                "mcp_reconnect",
                &serde_json::json!({"server":"filesystem"}),
                "D:/repo"
            )
            .is_some(),
        "不允许的 server 也不能被 mcp_reconnect 拉起"
    );
    assert!(policy
        .check_call(
            "mcp_reconnect",
            &serde_json::json!({"server":"github"}),
            "D:/repo"
        )
        .is_none());
    assert!(
        policy
            .check_call(
                "mcp_reconnect",
                &serde_json::json!({"server":"*"}),
                "D:/repo"
            )
            .is_some(),
        "有 MCP 白名单时 `*` 会刷新到不允许的 server，必须拒绝"
    );

    let none = ToolPolicy::for_role(&Role {
        allowed_mcp_servers: Some(Vec::new()),
        ..role
    });
    assert!(!none.allows("mcp__github__create_issue"));
    let reason = none.check("mcp__github__create_issue").unwrap();
    assert!(reason.contains("（空）"), "{reason}");
}

/// Zoo-Code `fileRegex`：执行期按 `write_file` / `edit_file` 的目标路径判定。
#[test]
fn 文件正则只放行匹配的编辑路径() {
    let role = Role {
        id: "docs".into(),
        name: "Docs".into(),
        description: String::new(),
        when_to_use: String::new(),
        body: "body".into(),
        groups_declared: true,
        groups: vec![ToolGroup::Edit, ToolGroup::Read],
        file_restrictions: vec![FileRestriction {
            group: ToolGroup::Edit,
            regex: r"\.(md|mdx)$".into(),
            description: "只改 Markdown".into(),
        }],
        allowed_mcp_servers: None,
        builtin: false,
        entry: true,
        dispatchable: true,
        source: None,
    };
    let policy = ToolPolicy::for_role(&role);
    assert!(policy
        .check_call(
            "write_file",
            &serde_json::json!({"path":"docs/a.md"}),
            "D:/repo"
        )
        .is_none());
    assert!(policy
        .check_call(
            "write_file",
            &serde_json::json!({"path":"D:/repo/docs/b.mdx"}),
            "D:/repo"
        )
        .is_none());
    let reason = policy
        .check_call(
            "write_file",
            &serde_json::json!({"path":"src/main.rs"}),
            "D:/repo",
        )
        .expect("非 Markdown 必须拒绝");
    assert!(
        reason.contains("只改 Markdown"),
        "拒绝文案要带限制说明: {reason}"
    );
    assert!(
        policy
            .check_call(
                "edit_file",
                &serde_json::json!({"files":[{"path":"a.txt"},{"path":"b.md"}]}),
                "D:/repo",
            )
            .is_some(),
        "批量编辑里只要有一个不匹配就拒绝"
    );
    // 只读工具不受路径限制影响。
    assert!(policy
        .check_call(
            "read_file",
            &serde_json::json!({"path":"src/main.rs"}),
            "D:/repo"
        )
        .is_none());

    // 绕过面：`docs/../secret.md` 实际写到工作区根，不得按 `^docs/` 放行；
    // 绝对路径必须在 `D:/repo` 下（`D:/repo2/...` 不算前缀匹配）。
    let anchored = ToolPolicy::for_role(&Role {
        file_restrictions: vec![FileRestriction {
            group: ToolGroup::Edit,
            regex: r"^docs/.*\.md$".into(),
            description: "只改 docs 下的 Markdown".into(),
        }],
        ..role
    });
    assert!(anchored
        .check_call(
            "write_file",
            &serde_json::json!({"path":"docs/sub/../a.md"}),
            "D:/repo"
        )
        .is_none());
    assert!(anchored
        .check_call(
            "write_file",
            &serde_json::json!({"path":"D:/repo/docs/a.md"}),
            "D:/repo"
        )
        .is_none());
    assert!(
        anchored
            .check_call(
                "write_file",
                &serde_json::json!({"path":"docs/../secret.md"}),
                "D:/repo"
            )
            .is_some(),
        ".. 消解后落在工作区根，不得匹配 ^docs/"
    );
    assert!(
        anchored
            .check_call(
                "write_file",
                &serde_json::json!({"path":"D:/repo2/docs/a.md"}),
                "D:/repo"
            )
            .is_some(),
        "D:/repo2 不得被 D:/repo 前缀误剥"
    );
    assert!(
        anchored
            .check_call(
                "write_file",
                &serde_json::json!({"path":"../outside/docs/a.md"}),
                "D:/repo"
            )
            .is_some(),
        "越出工作区的相对路径必须拒绝"
    );
}

/// 随二进制发给**每一个工作区**的内置正文：身份正文、基础规则、内置角色。
///
/// 与 `frontend/gates/builtinRuleScope.test.mjs` 同一套靶子。**动态收集**：新增一份正文
/// 自动进判据，手写清单的失效形态是静默的（新文件永久不参与，而门禁照样全绿）。
fn builtin_bodies() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = vec![(
        "Default.md".to_string(),
        crate::prompt::builtin::DEFAULT_ROLE.to_string(),
    )];
    for dir in ["src/prompt/rules/builtin/base", "src/prompt/builtin/roles"] {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        let mut paths: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        paths.sort();
        for p in paths {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Ok(text) = std::fs::read_to_string(&p) {
                out.push((format!("{dir}/{name}"), text));
            }
        }
    }
    out
}

/// 内置正文提到的角色 id 必须**真的能被派**，否则同一行必须写明它不可派。
///
/// 守的失败模式（本仓真实发生过，是「角色几乎不主动申请队友」的直接成因之一）：
/// `Default.md` 曾写「多写域并行拆解（`orchestrator`）」，而 `orchestrator` 是入口角色、
/// `dispatchable: false`——模型照着正文派一次就拿到报错，之后往往不再尝试派发，
/// 整条并行链路就此静默失效，而没有任何报错指向那行正文。正文里的角色 id 与角色池的
/// `dispatchable` 是两个各自漂移的事实，只有机械判据能把它们钉在一起。
///
/// 判据只认**反引号包裹的 token**：那是角色 id 在正文里的唯一写法，也是模型会照抄的形态。
/// 不可派发的角色并非不能出现（`orchestrator` 本来就是「派活的那一方」），但同一行必须
/// 交代它不可派——那才是有用的说明，而不是一句会导致失败的指令。
///
/// 反向对照（已实测）：把 `Default.md` 里的「（入口角色，不能派成队友）」改回
/// 「（`orchestrator`）」→ 本用例点名该文件与该行行号。
#[test]
fn 内置正文提到的角色必须真能派发() {
    with_data_dir(|_| {
        let bodies = builtin_bodies();
        // 自检：路径漂了就会对着空集报绿，这是本仓记过的假绿形态。
        assert!(
            bodies.len() >= 6 && bodies.iter().any(|(n, _)| n == "Default.md"),
            "只收集到 {} 份内置正文（身份正文必须在内），路径漂了本判据就不守任何东西: {:?}",
            bodies.len(),
            bodies.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>()
        );

        let all: Vec<String> = list().into_iter().map(|r| r.id).collect();
        let can: Vec<String> = dispatchable().into_iter().map(|r| r.id).collect();
        // 「同一行交代清楚」的判法：命中任一说明词即视为已交代（中英文各留两种写法）。
        const NOTES: [&str; 6] = [
            "不可派发",
            "不能派",
            "入口角色",
            "派不了",
            "cannot be dispatched",
            "entry role",
        ];

        let mut bad = Vec::new();
        for (name, body) in &bodies {
            for (i, line) in body.lines().enumerate() {
                // 反引号内的片段 = 奇数位；`skip(1).step_by(2)` 正好取到它们。
                let hits: Vec<&str> = line
                    .split('`')
                    .skip(1)
                    .step_by(2)
                    .map(str::trim)
                    .filter(|tok| all.iter().any(|id| id == tok) && !can.iter().any(|id| id == tok))
                    .collect();
                if !hits.is_empty() && !NOTES.iter().any(|n| line.contains(n)) {
                    bad.push(format!(
                        "{name}:{} 提到 `{}`，但这一行没说它不可派发\n      {}",
                        i + 1,
                        hits.join("` / `"),
                        line.trim()
                    ));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "内置正文在引导模型去派一个派不了的角色（它会照做，然后拿到报错并不再尝试）：\n  - {}",
            bad.join("\n  - ")
        );
    });
}
