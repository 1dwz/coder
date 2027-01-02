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
        // 「派给 general-purpose」会指向一份可随时删除的正文。
        write_role(
            &dir,
            "general-purpose.md",
            "---\nname: 假通用\n---\n我是假的\n",
        );
        let gp = find("general-purpose").expect("内置 general-purpose 必须还在");
        assert!(gp.builtin, "同名用户文件必须被内置压掉");
        assert_ne!(gp.name, "假通用");
        assert_ne!(gp.body, "我是假的");
    });
}

/// 队友六工具名单对拍：`subagent::tool_defs()` 的 name 集合必须与 `TEAM_TOOLS` 完全一致。
///
/// 守的失败模式：新增/改名队友工具时忘了同步 `TEAM_TOOLS`，新工具溜出 `team_tools`
/// 开关（或开关里残留旧名）而没有报错。
///
/// 反向对照：临时删 `TEAM_TOOLS` 一项 → `队友工具名单与tool_defs一致` 红。
#[test]
fn 队友工具名单与tool_defs一致() {
    let mut defs: Vec<String> = crate::engine::subagent::tool_defs()
        .into_iter()
        .map(|d| d.name)
        .collect();
    defs.sort();
    let mut team: Vec<String> = crate::prompt::roles::policy::TEAM_TOOLS
        .iter()
        .map(|s| s.to_string())
        .collect();
    team.sort();
    assert_eq!(
        team, defs,
        "TEAM_TOOLS 必须与 subagent::tool_defs() 的名字集合逐项一致（新增/改名队友工具时漏改会把新工具溜出 team_tools 开关）"
    );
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
        // 非入口角色（`general-purpose`）不能进「新建会话 / 默认角色」：
        // 它只能由 `request_teammate(role=…)` 指定，所以报错要能区分「不存在」与「不能这样进」。
        let err = selectable_id("general-purpose").expect_err("非入口角色不得被选中");
        assert!(
            err.contains("request_teammate"),
            "要说清怎么才能用它: {err}"
        );
        assert!(
            find("general-purpose").is_some(),
            "但派发校验（find）必须认它——两套校验分开正是为了让子代理能派不能选"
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

/// 示例参考文件每次启动无条件覆盖为最新 `EXAMPLE`；且 `EXAMPLE` 自身仍是合法骨架
/// （旧「示例可装载」的断言不删，改为直接校验常量内容）。
///
/// 反向对照：把 `ensure_example` 改回「目录非空就 return」→ 本用例红。
#[test]
fn 示例文件每次启动覆盖且示例常量自洽() {
    with_data_dir(|_| {
        ensure_example();
        let ex = root().join(EXAMPLE_FILE);
        assert!(ex.is_file(), "目录不存在时也应写入示例");
        assert_eq!(
            std::fs::read_to_string(&ex).unwrap(),
            EXAMPLE,
            "ensure_example 必须写入完整的 EXAMPLE 常量"
        );

        // 示例常量自身的骨架完整性（原「示例必须能作为角色装载」的断言转到这里）。
        let fm = crate::platform::frontmatter::split(EXAMPLE);
        assert_eq!(
            crate::platform::frontmatter::value(fm.head, "id").as_deref(),
            Some("example"),
            "示例 frontmatter 的 id 必须与文件名一致"
        );
        assert!(fm.head.contains("tools:"), "示例应示范 tools 键");
        assert!(
            fm.head.contains("dispatchable: true"),
            "示例应示范 dispatchable: true"
        );
        assert!(
            fm.head.contains("team_tools: false"),
            "示例应示范 team_tools: false"
        );
        for section in ["## 职责边界", "## 输入契约", "## 输出契约"] {
            assert!(
                fm.body.contains(section),
                "示例正文缺 `{section}` 骨架：复制它的人会跟着缺节"
            );
        }

        // 已有旧内容 → 下次启动照样被覆盖。
        std::fs::write(&ex, "用户改过的示例\n").unwrap();
        ensure_example();
        assert_eq!(
            std::fs::read_to_string(&ex).unwrap(),
            EXAMPLE,
            "已有旧内容时必须被覆盖为最新 EXAMPLE"
        );

        // 目录非空（另有 plan.md）也照样覆盖 example.md，且不动其它角色文件。
        write_role(&root(), "plan.md", "---\nname: 计划\n---\n计划正文\n");
        std::fs::write(&ex, "旧示例\n").unwrap();
        ensure_example();
        assert_eq!(
            std::fs::read_to_string(&ex).unwrap(),
            EXAMPLE,
            "目录非空时也必须覆盖 example.md"
        );
        assert_eq!(
            std::fs::read_to_string(root().join("plan.md")).unwrap(),
            "---\nname: 计划\n---\n计划正文\n",
            "覆盖 example.md 不得影响其它角色文件"
        );
        let user_ids: Vec<String> = list()
            .into_iter()
            .filter(|r| !r.builtin)
            .map(|r| r.id)
            .collect();
        assert_eq!(
            user_ids,
            vec!["plan".to_string()],
            "example 不得进入 list(): {user_ids:?}"
        );
    });
}

/// `example`（大小写不敏感）永不作为角色装载：list / find / selectable 都不认它。
///
/// 反向对照：去掉 `role_at` 里按 `EXAMPLE_FILE` 的 stem 跳过的逻辑 → 本用例红。
#[test]
fn 示例文件不作为角色装载() {
    with_data_dir(|_| {
        let ex = root().join(EXAMPLE_FILE);
        write_role(&root(), EXAMPLE_FILE, "---\nname: 伪示例\n---\n正文\n");
        assert!(ex.is_file());
        assert!(
            find("example").is_none(),
            "find(\"example\") 必须视为不存在"
        );
        assert!(
            !list().iter().any(|r| r.id.eq_ignore_ascii_case("example")),
            "list() 不得包含 example"
        );
        assert!(
            !dispatchable()
                .iter()
                .any(|r| r.id.eq_ignore_ascii_case("example")),
            "dispatchable() 不得包含 example"
        );
        assert!(
            !entry_roles()
                .iter()
                .any(|r| r.id.eq_ignore_ascii_case("example")),
            "entry_roles() 不得包含 example"
        );
        let err = selectable_id("example").expect_err("example 不得被选中");
        assert!(
            err.contains("example") && err.contains("不存在"),
            "selectable_id(\"example\") 应报不存在且点名: {err}"
        );

        // 大小写不敏感：Example 也不装载（Windows 同一文件，写后仍应被忽略）。
        write_role(&root(), "Example.md", "---\nname: 大写示例\n---\n正文\n");
        assert!(
            find("Example").is_none() && find("EXAMPLE").is_none(),
            "示例文件名大小写不敏感，均不得装载"
        );
        assert!(
            !list().iter().any(|r| r.id.eq_ignore_ascii_case("example")),
            "list() 不得包含任何大小写形式的 example"
        );
    });
}

/// 用户角色的投放判据只认 frontmatter 的 `dispatchable`：缺省 false，只有显式 `true` 才可派发。
///
/// 守的失败模式：没声明 `dispatchable: true` 的角色被列进派发清单并真的被派下去；
/// 反过来把可派发的角色静默藏起来也不行（模型再也不会派它）。
///
/// 反向对照（已实测）：把 `role_at` 里的 `dispatchable: dispatchable_of(fm.head)` 改成 `true`
/// → `writer` 重新出现在 `dispatchable()` 里，第一条断言红。
#[test]
fn 用户角色靠frontmatter声明可派发() {
    with_data_dir(|_| {
        let dir = root();
        // 没写 dispatchable：缺省 false。
        write_role(
            &dir,
            "writer.md",
            "---\nname: 写手\ndescription: 靠多轮提问写东西\n---\n正文\n",
        );
        // 显式 false：仍不可派发。
        write_role(
            &dir,
            "fixed.md",
            "---\nname: 固定\ndescription: 显式关闭\ndispatchable: false\n---\n正文\n",
        );
        // 显式 true：可派发。
        write_role(
            &dir,
            "plain.md",
            "---\nname: 普通\ndescription: 显式开启\ndispatchable: true\n---\n正文\n",
        );
        // 拼错的值不当成 true（只有显式 true 才是 true）。
        write_role(
            &dir,
            "typo.md",
            "---\nname: 拼错\ndescription: 值写错了\ndispatchable: yes\n---\n正文\n",
        );
        // 行内 YAML 注释不得让 true 失效：`frontmatter::value` 不剥 `#`，这一条钉住
        // `flag_true` 自己做截断（否则用户加一句说明就让开关静默失效）。
        write_role(
            &dir,
            "noted.md",
            "---\nname: 带注释\ndescription: 行内注释\ndispatchable: true # 可以被派发\n---\n正文\n",
        );
        let all = list();
        let find_one = |id: &str| {
            all.iter()
                .find(|r| r.id == id)
                .unwrap_or_else(|| panic!("缺角色 {id}"))
        };
        let of = |id: &str| find_one(id).dispatchable;
        assert!(!of("writer"), "缺键默认为 false（不可派发）");
        assert!(!of("fixed"), "显式 dispatchable: false 必须生效");
        assert!(of("plain"), "显式 dispatchable: true 才可派发");
        assert!(!of("typo"), "只有显式 true 才算 true");
        assert!(
            of("noted"),
            "行内 `#` 注释不是值的一部分：`dispatchable: true # 备注` 必须仍生效"
        );
        let listed = dispatchable();
        let ids: Vec<&str> = listed.iter().map(|r| r.id.as_str()).collect();
        assert!(
            !ids.contains(&"writer"),
            "未声明可派发的用户角色不得进 dispatchable(): {ids:?}"
        );
        assert!(
            ids.contains(&"plain") && ids.contains(&GENERAL_PURPOSE_ID),
            "可派发的（含内置 general-purpose）必须都在: {ids:?}"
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

/// `team_tools` 与 `dispatchable` 一样：缺省 false，只有显式 `true`（剥掉行内 `#` 注释）才开启。
///
/// 守的失败模式：不负责派活的角色（包括子代理）意外拿到队友六工具，
/// 或整句带注释的 `team_tools: true` 被误读成 false 让开关静默失效。
///
/// 反向对照：把 `team_tools_of` 里的 `flag_true` 改成 `true` → `plain` 的断言红。
#[test]
fn 用户角色team_tools缺省false显式true才开启() {
    with_data_dir(|_| {
        let dir = root();
        write_role(
            &dir,
            "plain.md",
            "---\nname: 普通\ndescription: 没写这个键\n---\n正文\n",
        );
        write_role(
            &dir,
            "off.md",
            "---\nname: 关闭\ndescription: 显式关闭\nteam_tools: false\n---\n正文\n",
        );
        write_role(
            &dir,
            "on.md",
            "---\nname: 开启\ndescription: 显式开启\nteam_tools: true\n---\n正文\n",
        );
        write_role(
            &dir,
            "noted.md",
            "---\nname: 带注释\ndescription: 行内注释\nteam_tools: true # 派队友\n---\n正文\n",
        );
        write_role(
            &dir,
            "typo.md",
            "---\nname: 拼错\ndescription: 值写错了\nteam_tools: yes\n---\n正文\n",
        );
        let all = list();
        let tf = |id: &str| {
            all.iter()
                .find(|r| r.id == id)
                .unwrap_or_else(|| panic!("缺角色 {id}"))
                .team_tools
        };
        assert!(!tf("plain"), "缺键默认 false");
        assert!(!tf("off"), "显式 team_tools: false 必须生效");
        assert!(tf("on"), "显式 team_tools: true 才开启");
        assert!(tf("noted"), "行内注释不得让 true 失效");
        assert!(!tf("typo"), "只有显式 true 才算 true");
    });
}

/// frontmatter `model` 键：缺键 / 空值 / 注释行 → None；写了名字就原样保留（精确匹配）。
///
/// 守的失败模式：`model:` 空值被解成 `Some("")`（之后派发会查一个空名字的模型并报错），
/// 或行内注释被当成名字的一部分。
///
/// 反向对照：把 `model_of` 里的 `!value.is_empty()` 改成 `true` → `empty` 断言红。
#[test]
fn 角色model键缺省none写了名字才生效() {
    with_data_dir(|_| {
        let dir = root();
        write_role(&dir, "plain.md", "---\nname: 普通\n---\n正文\n");
        write_role(
            &dir,
            "picked.md",
            "---\nname: 指模型\nmodel: big-model\n---\n正文\n",
        );
        write_role(
            &dir,
            "noted.md",
            "---\nname: 带注释\nmodel: big-model # 这个角色的模型\n---\n正文\n",
        );
        write_role(&dir, "empty.md", "---\nname: 空值\nmodel:\n---\n正文\n");
        write_role(
            &dir,
            "commented.md",
            "---\nname: 只注释\nmodel: # 待定\n---\n正文\n",
        );
        let all = list();
        let m = |id: &str| {
            all.iter()
                .find(|r| r.id == id)
                .unwrap_or_else(|| panic!("缺角色 {id}"))
                .model
                .clone()
        };
        assert_eq!(m("plain"), None, "缺键 = 不指定模型");
        assert_eq!(m("picked").as_deref(), Some("big-model"), "写了名字就生效");
        assert_eq!(
            m("noted").as_deref(),
            Some("big-model"),
            "行内注释不得混进模型名"
        );
        assert_eq!(m("empty"), None, "空值不得解成 Some 空串");
        assert_eq!(m("commented"), None, "只剩注释也是未指定");
        // 内置角色（general-purpose / coder）都没声明 model。
        assert_eq!(m(crate::prompt::roles::GENERAL_PURPOSE_ID), None);
        assert_eq!(m(crate::prompt::roles::DEFAULT_ID), None);
    });
}

/// frontmatter `id` 写了必须与文件名（去 .md）一致；不一致告警并跳过该文件。
///
/// 守的失败模式：文件被改名后 frontmatter 里的旧 id 静默生效，模型看到的 id 与
/// 角色清单/派发参数不一致。
///
/// 反向对照：把 `role_at` 里的 `id_mismatch` 分支删掉 → `wrong-file` 会被装载，本用例红。
#[test]
fn 用户角色frontmatter_id不一致被跳过() {
    with_data_dir(|_| {
        let dir = root();
        write_role(&dir, "ok.md", "---\nid: ok\nname: 一致\n---\n正文\n");
        write_role(
            &dir,
            "wrong-file.md",
            "---\nid: something-else\nname: 不一致\n---\n正文\n",
        );
        assert!(find("ok").is_some(), "id 与文件名一致必须能装载");
        assert!(
            find("wrong-file").is_none(),
            "frontmatter id 与文件名不一致必须跳过"
        );
        assert!(
            find("something-else").is_none(),
            "不允许按声明 id 装载（文件名才是 id）"
        );
    });
}

/// `tools` 两态：键缺失 = 不限制；显式 `tools:` / `tools: []` = 没有工作区能力。
/// 旧键 `groups` 不再识别（无兼容层）。
///
/// 反向对照：把 `tools_of` 改回读 `groups` → `legacy` 的 tools_declared 变 true，断言红。
#[test]
fn tools键两态与不识别旧groups键() {
    with_data_dir(|_| {
        let dir = root();
        write_role(&dir, "missing.md", "---\nname: 缺键\n---\n正文\n");
        write_role(&dir, "empty.md", "---\nname: 空\ntools:\n---\n正文\n");
        write_role(
            &dir,
            "empty-bracket.md",
            "---\nname: 空表\ntools: []\n---\n正文\n",
        );
        write_role(
            &dir,
            "listed.md",
            "---\nname: 列出\ntools: read, command, mcp\n---\n正文\n",
        );
        write_role(
            &dir,
            "legacy.md",
            "---\nname: 旧键\ngroups: read\n---\n正文\n",
        );
        let missing = find("missing").unwrap();
        assert!(!missing.tools_declared, "缺 tools 键 = 不限制");
        assert!(missing.tools.is_empty());
        let empty = find("empty").unwrap();
        assert!(
            empty.tools_declared && empty.tools.is_empty(),
            "显式空 tools 是两态之一"
        );
        let empty_b = find("empty-bracket").unwrap();
        assert!(empty_b.tools_declared && empty_b.tools.is_empty());
        let listed = find("listed").unwrap();
        assert!(listed.tools_declared);
        assert!(listed.tools.contains(&ToolGroup::Read));
        assert!(listed.tools.contains(&ToolGroup::Command));
        assert!(listed.tools.contains(&ToolGroup::Mcp));
        assert!(!listed.tools.contains(&ToolGroup::Edit));
        let legacy = find("legacy").unwrap();
        assert!(
            !legacy.tools_declared,
            "旧键 groups 不再识别：没有 tools 键就是「不限制」"
        );
        assert!(
            ToolPolicy::for_role(&missing).allows("write_file"),
            "缺键角色不限制工作区工具"
        );
        assert!(
            !ToolPolicy::for_role(&empty).allows("write_file"),
            "显式空 tools 不给任何工作区工具"
        );
        assert!(
            !ToolPolicy::for_role(&empty).allows("read_file"),
            "显式空 tools 连读工具也不给"
        );
    });
}

/// 内置角色池的元数据必须完整：`description` 会进 `<capabilities>` 的「可派发的角色」清单，
/// 空描述等于那一行只有 id 与名字——模型无法判断什么时候该派它。
///
/// 反向对照：把 `general-purpose.md` 的 frontmatter `description` 删掉 → 本用例点名它。
#[test]
fn 内置角色池收缩与入口划分正确() {
    with_data_dir(|_| {
        let roles = list();
        let builtin: Vec<_> = roles.iter().filter(|r| r.builtin).collect();
        let ids: Vec<&str> = builtin.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![DEFAULT_ID, GENERAL_PURPOSE_ID],
            "内置池只剩 2 项：coder（入口默认）与 general-purpose（缺省子代理）"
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
                r.tools_declared,
                "{} 必须显式声明 tools（缺键是不限制，内置模式不能走这条兼容）",
                r.id
            );
        }
        // 入口只有 coder：用户能在「新建会话 / 默认角色」里选到的只有它。
        let entry: Vec<&str> = builtin
            .iter()
            .filter(|r| r.entry)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(entry, vec![DEFAULT_ID], "内置入口角色只有 coder");
        assert_eq!(
            entry_roles().iter().filter(|r| r.builtin).count(),
            entry.len(),
            "entry_roles() 必须与上面的入口集合一致"
        );
        // 可派发的只有 general-purpose（缺省子代理）。
        let dispatchable_ids: Vec<&str> = builtin
            .iter()
            .filter(|r| r.dispatchable)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(
            dispatchable_ids,
            vec![GENERAL_PURPOSE_ID],
            "内置池可派发的只有 general-purpose：dispatchable 缺省 false，仅 general-purpose.md 显式 true"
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
        // 队友工具开关只有 coder 开启；general-purpose 缺省 false。
        let team_ids: Vec<&str> = builtin
            .iter()
            .filter(|r| r.team_tools)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(
            team_ids,
            vec![DEFAULT_ID],
            "内置池开启 team_tools 的只有 coder（general-purpose 不写 team_tools，缺省 false）"
        );
        let of = |id: &str| builtin.iter().find(|r| r.id == id).unwrap();
        let coder = of(DEFAULT_ID);
        assert!(!coder.dispatchable, "coder 是入口角色，不作为子代理派发");
        assert!(coder.team_tools, "coder 开启队友工具（能派队友）");
        assert!(coder.tools.contains(&ToolGroup::Read));
        assert!(coder.tools.contains(&ToolGroup::Edit));
        assert!(coder.tools.contains(&ToolGroup::Command));
        assert!(coder.tools.contains(&ToolGroup::Mcp));
        assert!(coder.tools.contains(&ToolGroup::Ask));
        let gp = of(GENERAL_PURPOSE_ID);
        assert!(gp.dispatchable, "general-purpose 可派发");
        assert!(!gp.entry, "general-purpose 不是入口角色（不能选中）");
        assert!(!gp.team_tools, "general-purpose 不开 team_tools");
        assert!(gp.tools.contains(&ToolGroup::Read));
        assert!(gp.tools.contains(&ToolGroup::Edit));
        assert!(gp.tools.contains(&ToolGroup::Command));
        assert!(gp.tools.contains(&ToolGroup::Mcp));
        assert!(
            !gp.tools.contains(&ToolGroup::Ask),
            "general-purpose 的正文禁止提问（队友也没有提问通道），tools 不得包含 ask"
        );
        // 内置 general-purpose.md 的 frontmatter `id` 必须与文件名（GENERAL_PURPOSE_ID）一致。
        let gp_src = BUILTINS
            .iter()
            .find(|b| b.id == GENERAL_PURPOSE_ID)
            .map(|b| b.src)
            .expect("BUILTINS 缺 general-purpose");
        let fm = crate::platform::frontmatter::split(gp_src);
        assert_eq!(
            crate::platform::frontmatter::value(fm.head, "id").as_deref(),
            Some(GENERAL_PURPOSE_ID),
            "general-purpose.md 的 frontmatter id 必须等于文件名去 .md"
        );
    });
}

/// YAML 载体已整份删除（2026-12 操作者要求）：`Agents/` 下的 `.yaml` / `.yml` 不再被装载。
///
/// 守的失败模式：只删了导入/导出端点却把只读发现的 yaml 分支留下——用户放进去的
/// YAML 仍会静默变成可选角色，而文档与界面都说它不存在。
///
/// 反向对照：把 `roles_at` 改回认 yaml（或让 `role_at` 去掉扩展名判据）→
/// `find("yaml-mode")` 不再是 None，本用例红。
#[test]
fn yaml文件不再被装载为角色() {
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
    groups:
      - read
      - command
"#,
        );
        write_role(&dir, "plain.yml", "slug: yml-mode\nname: YML\n");
        assert!(find("yaml-mode").is_none(), "YAML 载体已删除，不得再装载");
        assert!(find("yml-mode").is_none());
        assert!(find("team").is_none(), "文件名也不得当 id 回落装载");
        // 同目录的 .md 不受影响。
        write_role(&dir, "ok.md", "正文\n");
        assert!(find("ok").is_some());
    });
}

/// 删除的领域/重复内置 id 不再是保留名额：用户可以在 `Agents/` 下自己补回来。
///
/// 守的失败模式：领域专用角色（ahk / python / 提示词工程）与重复实现角色被删后，
/// 旧 id 若仍藏在 `BUILTINS` 判重里，用户照着新文档把 `ahk.md` 放进去会被静默跳过。
///
/// 反向对照：把任一已删 id 加回 `BUILTINS` 列表 → 下面的同名用户文件被内置压掉，
/// `find(id)` 会变回 `builtin: true`，第一条断言红。
#[test]
fn 删除的内置角色可由用户在Agents目录重新添加() {
    with_data_dir(|_| {
        for id in [
            "ahk",
            "python",
            "full-auto",
            "code",
            "system-prompt-for-engineers",
            "ask",
            "orchestrator",
            "architect",
            "debug",
            "reviewer",
            "researcher",
        ] {
            assert!(
                find(id).is_none(),
                "已删除的内置 id `{id}` 不得再出现在内置池里"
            );
        }
        // 被删的六个内置角色现在与普通用户 id 一样可以重新投放。
        write_role(
            &root(),
            "reviewer.md",
            "---\nname: 自建审查员\n---\n你只评审。\n",
        );
        let back = find("reviewer").expect("被删的 reviewer 可由用户角色补回");
        assert!(!back.builtin, "补回的 reviewer 是用户角色，不是内置角色");
        assert_eq!(back.name, "自建审查员");
        write_role(
            &root(),
            "ahk.md",
            "---\nname: 我的 AHK 角色\n---\n你写 AutoHotkey v2 脚本。\n",
        );
        let role = find("ahk").expect("用户补回的 ahk 角色必须能被装载");
        assert!(!role.builtin, "放进 Agents/ 的是用户角色，不是内置角色");
        assert!(role.entry, "用户 .md 恒为入口角色");
        assert_eq!(role.name, "我的 AHK 角色");
        assert_eq!(selectable_id("ahk").unwrap(), "ahk");
        assert_eq!(find("prompt-engineer"), None, "旧别名不再被解析层重定向");
    });
}

/// 缺省子代理 `general-purpose` 的契约：有读写与命令能力、不提问、不开队友工具。
///
/// 守的失败模式：子代理正文说「不做需求变更、不申请其他队友」，但 `tools` / `team_tools`
/// 里一旦放出 `ask` 或 `team_tools: true`，工具策略会真的把提问工具或队友六工具下发给它。
///
/// 改坏哪一处会红：给 `general-purpose.md` 的 `tools` 加上 `ask` → 第一条断言红；
/// 给它加 `team_tools: true` → 第二条断言红。
#[test]
fn 通用执行者能力组与队友开关契约() {
    with_data_dir(|_| {
        let gp = find(GENERAL_PURPOSE_ID).expect("内置 general-purpose 必须存在");
        assert!(gp.builtin, "general-purpose 是内置角色");
        assert!(gp.dispatchable, "general-purpose 可派发");
        assert!(!gp.entry, "general-purpose 不是入口角色");
        assert!(
            gp.tools.contains(&ToolGroup::Read)
                && gp.tools.contains(&ToolGroup::Edit)
                && gp.tools.contains(&ToolGroup::Command),
            "通用执行者要能读、改、跑命令: {:?}",
            gp.tools
        );
        assert!(
            !gp.tools.contains(&ToolGroup::Ask),
            "general-purpose 不得含 ask 组（队友没有提问通道）: {:?}",
            gp.tools
        );
        assert!(!gp.team_tools, "general-purpose 不得开启 team_tools");
        let policy = ToolPolicy::for_role(&gp);
        assert!(policy.allows("write_file"), "通用执行者要能写文件");
        assert!(policy.allows("run_command"), "通用执行者要能跑命令");
        assert!(
            !policy.allows("ask_user_question"),
            "通用执行者不得拿到提问工具"
        );
        for team in [
            "request_teammate",
            "assign_task",
            "wait_teammate",
            "list_teammates",
            "get_teammate_transcript",
            "dismiss_teammate",
        ] {
            assert!(
                !policy.allows(team),
                "team_tools=false 的角色不得拿到队友工具 {team}"
            );
            let reason = policy.check(team).expect("拒绝必须给出原因");
            assert!(
                reason.contains("team_tools"),
                "拒绝原因必须点名 team_tools: {reason}"
            );
        }
        assert!(policy.allows("finish_task"), "宿主内在工具仍必须保留");
    });
}

/// 角色能力组与 team_tools 的判据：tools 只裁工作区与提问，宿主内在工具永远保留，
/// 队友六工具由 team_tools 单独开关。
#[test]
fn 角色能力组裁工作区与提问() {
    fn role(tools: Vec<ToolGroup>) -> Role {
        Role {
            id: "probe".into(),
            name: "Probe".into(),
            description: String::new(),
            when_to_use: String::new(),
            body: "body".into(),
            tools_declared: true,
            tools,
            allowed_mcp_servers: None,
            builtin: false,
            entry: true,
            dispatchable: true,
            team_tools: false,
            model: None,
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
    // team_tools=false（缺省）：六个队友工具全部不放行，拒绝原因点名 team_tools。
    for team in super::policy::TEAM_TOOLS {
        assert!(
            !read_only.allows(team),
            "team_tools=false 不得放行队友工具 {team}"
        );
        let reason = read_only.check(team).expect("必须给出拒绝原因");
        assert!(
            reason.contains("team_tools"),
            "拒绝原因要点名 team_tools: {reason}"
        );
    }
    // team_tools=true：六个队友工具全放行，但工作区能力仍按 tools 裁。
    let mut with_team = role(vec![ToolGroup::Read]);
    with_team.team_tools = true;
    let with_team = ToolPolicy::for_role(&with_team);
    for team in super::policy::TEAM_TOOLS {
        assert!(with_team.allows(team), "team_tools=true 应放行 {team}");
    }
    assert!(
        !with_team.allows("write_file"),
        "team_tools 不得顺带放开工作区能力"
    );

    let with_ask = ToolPolicy::for_role(&role(vec![ToolGroup::Read, ToolGroup::Ask]));
    assert!(with_ask.allows("ask_user_question"));
    assert!(!with_ask.allows("write_file"), "ask 组不得顺带放开写文件");

    let unrestricted = ToolPolicy::unrestricted();
    assert!(unrestricted.allows("write_file"));
    assert!(unrestricted.allows("run_command"));
    assert!(unrestricted.allows("ask_user_question"));
    assert!(
        unrestricted.allows("request_teammate"),
        "unrestricted() 的 team_tools=true：无角色上下文时按不限制处理"
    );
}

/// 显式 `tools: []` 是「没有工作区能力」，不是「不限制」。
/// 只保留宿主内在工具（结单 / 待办 / 目标），不能因为空集就拿到全部工具；
/// 队友六工具也不是宿主内在工具，仍由 team_tools 决定。
#[test]
fn 显式空tools只保留宿主内在工具() {
    let empty = Role {
        id: "no-tools".into(),
        name: "No Tools".into(),
        description: String::new(),
        when_to_use: String::new(),
        body: "body".into(),
        tools_declared: true,
        tools: Vec::new(),
        allowed_mcp_servers: None,
        builtin: false,
        entry: true,
        dispatchable: false,
        team_tools: false,
        model: None,
        source: None,
    };
    let policy = ToolPolicy::for_role(&empty);
    for host in ["finish_task", "todo_write", "get_goal"] {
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
            "显式空 tools 不得放行工作区工具 {workspace}"
        );
    }
    for team in super::policy::TEAM_TOOLS {
        assert!(
            !policy.allows(team),
            "team_tools 缺省 false：空 tools 也不能拿到队友工具 {team}"
        );
    }
    // 同样的空 tools，显式开 team_tools 后可拿到队友工具（但工作区仍空）。
    let team_on = ToolPolicy::for_role(&Role {
        team_tools: true,
        ..empty.clone()
    });
    assert!(team_on.allows("request_teammate"));
    assert!(!team_on.allows("read_file"));

    // 未写 tools 键仍是不限制：不能把缺键当成空集。
    let legacy = Role {
        tools_declared: false,
        tools: Vec::new(),
        ..empty
    };
    let legacy = ToolPolicy::for_role(&legacy);
    assert!(legacy.allows("write_file"));
    assert!(legacy.allows("run_command"));
    assert!(
        !legacy.allows("request_teammate"),
        "缺 tools 键不限制工作区，但 team_tools 仍缺省 false"
    );
}

/// MCP server 白名单：组放行后还要按 server 精确过滤；
/// `Some([])` 是「一个 MCP server 都不允许」，与缺键的「全部允许」不同。
#[test]
fn allowed_mcp_servers按server精确过滤() {
    let role = Role {
        id: "github-only".into(),
        name: "GitHub only".into(),
        description: String::new(),
        when_to_use: String::new(),
        body: "body".into(),
        tools_declared: true,
        tools: vec![ToolGroup::Read, ToolGroup::Mcp],
        allowed_mcp_servers: Some(vec!["github".into()]),
        builtin: false,
        entry: true,
        dispatchable: true,
        team_tools: false,
        model: None,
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
            .check_call("mcp_reconnect", &serde_json::json!({"server":"filesystem"}))
            .is_some(),
        "不允许的 server 也不能被 mcp_reconnect 拉起"
    );
    assert!(policy
        .check_call("mcp_reconnect", &serde_json::json!({"server":"github"}))
        .is_none());
    assert!(
        policy
            .check_call("mcp_reconnect", &serde_json::json!({"server":"*"}))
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

/// 随二进制发给**每一个工作区**的内置正文：身份正文、基础规则、内置角色。
///
/// **动态收集**：新增一份正文自动进判据，手写清单的失效形态是静默的（新文件永久不参与，
/// 而门禁照样全绿）。原 `frontend/gates/builtinRuleScope.test.mjs` 曾用同一套靶子，
/// 已随 2026-12 前端重写删除——这里现在是这套靶子唯一的读者。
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
