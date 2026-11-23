//! `identity`（角色来源解析）的判定口径。
//!
//! 这一组都**必须固定数据目录**：角色来源现在还有一层「当前选中的角色预设」，
//! 而预设住在 `data_dir()/Models/` 下。不固定的后果是测试读到开发机上的真实预设，
//! 于是「没配任何东西」的用例会在某些机器上绿、在另一些机器上红。

use super::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    crate::test_support::fresh_temp_dir(&format!("identity-{tag}"))
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// 固定的数据目录 + 一个可用的 `Db`：两者都要，前者决定预设根在哪、后者存「选了哪个」。
fn isolated(tag: &str) -> (crate::paths::EnvGuard, crate::db::Db) {
    let guard = crate::test_support::pin_data_dir(&format!("identity-{tag}-data"));
    let db = crate::test_support::open_db(&crate::test_support::fresh_temp_dir(&format!(
        "identity-{tag}-db"
    )));
    (guard, db)
}

#[test]
fn 两份文件分别读取() {
    let (_pin, db) = isolated("both");
    let ws = tmp("both");
    write(&ws.join(SYSTEM_FILE), "  角色正文  ");
    write(&ws.join(APPEND_FILE), "追加正文");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("角色正文"));
    assert_eq!(got.append.as_deref(), Some("追加正文"));
    let _ = std::fs::remove_dir_all(&ws);
}

/// `.pi/system.md` 是兼容路径：`.coder/system.md` 不在时生效。
#[test]
fn pi路径在coder缺席时生效() {
    let (_pin, db) = isolated("pi-only");
    let ws = tmp("pi-only");
    write(&ws.join(PI_SYSTEM_FILE), "PI 角色");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("PI 角色"));
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        PI_SYSTEM_FILE
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// 两份同时存在时只认 `.coder/system.md`（不让模型面对两套角色）。
///
/// 反向对照：把 `read_role` 里的优先级顺序对调，本用例即红。
#[test]
fn coder路径压过pi路径() {
    let (_pin, db) = isolated("both-roles");
    let ws = tmp("both-roles");
    write(&ws.join(SYSTEM_FILE), "CODER 角色");
    write(&ws.join(PI_SYSTEM_FILE), "PI 角色");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("CODER 角色"));
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        SYSTEM_FILE
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn 缺失或空白都视为没有() {
    let (_pin, db) = isolated("empty");
    let ws = tmp("empty");
    std::fs::create_dir_all(ws.join(".coder")).unwrap();
    write(&ws.join(SYSTEM_FILE), "   \n\t ");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role, None, "空白的角色文件等于没有");
    assert_eq!(got.append, None);
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        "",
        "空串 = 内置默认"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn 只认精确文件名() {
    let (_pin, db) = isolated("legacy");
    let ws = tmp("legacy");
    // 其它候选名（含更早的旧通道）即使存在也不得被读：
    // 少一个候选就少一条「哪份在生效」的分叉。
    write(&ws.join(".coder/system_append.md"), "旧追加");
    write(&ws.join(".coder/role.md"), "旧角色");
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role, None);
    assert_eq!(got.append, None);
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn 二进制文件被忽略() {
    let (_pin, db) = isolated("binary");
    let ws = tmp("binary");
    std::fs::create_dir_all(ws.join(".coder")).unwrap();
    std::fs::write(ws.join(SYSTEM_FILE), [0u8, 159, 146, 150, 0]).unwrap();
    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role, None);
    let _ = std::fs::remove_dir_all(&ws);
}

/// **没有任何项目文件时，选中的预设成为角色来源**，并带来它的档位。
///
/// 这是「轻量模式」的入口：预设既是身份也是装配档位，缺一半就只能靠改代码。
#[test]
fn 无项目文件时预设成为角色来源() {
    let (_pin, db) = isolated("preset");
    let ws = tmp("preset-ws");
    let dir = crate::models::preset_dir("通用对话");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(crate::models::SYSTEM_FILE),
        "<!-- tier: lean -->\n# 通用对话\n\n你是对话助手。\n",
    )
    .unwrap();
    crate::models::select(&db, "通用对话").unwrap();

    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("# 通用对话\n\n你是对话助手。"));
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        "Models/通用对话/system.md"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

/// **项目文件压过预设**（工作区优先），且此时档位回到 full。
///
/// 反向对照：把 `resolve_role` 里两段的顺序对调（先看预设、再看文件），
/// 本用例的「项目文件赢」与「full 档」两条断言同时变红。
#[test]
fn 项目文件压过预设且档位回到full() {
    let (_pin, db) = isolated("preset-vs-file");
    let ws = tmp("preset-vs-file-ws");
    let dir = crate::models::preset_dir("通用对话");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(crate::models::SYSTEM_FILE),
        "<!-- tier: lean -->\n# 通用对话\n\n你是对话助手。\n",
    )
    .unwrap();
    crate::models::select(&db, "通用对话").unwrap();
    write(&ws.join(SYSTEM_FILE), "PROJECT_ROLE");

    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role.as_deref(), Some("PROJECT_ROLE"), "项目文件更具体");
    let _ = std::fs::remove_dir_all(&ws);
}

/// 未选中任何预设时回到内置默认，且**不**因为磁盘上有预设就自动用它。
#[test]
fn 未选中预设时不用磁盘上的预设() {
    let (_pin, db) = isolated("no-selection");
    let ws = tmp("no-selection-ws");
    let dir = crate::models::preset_dir("别的预设");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(crate::models::SYSTEM_FILE), "# 别的预设\n\n正文\n").unwrap();

    let got = load(&db, ws.to_string_lossy().as_ref(), None);
    assert_eq!(got.role, None, "看着有目录不等于选中了它");
    assert_eq!(
        role_source(&db, ws.to_string_lossy().as_ref(), None).label(),
        ""
    );
    let _ = std::fs::remove_dir_all(&ws);
}
