//! 插件配置：`plugins.json` 的文件形状、解析、条目与来源。
//!
//! 配置是**纯数据**（不做连接），连接与生命周期在 `mod.rs`；这里只回答
//! 「配置里写了什么、写坏了怎么办」。坏条目逐条跳过并记原因，不因一条错配置
//! 让整个插件子系统起不来。

use crate::integrations::plugins::{Plugin, PluginStatus, TOOL_SEPARATOR};

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
pub(in crate::integrations::plugins) const HEADER_CWD: &str = "X-Coder-Cwd";

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::integrations::plugins) struct PluginConfigFile {
    #[serde(default)]
    pub(in crate::integrations::plugins) plugins: Vec<PluginConfig>,
}

/// 读取并解析 `<dir>/plugins.json` → 插件条目列表（全部 `Idle`）。
///
/// **返回 `Result` 而不是空列表**（2026-12 对抗审查第十四轮 P1，与 `mcp` 同因同法）：
/// `NotFound` 确实是空（用户没配），但「读不出来」与「解析不了」不是。旧实现把三者
/// 压成同一个空 `Vec`，于是 ① 一次 I/O 抖动或一个字段写错，内存里全部插件就被当成
/// 「文件里删了」而对账掉（工具集体消失）；② 更糟的是紧接着的写回——`persist_config`
/// 拿这份**空快照**整份覆盖盘上那份，用户修一个引号就能找回的配置变成一条不剩。
pub(in crate::integrations::plugins) fn parse_plugins_file(
    path: &Path,
) -> Result<Vec<Plugin>, String> {
    // 一次 `read` 定三态：`NotFound` = 真空，其余 `Err` = 读不出来。
    // 不用 `path.is_file()`：它在 I/O 出错时也返回 false，那就又把「读不出来」当成「没有」了。
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!(path = %path.display(), "未找到 plugins.json，插件工具集为空");
            return Ok(Vec::new());
        }
        Err(e) => {
            tracing::error!(path = %path.display(), "读取 plugins.json 失败: {e}");
            return Err(format!("读取 {path:?} 失败: {e}"));
        }
    };
    let text = crate::platform::encoding::decode_file_bytes(&bytes).text;
    let cfg: PluginConfigFile = match serde_json::from_str(&text) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(path = %path.display(), "解析 plugins.json 失败: {e}");
            return Err(format!("解析 {path:?} 失败: {e}"));
        }
    };
    let mut plugins: Vec<Plugin> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for config in cfg.plugins {
        // 名称校验：空 / 含分隔符 → 跳过（否则工具名无法正确切分）
        let name = config.name.trim().to_string();
        if name.is_empty() || name.contains(TOOL_SEPARATOR) {
            tracing::error!(
                name = %config.name,
                "插件名称非法（空或含 `{TOOL_SEPARATOR}`），已跳过"
            );
            continue;
        }
        if !seen.insert(name.clone()) {
            tracing::error!(name = %name, "插件名称重复，已跳过后者");
            continue;
        }
        // 日志只打 name/url，**绝不打印 vars**（可能含认证 token）
        tracing::info!(
            plugin = %name,
            url = %config.url,
            vars = config.vars.len(),
            enabled = config.enabled,
            "加载插件配置"
        );
        plugins.push(Plugin {
            config: PluginConfig { name, ..config },
            status: PluginStatus::Idle,
            generation: 0,
        });
    }
    Ok(plugins)
}

/// 单个插件配置：只保留 `name` / `url` / `vars`（+ 启停开关）。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginConfig {
    /// 插件名（工具名中间段，全名 `ex__<name>__<tool>`；不得为空、不得含分隔符）
    pub name: String,
    /// 插件根地址（如 `http://127.0.0.1:1234`，不带头斜杠亦可）
    pub url: String,
    /// 变量（如认证 token）：随每次请求经 body 信封 `_coder.vars` 注入，**不进日志**。
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub vars: HashMap<String, String>,
    /// 是否启用（默认 true；false 的插件不连接也不暴露工具）
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}
