//! `tools::spill` 的单元测试：落盘本身、文件名净化、回收边界。
//!
//! # 为什么每条用例用自己的临时目录（2026-12 修复）
//!
//! 旧写法用 `env::set_var("CODER_TOOL_OUTPUT_DIR", <进程级测试目录>)` + 全局 `Mutex`，
//! 并假设「其它模块不读这个变量」。这个假设是错的，实测让 `check.ps1` 在干净 HEAD 上红：
//!
//! - `tools::limit` 的并行用例经 `spill::write_full` → `spill::dir()` 也读这个进程变量；
//! - 本模块每条用例开始都 `remove_dir_all` 这个目录，恰好落在这个窗口里的 `write_full`
//!   写失败返回 `None`，症状是 `tools::limit::tests::两种体积口径对同一正文判决不同`
//!   的 `json.stored.is_some()` 断言随机失败；
//! - 进程变量在测试结束后仍残留，污染整个进程；`cleanup_tool_outputs(Duration::ZERO)`
//!   也会清掉同目录里其它并行用例的产物。
//!
//! 现在生产代码不读任何测试专用环境变量：写入与清理抽成带显式目录参数的
//! `write_full_in` / `cleanup_in`，每条用例只在自己独占的临时子目录上调用它们，
//! 不碰共享目录，也不写/不清理用户真实的 `%TEMP%\coder-tool-output`；临时目录由
//! [`TempDir`] 的 `Drop` 自行清理。路径判据（`is_reclaimable`、`dir()` 与
//! `exec::spill_dir()` 的分开）只比较路径字符串，不往真实落盘目录写文件。

use super::*;

/// 单条用例独占的临时落盘目录：建在系统临时目录下，`Drop` 时整棵删掉。
///
/// 目录名带「进程 id + 进程内单调序号」：同进程并发用例、并行启动的多份测试二进制
/// 互不共用目录。不设进程级环境变量，也不需要跨用例的串行锁。
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "coder-tool-output-test-{}-{seq:04}",
            std::process::id()
        ));
        // 上次异常退出可能留下同名目录：先清掉再建，保证本用例只看见自己的文件。
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("建隔离落盘目录");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn 落盘后按路径能读回完整原文() {
    let iso = TempDir::new();
    let body = "第一行\n".repeat(4000);
    let p = write_full_in(iso.path(), &body, "mcp__probe__huge").expect("落盘应成功");
    assert_eq!(
        Path::new(&p).parent(),
        Some(iso.path()),
        "落盘必须写进调用方给的目录: {p}"
    );
    let back = std::fs::read_to_string(&p).expect("落盘文件必须可读");
    assert_eq!(back, body, "落盘的必须是完整原文（不是被摘要后的那份）");
    assert!(
        p.contains("mcp__probe__huge"),
        "文件名要能看出是哪个工具的结果: {p}"
    );
}

#[test]
fn 同名工具并发落盘不互相覆盖() {
    let iso = TempDir::new();
    // 同一毫秒内的两次落盘必须落到两个文件：否则后一个会把前一个覆盖掉，
    // 而模型手里还拿着前一个的路径（读到的是别人的内容）。
    let a = write_full_in(iso.path(), "A", "t").expect("落盘 A");
    let b = write_full_in(iso.path(), "B", "t").expect("落盘 B");
    assert_ne!(a, b, "两次落盘不得落到同一个文件");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "B");
}

#[test]
fn 工具名里的路径字符被净化() {
    // 纯函数，不碰目录。
    for name in ["mcp__x__y", "a/b:c", "..\\..\\etc", "流程/工具"] {
        let stem = safe_stem(name);
        assert!(
            stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "净化后只允许 ASCII 字母数字与下划线: {stem}"
        );
        assert!(!stem.is_empty());
    }
    assert_eq!(
        safe_stem(""),
        "tool",
        "空名字要有兜底，不能生成 `tool--0001-.txt`"
    );
}

#[test]
fn 回收只删过期的落盘文件() {
    let iso = TempDir::new();
    // 新鲜文件：不得被删
    let fresh = PathBuf::from(write_full_in(iso.path(), "fresh", "probe").expect("落盘"));
    // 过期样本：名字符合 tool-* 判据
    let old = iso.path().join("tool-1-0001-probe.txt");
    std::fs::write(&old, "old").expect("写过期样本");

    // ① cutoff 在过去 → 一个都不过期
    let past = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(3600))
        .unwrap();
    let n = crate::platform::tempfiles::purge_matching_in(
        iso.path(),
        past,
        crate::platform::tempfiles::is_tool_output_file,
    );
    assert_eq!(n, 0, "未过期的不得被删");
    assert!(fresh.exists(), "未过期的不得被删");
    assert!(old.exists(), "未过期的不得被删");

    // ② cutoff 在未来 → 两者都算过期（名字判据正确才都能删到）
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let n = crate::platform::tempfiles::purge_matching_in(
        iso.path(),
        future,
        crate::platform::tempfiles::is_tool_output_file,
    );
    assert!(n >= 1, "过期的落盘文件必须被回收（实际回收 {n} 个）");
    assert!(!old.exists(), "过期文件不得残留");
    assert!(!fresh.exists(), "cutoff 在未来时它也算过期");

    // ③ 生产清理入口的显式目录版 `cleanup_in`：只删自己目录里的 tool-*，同目录其它文件不得被删
    let fresh2 = PathBuf::from(write_full_in(iso.path(), "fresh2", "probe").expect("落盘"));
    let other = iso.path().join("notes.txt");
    std::fs::write(&other, "keep").unwrap();
    // 让 mtime 严格早于 cleanup_in 里的 `SystemTime::now()`（有些时钟粒度粗到十几毫秒）。
    std::thread::sleep(std::time::Duration::from_millis(30));
    let n = cleanup_in(iso.path(), std::time::Duration::from_secs(0));
    assert_eq!(n, 1, "只应删掉刚写的 tool-* 文件（实际回收 {n} 个）");
    assert!(!fresh2.exists(), "tool-* 文件在 cutoff=现在 时必须被回收");
    assert!(other.exists(), "非 tool-* 的文件不得被回收");
}

/// 落盘目录与命令输出落盘目录**必须不同**：两者的生产者、语义、回收判据都不同。
#[test]
fn 落盘目录与命令输出目录分开() {
    // 纯路径比较：不写任何真实目录。
    assert_eq!(
        dir(),
        std::env::temp_dir().join("coder-tool-output"),
        "落盘目录固定为 %TEMP%\\coder-tool-output（不读测试专用环境变量）"
    );
    assert_ne!(dir(), crate::tools::exec::spill_dir());
    assert!(
        dir().to_string_lossy().contains("coder-tool-output"),
        "落盘目录应含 coder-tool-output，实际 {:?}",
        dir()
    );
}

/// **同源判据**：`stored` 指向的文件必须真的会被某条回收认领。
///
/// 反向对照（必须能红的两条，都不是「改目录名」那种）：
/// - 把 `is_reclaimable` 里的目录比较去掉（只比文件名前缀）→ 兄弟目录/异地路径被误判，
///   `!is_reclaimable(..)` 三条断言变红；
/// - 把两类的文件名判据对调（`tool-` ↔ `out-`）→ 首两条断言变红。
///
/// **改 `spill::dir()` 里的目录名不会让它红**：写与查用的是同一个函数，天然同源。
/// 这条断言守的正是「两者必须继续共用同一个函数」——一旦有人给回收另抄一份
/// 目录常量，这里就会红。路径字符串按 `write_full_in` 的命名形态拼出，不往真实
/// 落盘目录写文件（写读落盘由上面用 [`TempDir`] 的用例覆盖）。
#[test]
fn 落盘路径可被回收判据认领() {
    let p = dir().join("tool-1700000000000-0001-mcp__probe__x.txt");
    assert!(
        is_reclaimable(&p.to_string_lossy()),
        "工具结果落盘路径必须能被 cleanup_tool_outputs 认领: {p:?}"
    );

    // 命令输出落盘那一类同样要成立（它由 `exec::cleanup_spill_dir` 回收）。
    let shell = crate::tools::exec::spill_dir().join("out-1-0001.txt");
    assert!(
        is_reclaimable(&shell.to_string_lossy()),
        "命令输出落盘路径必须能被 cleanup_spill_dir 认领: {shell:?}"
    );

    // 错位必须被判死：目录对、前缀不对 / 前缀对、目录不对，都不算可回收。
    let wrong_prefix = dir().join("dump-1-0001.txt");
    assert!(
        !is_reclaimable(&wrong_prefix.to_string_lossy()),
        "前缀不匹配不得被认领（那就是永不回收）"
    );
    let wrong_dir = Path::new("C:/somewhere/out-1-0001.txt");
    assert!(
        !is_reclaimable(&wrong_dir.to_string_lossy()),
        "目录不匹配不得被认领"
    );
    let sibling = dir()
        .with_file_name("coder-tool-output-evil")
        .join("tool-1.txt");
    assert!(
        !is_reclaimable(&sibling.to_string_lossy()),
        "名字相近的兄弟目录不得被误认（路径必须按分段比较）"
    );
}
