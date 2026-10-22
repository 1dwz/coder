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
