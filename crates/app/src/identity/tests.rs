//! `identity` 的角色来源：内置默认、项目覆盖、Orchestrator 协作层与成员子会话。

use super::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    crate::test_support::fresh_temp_dir(&format!("identity-{tag}"))
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn isolated(tag: &str) -> (crate::paths::EnvGuard, crate::db::Db) {
    let guard = crate::test_support::pin_data_dir(&format!("identity-{tag}-data"));
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(&format!(
        "identity-{tag}-db"
    )));
    (guard, db)
}

#[test]
fn 默认角色是worker() {
    let (_pin, db) = isolated("default");
    let ws = tmp("default-ws");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    let role = got.role.expect("默认必须有角色正文");
    assert!(role.starts_with("# Worker"), "{role}");
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        "内置角色 worker"
    );
    assert_eq!(got.append, None);
}

#[test]
fn 项目文件压过内置角色且追加仍读取() {
    let (_pin, db) = isolated("project");
    let ws = tmp("project-ws");
    write(&ws.join(SYSTEM_FILE), "  项目角色  ");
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
    let (_pin, db) = isolated("pi");
    let ws = tmp("pi-ws");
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
    let (_pin, db) = isolated("empty");
    let ws = tmp("empty-ws");
    write(&ws.join(SYSTEM_FILE), "  \n\t ");
    std::fs::create_dir_all(ws.join(".pi")).unwrap();
    std::fs::write(ws.join(PI_SYSTEM_FILE), [0u8, 159, 146, 150, 0]).unwrap();
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert!(got.role.unwrap().starts_with("# Worker"));
}

#[test]
fn orchestrator会话叠加协作名册与工具纪律() {
    let (_pin, db) = isolated("orchestrator");
    let s = db.create_session("D:/ws").unwrap();
    crate::roles::select(&db, crate::roles::ORCHESTRATOR_ID).unwrap();
    crate::session_presets::set(&db, &s.id, Some(crate::roles::ORCHESTRATOR_ID)).unwrap();
    crate::team::runtime::sync_role_binding(&db, &s.id).unwrap();

    let got = load(&db, "D:/ws", Some(&s.id));
    let role = got.role.unwrap();
    assert!(role.starts_with("# Orchestrator"), "{role}");
    let append = got.append.unwrap();
    assert!(append.contains("<team>"));
    assert!(append.contains("Task-Acceptance"));
    assert!(append.contains("team_delegate_task"));
    assert_eq!(
        role_source(&db, "D:/ws", Some(&s.id)).label(),
        "内置角色 orchestrator"
    );
}

#[test]
fn 成员子会话使用自己的角色与回报纪律() {
    let (_pin, db) = isolated("member");
    let lead = db.create_session("D:/ws").unwrap();
    let member = db.create_session("D:/ws").unwrap();
    db.set_session_team(&member.id, Some(&lead.id), Some("orchestrator"))
        .unwrap();
    db.rename_session(&member.id, crate::roles::TASK_ACCEPTANCE_ID)
        .unwrap();

    let got = load(&db, "D:/ws", Some(&member.id));
    assert!(got.role.unwrap().starts_with("# Task-Acceptance"));
    let append = got.append.unwrap();
    assert!(append.contains("team_report"));
    assert!(append.contains("独立验收"));
}

/// 成员白名单必须与**最终生效的角色正文**同源。
///
/// 反向对照：把 `load` 的 `t.role.or(role)` 改回无条件优先（即项目覆盖存在时仍用成员
/// 正文）→ 本用例第一条红；把 `tool_whitelist` 的 `RoleSource::Project` 早退删掉 →
/// 第二条红（项目正文下仍会裁剪）。
#[test]
fn 成员白名单与最终角色正文同源() {
    let (_pin, db) = isolated("member-whitelist");
    let lead = db.create_session("D:/ws").unwrap();
    let member = db.create_session("D:/ws").unwrap();
    db.set_session_team(&member.id, Some(&lead.id), Some("orchestrator"))
        .unwrap();
    db.rename_session(&member.id, crate::roles::TASK_ACCEPTANCE_ID)
        .unwrap();

    // 没有项目覆盖：正文是成员角色，白名单按该角色裁剪。
    let got = load(&db, "D:/ws", Some(&member.id));
    assert!(got.role.unwrap().starts_with("# Task-Acceptance"));
    let tools = tool_whitelist(&db, "D:/ws", Some(&member.id)).expect("验收者必须有白名单");
    assert!(tools.iter().any(|t| t == "read_file"));
    assert!(
        !tools.iter().any(|t| t == "write_file"),
        "只读角色的白名单不得含写文件工具: {tools:?}"
    );

    // 项目覆盖存在：正文是项目文件，白名单必须与它一致地「不裁剪」。
    let ws = tmp("member-whitelist-ws");
    write(&ws.join(SYSTEM_FILE), "项目角色");
    let ws = ws.to_string_lossy().to_string();
    let got = load(&db, &ws, Some(&member.id));
    assert_eq!(
        got.role.as_deref(),
        Some("项目角色"),
        "项目级覆盖必须优先于成员角色（与 role_source / tool_whitelist 同一优先级）"
    );
    assert_eq!(role_source(&db, &ws, Some(&member.id)).label(), SYSTEM_FILE);
    assert_eq!(
        tool_whitelist(&db, &ws, Some(&member.id)),
        None,
        "项目接管正文时不得再按成员角色裁剪"
    );
}

#[test]
fn worker会话不叠协作段() {
    let (_pin, db) = isolated("plain");
    let s = db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&db, &s.id, Some(crate::roles::DEFAULT_ID)).unwrap();
    crate::team::runtime::sync_role_binding(&db, &s.id).unwrap();
    let got = load(&db, "D:/ws", Some(&s.id));
    assert!(got.role.unwrap().starts_with("# Worker"));
    assert_eq!(got.append, None);
}
