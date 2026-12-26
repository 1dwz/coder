//! 查询与调用：工具清单、按全名调用、状态映射
//!

use crate::integrations::plugins::{
    invoke_tool, split_full_name, PluginManager, PluginStatus, DEFAULT_CALL_TIMEOUT,
};

impl PluginManager {
    /// 全部已连接插件的工具定义（注入 agent 循环 schemas）。
    pub async fn tool_defs(&self) -> Vec<crate::contracts::ToolDef> {
        let guard = self.plugins.read().await;
        guard
            .iter()
            .filter(|p| p.config.enabled)
            .flat_map(|p| match &p.status {
                PluginStatus::Connected { tools, .. } => tools.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// 判断已连接插件是否声明了指定的完整工具名。
    pub async fn owns_tool(&self, full_name: &str) -> bool {
        let guard = self.plugins.read().await;
        guard.iter().any(|p| {
            matches!(&p.status, PluginStatus::Connected { tools, .. } if tools.iter().any(|t| t.name == full_name))
        })
    }

    /// 按工具全名（`ex__<plugin>__<tool>`）调用插件工具。
    ///
    /// 返回 `None` 表示**这个全名不归任何已配置的插件管**，调用方应回落内置工具分发。
    /// - 插件名不在配置里 → `None`（不吞掉内置回落）；
    /// - 插件已配置但当前未连接 → `Some({ok:false, error:"未连接"})`；
    /// - 插件已连接 → 转发调用（带会话上下文头），超时/失败返回结构化结果。
    ///
    /// `session_id` / `cwd` 由 coder 主动经请求头与 `_coder` body 信封发送，**不进 args**（模型不构造这两个参数）。
    pub async fn call_by_full_name(
        &self,
        full_name: &str,
        args: &serde_json::Value,
        session_id: &str,
        cwd: &str,
    ) -> Option<serde_json::Value> {
        let (plugin_name, tool) = split_full_name(full_name)?;
        let (configured, config) = {
            let guard = self.plugins.read().await;
            match guard.iter().find(|p| p.config.name == plugin_name) {
                None => (false, None),
                Some(p) => (true, Some(p.config.clone())),
            }
        };
        if !configured {
            tracing::debug!(
                tool = %full_name,
                plugin = %plugin_name,
                "工具全名不属于任何已配置插件，回落内置工具分发"
            );
            return None;
        }
        let config = config.expect("configured 为真时必有 config");
        {
            let guard = self.plugins.read().await;
            let connected = guard
                .iter()
                .find(|p| p.config.name == plugin_name)
                .is_some_and(|p| p.is_connected());
            if !connected {
                return Some(serde_json::json!({
                    "ok": false,
                    "error": format!("插件 `{plugin_name}` 未连接或已断开"),
                    "plugin": { "name": plugin_name, "tool": tool },
                }));
            }
        }
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            DEFAULT_CALL_TIMEOUT,
            invoke_tool(&self.http, &config, &tool, args, session_id, cwd),
        )
        .await;
        match result {
            Ok(Ok(output)) => Some(serde_json::json!({
                "ok": true,
                "output": output,
                "plugin": { "name": plugin_name, "tool": tool },
                "duration_ms": started.elapsed().as_millis() as u64,
            })),
            Ok(Err(e)) => Some(serde_json::json!({
                "ok": false,
                "error": format!("插件工具调用失败: {e}"),
                "plugin": { "name": plugin_name, "tool": tool },
            })),
            Err(_) => Some(serde_json::json!({
                "ok": false,
                "error": format!("插件工具调用超时（>{}s）", DEFAULT_CALL_TIMEOUT.as_secs()),
                "plugin": { "name": plugin_name, "tool": tool },
            })),
        }
    }

    /// 插件状态（/api/plugins/servers 与前端展示）。**不返回 vars**（防 token 泄漏）。
    pub async fn status(&self) -> Vec<serde_json::Value> {
        let guard = self.plugins.read().await;
        guard
            .iter()
            .map(|p| {
                let (status, error, tools, instructions, vars) = match &p.status {
                    PluginStatus::Idle => ("idle", None, Vec::new(), false, Vec::new()),
                    PluginStatus::Connecting => ("connecting", None, Vec::new(), false, Vec::new()),
                    PluginStatus::Connected { manifest, tools } => (
                        "connected",
                        None,
                        tools.iter().map(|t| t.name.clone()).collect(),
                        !manifest.instructions.trim().is_empty(),
                        manifest.vars.clone(),
                    ),
                    PluginStatus::Failed { error } => {
                        ("failed", Some(error.clone()), Vec::new(), false, Vec::new())
                    }
                };
                serde_json::json!({
                    "name": p.config.name,
                    "url": p.config.url,
                    "vars_keys": p.config.vars.keys().collect::<Vec<_>>(),
                    "vars": vars,
                    "enabled": p.config.enabled,
                    "status": status,
                    "error": error,
                    "tools": tools,
                    "has_instructions": instructions,
                })
            })
            .collect()
    }

    /// 插件健康计数 `(total, connected, idle, failed)`（供 `/api/health` 的 `plugins` 指标）。
    ///
    /// `total` 为**配置条目总数**（含 `enabled = false` 的条目）；`connected` / `idle` / `failed`
    /// 只统计启用中的条目，因此三者之和等于「启用条目数」而非 `total`——禁用条目计入 `total`
    /// 但**不**计入 `idle`（它与「已启用但尚未连接」是两种不同语义，混在一起会让「插件全被禁用」
    /// 看起来像「插件全部未连接」）。`Connecting` 归入 `idle`（尚未连接完成）。
    pub async fn health_stats(&self) -> (usize, usize, usize, usize) {
        let guard = self.plugins.read().await;
        let total = guard.len();
        let enabled = guard.iter().filter(|p| p.config.enabled);
        let mut connected = 0usize;
        let mut failed = 0usize;
        let mut idle = 0usize;
        for p in enabled {
            match &p.status {
                PluginStatus::Connected { .. } => connected += 1,
                PluginStatus::Failed { .. } => failed += 1,
                PluginStatus::Idle | PluginStatus::Connecting => idle += 1,
            }
        }
        (total, connected, idle, failed)
    }

    /// 失败条目的 `(名称, 原因)`，供 `/api/health` **点名**（与 [`health_stats`] 同口径：
    /// 只统计启用条目，否则名字数与 `failed` 计数对不上）。
    pub async fn failed_summaries(&self) -> Vec<(String, String)> {
        let guard = self.plugins.read().await;
        let mut out: Vec<(String, String)> = guard
            .iter()
            .filter(|p| p.config.enabled)
            .filter_map(|p| match &p.status {
                PluginStatus::Failed { error } => Some((p.config.name.clone(), error.clone())),
                _ => None,
            })
            .collect();
        out.sort();
        out
    }
}
