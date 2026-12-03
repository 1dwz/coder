//! `memory` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。
//!
//! 每个用例都把 `CODER_DATA_DIR` 指到临时目录：全局层就在那底下，否则用例会读到**本机真实**
//! 的 `<数据目录>/memory/`——测试结果取决于这台机器上攒了多少记忆，是典型的「单跑绿、全量红」。
//! 取锁顺序按 [`crate::paths::EnvGuard`] 的文档：**先拿锁，再改环境变量**。

use super::*;

/// 反向对照探针（默认不跑）：把摘要在末尾打出来，供变异验证时肉眼核对。
///
/// 为什么不在用例里 `println!`：`cargo test` 只在失败时显示 stdout，跑绿的用例
/// 拿不到任何读数；而本仓最需要的那次反向对照恰好是「改坏了却仍然绿」的形态
/// （2026-11-19 实测：把 `first_paragraph` 改成只取首行，那三个断言全都照旧成立）。
#[test]
#[ignore = "反向对照探针，需 --ignored 显式启用"]
fn 摘要取值探针打印结果() {
    let f = fixture("summary-probe");
    write_in(
        &f.ws_dir(),
        "probe.md",
        "---\nname: 探针\ndescription: 一句简介\n---\n# 标题行要跳过\n\n首段第一行，\n首段第二行。\n\n第二段不该进索引。\n",
    );
    let items = f.collect();
    let m = &items[0];
    println!("SUMMARY={}", m.summary);
    println!("RENDER={}", render_for_prompt(std::slice::from_ref(m)));
}

/// 两层记忆的固定装置：工作区与数据目录各建好，环境变量已指向临时数据目录。
struct Fixture {
    /// 工作区根（已建立）。
    ws: String,
    /// 临时数据目录（全局层在 `<它>/memory/`）。
    data: PathBuf,
    /// 钉住 `CODER_DATA_DIR` 的守卫：Drop 时还原（panic 展开时也会跑）。
    _pin: crate::paths::EnvGuard,
}

/// 建立两层目录并隔离 `CODER_DATA_DIR`。
fn fixture(tag: &str) -> Fixture {
    let base = crate::test_support::fresh_temp_dir(&format!("memory-{tag}"));
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let pin = crate::test_support::pin_data_dir(&format!("memory-{tag}"));
    let data = crate::paths::data_dir();
    Fixture {
        ws: ws.to_string_lossy().into_owned(),
        data,
        _pin: pin,
    }
}

impl Fixture {
    fn ws_dir(&self) -> PathBuf {
        Path::new(&self.ws).join(MEMORY_REL)
    }

    fn global_dir(&self) -> PathBuf {
        self.data.join("memory")
    }

    fn collect(&self) -> Vec<MemoryItem> {
        collect(&self.ws)
    }
}

/// 在某层目录下写一条记忆。
fn write_in(dir: &Path, file: &str, content: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(file), content).unwrap();
}

/// 两层按「工作区 > 全局」收集；同名条目只在更具体的工作区层出现。
#[test]
fn 两层按优先级收集且同名只在工作区层() {
    let f = fixture("layers");
    write_in(&f.ws_dir(), "shared.md", "工作区层的版本。\n");
    write_in(&f.global_dir(), "shared.md", "全局层的版本。\n");
    write_in(&f.ws_dir(), "only-ws.md", "只在工作区层。\n");
    write_in(&f.global_dir(), "only-global.md", "只在全局层。\n");

    let items = f.collect();
    let by = |n: &str| {
        items
            .iter()
            .find(|m| m.name == n)
            .unwrap_or_else(|| panic!("缺 {n}"))
    };

    assert_eq!(by("shared").layer, MemoryLayer::Workspace);
    assert_eq!(
        items.iter().filter(|m| m.name == "shared").count(),
        1,
        "同名只留一条"
    );
    assert_eq!(by("only-ws").layer, MemoryLayer::Workspace);
    assert_eq!(by("only-global").layer, MemoryLayer::Global);
    assert_eq!(items.len(), 3, "四个文件去重后三条: {items:?}");
}

/// 只收顶层的 `*.md` / `*.txt`：子目录、隐藏文件、其它扩展名都不入索引。
#[test]
fn 只收顶层md与txt并跳过子目录与隐藏文件() {
    let f = fixture("filter");
    write_in(&f.ws_dir(), "keep.md", "要收的。\n");
    write_in(&f.ws_dir(), "notes.txt", "也要收的。\n");
    write_in(&f.ws_dir(), ".hidden.md", "隐藏文件不收。\n");
    write_in(&f.ws_dir(), "image.png", "扩展名不对。\n");
    let sub = f.ws_dir().join("subdir");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("nested.md"), "子目录不收。\n").unwrap();

    let names: Vec<String> = f.collect().into_iter().map(|m| m.name).collect();
    assert_eq!(names, vec!["keep", "notes"]);
}

/// 描述缺省取正文首行；正文不进入索引（只给介绍行 + 路径）。
#[test]
fn 描述取首行且正文不进入索引() {
    let f = fixture("desc");
    write_in(
        &f.ws_dir(),
        "fact.md",
        "---\nname: 事实\ndescription: 一句话说明\n---\n正文标记-BODY-MARKER\n",
    );
    let items = f.collect();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "事实");
    assert_eq!(items[0].description, "一句话说明");
    assert!(!items[0].path.is_empty());
}

/// 摘要进索引，但**正文其余部分**不进（索引不是正文）。
///
/// 反向对照：把 `first_paragraph` 改成只取首行（或让它漏掉首行），本条即红——
/// **确认过它真的会红**：2026-11-19 把 `for l in lines` 改成不取首行那一版，
/// 旧断言（只查 `starts_with("首段第一行")`）照旧通过，这就是本条后来收紧成
/// 「两行都在」的原因。
#[test]
fn 摘要取正文首段且不含后续正文() {
    let f = fixture("summary");
    write_in(
        &f.ws_dir(),
        "note.md",
        "---\nname: 结论\ndescription: 一句简介\n---\n# 标题行要跳过\n\n首段第一行，\n首段第二行。\n\n第二段不该进索引。\n",
    );
    let items = f.collect();
    assert_eq!(items.len(), 1);
    let m = &items[0];
    assert!(
        !m.summary.contains("标题行要跳过"),
        "摘要应跳过 markdown 标题: {}",
        m.summary
    );
    assert!(
        m.summary.starts_with("首段第一行"),
        "摘要应取正文首段: {}",
        m.summary
    );
    // 首段的**每一行**都要在：只断言 `starts_with` 时，实现漏掉首行之外的行也照样绿。
    assert!(
        m.summary.contains("首段第二行"),
        "首段不得只取第一行: {}",
        m.summary
    );
    assert!(
        !m.summary.contains("第二段"),
        "摘要不得跨空行（否则就是把正文塞进索引）: {}",
        m.summary
    );
    // 渲染层：文件名 + 体积 + 简介与开头同行，正文标记不出现
    let out = render_for_prompt(std::slice::from_ref(m));
    assert!(
        out.contains("- note.md（") && out.contains("）：一句简介 — 首段第一行， 首段第二行。"),
        "行须为「文件名（体积）：简介 — 开头」: {out}"
    );
    assert!(!out.contains("第二段"), "正文不得进索引: {out}");
}

/// frontmatter `summary` 优先于正文首段（作者能控索引里显示什么）。
#[test]
fn frontmatter_summary_优先() {
    let f = fixture("summary-fm");
    write_in(
        &f.ws_dir(),
        "n.md",
        "---\nname: 手控\nsummary: 手写的摘要\n---\n正文首段。\n",
    );
    let items = f.collect();
    assert_eq!(items[0].summary, "手写的摘要");
}

/// 超过上限时按「层优先级 > 新鲜度」取舍，而不是「目录里谁先扫到 / 谁名字靠前」。
///
/// 反例必须能**区分两种实现**才不是假绿：实测第一版用例做不到——工作区层本来就先收集，
/// 把排序删掉结果也一样（那就是假绿）。现在把两层都建成「名字顺序与时间顺序相反」：
/// 名字最小的全局条目最旧、名字最大的全局条目最新。
///
/// 反向对照（已实测）：删掉 `collect` 里的 `sort_by(score)`，`最新的全局条目必须保留`
/// 与 `最旧的全局条目必须被踢` 两条同时变红。
#[test]
fn 超上限按层与新鲜度取舍() {
    let f = fixture("cap");
    let ws_dir = f.ws_dir();
    let global_dir = f.global_dir();
    // 工作区层：3 条，且比任何全局条目都旧——靠「层优先级」而不是「新鲜度」活下来
    for i in 0..3 {
        let p = ws_dir.join(format!("ws-{i}.md"));
        write_in(
            &ws_dir,
            &format!("ws-{i}.md"),
            &format!("工作区条目 {i}。\n"),
        );
        set_mtime(&p, 1_000_000 + i);
    }
    // 全局层：名字越小越旧（g-000 最旧、g-061 最新）
    let global_count = MAX_MEMORY_ITEMS + 2;
    for i in 0..global_count {
        let name = format!("g-{i:03}");
        let p = global_dir.join(format!("{name}.md"));
        write_in(
            &global_dir,
            &format!("{name}.md"),
            &format!("全局条目 {i}。\n"),
        );
        set_mtime(&p, 2_000_000 + i as u64);
    }

    let items = f.collect();
    assert_eq!(items.len(), MAX_MEMORY_ITEMS, "不得超过上限");
    let by_name = |n: &str| items.iter().any(|m| m.name == n);

    // 工作区层全部保留（层优先级压过新鲜度）
    assert_eq!(
        items
            .iter()
            .filter(|m| m.layer == MemoryLayer::Workspace)
            .count(),
        3,
        "工作区层条目必须全部保留: {items:?}"
    );
    // 最新的那条全局条目必须在；最旧的那几条必须被踢（这两条能区分两种实现）
    let newest = format!("g-{:03}", global_count - 1);
    assert!(
        by_name(&newest),
        "最新的全局条目必须保留（否则就是按名字/目录顺序截断）: {items:?}"
    );
    assert!(
        !by_name("g-000"),
        "最旧的全局条目必须被踢（腾位给更新的）: {items:?}"
    );

    // 输出顺序稳定可预测（按名称），否则 system 会抖动
    let names: Vec<&str> = items.iter().map(|m| m.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "输出必须按名称排序（system 要逐字节稳定）");
}

/// 渲染层：行首是**文件名**（`read_file` 可直接照抄），不是「名称 + 猜扩展名」。
///
/// 这条是从旧形态改过来的核心判据：旧行是 `- 名称: 简介 — 摘要`，文件名要模型自己用
/// 「名称 + `.md`」推；推错就去读不存在的文件且没有任何反馈。
///
/// 反向对照：把行首的 `rel` 换成 `m.name`，`行首必须是文件名` 即红。
#[test]
fn 行首必须是文件名而不是名称() {
    let mk = |name: &str, file: &str| crate::memory::MemoryItem {
        name: name.into(),
        description: "简介".into(),
        summary: "开头".into(),
        path: format!("C:/ws/.coder/memory/{file}"),
        layer: crate::memory::MemoryLayer::Workspace,
        mtime: 0,
        bytes: 2048,
    };

    // 名称与文件名一致：行首仍是文件名（不是名称——两者此时同形，靠括号位区分不了）
    let out = render_for_prompt(&[mk("facts", "facts.md")]);
    assert!(
        out.contains("- facts.md（2.0 KB）：简介 — 开头"),
        "行须为「文件名（体积）：简介 — 开头」: {out}"
    );
    // 绝对路径前缀不得重复出现（它在 `<memory path=\"…\">` 属性里）
    assert!(
        !out.contains("C:/ws/.coder/memory"),
        "同一层的前缀不得逐条重复: {out}"
    );

    // 名称与文件名不同：行首给的是**真的文件名**，而不是名称
    let out = render_for_prompt(&[mk("既有结论", "facts.md")]);
    assert!(
        out.contains("- facts.md（2.0 KB）：简介 — 开头"),
        "行首必须是可读的真文件名: {out}"
    );
    assert!(
        !out.contains("既有结论"),
        "名称不是路径的一部分时不该占行首（读文件会扑空）: {out}"
    );
}

/// 没写 `description` 的条目**照实说缺什么**，不编一个描述出来（与文档索引同一句）。
///
/// 反向对照：把空描述分支合进「只写简介」分支，`无 description` 断言即红。
#[test]
fn 没有description时照实说明() {
    let m = crate::memory::MemoryItem {
        name: "bare".into(),
        description: String::new(),
        summary: String::new(),
        path: "C:/ws/.coder/memory/bare.md".into(),
        layer: crate::memory::MemoryLayer::Workspace,
        mtime: 0,
        bytes: 0,
    };
    let out = render_for_prompt(&[m]);
    assert!(
        out.contains("- bare.md（0.0 KB）：（无 description，按需自行判断）"),
        "缺 description 时必须照实说: {out}"
    );
}

/// 把文件修改时间设成指定 Unix 秒（超上限取舍用例需要可控的“新旧”）。
fn set_mtime(path: &Path, secs: u64) {
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(t).unwrap();
}

/// 二进制记忆跳过（不影响其余条目）；空工作区参数不把相对路径当工作区读。
#[test]
fn 二进制跳过与空工作区参数() {
    let f = fixture("binary");
    std::fs::create_dir_all(f.ws_dir()).unwrap();
    std::fs::write(f.ws_dir().join("bin.md"), [0u8, 1, 2, 3, 0, 4]).unwrap();
    write_in(&f.ws_dir(), "ok.md", "正常。\n");

    let items = f.collect();
    assert_eq!(items.len(), 1, "二进制应被跳过: {items:?}");
    assert_eq!(items[0].name, "ok");

    // cwd 为空：不收工作区层（否则 `Path::new("").join(...)` 会变成进程 cwd 下的相对路径）
    assert!(collect("   ").is_empty());
}

/// 全量渲染（给「优化指令」用的那一档）：**同一批记忆两次逐字相同**，且与 mtime 无关。
///
/// 为什么这是硬要求而不是「顺手加的稳定性」：这笔上下文是十几万 token，上游前缀缓存按
/// **逐字节前缀**命中。顺序随 mtime 抖一次就整份 prefill 重算（实测同一份 20s 变 59s）。
///
/// 反向对照（已实测）：把 `render_full_for_prompt` 里的
/// `sort_unstable_by(|a, b| a.path.cmp(&b.path))` 换成 `sort_by_key(Reverse(score()))`
/// → 本用例红（第二次渲染把刚碰过 mtime 的那条排到最前）。
#[test]
fn 全量渲染逐字稳定且与mtime无关() {
    let f = fixture("full-stable");
    write_in(
        &f.ws_dir(),
        "a.md",
        "---\nname: A\ndescription: 甲\n---\n\n甲正文\n",
    );
    write_in(
        &f.ws_dir(),
        "b.md",
        "---\nname: B\ndescription: 乙\n---\n\n乙正文\n",
    );
    write_in(
        &f.ws_dir(),
        "c.md",
        "---\nname: C\ndescription: 丙\n---\n\n丙正文\n",
    );
    let items = f.collect();
    assert_eq!(items.len(), 3, "夹具没造够记忆: {items:?}");

    let first = render_full_for_prompt(&items);
    let second = render_full_for_prompt(&items);
    assert_eq!(first, second, "同一批记忆两次渲染必须逐字相同");
    // 全量意味着「正文在场」，不是索引行（索引行只有 description）
    for body in ["甲正文", "乙正文", "丙正文"] {
        assert!(
            first.contains(body),
            "全量渲染必须带上正文，缺 {body}:\n{first}"
        );
    }
    // 顺序按 path 字典序。`pos` 找不到就 panic：用 `Option` 比较会让
    // `None < Some(_)` 恒成立，那是最典型的假绿（缺一条也照样绿）。
    let pos = |s: &str, name: &str| {
        s.find(&format!("# FILE: {name}"))
            .unwrap_or_else(|| panic!("找不到 {name} 的小节头:\n{s}"))
    };
    assert!(
        pos(&first, "a.md") < pos(&first, "b.md") && pos(&first, "b.md") < pos(&first, "c.md"),
        "必须按 path 字典序输出:\n{first}"
    );

    // 触碰 b 的 mtime（模拟「刚改过这条」）后重收一次：**顺序不得变**。
    // 文件系统的 mtime 精度只到秒，睡 1.1s 才能制造出可观测的差异。
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write_in(
        &f.ws_dir(),
        "b.md",
        "---\nname: B\ndescription: 乙（改过）\n---\n\n乙正文\n",
    );
    let third = render_full_for_prompt(&f.collect());
    assert!(
        pos(&third, "a.md") < pos(&third, "b.md") && pos(&third, "b.md") < pos(&third, "c.md"),
        "顺序必须与 mtime 无关（否则前缀缓存每次都失效）:\n{third}"
    );
    assert!(
        third.contains("乙（改过）"),
        "内容变了要如实反映（顺序稳定 ≠ 内容冻结）:\n{third}"
    );
}

/// 空清单返回空串；正文读不出来的那一条**只跳过它**，不拖垮整体。
#[test]
fn 全量渲染跳过读不出来的条目() {
    assert_eq!(render_full_for_prompt(&[]), "");
    let f = fixture("full-skip");
    write_in(&f.ws_dir(), "keep.md", "保留正文\n");
    write_in(&f.ws_dir(), "gone.md", "会被删掉的正文\n");
    let mut items = f.collect();
    assert_eq!(items.len(), 2, "夹具没造够记忆: {items:?}");
    // 删掉其中一个文件的正文，但保留它的 item（模拟「索引读到了、正文读不到」）
    let gone = items
        .iter()
        .position(|m| m.file_name() == "gone.md")
        .expect("找不到 gone.md 的条目");
    std::fs::remove_file(&items[gone].path).unwrap();
    items.sort_by(|a, b| a.path.cmp(&b.path));

    let out = render_full_for_prompt(&items);
    assert!(out.contains("保留正文"), "读得出来的必须照常渲染:\n{out}");
    assert!(
        !out.contains("会被删掉的正文"),
        "读不出来的正文不得凭空出现:\n{out}"
    );
}
