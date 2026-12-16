use super::*;

#[test]
fn cwd_basename_跳过空段() {
    assert_eq!(cwd_basename("D:/proj/"), "proj");
    assert_eq!(cwd_basename("D:/proj"), "proj");
    assert_eq!(cwd_basename(r"C:\a\b"), "b");
    assert_eq!(cwd_basename("/"), "/");
    assert_eq!(cwd_basename("D:/"), "D:");
    assert_eq!(cwd_basename(""), "");
}

#[test]
fn env_override_wins() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 环境变量显式指定时，必须原样返回（不受平台默认影响）
    std::env::set_var("CODER_DATA_DIR", r"D:\tmp\coder-data-test");
    assert_eq!(data_dir(), PathBuf::from(r"D:\tmp\coder-data-test"));
    assert_eq!(
        skills_dir(),
        PathBuf::from(r"D:\tmp\coder-data-test").join("skills")
    );
    std::env::remove_var("CODER_DATA_DIR");
}

#[test]
fn blank_env_falls_back_to_platform_default() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("CODER_DATA_DIR", "   ");
    let d = data_dir();
    assert_eq!(d.file_name().and_then(|s| s.to_str()), Some(APP_DIR_NAME));
    std::env::remove_var("CODER_DATA_DIR");
}

/// 项目级配置目录名固定 `.coder`（项目根不再由进程级环境变量决定，
/// 而是**每个会话自己的 cwd**——因此这里只钉目录名）。
#[test]
fn 项目级配置目录名固定() {
    assert_eq!(PROJECT_CONFIG_DIR, ".coder");
}
