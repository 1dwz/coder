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
            "reviewer.md",
            "---\nname: 评审者\ndescription: 只看不改\nalwaysSomething: true\n---\n\n你只做评审。\n",
        );
        let r = find("reviewer").expect("应能按文件名找到角色");
        assert_eq!(r.id, "reviewer");
        assert_eq!(r.name, "评审者");
        assert_eq!(r.description, "只看不改");
        assert_eq!(r.body, "你只做评审。");
        assert!(!r.builtin);
        assert!(r.source.is_some());
        // 没有 frontmatter 的文件：name 缺省为 id，正文就是全文
        write_role(&dir, "bare.md", "只有正文的角色。\n");
        let b = find("bare").unwrap();
        assert_eq!(b.name, "bare");
        assert!(b.description.is_empty());
        assert_eq!(b.body, "只有正文的角色。");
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
        let ids: Vec<String> = list().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, vec!["ok".to_string()], "只应装载 ok.md: {ids:?}");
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
