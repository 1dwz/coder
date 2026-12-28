//! 查询与调用：工具清单、按全名调用、状态映射
//!
//! **`impl McpManager` 在原文件里是一整块**，切分后每个承载它的文件各写一个同类型
//! `impl` 块（Rust 允许）：`implHead` / `implTail` 显式声明接缝，不靠猜。

use crate::integrations::mcp::{
    result_to_json, run_with_timeout, split_full_name, strip_private_args, McpFailureKind,
    McpManager, McpStatus, DEFAULT_CALL_TIMEOUT,
};

use rmcp::model::CallToolRequestParams;

impl McpManager {
    /// 全部已连接 server 的工具定义（注入 agent 循环 schemas / 系统提示词）。
    ///
    /// **按 `cwd` 过滤**：只取该会话视角下可见的条目（全局层 + 本工作区的项目层）。
    /// 不过滤就等于把**别的工程**的项目级工具下发给模型：模型会去调一个当前工作区里
    /// 根本不该存在的工具，而调用真能成功——错得更隐蔽。
    pub async fn tool_defs(&self, cwd: &str) -> Vec<crate::contracts::ToolDef> {
        let guard = self.servers.read().await;
        Self::visible(&guard, cwd)
            .into_iter()
            .filter(|s| s.config.enabled)
            .flat_map(|s| match &s.status {
                // 按 server 的 `includeTools` / `excludeTools` 过滤（判据 `tool_visible`）：
                // 被过滤的工具**不下发**——模型看不见它，自然不会去调；`call_by_full_name`
                // 用同一个判据再拒一次（幻觉出被过滤的全名也不会真的执行）。
                McpStatus::Connected { tools, .. } => tools
                    .iter()
                    .filter(|t| s.config.tool_visible(&t.name))
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// 按工具全名（`mcp__<server>__<tool>`）调用外部 MCP 工具。
    ///
    /// 返回 `None` 表示**这个全名不归任何已配置的 MCP server 管**，调用方应回落内置工具分发。
    /// 关键区分：
    /// - server 名不在配置里 → `None`（否则会吞掉内置回落，让模型收到误导性的「服务器未连接」，
    ///   而真实原因往往是「工具名幻觉/不存在」）；
    /// - server 已配置但当前未连接 → `Some({ok:false, error:"未连接"})`，如实告知可重连；
    /// - server 已连接 → 转发调用，超时/失败都返回结构化结果。
    pub async fn call_by_full_name(
        &self,
        cwd: &str,
        full_name: &str,
        args: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        let (server_name, tool) = split_full_name(full_name)?;
        // 先确认该 server 确实在**本会话可见的**配置中；不在则视为「不是 MCP 工具」→ None
        // （回落内置）。
        //
        // **一次持锁取齐三件元数据**（是否配置 / 运行时句柄 / 调用超时）。两次 `read().await`
        // 之间释放过一次锁，中间可能被 `reload` 换掉整个 server 表——第二次查到的是另一份
        // 快照，于是「超时取自 A、调用发往 B」这种撕裂状态在原理上可达。更要紧的是多一次
        // 异步调度往返，而这条路径在每次 MCP 工具调用上都会走一遍。
        let (configured, running, cfg_timeout, visible) = {
            let guard = self.servers.read().await;
            match Self::visible(&guard, cwd)
                .into_iter()
                .find(|s| s.name == server_name)
            {
                // 不在表里（本会话视角不可见：未配置，或是别的工程的项目条目）
                // → 回落默认超时
                None => (false, None, Some(DEFAULT_CALL_TIMEOUT), true),
                Some(s) => (
                    true,
                    match &s.status {
                        McpStatus::Connected { running, .. } => Some(running.clone()),
                        _ => None,
                    },
                    // `call_timeout()` **本身**就是 `Option<Duration>`：`None` 表示配置里
                    // 显式写了 `requestTimeoutMs: 0`（不限时）。直接透传即可，不能再
                    // `unwrap_or` —— 那会把「不限时」压成「用默认 60s」，正是这套三分支
                    // 语义要防的那类静默改写。
                    s.config.call_timeout(),
                    // 与 `tool_defs` 同一个判据（`tool_visible`）：被 includeTools / excludeTools
                    // 过滤掉的工具不下发、也不可调用——否则模型凭历史记忆或幻觉出的全名还能绕过去。
                    s.config.tool_visible(full_name),
                ),
            }
        };
        if !configured {
            tracing::debug!(
                tool = %full_name,
                server = %server_name,
                "工具全名不属于任何已配置 MCP server，回落内置工具分发"
            );
            return None;
        }
        if !visible {
            return Some(serde_json::json!({
                "ok": false,
                "error": format!(
                    "MCP 工具 `{full_name}` 被 server `{server_name}` 的 includeTools / excludeTools 过滤，未对模型暴露；如需调用请在 mcp.json 里调整这两个清单"
                ),
                "mcp": { "server": server_name, "tool": tool },
            }));
        }
        let Some(running) = running else {
            return Some(serde_json::json!({
                "ok": false,
                "error": format!("MCP server `{server_name}` 未连接或已断开"),
                "mcp": { "server": server_name, "tool": tool },
            }));
        };
        // args 原样来自模型（agent 循环**不再**注入任何 coder 私有键——见 tools::ToolContext：
        // cwd/vision 走带外上下文，只给内置工具，从不进 args）。`strip_private_args` 是**纵深防御**：
        // 万一将来有人又在别处往 args 里塞私有键，也不会被转发给外部 server
        // （server 的 zod `.strict()` schema 会拒绝未知键，历史事故即 `unrecognized_keys: ["_vision"]`）。
        let map = strip_private_args(args);
        let params = CallToolRequestParams::new(tool.to_string()).with_arguments(map);
        let started = std::time::Instant::now();
        let result = run_with_timeout(cfg_timeout, running.call_tool(params)).await;
        match result {
            Ok(Ok(res)) => {
                let mut v = result_to_json(&server_name, &tool, res);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "duration_ms".into(),
                        serde_json::json!(started.elapsed().as_millis() as u64),
                    );
                }
                Some(v)
            }
            Ok(Err(e)) => Some(serde_json::json!({
                "ok": false,
                "error": format!("MCP 工具调用失败: {e}"),
                "mcp": { "server": server_name, "tool": tool },
            })),
            Err(d) => Some(serde_json::json!({
                "ok": false,
                "error": format!("MCP 工具调用超时（>{}s）", d.as_secs()),
                "mcp": { "server": server_name, "tool": tool },
            })),
        }
    }

    /// 全部**已配置**的 server 名（含未连接与已禁用），排序输出。
    ///
    /// 供「名字打错」的自救：模型调用一个不存在的 server 时，错误信息要列出真实可选的名字，
    /// 否则它只能盲猜（首轮清单只列未连接的，连上之后模型就可能忘掉完整的名字集合）。
    ///
    /// 按 `cwd` 过滤：候选名单必须是「你在这个工作区里能连的那些」，
    /// 否则模型的纠错路径指向一堆它根本连不上的名字。
    pub async fn configured_names(&self, cwd: &str) -> Vec<String> {
        let guard = self.servers.read().await;
        let mut names: Vec<String> = Self::visible(&guard, cwd)
            .into_iter()
            .map(|s| s.name.clone())
            .collect();
        names.sort();
        names
    }

    /// server 状态（/api/mcp/servers 与前端展示）。
    pub async fn status(&self, cwd: &str) -> Vec<serde_json::Value> {
        let guard = self.servers.read().await;
        Self::visible(&guard, cwd)
            .into_iter()
            .map(|s| {
                let (status, error, tools) = match &s.status {
                    McpStatus::Idle => ("idle", None, Vec::new()),
                    McpStatus::Connecting => ("connecting", None, Vec::new()),
                    McpStatus::Connected { tools, .. } => (
                        "connected",
                        None,
                        tools.iter().map(|t| t.name.clone()).collect(),
                    ),
                    McpStatus::Failed { error, .. } => ("failed", Some(error.clone()), Vec::new()),
                };
                serde_json::json!({
                    "name": s.name,
                    "transport": if s.config.url.is_some() { "http" } else { "stdio" },
                    "lifecycle": s.config.lifecycle.as_deref().unwrap_or("eager"),
                    // 展示字段（未配置 / 纯空白 = 空串，字段恒在场）：与首轮上下文段
                    // 共用 `when_use_text()`，界面上看到的与模型看到的必然是同一份。
                    "whenUse": s.config.when_use_text(),
                    "enabled": s.config.enabled,
                    "source": s.source.as_str(),
                    // 项目条目所属的工作区根（归一化键）；全局条目为 `null`。
                    // 前端据此把「这个 server 来自哪个工程」说清楚——同名条目在全局层与
                    // 各项目层可以共存，只给 `source=project` 无法区分它们。
                    "configRoot": s.root_key(),
                    "status": status,
                    "error": error,
                    "tools": tools,
                })
            })
            .collect()
    }

    /// 健康自省用的 MCP 指标：(总数, 已连接, 未连接, 失败)。
    ///
    /// 供 `/api/health` 反映「MCP 活着但全不可用」这类半死状态——恒 `ok` 的裸状态
    /// 无法区分健康与僵死（见 7x24 服务器标准）。
    pub async fn health_stats(&self) -> (usize, usize, usize, usize) {
        let guard = self.servers.read().await;
        let total = guard.len();
        let connected = guard.iter().filter(|s| s.is_connected()).count();
        let failed = guard
            .iter()
            .filter(|s| matches!(s.status, McpStatus::Failed { .. }))
            .count();
        let idle = total - connected - failed;
        (total, connected, idle, failed)
    }

    /// 失败条目的种类计数 `(永久, 瞬态)`，供健康读数区分「修配置就好」与「等等就好」。
    ///
    /// 为什么需要它：该改什么只能由这份拆分回答（改配置 vs 再等等）。
    /// MCP 失败**不再参与** `/api/health` 的 `status` 判定（见 `health::snapshot` 的判据分族：
    /// 外部能力缺失不等于进程不可用），因此这里与 `failed_detail[].kind` 是这份区分的唯一出口。
    pub async fn failure_kinds(&self) -> (usize, usize) {
        let guard = self.servers.read().await;
        let mut permanent = 0usize;
        let mut transient = 0usize;
        for s in guard.iter() {
            if let McpStatus::Failed { kind, .. } = &s.status {
                match kind {
                    McpFailureKind::Permanent => permanent += 1,
                    McpFailureKind::Transient => transient += 1,
                }
            }
        }
        (permanent, transient)
    }

    /// 失败条目的 `(名称, 原因, 种类)`，供 `/api/health` 点名并说明该改什么。
    pub async fn failed_details(&self) -> Vec<(String, String, McpFailureKind)> {
        let guard = self.servers.read().await;
        let mut out: Vec<(String, String, McpFailureKind)> = guard
            .iter()
            .filter_map(|s| match &s.status {
                McpStatus::Failed { error, kind } => Some((s.name.clone(), error.clone(), *kind)),
                _ => None,
            })
            .collect();
        out.sort();
        out
    }
}
