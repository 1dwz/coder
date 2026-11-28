//! `identity` 的身份来源：内置 Worker 与项目覆盖。

use super::*;

fn tmp(tag: &str) -> std::path::PathBuf {
    crate::test_support::fresh_temp_dir(&format!("identity-{tag}"))
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

#[test]
fn 无项目覆盖时使用内置worker() {
    let ws = tmp("worker");
    let got = load(ws.to_string_lossy().as_ref());
    assert_eq!(got.role, None);
    assert!(got.append.is_none());
    assert_eq!(
        role_source(ws.to_string_lossy().as_ref()).label(),
        "内置 Worker"
    );
}

#[test]
fn coder覆盖优先且角色来源指向文件() {
    let ws = tmp("coder");
    write(&ws.join(SYSTEM_FILE), "项目角色");
    write(&ws.join(APPEND_FILE), "追加正文");
    let got = load(ws.to_string_lossy().as_ref());
    assert_eq!(got.role.as_deref(), Some("项目角色"));
    assert_eq!(got.append.as_deref(), Some("追加正文"));
    assert_eq!(
        role_source(ws.to_string_lossy().as_ref()).label(),
        SYSTEM_FILE
    );
}

#[test]
fn pi路径在coder缺席时生效() {
    let ws = tmp("pi");
    write(&ws.join(PI_SYSTEM_FILE), "PI 角色");
    let got = load(ws.to_string_lossy().as_ref());
    assert_eq!(got.role.as_deref(), Some("PI 角色"));
    assert_eq!(
        role_source(ws.to_string_lossy().as_ref()).label(),
        PI_SYSTEM_FILE
    );
}

#[test]
fn 空白与二进制角色文件按无处理() {
    let ws = tmp("empty");
    write(&ws.join(SYSTEM_FILE), "  \n\t ");
    std::fs::create_dir_all(ws.join(".pi")).unwrap();
    std::fs::write(ws.join(PI_SYSTEM_FILE), [0u8, 159, 146, 150, 0]).unwrap();
    let got = load(ws.to_string_lossy().as_ref());
    assert_eq!(got.role, None);
}
