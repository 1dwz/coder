//! `internal_docs` 的判定口径测试：前缀划界 / 覆盖幂等 / 清理旧文件 / 索引渲染。
//!
//! 这一组都**不碰**真实数据目录：`pin_data_dir_at` 把 `CODER_DATA_DIR` 指向临时目录，
//! 而 `docs_dir()` 是 `data_dir()/docs`——于是测试里释放的文档不会漏到用户机器上。

use super::*;
use crate::test_support::fresh_temp_dir;

/// frontmatter `description` 的取法：只认文件首部，正文里的同名键不算。
#[test]
fn 首部描述的取法() {
    assert_eq!(
        description_of("---\ndescription: 改规则时读。\n---\n\n# 标题\n"),
        "改规则时读。"
    );
    // 没有 frontmatter → 空串（不编一个描述出来）；旧的 `<!Hit:` 形态不再被识别
    assert_eq!(description_of("# 标题\ndescription: 正文里的不算\n"), "");
    assert_eq!(description_of("# 标题\n<!Hit: 旧格式不再算>\n"), "");
    assert_eq!(description_of(""), "");
    // 有 frontmatter 但没写 description → 空串
    assert_eq!(description_of("---\nname: x\n---\n正文\n"), "");
}

/// 释放：`coder-*` 落盘、**用户文档一个字节都不动**、返回值是写出的文件名。
///
/// 反向对照：把 [`sweep_stale`] 里的 `!is_host_doc(&name)` 条件去掉（无差别删），
/// 本用例的「用户文档仍在」断言即红——那是把用户资产当垃圾清的缺陷。
#[test]
fn 释放只覆盖宿主文档且不动用户文档() {
    let data = fresh_temp_dir("internal-docs-release");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let dir = crate::paths::docs_dir();
    std::fs::create_dir_all(&dir).unwrap();

    // 用户自己的两份文档（一份 .md、一份非 md）
    let mine = dir.join("my-notes.md");
    std::fs::write(&mine, "用户笔记，不许动\n").unwrap();
    let mine_txt = dir.join("todo.txt");
    std::fs::write(&mine_txt, "等等\n").unwrap();

    let written = release().expect("释放应成功");
    assert!(written.iter().any(|n| n == "coder-INDEX.md"), "{written:?}");
    assert!(
        written.iter().all(|n| is_host_doc(n)),
        "只应写出宿主文档: {written:?}"
    );

    // 宿主文档真的落盘，且首部是 frontmatter（与规则、记忆同一形态）
    let idx = std::fs::read_to_string(dir.join("coder-INDEX.md")).unwrap();
    assert!(idx.starts_with("---"), "首部必须是 frontmatter: {idx}");
    assert!(
        idx.contains("description:"),
        "首部必须带 description（索引行从它来）: {idx}"
    );

    // 用户文档原样
    assert_eq!(
        std::fs::read_to_string(&mine).unwrap(),
        "用户笔记，不许动\n",
        "用户文档不得被改写"
    );
    assert_eq!(std::fs::read_to_string(&mine_txt).unwrap(), "等等\n");
}

/// 第二次释放必须**覆盖**宿主文档（与预设播种的「已存在一字不动」相反）。
///
/// 反向对照：把 `write_atomic_bytes` 换成「已存在就 return」，本用例即红。
#[test]
fn 重复释放覆盖宿主文档() {
    let data = fresh_temp_dir("internal-docs-overwrite");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    release().unwrap();

    let path = crate::paths::docs_dir().join("coder-INDEX.md");
    std::fs::write(&path, "---\ndescription: 被改坏了\n---\n旧内容\n").unwrap();
    release().unwrap();

    let now = std::fs::read_to_string(&path).unwrap();
    assert!(
        !now.contains("被改坏了"),
        "宿主文档必须被整份覆盖回内嵌版本: {now}"
    );
}

/// 内嵌清单里已删的旧 `coder-*` 要被清掉；不带前缀的文件绝不删。
///
/// 反向对照：去掉 `is_host_doc` 判断 → `stale-user.md` 被删 → 本用例红。
#[test]
fn 清理只针对宿主前缀() {
    let data = fresh_temp_dir("internal-docs-sweep");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let dir = crate::paths::docs_dir();
    std::fs::create_dir_all(&dir).unwrap();

    let stale_host = dir.join("coder-已废弃.md");
    std::fs::write(&stale_host, "旧版本留下的\n").unwrap();
    let stale_user = dir.join("stale-user.md");
    std::fs::write(&stale_user, "用户的旧笔记\n").unwrap();

    release().unwrap();

    assert!(!stale_host.exists(), "内嵌清单里没有的宿主文档应被清掉");
    assert!(stale_user.exists(), "用户文档永不被清理");
}

/// 索引渲染：宿主文档在前、用户文档在后；体积一位小数；缺描述时如实标注。
#[test]
fn 索引渲染分两组且缺描述时如实标注() {
    let list = vec![
        DocEntry {
            name: "coder-A.md".into(),
            bytes: 614,
            desc: "改配置时读。".into(),
        },
        DocEntry {
            name: "my.md".into(),
            bytes: 1126,
            desc: String::new(),
        },
    ];
    let out = render_index(&list);
    let host_at = out.find("coder-A.md").expect("宿主文档应在场");
    let user_at = out.find("my.md").expect("用户文档应在场");
    assert!(host_at < user_at, "宿主文档必须排在用户文档之前: {out}");
    assert!(out.contains("0.6 KB"), "体积显示成一位小数 KB: {out}");
    assert!(out.contains("改配置时读。"), "{out}");
    assert!(
        out.contains("（无 description，按需自行判断）"),
        "缺描述时不得编造: {out}"
    );
}

/// 空清单渲染成空串（不产生空段）。
#[test]
fn 空清单一律渲染成空串() {
    assert_eq!(render_index(&[]), "");
}

/// 前缀判据**只**看 `coder-`（大小写敏感、不看目录）。
#[test]
fn 前缀判据只看coder前缀() {
    assert!(is_host_doc("coder-INDEX.md"));
    assert!(!is_host_doc("my-coder-note.md"), "前缀在中间不算");
    assert!(!is_host_doc("CODER-INDEX.md"), "大小写敏感");
    assert!(!is_host_doc("coderX.md"), "必须带连字符");
}
