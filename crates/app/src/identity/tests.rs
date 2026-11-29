//! `identity` 的身份来源：工作区覆盖、会话角色与内置 Default。

use super::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    crate::test_support::fresh_temp_dir(&format!("identity-{tag}"))
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// 独立的库 + 钉住的数据目录：角色目录会从数据目录解析，不隔离就会读到本机真实的 `Agents/`。
fn db(tag: &str) -> (crate::db::Db, crate::paths::EnvGuard) {
    let guard = crate::test_support::pin_data_dir(&format!("identity-{tag}"));
    (crate::test_support::db(&format!("identity-{tag}")).0, guard)
}

#[test]
fn 无项目覆盖时使用内置worker() {
    let (db, _guard) = db("worker");
    let ws = tmp("worker");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(
        got.role.as_deref(),
        Some(crate::prompt_builtin::DEFAULT_ROLE),
        "没有覆盖、没有角色时就是内置正文"
    );
    assert!(got.append.is_none());
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        format!("内置 {}", crate::roles::DEFAULT_NAME),
        "身份来源标签必须用同一个显示名，不得另写一份字面量"
    );
}

#[test]
fn coder覆盖优先且角色来源指向文件() {
    let (db, _guard) = db("coder");
    let ws = tmp("coder");
    write(&ws.join(SYSTEM_FILE), "项目角色");
    write(&ws.join(APPEND_FILE), "追加正文");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("项目角色"));
    assert_eq!(got.append.as_deref(), Some("追加正文"));
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        SYSTEM_FILE
    );
}

#[test]
fn pi路径在coder缺席时生效() {
    let (db, _guard) = db("pi");
    let ws = tmp("pi");
    write(&ws.join(PI_SYSTEM_FILE), "PI 角色");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("PI 角色"));
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        PI_SYSTEM_FILE
    );
}

#[test]
fn 空白与二进制角色文件按无处理() {
    let (db, _guard) = db("empty");
    let ws = tmp("empty");
    write(&ws.join(SYSTEM_FILE), "  \n\t ");
    std::fs::create_dir_all(ws.join(".pi")).unwrap();
    std::fs::write(ws.join(PI_SYSTEM_FILE), [0u8, 159, 146, 150, 0]).unwrap();
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(
        got.role.as_deref(),
        Some(crate::prompt_builtin::DEFAULT_ROLE)
    );
}

/// 会话角色压过内置、被工作区文件压过：优先级链唯一的实现是 `resolve_role`。
///
/// 反向对照：把 `read_role` 的成功分支改成先去查角色 → 第二条断言即红。
#[test]
fn 角色与会话绑定按优先级生效() {
    let (db, guard) = db("role");
    let ws = tmp("role-ws");
    let data = std::path::PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap());
    write(&data.join("Agents/reviewer.md"), "只评不改。\n");

    crate::roles::select(&db, "reviewer").unwrap();
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("只评不改。"));
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        "角色 reviewer"
    );

    // 会话绑定优先于全局默认
    crate::roles::select(&db, crate::roles::DEFAULT_ID).unwrap();
    let sid = db.create_session(&ws.to_string_lossy()).unwrap().id;
    crate::session_roles::set(&db, &sid, Some("reviewer")).unwrap();
    let got = load(&db, ws.to_string_lossy().as_ref(), Some(&sid));
    assert_eq!(got.role.as_deref(), Some("只评不改。"));

    // 工作区文件压过角色
    write(&ws.join(SYSTEM_FILE), "项目角色");
    let got = load(&db, ws.to_string_lossy().as_ref(), Some(&sid));
    assert_eq!(got.role.as_deref(), Some("项目角色"));
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), Some(&sid)).label(),
        SYSTEM_FILE
    );
    drop(guard);
}
