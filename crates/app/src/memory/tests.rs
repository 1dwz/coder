//! `memory` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。
//!
//! 每个用例都把 `CODER_DATA_DIR` 指到临时目录：全局层就在那底下，否则用例会读到**本机真实**
//! 的 `<数据目录>/memory/`——测试结果取决于这台机器上攒了多少记忆，是典型的「单跑绿、全量红」。
//! 取锁顺序按 [`crate::paths::EnvGuard`] 的文档：**先拿锁，再改环境变量**。

use super::*;

/// 三层记忆的固定装置：工作区、模式容器、数据目录各建好，环境变量已指向临时数据目录。
struct Fixture {
    /// 工作区根（已建立）。
    ws: String,
    /// 模式定义文件 `<容器>/mode.md`（容器由它推出）。
    mode_file: PathBuf,
    /// 临时数据目录（全局层在 `<它>/memory/`）。
    data: PathBuf,
    /// 钉住 `CODER_DATA_DIR` 的守卫：Drop 时还原（panic 展开时也会跑）。
    _pin: crate::paths::EnvGuard,
}

/// 建立三层目录并隔离 `CODER_DATA_DIR`。
fn fixture(tag: &str) -> Fixture {
    let base = crate::test_support::fresh_temp_dir(&format!("memory-{tag}"));
    let ws = base.join("ws");
    let container = base.join("modes").join("demo");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&container).unwrap();
    let mode_file = container.join("mode.md");
    std::fs::write(&mode_file, "---\ndescription: 测试模式\n---\n正文\n").unwrap();

    // 钉住数据目录：全局层就在它底下，否则用例会读到**本机真实**的 `<数据目录>/memory/`，
    // 结果取决于这台机器上攒了多少记忆。
    let pin = crate::test_support::pin_data_dir(&format!("memory-{tag}"));
    let data = crate::paths::data_dir();
    Fixture {
        ws: ws.to_string_lossy().into_owned(),
        mode_file,
        data,
        _pin: pin,
    }
}

impl Fixture {
    /// 模式层目录（容器内 `.coder/memory/`）。
    fn mode_dir(&self) -> PathBuf {
        self.mode_file.parent().unwrap().join(MEMORY_REL)
    }

    /// 工作区层目录。
    fn ws_dir(&self) -> PathBuf {
        Path::new(&self.ws).join(MEMORY_REL)
    }

    /// 全局层目录。
    fn global_dir(&self) -> PathBuf {
        self.data.join("memory")
    }

    /// 收集三层（模式定义在场）。
    fn collect(&self) -> Vec<MemoryItem> {
        collect(&self.ws, Some(self.mode_file.as_path()))
    }
}

/// 在某层目录下写一条记忆。
fn write_in(dir: &Path, file: &str, content: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(file), content).unwrap();
}

/// 三层按「模式 > 工作区 > 全局」收集；同名条目只在最具体的那一层出现。
#[test]
fn 三层按优先级收集且同名只在最具体层() {
    let f = fixture("layers");
    write_in(&f.mode_dir(), "shared.md", "模式层的版本。\n");
    write_in(&f.ws_dir(), "shared.md", "工作区层的版本。\n");
    write_in(&f.global_dir(), "shared.md", "全局层的版本。\n");
    write_in(&f.mode_dir(), "only-mode.md", "只在模式层。\n");
    write_in(&f.ws_dir(), "only-ws.md", "只在工作区层。\n");
    write_in(&f.global_dir(), "only-global.md", "只在全局层。\n");

    let items = f.collect();
    let by = |n: &str| {
        items
            .iter()
            .find(|m| m.name == n)
            .unwrap_or_else(|| panic!("缺 {n}"))
    };

    assert_eq!(
        by("shared").layer,
        MemoryLayer::Mode,
        "同名时最具体的那层胜出"
    );
    assert_eq!(
        items.iter().filter(|m| m.name == "shared").count(),
        1,
        "同名只留一条"
    );
    assert_eq!(by("only-mode").layer, MemoryLayer::Mode);
    assert_eq!(by("only-ws").layer, MemoryLayer::Workspace);
    assert_eq!(by("only-global").layer, MemoryLayer::Global);
    assert_eq!(items.len(), 4, "三层共 6 个文件，去重后 4 条: {items:?}");
}

/// 模式层目录由**定义文件的父目录**推出（与模式专属技能同一口径）；
/// 没有定义文件（内置模式）时模式层不存在。
#[test]
fn 模式层目录由定义文件父目录推出() {
    let f = fixture("mode-dir");
    write_in(&f.mode_dir(), "note.md", "容器内的记忆。\n");

    assert_eq!(
        f.collect().len(),
        1,
        "模式层的记忆必须被收到（落点=容器内 .coder/memory/）"
    );
    assert!(
        collect(&f.ws, None).is_empty(),
        "无定义文件（内置模式）时模式层不存在"
    );

    // 三层都缺席时是空清单（不是错误）
    let empty_base = crate::test_support::fresh_temp_dir("memory-empty");
    assert!(collect(&empty_base.to_string_lossy(), None).is_empty());
}

/// 只收顶层的 `*.md` / `*.txt`：子目录（如 `archive/`）、隐藏文件、其它扩展名都不入索引。
///
/// 顺带钉住**同层同名只留一条**：名称取文件名去扩展名，因此 `keep.md` 与 `keep.txt` 同名；
/// 排序后先出现的那份胜出（确定性，不随文件系统枚举顺序抖动）。
#[test]
fn 只收顶层md与txt并跳过子目录与隐藏文件() {
    let f = fixture("filter");
    write_in(&f.ws_dir(), "keep.md", "要收的。\n");
    write_in(&f.ws_dir(), "notes.txt", "也要收的。\n");
    write_in(&f.ws_dir(), "skip.png", "不是记忆。\n");
    write_in(&f.ws_dir(), ".hidden.md", "隐藏文件不收。\n");
    write_in(&f.ws_dir().join("archive"), "old.md", "归档不收。\n");
    // 同层同名（扩展名不同、名字相同）只留排序在前的那份
    write_in(&f.ws_dir(), "keep.txt", "与 keep.md 同名，应被去重丢弃。\n");

    let names: Vec<String> = f.collect().into_iter().map(|m| m.name).collect();
    assert_eq!(names, vec!["keep".to_string(), "notes".to_string()]);
}

/// 渲染产物只有**介绍行**：名称、描述、路径在场，正文一个字都不在场。
///
/// 反向对照（已实测会红）：把 `render_for_prompt` 里那行 `- 名: 描述（路径）` 换成正文，
/// 正文标记断言即红；把整段渲染去掉，名称与路径断言即红。
///
/// **路径按层分组**（2026-10-20 改，理由见 `render_for_prompt` 的文档）：每层给一次目录，
/// 条目只写相对文件名。因此这里断言的判据从「每行含完整路径」改成
/// **「组头的目录 + 条目里的相对名」拼回来必须真的存在**——只断言字形会漏掉「拼错目录」
/// 这种让模型读不到任何文件的缺陷。
#[test]
fn 渲染只给介绍行正文按需读取() {
    let f = fixture("render");
    write_in(
        &f.ws_dir(),
        "facts.md",
        "---\nname: 事实集\ndescription: 这台机器的既有结论\n---\n正文标记-不应进提示词。\n",
    );

    let out = render_for_prompt(&f.collect());
    assert!(out.starts_with("## 记忆库"), "{out}");
    // ① 条目只有相对文件名，不再每条重复绝对路径
    assert!(
        out.contains("- 事实集: 这台机器的既有结论（facts.md）"),
        "{out}"
    );
    // ② 组头给了该层目录
    let dir_line = out
        .lines()
        .find(|l| l.starts_with("### 工作区（"))
        .unwrap_or_else(|| panic!("缺少层目录行: {out}"));
    let dir = dir_line
        .trim_start_matches("### 工作区（")
        .trim_end_matches('）');
    assert!(dir.ends_with(".coder/memory"), "层目录应是记忆目录: {dir}");
    // ③ **拼回来的路径必须真的可读**（这是本用例强度所在：只比字形会放过拼错的目录）
    let joined = std::path::Path::new(dir).join("facts.md");
    assert!(
        joined.is_file(),
        "组头目录 + 条目名 拼出的路径必须真实存在: {}",
        joined.display()
    );
    assert!(
        !out.contains("正文标记-不应进提示词"),
        "正文不得进提示词: {out}"
    );
    assert!(out.contains("read_file"), "必须给出读取做法: {out}");
    assert!(
        out.contains("模式 > 工作区 > 全局"),
        "必须写明层级优先级: {out}"
    );

    // 空清单不产生空段
    assert_eq!(render_for_prompt(&[]), "");
}

/// frontmatter 的 `name` / `description` 生效；缺省回退文件名与正文首行；超长按上限截断。
#[test]
fn frontmatter与缺省回退() {
    let f = fixture("fm");
    write_in(
        &f.ws_dir(),
        "with-fm.md",
        "---\nname: 约定的名字\ndescription: 一行介绍\n---\n正文。\n",
    );
    write_in(&f.ws_dir(), "no-fm.md", "首行就是介绍。\n第二行是正文。\n");

    let items = f.collect();
    let with_fm = items
        .iter()
        .find(|m| m.name == "约定的名字")
        .expect("frontmatter name 生效");
    assert_eq!(with_fm.description, "一行介绍");

    let no_fm = items
        .iter()
        .find(|m| m.name == "no-fm")
        .expect("缺省 name 用文件名");
    assert_eq!(no_fm.description, "首行就是介绍。");

    // 超长按上限截断（UTF-8 安全），不整条丢弃
    let long_name = "名".repeat(MAX_MEMORY_NAME_CHARS + 20);
    write_in(
        &f.ws_dir(),
        "long.md",
        &format!("---\nname: {long_name}\n---\n正文。\n"),
    );
    let long = f
        .collect()
        .into_iter()
        .find(|m| m.name.starts_with('名'))
        .expect("超长名称仍应入选");
    assert!(
        long.name.chars().count() <= MAX_MEMORY_NAME_CHARS,
        "{}",
        long.name
    );
    assert!(long.name.ends_with('…'), "截断要带省略号: {}", long.name);
}

/// 条数上限生效：超出的整条丢弃（不是截断正文），且不 panic。
#[test]
fn 条数上限生效() {
    let f = fixture("cap");
    for i in 0..(MAX_MEMORY_ITEMS + 5) {
        write_in(&f.ws_dir(), &format!("m-{i:03}.md"), "正文。\n");
    }
    assert_eq!(f.collect().len(), MAX_MEMORY_ITEMS);
}

/// GBK 编码的记忆必须正确转码：不得经 `from_utf8_lossy` 变成 U+FFFD 乱码后写进提示词。
/// （与规则的 `gbk_rule_decoded_not_mojibake` 同一退路，记忆是后加的第二处注入来源。）
#[test]
fn gbk编码的记忆不被静默损坏() {
    let f = fixture("gbk");
    let gbk: Vec<u8> = vec![
        0xD7, 0xDC, 0xCA, 0xC7, 0xD3, 0xC3, 0xD6, 0xD0, 0xCE, 0xC4, 0xD7, 0xA2, 0xCA, 0xCD,
    ];
    std::fs::create_dir_all(f.ws_dir()).unwrap();
    std::fs::write(f.ws_dir().join("gbk.txt"), &gbk).unwrap();

    let items = f.collect();
    assert_eq!(items.len(), 1, "GBK 记忆应被载入");
    assert_eq!(items[0].description, "总是用中文注释");
    assert!(
        !items[0].description.contains('\u{FFFD}'),
        "不得含 U+FFFD 乱码: {:?}",
        items[0].description
    );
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

    // cwd 为空：不收工作区层（否则 `Path::new(\"\").join(...)` 会变成进程 cwd 下的相对路径）
    assert!(collect("   ", Some(f.mode_file.as_path())).is_empty());
}
