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
        write_role(&dir, "worker.md", "# Worker\n\n外部同名的 worker\n");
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
        assert_eq!(selectable_id("worker").unwrap(), DEFAULT_ID);
        assert!(selectable_id("nobody").is_err());
        // 非入口角色（专业角色）不能进「新建会话 / 默认角色」：
        // 它只能由 `dispatch_subagent(role=…)` 指定，所以报错要能区分「不存在」与「不能这样进」。
        let err = selectable_id("reviewer").expect_err("非入口角色不得被选中");
        assert!(
            err.contains("dispatch_subagent"),
            "要说清怎么才能用它: {err}"
        );
        assert!(
            exists("reviewer"),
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
                "architect",
                "orchestrator",
                "researcher",
                "reviewer",
                "worker"
            ],
            "内置 id 是契约（settings 存的是它），改名等于让已存绑定失效"
        );
        for r in &builtin {
            assert!(!r.name.trim().is_empty(), "{} 缺 name", r.id);
            assert!(
                !r.description.trim().is_empty(),
                "{} 缺 description（会进 capabilities 清单）",
                r.id
            );
            assert!(!r.body.trim().is_empty(), "{} 正文为空", r.id);
        }
        // 入口只有两个：通用执行者与编排者。专业角色靠派发进入——出现在新建会话下拉里
        // 只会让用户选一个「只能审查 / 只能研究」的身份去写代码。
        let entry: Vec<&str> = builtin
            .iter()
            .filter(|r| r.entry)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(
            entry,
            vec!["orchestrator", "worker"],
            "入口角色集合变了就要同步前端文案"
        );
        assert_eq!(
            entry_roles().iter().filter(|r| r.builtin).count(),
            2,
            "entry_roles() 必须与上面的入口集合一致"
        );
    });
}
