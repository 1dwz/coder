//! 插件配置：`plugins.json` 的文件形状、解析、条目与来源。
//!
//! 配置是**纯数据**（不做连接），连接与生命周期在 `mod.rs`；这里只回答
//! 「配置里写了什么、写坏了怎么办」。坏条目逐条跳过并记原因，不因一条错配置
//! 让整个插件子系统起不来。

use crate::plugins::{Plugin, PluginStatus, TOOL_SEPARATOR};

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
pub(in crate::plugins) const HEADER_CWD: &str = "X-Coder-Cwd";

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::plugins) struct PluginConfigFile {
    #[serde(default)]
    pub(in crate::plugins) plugins: Vec<PluginConfig>,
}

/// 读取并解析 `<dir>/plugins.json` → 插件条目列表（全部 `Idle`）。
///
/// 缺失 / 损坏 / 编码异常都**不视为致命**：记录日志并返回空列表（不阻塞服务启动）。
/// 热重载与原启动路径共用本函数，保证两条路径的解析口径完全一致。
pub(in crate::plugins) fn parse_plugins_file(path: &Path) -> Vec<Plugin> {
    if !path.is_file() {
        tracing::info!(path = %path.display(), "未找到 plugins.json，插件工具集为空");
        return Vec::new();
    }
    // 与 mcp.json / rules / identity / agents / skills 同一解码口径：plugins.json 可能
    // 被记事本以 UTF-16LE（“Unicode”）或 UTF-8+BOM 保存——`read_to_string` 对前者直接
    // Err、对后者把 BOM 留给 serde_json 解析失败，**整个插件配置被静默丢弃**（全部插件
    // 凭空消失，只留一行 error）。统一走 decode_file_bytes。
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::error!(path = %path.display(), "读取 plugins.json 失败: {e}");
            return Vec::new();
        }
    };
    let text = crate::encoding::decode_file_bytes(&bytes).text;
    let cfg: PluginConfigFile = match serde_json::from_str(&text) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(path = %path.display(), "解析 plugins.json 失败: {e}");
            return Vec::new();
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
    plugins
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
