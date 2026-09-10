//! 全局配置/数据目录解析。
//!
//! # 目录约定
//!
//! 所有可变配置与数据统一位于**全局配置目录**下（默认 `%APPDATA%\coder`，即
//! `C:\Users\<用户>\AppData\Roaming\coder`）：
//!
//! ```text
//! <数据目录>/data.db      SQLite（会话/消息/任务/设置）
//! <数据目录>/mcp.json     MCP server 配置
//! <数据目录>/skills/      技能目录（每个技能一个子目录，含 SKILL.md）
//! <数据目录>/roles/       角色目录（全局角色，每个角色一个 .md）
//! <数据目录>/autopilot/   无人值守产物
//! ```
//!
//! # 覆盖优先级
//!
//! 1. 环境变量 `CODER_DATA_DIR`（显式指定，最高优先；可用于测试/多实例隔离）
//! 2. 平台默认：
//!    - Windows：`%APPDATA%\coder`
//!    - 类 Unix：`$XDG_DATA_HOME/coder`，未设置则 `~/.local/share/coder`
//!
//! 数据目录不存在时由调用方（`Db::open`）按需创建；本模块只做路径解析，不落盘。

use std::path::PathBuf;

/// 应用名（配置目录末段）。
pub const APP_DIR_NAME: &str = "coder";

/// 全局配置/数据目录（不含创建）。
///
/// 纯函数：每次调用重新读取环境变量，因此进程内多实例/测试可各自隔离，
/// 不会因为缓存导致行为不一致。
pub fn data_dir() -> PathBuf {
    if let Ok(v) = std::env::var("CODER_DATA_DIR") {
        let v = v.trim();
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    platform_default_dir()
}

/// 平台默认配置目录。
fn platform_default_dir() -> PathBuf {
    // Windows：%APPDATA%\coder（Roaming）
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let appdata = appdata.trim();
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join(APP_DIR_NAME);
            }
        }
        // APPDATA 缺失（极少见）时回落到用户主目录下的隐藏目录
        if let Ok(home) = user_home() {
            return home.join(format!(".{APP_DIR_NAME}"));
        }
        return PathBuf::from(APP_DIR_NAME);
    }
    // 类 Unix：$XDG_DATA_HOME/coder，未设置则 ~/.local/share/coder
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let xdg = xdg.trim();
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join(APP_DIR_NAME);
            }
        }
        if let Ok(home) = user_home() {
            return home.join(".local").join("share").join(APP_DIR_NAME);
        }
        PathBuf::from(APP_DIR_NAME)
    }
}

/// 用户主目录（USERPROFILE 优先，其次 HOME）。
fn user_home() -> Result<PathBuf, ()> {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .map_err(|_| ())
        .and_then(|p| if p.as_os_str().is_empty() { Err(()) } else { Ok(p) })
}

/// 全局技能目录（`<数据目录>/skills`）。
pub fn skills_dir() -> PathBuf {
    data_dir().join("skills")
}

/// 全局角色目录（`<数据目录>/roles`）。
pub fn roles_dir() -> PathBuf {
    data_dir().join("roles")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_wins() {
        // 环境变量显式指定时，必须原样返回（不受平台默认影响）
        std::env::set_var("CODER_DATA_DIR", r"D:\tmp\coder-data-test");
        assert_eq!(data_dir(), PathBuf::from(r"D:\tmp\coder-data-test"));
        assert_eq!(skills_dir(), PathBuf::from(r"D:\tmp\coder-data-test").join("skills"));
        assert_eq!(roles_dir(), PathBuf::from(r"D:\tmp\coder-data-test").join("roles"));
        std::env::remove_var("CODER_DATA_DIR");
    }

    #[test]
    fn blank_env_falls_back_to_platform_default() {
        std::env::set_var("CODER_DATA_DIR", "   ");
        let d = data_dir();
        assert_eq!(d.file_name().and_then(|s| s.to_str()), Some(APP_DIR_NAME));
        std::env::remove_var("CODER_DATA_DIR");
    }
}
