//! `rules::host` 的判定口径测试：前缀划界 / 先删后写 / 用户文件不受影响 / 规则系统按普通规则载入。
//!
//! 这一组都**不碰**真实数据目录：`pin_data_dir_at` 把 `CODER_DATA_DIR` 指向临时目录，
//! 而 `rules_dir()` 是 `data_dir()/rules`——于是测试里释放的规则不会漏到用户机器上。
//!
//! 与旧的 `internal_docs` 测试相比，这里多一条**载荷形状**断言（释放出来的每份文件都必须
//! 能被规则系统解析出 `description`）：那正是「并入规则系统」这件事的判据——两份文件能落盘
//! 却解析不出介绍行，模型就永远不知道该读它。

use super::*;
use crate::test_support::fresh_temp_dir;

/// 释放：`coder-*` 落盘、**用户规则一个字节都不动**、返回值是写出的文件名。
///
/// 反向对照：把 [`clear_host_rules`] 里的 `is_host_rule` 条件去掉（无差别删），
/// 本用例的「用户规则仍在」断言即红——那是把用户资产当垃圾清的缺陷。
#[test]
fn 释放只覆盖宿主规则且不动用户规则() {
    let data = fresh_temp_dir("host-rules-release");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let dir = crate::paths::rules_dir();
    std::fs::create_dir_all(&dir).unwrap();

    // 用户自己的两份规则（一份 .md、一份非 md）
    let mine = dir.join("我的规则.md");
    std::fs::write(&mine, "用户规则，不许动\n").unwrap();
    let mine_txt = dir.join("todo.txt");
    std::fs::write(&mine_txt, "等等\n").unwrap();

    let written = release().expect("释放应成功");
    assert!(
        written.iter().any(|n| n == "coder-delivery.md"),
        "{written:?}"
    );
    assert!(
        written.iter().any(|n| n == "coder-tool-usage.md"),
        "交付与工具两个载体都必须释放: {written:?}"
    );
    assert!(
        written.iter().all(|n| is_host_rule(n)),
        "只应写出宿主规则: {written:?}"
    );

    // 宿主规则真的落盘，且首部是 frontmatter（与普通规则同一形态）
    let idx = std::fs::read_to_string(dir.join("coder-delivery.md")).unwrap();
    assert!(idx.starts_with("---"), "首部必须是 frontmatter: {idx}");
    assert!(
        idx.contains("description:"),
        "首部必须带 description（介绍行从它来）: {idx}"
    );

    // 用户规则原样
    assert_eq!(
        std::fs::read_to_string(&mine).unwrap(),
        "用户规则，不许动\n",
        "用户规则不得被改写"
    );
    assert_eq!(std::fs::read_to_string(&mine_txt).unwrap(), "等等\n");
}

/// 第二次释放必须**覆盖**宿主规则（与预设播种的「已存在一字不动」相反）。
///
/// 反向对照：把 `write_atomic_bytes` 换成「已存在就 return」，本用例即红。
#[test]
fn 重复释放覆盖宿主规则() {
    let data = fresh_temp_dir("host-rules-overwrite");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    release().unwrap();

    let path = crate::paths::rules_dir().join("coder-tool-usage.md");
    std::fs::write(&path, "---\ndescription: 被改坏了\n---\n旧内容\n").unwrap();
    release().unwrap();

    let now = std::fs::read_to_string(&path).unwrap();
    assert!(
        !now.contains("被改坏了"),
        "宿主规则必须被整份覆盖回内嵌版本: {now}"
    );
}

/// 内嵌清单里已删的旧 `coder-*` 要被清掉；不带前缀的文件绝不删。
///
/// 启动同步是**先删后写**：即使这份旧文件还在内嵌清单里，也会先被删再按新内容写回。
/// 反向对照：去掉 `clear_host_rules` 调用 → `coder-已废弃.md` 仍在 → 本用例红；
/// 去掉 `is_host_rule` 判断 → `stale-user.md` 被删 → 本用例也红。
#[test]
fn 清理只针对宿主前缀() {
    let data = fresh_temp_dir("host-rules-sweep");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let dir = crate::paths::rules_dir();
    std::fs::create_dir_all(&dir).unwrap();

    let stale_host = dir.join("coder-已废弃.md");
    std::fs::write(&stale_host, "旧版本留下的\n").unwrap();
    let stale_user = dir.join("stale-user.md");
    std::fs::write(&stale_user, "用户的旧规则\n").unwrap();

    release().unwrap();

    assert!(!stale_host.exists(), "内嵌清单里没有的宿主规则应被清掉");
    assert!(stale_user.exists(), "用户规则永不被清理");
}

/// 前缀判据**只**看 `coder-`（大小写敏感、不看目录）。
#[test]
fn 前缀判据只看coder前缀() {
    assert!(is_host_rule("coder-delivery.md"));
    assert!(!is_host_rule("my-coder-note.md"), "前缀在中间不算");
    assert!(!is_host_rule("CODER-CONFIG.md"), "大小写敏感");
    assert!(!is_host_rule("coderX.md"), "必须带连字符");
}

/// **载荷形状**：释放出来的每一份都必须能被规则系统解析成一个带 `description` 的规则。
///
/// 两条断言各守一半：
///
/// - **条数**（`written.len() >= 4`）：`common` 的 `#[folder = "build-in-rules"]` 是
///   **编译期内嵌**——新增一份 md 不会触发 `common` 重编，旧 rlib 里只有旧清单，于是落盘
///   少几份，而现象是「宿主说明凭空消失」。反向对照：新增一份 md 后只跑 `cargo test -p app`
///   （不重编 common）→ 本断言红并点名实际条数。
/// - **description**（逐份解析）：内嵌目录里混进一份没写 frontmatter、或写了但 `description`
///   为空的文件，那份说明就既不在 system 里、也不在介绍行里——**静默消失**，而落盘与清理
///   都一切正常。反向对照：删掉任一份 `build-in-rules/*.md` 首部的 `description` → 本断言
///   红并点名该文件。
#[test]
fn 释放出的每份宿主规则都有description() {
    let data = fresh_temp_dir("host-rules-payload");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let written = release().unwrap();
    // 下限只防「内嵌清单整个没重编」，不每次新增规则都跟着调：
    // 2026-11-29 移植指令时拆出五份，清单从 5 份变成 10 份。
    assert!(
        written.len() >= 8,
        "只释放出 {} 份宿主规则（{}）——`common` 的内嵌清单是编译期快照，\
         新增 md 后必须重编它（`touch crates/common/src/lib.rs` 或 `cargo test --workspace`）",
        written.len(),
        written.join("、")
    );

    let dir = crate::paths::rules_dir();
    let rules = crate::rules::collect(data.to_string_lossy().as_ref());
    let mut missing: Vec<String> = Vec::new();
    for name in &written {
        let Some(rule) = rules.iter().find(|r| r.source.ends_with(name.as_str())) else {
            missing.push(format!("{name}（规则系统没收到）"));
            continue;
        };
        if rule.description.trim().is_empty() {
            missing.push(format!("{name}（description 为空）"));
        }
    }
    assert!(
        missing.is_empty(),
        "这些宿主规则无法作为规则被载入（首部必须有 description）：{}",
        missing.join("、")
    );
    // 落盘的文件名与规则名一致（`name` 缺省取文件名去扩展名）
    assert!(
        dir.join("coder-delivery.md").is_file() && dir.join("coder-tool-usage.md").is_file(),
        "交付规则与工具使用两个载体都必须落盘（{}）",
        dir.display()
    );
}
