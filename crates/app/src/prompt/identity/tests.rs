//! `identity` 的身份来源：会话角色与内置 Default。
//!
//! 反向对照（曾经的故障形态）：把 `.coder/system.md` / `.pi/system.md` 重新接回
//! [`load`] 的解析链 → 「工作区身份文件必须不再生效」那条用例即红。

use super::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    crate::test_support::fresh_temp_dir(&format!("identity-{tag}"))
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// 独立的库 + 钉住的数据目录：角色目录会从数据目录解析，不隔离就会读到本机真实的 `Agents/`。
fn db(tag: &str) -> (crate::platform::db::Db, crate::platform::paths::EnvGuard) {
    let guard = crate::test_support::pin_data_dir(&format!("identity-{tag}"));
    (crate::test_support::db(&format!("identity-{tag}")).0, guard)
}

#[test]
fn 无角色时使用内置coder() {
    let (db, _guard) = db("coder");
    let ws = tmp("coder");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(
        got.role.as_deref(),
        Some(crate::prompt::builtin::DEFAULT_ROLE),
        "没有角色时就是内置正文"
    );
    assert!(got.append.is_none());
    assert_eq!(
        role_source(&db, None).label(),
        format!("内置 {}", crate::prompt::roles::DEFAULT_NAME),
        "身份来源标签必须用同一个显示名，不得另写一份字面量"
    );
}

/// 工作区身份文件（两个路径都是）**不再生效**：写了也不读，更不得出现在来源里。
///
/// 反向对照：把 `read_role` 加回 `resolve_role` → 第一、二条断言即红。
#[test]
fn 工作区身份文件不再生效() {
    let (db, _guard) = db("gone");
    let ws = tmp("gone");
    write(&ws.join(".coder/system.md"), "旧的项目角色");
    write(&ws.join(".pi/system.md"), "旧的 PI 角色");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(
        got.role.as_deref(),
        Some(crate::prompt::builtin::DEFAULT_ROLE),
        "两个身份文件都已移除支持，存在也不得生效"
    );
    assert_eq!(
        role_source(&db, None).label(),
        format!("内置 {}", crate::prompt::roles::DEFAULT_NAME)
    );
}

#[test]
fn 追加文件仍然生效() {
    let (db, _guard) = db("append");
    let ws = tmp("append");
    write(&ws.join(APPEND_FILE), "追加正文");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.append.as_deref(), Some("追加正文"));
    assert_eq!(
        got.role.as_deref(),
        Some(crate::prompt::builtin::DEFAULT_ROLE),
        "追加段不得影响身份来源"
    );
}

#[test]
fn 空白与二进制追加文件按无处理() {
    let (_db, _guard) = db("empty");
    // 每个工作区**独立 tag**：`fresh_temp_dir` 只保证进程内唯一，两个断言单元共用一个 tag
    // 会在夹具里互相 `remove_dir_all` 对方的目录。
    let bin = [0u8, 159, 146, 150, 0];
    for (tag, content) in [("empty", Some("  \n\t ")), ("empty-binary", None)] {
        let ws = tmp(tag);
        std::fs::create_dir_all(&ws).unwrap();
        let path = ws.join(APPEND_FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        match content {
            Some(text) => std::fs::write(&path, text).unwrap(),
            None => std::fs::write(&path, bin).unwrap(),
        }
        let got = load(&_db, ws.to_string_lossy().as_ref(), None);
        assert!(
            got.append.is_none(),
            "{tag}：空白或二进制内容必须当作「无」，不得被当成正文下发"
        );
        assert_eq!(
            got.role.as_deref(),
            Some(crate::prompt::builtin::DEFAULT_ROLE)
        );
        let _ = std::fs::remove_dir_all(&ws);
    }
}

/// 会话角色压过内置：优先级链唯一的实现是 `resolve_role`。
///
/// 反向对照：把 `role_id_for` 改回「先查全局默认、再看会话」→ 第二条断言即红。
#[test]
fn 角色与会话绑定按优先级生效() {
    let (db, guard) = db("role");
    let ws = tmp("role-ws");
    let data = std::path::PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap());
    // 用自建 id（`critic`）而不是 `reviewer`：后者自 2026-12 起是**内置**角色，
    // 同名的用户文件会被内置压掉，而且内置的专业角色不是入口（不能被 select）。
    write(&data.join("Agents/critic.md"), "只评不改。\n");

    crate::prompt::roles::select(&db, "critic").unwrap();
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("只评不改。"));
    assert_eq!(role_source(&db, None).label(), "角色 critic");

    // 会话绑定优先于全局默认
    crate::prompt::roles::select(&db, crate::prompt::roles::DEFAULT_ID).unwrap();
    let sid = db.create_session(&ws.to_string_lossy()).unwrap().id;
    crate::prompt::session_roles::set(&db, &sid, Some("critic")).unwrap();
    let got = load(&db, ws.to_string_lossy().as_ref(), Some(&sid));
    assert_eq!(got.role.as_deref(), Some("只评不改。"));

    // 工作区里旧的身份文件不再插手：不论会话绑了什么，都是角色赢。
    write(&ws.join(".coder/system.md"), "旧的项目角色");
    let got = load(&db, ws.to_string_lossy().as_ref(), Some(&sid));
    assert_eq!(got.role.as_deref(), Some("只评不改。"));
    assert_eq!(role_source(&db, Some(&sid)).label(), "角色 critic");
    drop(guard);
}
