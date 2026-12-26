//! 从配置构建 server 条目（含热重载判等）
//!
//! **`impl McpManager` 在原文件里是一整块**，切分后每个承载它的文件各写一个同类型
//! `impl` 块（Rust 允许）：`implHead` / `implTail` 显式声明接缝，不靠猜。

use crate::integrations::mcp::{ConfigSource, McpConfigFile, McpServer, McpStatus};

use std::path::Path;

/// 读取单个 mcp.json 并解析。
///
/// **返回 `Result` 而不是空表**（2026-12 对抗审查 P1）：`NotFound` 确实是空（用户没配），
/// 但「读不出来」与「解析不了」不是——旧实现把三者压成同一个空 `HashMap`，于是
/// ① 一次 I/O 抖动或一个字段类型写错，内存里这个 scope 的条目就全被当成「文件里删了」
///    而对账掉（连接被 drop，用户看到「服务器全没了」）；
/// ② 更糟的是紧接着的写回：任何一次开关动作都拿这份**空快照**去覆盖盘上那份，
///    修一个引号就能找回的配置变成一条不剩，且写回成功、界面全绿。
///
/// 与 rules / identity / agents / skills 同一解码口径：mcp.json 可能被 Windows 记事本
/// 以 UTF-16LE（“Unicode”）或 UTF-8+BOM 保存——`read_to_string` 对前者直接 Err、
/// 对后者把 BOM 留给 serde_json 导致解析失败，**整个 MCP 配置被静默丢弃**。
pub(in crate::integrations::mcp) fn read_config_file(path: &Path) -> Result<McpConfigFile, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(McpConfigFile::default()),
        Err(e) => {
            tracing::error!(path = %path.display(), "读取 mcp.json 失败: {e}");
            return Err(format!("读取 {path:?} 失败: {e}"));
        }
    };
    let text = crate::platform::encoding::decode_file_bytes(&bytes).text;
    match serde_json::from_str::<McpConfigFile>(&text) {
        Ok(cfg) => Ok(cfg),
        Err(e) => {
            tracing::error!(path = %path.display(), "解析 mcp.json 失败: {e}");
            Err(format!("解析 {path:?} 失败: {e}"))
        }
    }
}

/// 读一份配置并转成条目：`root = None` = 全局层，`Some(根键)` = 某个工作区的项目层。
///
/// **两层不再在存储层合并**：同名条目在两层各存一份，由视图层
/// （[`crate::integrations::mcp::McpManager::visible`]）判定「项目覆盖全局」。
/// 为何不在这里合并：合并后就只剩一条条目，它的 `config_root` 到底属于谁就说不清了
/// ——改配置时不知道该写回哪个文件，删项目文件时也回不到全局那份（只能整条消失）。
pub(in crate::integrations::mcp) fn read_scope(
    path: &Path,
    root: Option<&str>,
) -> Result<Vec<McpServer>, String> {
    let (source, config_root) = match root {
        None => (ConfigSource::Global, None),
        Some(key) => (ConfigSource::Project, Some(std::path::PathBuf::from(key))),
    };
    let mut servers: Vec<McpServer> = Vec::new();
    for (name, config) in read_config_file(path)?.mcp_servers {
        // server 名会成为工具全名 `mcp__<server>__<tool>` 的一段；含 `__` 会让
        // `split_external_full_name` 按首个分隔符解析到别的 server，必须在这之前拒绝。
        if name.trim().is_empty()
            || name.contains("__")
            || name.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(format!(
                "{path:?} 里的 MCP server 名 `{name}` 不合法：不能为空、不能含 `__` 或空白/控制字符\
                 （工具全名按 `mcp__<server>__<tool>` 解析，会歧义）"
            ));
        }
        tracing::info!(
            server = %name,
            source = source.as_str(),
            root = root.unwrap_or(""),
            lifecycle = config.lifecycle.as_deref().unwrap_or("eager"),
            enabled = config.enabled,
            "加载 MCP server 配置"
        );
        servers.push(McpServer {
            name,
            config,
            source,
            config_root: config_root.clone(),
            status: McpStatus::Idle,
            generation: 0,
        });
    }
    // 排序：确定性顺序，便于日志/展示稳定（HashMap 迭代顺序随机）
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(servers)
}

// ---------------------------------------------------------------------------
// 连接与工具
// ---------------------------------------------------------------------------
