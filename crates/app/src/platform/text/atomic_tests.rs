//! 原子写的验收：内容完整落盘，且不残留临时文件。

use super::*;

/// 写入后内容完整，且不残留临时文件。
#[test]
fn 原子写覆盖且不留临时文件() {
    let dir = std::env::temp_dir().join("coder-test-write-atomic");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("cfg.json");

    write_atomic(&f, "{\"a\":1}").unwrap();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\"a\":1}");
    // 覆盖写：旧内容不得残留
    write_atomic(&f, "{\"b\":2}").unwrap();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\"b\":2}");
    // 仅剩目标文件，临时文件已被 rename 消费
    let entries: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["cfg.json".to_string()], "不应残留临时文件");

    let _ = std::fs::remove_dir_all(&dir);
}

/// rename 失败时必须清理临时文件（sync / async 两条路径一致）。
/// 制造失败：目标路径是一个已存在的目录 → 用文件 rename 覆盖目录会失败。
#[test]
fn 原子写_rename失败不留临时文件() {
    let dir = std::env::temp_dir().join("coder-test-write-atomic-fail");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 目标：名为 out.txt 的**目录**（文件 rename 到目录路径会失败）
    let target = dir.join("out.txt");
    std::fs::create_dir_all(&target).unwrap();

    let r = write_atomic(&target, "data");
    assert!(r.is_err(), "覆盖目录应失败");
    // 目录本身仍在
    assert!(target.is_dir());
    // 目录内没有任何 .tmp 残留（失败路径已清理）
    let mut leftovers = 0;
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.ends_with(".tmp") {
            leftovers += 1;
        }
    }
    assert_eq!(leftovers, 0, "失败后不得残留 .tmp");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 临时文件名必须追加式（不替换扩展名）：同名不同扩展名不得争用同一 tmp。
#[test]
fn 临时名不替换扩展名() {
    let a = temp_sibling(std::path::Path::new(r"D:\x\cfg.json"));
    let b = temp_sibling(std::path::Path::new(r"D:\x\cfg.toml"));
    assert_ne!(a, b, "不同扩展名的同名文件不得共用同一临时文件");
    let sa = a.to_string_lossy();
    assert!(sa.contains("cfg.json"), "临时名应保留原名: {sa}");
    assert!(sa.ends_with(".tmp"), "临时名应以 .tmp 结尾: {sa}");
    // 两次调用唯一（并发安全）
    assert_ne!(
        temp_sibling(std::path::Path::new(r"D:\x\f")),
        temp_sibling(std::path::Path::new(r"D:\x\f"))
    );
}

/// 原子写写到符号链接路径时必须写最终目标，不得把链接替换成普通文件。
///
/// 反向对照：把 `write_atomic` / `write_atomic_async` 改回直接写 `path` →
/// 链接变成普通文件、真实目标仍是旧内容，本用例红。
#[tokio::test]
async fn 原子写不替换符号链接而是写目标() {
    let dir = std::env::temp_dir().join(format!("coder-test-atomic-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("real.txt");
    let link = dir.join("link.txt");
    std::fs::write(&target, "old").unwrap();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&target, &link).is_ok();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, &link).is_ok();
    if !made {
        // Windows 无创建符号链接权限时跳过（不把环境限制算成代码失败）。
        eprintln!("跳过：当前账户无法创建符号链接");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    write_atomic(&link, "sync-new").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "sync-new");
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "同步原子写不得替换链接本身"
    );

    write_atomic_async(&link, b"async-new").await.unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "async-new");
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "异步原子写不得替换链接本身"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 异步原子写：覆盖后内容完整，且不残留临时文件。
#[tokio::test]
async fn 异步原子写覆盖且不留临时文件() {
    let dir = std::env::temp_dir().join("coder-test-write-atomic-async");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.rs");

    write_atomic_async(&f, b"fn main() {}").await.unwrap();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn main() {}");
    write_atomic_async(&f, b"fn main() { 2 }").await.unwrap();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn main() { 2 }");
    let entries: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["a.rs".to_string()], "不应残留临时文件");
    let _ = std::fs::remove_dir_all(&dir);
}
