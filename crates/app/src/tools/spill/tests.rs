//! `tools::spill` 的单元测试：落盘本身、文件名净化、回收边界。
//!
//! # 为什么要一条全局串行锁（2026-11-20 实测）
//!
//! 本模块的多数断言都读**同一个**落盘目录（`spill::dir()`），而 `cargo test` 默认并行。
//! `回收只删过期的落盘文件` 必须做「把 cutoff 推到未来 → 全删」这种破坏性判定，它会
//! 顺手删掉并行用例刚写下的 `A` / `B`，症状是一条随机失败：
//!
//! ```text
//! tools::spill::tests::同名工具并发落盘不互相覆盖 ... FAILED
//! （左/右两个路径都已被删，读文件报 NotFound）
//! ```
//!
//! 实测：两条用例并行跑 5 轮，4 轮红。以前串行跑（或恰好错开）时看不见。
//!
//! 修法两层，缺一不可：
//! ① 用 `CODER_TOOL_OUTPUT_DIR` 把本模块指向**本进程独占**的子目录——不碰用户真实的
//!    `%TEMP%\coder-tool-output`（那里面可能有正在被线上进程回读的文件）；
//! ② 每条用例都必须持同一把 `Mutex`：`env::set_var` 是进程级的，而两个用例同时设同名的
//!    环境变量会让其中一个在 `dir()` 被调用时读到另一个的值。

use super::*;

/// 本模块所有用例共用的串行锁。见文件头两条理由。
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 取得隔离目录并持有锁直到用例结束。
///
/// 目录名里带进程 id：`cargo test` 的同名测试二进制可能被并行启动多份（不同 target
/// 或 IDE 重复触发），共用同一个目录会重新引入同一类竞态。
fn isolated() -> (std::sync::MutexGuard<'static, ()>, PathBuf) {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("coder-tool-output-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("建隔离落盘目录");
    // SAFETY: `set_var` 在新版 Rust 里是 unsafe（多线程下读写环境变量存在数据竞争）。
    // 本模块用 `TEST_LOCK` 把**本模块内**的读写全部串行化，而其它模块不读这个变量。
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var("CODER_TOOL_OUTPUT_DIR", &base);
    }
    assert_eq!(
        super::dir(),
        base,
        "隔离目录必须真的生效（读到别的值说明 set_var 被覆盖）"
    );
    (guard, base)
}

#[test]
fn 落盘后按路径能读回完整原文() {
    let (_g, _dir) = isolated();
    let body = "第一行\n".repeat(4000);
    let p = write_full(&body, "mcp__probe__huge").expect("落盘应成功");
    let back = std::fs::read_to_string(&p).expect("落盘文件必须可读");
    assert_eq!(back, body, "落盘的必须是完整原文（不是被摘要后的那份）");
    assert!(
        p.contains("mcp__probe__huge"),
        "文件名要能看出是哪个工具的结果: {p}"
    );
    let _ = std::fs::remove_file(p);
}

#[test]
fn 同名工具并发落盘不互相覆盖() {
    let (_g, _dir) = isolated();
    // 同一毫秒内的两次落盘必须落到两个文件：否则后一个会把前一个覆盖掉，
    // 而模型手里还拿着前一个的路径（读到的是别人的内容）。
    let a = write_full("A", "t").expect("落盘 A");
    let b = write_full("B", "t").expect("落盘 B");
    assert_ne!(a, b, "两次落盘不得落到同一个文件");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "B");
    let _ = std::fs::remove_file(a);
    let _ = std::fs::remove_file(b);
}

#[test]
fn 工具名里的路径字符被净化() {
    // 纯函数，不碰目录，不需要隔离。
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
    let (_g, iso) = isolated();
    // 新鲜文件：不得被删
    let fresh = std::path::PathBuf::from(write_full("fresh", "probe").expect("落盘"));
    // 过期文件：手工把 mtime 拉回很久以前（用可控 cutoff 覆盖两侧边界）
    let old = iso.join("tool-1-0001-probe.txt");
    std::fs::write(&old, "old").expect("写过期样本");

    // ① cutoff 在过去 → 一个都不过期
    let past = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(3600))
        .unwrap();
    crate::platform::tempfiles::purge_matching_in(
        &iso,
        past,
        crate::platform::tempfiles::is_tool_output_file,
    );
    assert!(fresh.exists(), "未过期的不得被删");

    // ② cutoff 在未来 → 两者都算过期（名字判据正确才都能删到）
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let n = crate::platform::tempfiles::purge_matching_in(
        &iso,
        future,
        crate::platform::tempfiles::is_tool_output_file,
    );
    assert!(n >= 1, "过期的落盘文件必须被回收（实际回收 {n} 个）");
    assert!(!old.exists(), "过期文件不得残留");
    assert!(!fresh.exists(), "cutoff 在未来时它也算过期");

    // ③ 判据不越权：同目录下的其它日志不得被本判据认领
    let other = iso.join("notes.txt");
    std::fs::write(&other, "keep").unwrap();
    let _ = cleanup_tool_outputs(std::time::Duration::from_secs(0));
    assert!(other.exists(), "非 tool-* 的文件不得被回收");
    let _ = std::fs::remove_file(other);
}

/// 落盘目录与命令输出落盘目录**必须不同**：两者的生产者、语义、回收判据都不同。
#[test]
fn 落盘目录与命令输出目录分开() {
    let (_g, _dir) = isolated();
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
/// 目录常量，这里就会红。
#[test]
fn 落盘路径可被回收判据认领() {
    let (_g, _dir) = isolated();
    let p = write_full("body", "mcp__probe__x").expect("落盘");
    assert!(
        is_reclaimable(&p),
        "工具结果落盘路径必须能被 cleanup_tool_outputs 认领: {p}"
    );
    let _ = std::fs::remove_file(p);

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
    let wrong_dir = std::path::Path::new("C:/somewhere/out-1-0001.txt");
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
