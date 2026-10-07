//! 全局配置/数据目录解析。
//!
//! # 目录约定
//!
//! 所有可变配置与数据统一位于**全局配置目录**下（默认 `%APPDATA%\coder`，即
//! `C:\Users\<用户>\AppData\Roaming\coder`）：
//!
//! ```text
//! <数据目录>/data.db      SQLite（会话/消息/任务/设置）
//! <数据目录>/mcp.json     MCP server 全局配置
//! <数据目录>/skills/      技能目录（每个技能一个子目录，含 SKILL.md）
//! <数据目录>/agents/      子代理类型目录（每个类型一个 .md）
//! <数据目录>/system.md        全局默认身份文件
//! <数据目录>/system_append.md 全局追加指令文件
//! <数据目录>/autopilot/   无人值守产物
//! ```
//!
//! 项目级配置（相对于项目根目录，即 `CODER_PROJECT_DIR` 或进程工作目录）
//! 位于 `<项目根>/.coder/` 下，优先级高于同名全局配置：
//!
//! ```text
//! <项目根>/.coder/mcp.json          项目级 MCP 配置（同名 server 覆盖全局）
//! <项目根>/.coder/system.md         项目级身份（优先级最高的身份载体）
//! <项目根>/.pi/system.md            项目级身份（pi 兼容，`.coder/system.md` 缺失时兜底）
//! <项目根>/.coder/rules/            项目级规则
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

/// 从路径取末段目录名（`basename`）：跳过空段，故 `D:/proj/` 与 `D:/` 也能得到 `proj` / `D:`。
///
/// 这是**唯一**实现：`db::create_session` 生成默认会话标题、`title::is_default_title`
/// 判断标题是否仍为默认值，两者必须用同一口径——否则带尾斜杠的 cwd（盘根、`--cwd`
/// 直传、子代理派发）会让默认标题与判定值永不相等，自动标题静默失效。
pub fn cwd_basename(cwd: &str) -> &str {
    cwd.rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or(cwd)
}

use std::path::PathBuf;
use std::sync::Mutex;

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
        PathBuf::from(APP_DIR_NAME)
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
        .and_then(|p| {
            if p.as_os_str().is_empty() {
                Err(())
            } else {
                Ok(p)
            }
        })
}

/// 全局技能目录（`<数据目录>/skills`）。
pub fn skills_dir() -> PathBuf {
    data_dir().join("skills")
}

/// 项目根目录（用于解析项目级 `.coder/` 配置）。
///
/// 优先级：环境变量 `CODER_PROJECT_DIR`（显式指定，最高优先）→ 进程当前工作目录。
/// 两者都不可用时回落到 `.`（相对路径，由调用方拼接相对路径仍安全）。
///
/// 只做路径解析、不落盘，也不做存在性校验：项目级配置缺失即视为「无覆盖」。
pub fn project_dir() -> PathBuf {
    if let Ok(v) = std::env::var("CODER_PROJECT_DIR") {
        let v = v.trim();
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 项目级配置目录名（相对项目根）：`.coder`。
///
/// 项目级配置（MCP / 身份 / 规则等）统一置于 `<项目根>/.coder/` 下。
pub const PROJECT_CONFIG_DIR: &str = ".coder";

/// 全局默认身份文件（`<数据目录>/system.md`），作为项目级 `.coder/system.md`（优先）与
/// `.pi/system.md`（pi 兼容兜底）之后的最后兜底。
pub fn system_identity_path() -> PathBuf {
    data_dir().join("system.md")
}

/// 全局追加指令文件（`<数据目录>/system_append.md`），作为项目级
/// `.coder/system_append.md`（优先）与 `.pi/system_append.md`（pi 兼容兜底）之后的最后兜底
/// （紧跟角色段之后注入「自定义指令」段）。
pub fn system_append_path() -> PathBuf {
    data_dir().join("system_append.md")
}

/// 全局子代理定义目录（`<数据目录>/agents`）。
pub fn agents_dir() -> PathBuf {
    data_dir().join("agents")
}

/// 工作区路径归一：统一分隔符、去掉尾部斜杠、统一小写。
///
/// Windows 下 `D:\a` 与 `d:\a/` 必须视为同一处。置顶（[`crate::pins`]）与
/// 工作区别名（[`crate::workspaces`]）都按工作区聚合，两者**必须**用同一口径，
/// 否则同一个工作区会在一边被认出、在另一边被当成新的。
///
/// 唯一实现：此前 pins 与 workspaces 各写了一份完全相同的副本（连注释都在互指）。
pub fn normalize_workspace_path(p: &str) -> String {
    p.replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// 环境变量在进程内是全局共享的，测试默认并行会互相踩踏（set/remove 竞态）。
/// 用互斥锁把改动 `CODER_DATA_DIR` 的测试串行化；`identity`/`agents` 测试模块共用此锁。
///
/// 跨模块共享的测试夹具：非测试构建下无引用，故显式允许 dead_code。
#[allow(dead_code)]
pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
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

    /// 项目根解析：显式 `CODER_PROJECT_DIR` 优先且原样返回；项目级配置目录名固定 `.coder`。
    #[test]
    fn project_dir_env_override() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_PROJECT_DIR").ok();
        std::env::set_var("CODER_PROJECT_DIR", r"D:\proj\demo");
        assert_eq!(project_dir(), PathBuf::from(r"D:\proj\demo"));
        assert_eq!(PROJECT_CONFIG_DIR, ".coder");
        // 空白视为未设置：回落到进程工作目录（只断言非空，不锁定具体路径）
        std::env::set_var("CODER_PROJECT_DIR", "  ");
        assert!(!project_dir().as_os_str().is_empty());
        match prev {
            Some(v) => std::env::set_var("CODER_PROJECT_DIR", v),
            None => std::env::remove_var("CODER_PROJECT_DIR"),
        }
    }
}
