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
//! <数据目录>/skills/      全局技能目录（每个技能一个子目录，含 SKILL.md）
//! <数据目录>/rules/       全局规则（与工作区 .coder/rules/ 同一套 frontmatter，项目级同名覆盖它）
//! <数据目录>/memory/      全局记忆库（跨工作区的事实缓存；只注入介绍行，正文按需 read_file）
//! <数据目录>/model_catalog.json  models.dev 模型目录缓存（整体覆盖写）
//! ```
//!
//! 项目级配置（相对于**会话 cwd**，即会话的工作目录）位于 `<cwd>/.coder/` 下，
//! 优先级高于同名全局配置：
//!
//! ```text
//! <项目根>/.coder/mcp.json          项目级 MCP 配置（同名 server 覆盖全局）
//! <项目根>/.coder/rules/            项目级规则
//! <项目根>/.coder/skills/           项目级技能（同名覆盖全局那份）
//! <项目根>/.pi/skills/             兼容的项目级技能目录（`.pi/` 是历史工作区约定）
//! <项目根>/.coder/memory/           工作区记忆（**可能每会话重建**，见 `crate::memory`）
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
/// 判断标题是否仍为默认值，两者必须用同一口径——否则带尾斜杠的 cwd（盘根、`--cwd` 直传）
/// 会让默认标题与判定值永不相等，自动标题静默失效。
pub fn cwd_basename(cwd: &str) -> &str {
    cwd.rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or(cwd)
}

use std::path::PathBuf;
#[cfg(test)]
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
///
/// 只回答全局那一层：工作区内的 `.coder/skills` / `.pi/skills` 由
/// [`crate::skills::resolve_scope`] 拼装（它需要 `cwd`）。
pub fn skills_dir() -> PathBuf {
    data_dir().join("skills")
}

/// 项目级配置目录名（相对工作区根）：`.coder`。
///
/// 项目级配置（MCP / 规则 / 记忆等）统一置于 `<工作区>/.coder/` 下，而**工作区根是
/// 当前会话的 cwd**（不是进程工作目录）：`McpManager` 的方法一律带 `cwd`，
/// `rules::collect(cwd)` / `memory::collect(cwd)` 同一口径。
pub const PROJECT_CONFIG_DIR: &str = ".coder";

/// 全局**规则**目录（`<数据目录>/rules`）。
///
/// 与工作区规则（`<工作区>/.coder/rules/`）同一套 frontmatter 与同一套解析，只是层不同：
/// 优先级 **内置 < 全局 < 工作区**，同名时工作区那份胜出（见 `rules::collect`）。
/// 用它放「这台机器上所有工作区都适用」的规则，避免每个项目各抄一份。
pub fn rules_dir() -> PathBuf {
    data_dir().join("rules")
}

/// 全局**记忆库**目录（`<数据目录>/memory`）。
///
/// 三层的中间一层见 `crate::memory`：模式层在模式容器内、工作区层在工作区里，
/// 本目录是**跨工作区**那一层（这台机器的通用事实与结论）。
pub fn memory_dir() -> PathBuf {
    data_dir().join("memory")
}

/// 内置文档释放目录（`<数据目录>/docs`）。
///
/// # 里面有什么
///
/// - `coder-*.md`：宿主产物。**每次启动整份覆盖**（见 `crate::internal_docs::release`），
///   内容随版本发布，用户改了下一次启动就被覆盖。
/// - 其它 `.md`：用户自己的文档。宿主**永不读、永不写、永不删**——`coder-` 前缀是唯一划界。
///
/// # 为什么与仓库根的 `docs/` 同名却不是一回事
///
/// 仓库根的 `docs/` 是**给人读**的设计文档（`DESIGN-*.md` / `CONFIGURATION.md`），
/// 内嵌会把它整份打进二进制（380 KB+），且改动会让门禁收据失效。
/// 本目录装的是**给模型读**的说明书，源在 `crates/common/build-in-docs/`。
pub fn docs_dir() -> PathBuf {
    data_dir().join("docs")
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

/// 测试夹具：串行化 `CODER_DATA_DIR` 的改动。
///
/// 整块只在 `cfg(test)` 下编译——它为测试而生，生产构建里不该存在。
#[cfg(test)]
mod env_guard {
    use super::*;

    /// 环境变量在进程内是全局共享的，测试默认并行会互相踩踏（set/remove 竞态）。
    /// 用互斥锁把改动 `CODER_DATA_DIR` 的测试串行化。
    ///
    /// 跨模块共享的测试夹具：非测试构建下无引用，故显式允许 dead_code。
    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// RAII 环境变量守卫：持有 [`ENV_LOCK`] 并记录旧值，Drop 时还原。
    ///
    /// 为什么需要它（而不是各用例手写 set/remove）：`CODER_DATA_DIR` 是进程级共享状态，
    /// 用例中途 panic 会让手写的 `remove_var` **不执行**，残留值污染后续所有用例
    /// （症状是「单独跑绿、全量跑红」这类最难查的失败）。Drop 在 panic 展开时仍会运行。
    ///
    /// **取锁必须在 set_var 之前**：另一个用例若在「本用例 set_var」与「本用例取锁」之间也 set_var，
    /// 本用例随后读到的就是别人的值。因此用法是两步——先 [`EnvGuard::lock_now`] 拿锁，
    /// 再 set_var，最后 [`EnvGuardState::with_prev`] 记下旧值。
    pub(crate) struct EnvGuard {
        prev: Option<String>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    /// 已持锁、尚未记录旧值的中间态（见 [`EnvGuard`] 文档的取锁顺序）。
    pub(crate) struct EnvGuardState(std::sync::MutexGuard<'static, ()>);

    impl EnvGuard {
        /// 第一步：抢到 `ENV_LOCK`（**必须在任何 set_var 之前调用**）。
        pub(crate) fn lock_now() -> EnvGuardState {
            EnvGuardState(ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner()))
        }
    }

    impl EnvGuardState {
        /// 第二步：set_var 已完成，记下旧值以便 Drop 还原。
        pub(crate) fn with_prev(self, prev: Option<String>) -> EnvGuard {
            EnvGuard {
                prev,
                _lock: self.0,
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var("CODER_DATA_DIR", v),
                None => std::env::remove_var("CODER_DATA_DIR"),
            }
        }
    }
}

/// 其他模块的测试经 `crate::paths::EnvGuard` 取用（跨模块共享的串行化原语）。
#[cfg(test)]
pub(crate) use self::env_guard::{EnvGuard, ENV_LOCK};

#[cfg(test)]
mod tests;
