//! `memory` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。
//!
//! 每个用例都把 `CODER_DATA_DIR` 指到临时目录：全局层就在那底下，否则用例会读到**本机真实**
//! 的 `<数据目录>/memory/`——测试结果取决于这台机器上攒了多少记忆，是典型的「单跑绿、全量红」。
//! 取锁顺序按 [`crate::paths::EnvGuard`] 的文档：**先拿锁，再改环境变量**。

use super::*;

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

/// 只收顶层的 `*.md` / `*.txt`：子目录（如 `archive/`）、隐藏文件、其它扩展名都不入索引。
#[test]
fn 只收顶层md与txt并跳过子目录与隐藏文件() {
    let f = fixture("filter");
    write_in(&f.ws_dir(), "keep.md", "要收的。\n");
    write_in(&f.ws_dir(), "notes.txt", "也要收的。\n");
    write_in(&f.ws_dir(), ".hidden.md", "隐藏文件不收。\n");
    write_in(&f.ws_dir(), "image.png", "扩展名不对。\n");
    let archive = f.ws_dir().join("archive");
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::write(archive.join("old.md"), "子目录不收。\n").unwrap();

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
/// 反向对照：把 `first_paragraph` 换成返回 `body` 全文，`摘要不得含正文第二段` 即红。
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
    assert!(
        !m.summary.contains("第二段"),
        "摘要不得跨空行（否则就是把正文塞进索引）: {}",
        m.summary
    );
    // 渲染层：简介与开头同行，正文标记不出现
    let out = render_for_prompt(std::slice::from_ref(m));
    assert!(out.contains("一句简介 — 首段第一行"), "{out}");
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
