//! AHK LSP 语言服务的**随仓分发**与运行前提（Node）解析。
//!
//! # 为什么把 1.6 MB 的产物编进二进制
//!
//! 诊断能力靠 thqby 的 AutoHotkey v2 语言服务（LGPL-3.0，来源与校验值见
//! `crates/app/resources/ahk-lsp/NOTICE.md`）。它有两个可能的运行时来源：
//!
//! 1. 用户机器上已装的 VS Code 扩展（`~/.vscode/extensions/thqby.vscode-autohotkey2-lsp-*/`）——
//!    零成本，但换个没装扩展的环境就整体失效，而「失效」这件事在工具结果里表现为
//!    「诊断为空」，与「代码真的没问题」不可区分（见 `client.rs` 文档里那条实测）。
//! 2. 随本仓分发的一份副本——永远是同一个版本，行为可复现。
//!
//! 取第 2 条。代价只有二进制体积，换来的是「版本固定 + 无外部依赖路径」。
//!
//! # 为什么必须还原扩展的**目录布局**，而不是只丢一个 `server.js`
//!
//! 这一点是实测出来的，不是照抄：`server.js` 里写着
//! `createConnection(..., resolve(__dirname, "../.."))`，把「扩展根」当上下文目录，
//! 随后从 `<上下文>/server/dist/ahkProvider.ahk` 起一个 AHK 子进程去取**内置函数清单**，
//! 并从 `<上下文>/syntaxes/ahk2.d.ahk` 等文件载入语言定义。
//!
//! 只解包一个 `server.js` 时，服务照常起来、语法错误照样报，但**内置函数全都不认识**：
//! 一份干净脚本会得到
//! `Variable 'MsgBox' appears to never be assigned a value`（warning + hint 各一条）。
//! 这正是「看起来在工作、实际上在误报」的最坏形态——它比直接失败更能骗过验收。
//! 因此本模块解包的是**整份目录镜像**：
//!
//! ```text
//! <数据目录>/ahk-lsp/<版本>/
//!   server/dist/server.js          ← 入口（node 跑它）
//!   server/dist/ahkProvider.ahk    ← 内置函数清单的来源
//!   syntaxes/ahk2.d.ahk 等         ← 语言定义
//! ```
//!
//! 实测对照（2026-12-05，同一份干净脚本）：只放 `server.js` → 2 条假诊断；
//! 补上 `ahkProvider.ahk` + `syntaxes/ahk2.d.ahk` → 0 条；再补齐其余 syntaxes 文件后
//! 诊断结果与「装了扩展的 VS Code」逐条相同。
//!
//! # 为什么先解包到磁盘再跑
//!
//! `node` 只能执行文件，不能从字符串执行。解包目标按**版本号**分目录
//! （`<数据目录>/ahk-lsp/<版本>/`），升级版本时天然换目录，不需要「先删再写」的
//! 迁移逻辑；同版本下按**大小**判断是否已解包，命中则跳过写入。
//!
//! 解包用本仓既有的原子写（`crate::platform::text::write_atomic_async`）：同步启动期间被看门狗
//! 强杀时，半截 `server.js` 会让下一次 `node` 直接语法错误，而症状是「诊断偶尔全空」。

use std::path::{Path, PathBuf};

/// 内嵌的第三方资源目录（相对 crate 根 `crates/app`）。
///
/// `LICENSE` 与 `NOTICE.md` 也在这里：LGPL-3.0 要求许可证随分发物一起走，
/// 编进二进制即满足「用户的程序里带着它」。
#[derive(rust_embed::RustEmbed)]
#[folder = "resources/ahk-lsp"]
struct Bundle;

/// 随仓分发的语言服务版本（= 上游 tag）。
///
/// 换版本三步：替换 `resources/ahk-lsp/` 整棵目录、改这个常量、更新 `NOTICE.md`
/// 里的提交号与 sha256。常量同时是解包目录名，改它即换目录，不需要清理旧目录。
pub const BUNDLE_VERSION: &str = "3.1.2";

/// 本机 fork 覆盖：目录布局与扩展相同（`server/dist/server.js`、`server/dist/ahkProvider.ahk`、
/// `syntaxes/`）。**该目录存在且 [`RUNTIME_FILES`] 齐全时优先用它**，不再解包内嵌副本。
///
/// 为什么留这个口子：本机那份 fork（thqby v3.1.3 + inference / instance-member 修复，
/// 源码 `D:\MyFiles\workspace\js\vscode-autohotkey2-lsp`）还在改，改完 `node esbuild.mjs`
/// 重出 `server/dist/server.js` 就该生效，不必把产物拷进 `resources/ahk-lsp/` 再重编译 coder。
/// 目录不存在或不齐全时自动回落到内嵌 bundle，换一台没有这份 fork 的机器行为不变。
pub const LOCAL_FORK_ROOT: &str = r"D:\MyFiles\workspace\js\vscode-autohotkey2-lsp";

/// 本机 fork 的版本标签（= 它的 `package.json` 的 `version`），只用于报告里的展示。
/// fork 升版本时与 [`LOCAL_FORK_ROOT`] 一起改。
pub const LOCAL_FORK_VERSION: &str = "3.1.3";

/// 运行时入口（相对解包目录）。
///
/// 这个相对路径**不能改**：`server.js` 用 `__dirname/../..` 当上下文目录，
/// 换一层目录它就找不到 `ahkProvider.ahk` 与 `syntaxes/`（症状见模块文档）。
const ENTRY: &str = "server/dist/server.js";

/// 必须解包的文件（相对解包目录）。判据是「少了它诊断就会误报」。
///
/// 不列 `LICENSE` / `NOTICE.md`：它们是给人看的，编进二进制即可，不必落盘。
pub const RUNTIME_FILES: [&str; 8] = [
    ENTRY,
    "server/dist/ahkProvider.ahk",
    "syntaxes/ahk2.d.ahk",
    "syntaxes/ahk2_h.d.ahk",
    "syntaxes/ahk2.json",
    "syntaxes/ahk2_h.json",
    "syntaxes/ahk2_common.json",
    "syntaxes/winapi.d.ahk",
];

/// 解包目录（`<数据目录>/ahk-lsp/<版本>`）。
fn extract_dir() -> PathBuf {
    crate::platform::paths::data_dir()
        .join("ahk-lsp")
        .join(BUNDLE_VERSION)
}

/// 解包后的入口路径（`<解包目录>/server/dist/server.js`）。
pub fn server_js_path() -> PathBuf {
    extract_dir().join(ENTRY.replace('/', std::path::MAIN_SEPARATOR_STR))
}

/// 给定一个扩展根目录，返回其入口 `server.js`——**仅当** [`RUNTIME_FILES`] 全部存在。
///
/// 判据是「全部齐全」而不是「`server.js` 在」：缺 `ahkProvider.ahk` / `syntaxes/` 时服务照常
/// 起来但**静默误报**（见模块文档），比直接失败更能骗过验收。
fn entry_if_complete(root: &Path) -> Option<PathBuf> {
    let complete = RUNTIME_FILES.iter().all(|rel| {
        root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
            .is_file()
    });
    if complete {
        Some(root.join(ENTRY.replace('/', std::path::MAIN_SEPARATOR_STR)))
    } else {
        None
    }
}

/// 本机 fork 覆盖的入口（[`LOCAL_FORK_ROOT`] 不存在或不齐全时 `None`，回落内嵌 bundle）。
fn local_override() -> Option<PathBuf> {
    entry_if_complete(Path::new(LOCAL_FORK_ROOT))
}

/// 报告里展示的语言服务版本：本机 fork 生效时是 fork 的版本，否则是内嵌 bundle 的版本。
///
/// 不能让 banner 一直写 `BUNDLE_VERSION`——实际跑的是 fork 时那就是一个不实的读数。
pub fn server_version() -> &'static str {
    if local_override().is_some() {
        LOCAL_FORK_VERSION
    } else {
        BUNDLE_VERSION
    }
}

/// Node 可执行文件名：默认 `node`，`CODER_NODE` 可覆盖。
///
/// 覆盖存在的理由不是「多一种配置」，而是：Windows 上 Node 可能只以绝对路径的形式
/// 可用（nvm / 非 PATH 安装），而本模块的三处调用（自动诊断、手动工具、忽略测试）
/// 必须用同一个解析结果。
pub fn node_program() -> String {
    match std::env::var("CODER_NODE") {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => "node".to_string(),
    }
}

/// 确保整份目录镜像已解包，返回入口脚本的可执行路径。
///
/// 本机 fork 目录齐全时直接返回它的入口（见 [`LOCAL_FORK_ROOT`]），不做解包。
/// 否则每个文件已存在且大小与内嵌副本一致时**不写盘**（热路径上每文件一次 `metadata`）。
/// 大小不同（半截文件、旧内容）时覆盖写——判据不用哈希：内容由编译期常量决定，
/// 大小相同即同一份内容，而哈希要读 1.6 MB。
pub async fn ensure_bundle() -> Result<PathBuf, String> {
    // 本机 fork 覆盖优先（见 [`LOCAL_FORK_ROOT`]）：有就直接跑它的产物，不解包内嵌副本。
    if let Some(entry) = local_override() {
        return Ok(entry);
    }
    let dir = extract_dir();
    for rel in RUNTIME_FILES {
        let asset = Bundle::get(rel).ok_or_else(|| {
            format!(
                "内置的 AHK 语言服务缺少 {rel}（二进制里没有这份资源）——\
                 这是打包缺陷，请重装或重编译"
            )
        })?;
        let path = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Ok(meta) = tokio::fs::metadata(&path).await {
            if meta.len() == asset.data.len() as u64 {
                continue;
            }
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("创建解包目录失败 {}（{e}）", parent.display()))?;
        }
        crate::platform::text::write_atomic_async(&path, &asset.data)
            .await
            .map_err(|e| format!("写出 AHK 语言服务失败 {}（{e}）", path.display()))?;
    }
    Ok(server_js_path())
}

/// 内嵌资源的只读访问（**仅测试**：版本自检与内容判据）。
#[cfg(test)]
pub fn embedded(rel: &str) -> Option<Vec<u8>> {
    Bundle::get(rel).map(|f| f.data.into_owned())
}

/// 解包目录（**仅测试**：确认版本进入路径）。
#[cfg(test)]
pub fn extract_root() -> PathBuf {
    extract_dir()
}

/// 某个相对路径在解包目录里的落点（**仅测试**）。
#[cfg(test)]
pub fn path_of(rel: &str) -> PathBuf {
    extract_dir().join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内嵌资源必须真的在二进制里，且版本常量与 `NOTICE.md` 不脱节。
    ///
    /// 反向对照：把 `#[folder]` 改成不存在的目录 → 编译期就红；把 `BUNDLE_VERSION`
    /// 改成 `9.9.9` → 本条点名「NOTICE 里写的不是这个版本」。
    #[test]
    fn 内嵌资源齐全且版本与notice一致() {
        for rel in RUNTIME_FILES {
            let data = embedded(rel).unwrap_or_else(|| panic!("{rel} 必须内嵌"));
            assert!(
                data.len() > 1000,
                "{rel} 只有 {} 字节——多半抽错了文件",
                data.len()
            );
        }
        // 入口必须是一份 esbuild 的 Node 入口：内嵌产物被截断时这里先红，
        // 而不是等到 node 报语法错误。
        let entry = String::from_utf8_lossy(&embedded(ENTRY).expect("入口内嵌")).to_string();
        assert!(
            entry.starts_with("\"use strict\"") && entry.contains("process.argv"),
            "server.js 不像 esbuild 构建的 Node 入口：开头 {:?}",
            &entry[..entry.len().min(80)]
        );
        // 内置函数清单的来源：少了它诊断会误报（见模块文档）。
        let provider =
            String::from_utf8_lossy(&embedded("server/dist/ahkProvider.ahk").expect("ahkProvider"))
                .to_string();
        assert!(
            provider.contains("#NoTrayIcon"),
            "ahkProvider.ahk 内容不像那个 AHK 子进程脚本（缺 #NoTrayIcon）"
        );
        assert!(embedded("LICENSE").is_some(), "LGPL 许可证必须随分发");
        let notice = String::from_utf8_lossy(&embedded("NOTICE.md").expect("NOTICE.md 必须随分发"))
            .to_string();
        assert!(
            notice.contains(BUNDLE_VERSION),
            "NOTICE.md 里写的版本与 BUNDLE_VERSION（{BUNDLE_VERSION}）不一致——\
             换版本时两处要一起改"
        );
    }

    /// 解包路径按版本分目录，且入口落在 `server/dist/` 下。
    ///
    /// 后者不是洁癖：`server.js` 用 `__dirname/../..` 找 `syntaxes/`，入口挪一层
    /// 就会静默误报（见模块文档）。反向对照：把 `ENTRY` 改成 `"server.js"` → 本条红。
    #[test]
    fn 解包路径带版本且入口在server_dist下() {
        let s = server_js_path().to_string_lossy().replace('\\', "/");
        assert!(
            s.contains(&format!("ahk-lsp/{BUNDLE_VERSION}/server/dist/server.js")),
            "解包路径不对：{s}"
        );
        for rel in RUNTIME_FILES {
            assert!(
                path_of(rel).starts_with(extract_root()),
                "{rel} 必须落在解包目录里"
            );
        }
    }

    /// 本地 fork 覆盖的判据：运行文件**全部齐全**才用，缺任何一个都必须回落。
    ///
    /// 守的失败模式：只认 `server.js` 在就拿去跑时，缺 `ahkProvider.ahk` / `syntaxes/`
    /// 会**静默误报**（内置函数全不认识，见模块文档）。
    /// 反向对照：把 `entry_if_complete` 的 `all` 改成 `any`（或只查 `server.js`）→
    /// 删掉 `ahkProvider.ahk` 之后的 `is_none()` 断言红。
    #[test]
    fn 本地fork缺运行文件时必须回落() {
        let dir =
            std::env::temp_dir().join(format!("__coder_ahk_local_fork_{}__", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for rel in RUNTIME_FILES {
            let p = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(p.parent().expect("RUNTIME_FILES 都有父目录")).unwrap();
            std::fs::write(&p, b"x").unwrap();
        }
        assert_eq!(
            entry_if_complete(&dir),
            Some(dir.join(ENTRY.replace('/', std::path::MAIN_SEPARATOR_STR))),
            "运行文件齐全时必须选它"
        );
        let provider =
            dir.join("server/dist/ahkProvider.ahk".replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::remove_file(&provider).unwrap();
        assert_eq!(
            entry_if_complete(&dir),
            None,
            "缺 ahkProvider.ahk 时必须回落（否则会静默误报）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
