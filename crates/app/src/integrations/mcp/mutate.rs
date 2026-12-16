//! 变更与持久化：断开、重连、启用开关、写回配置
//!
//! **`impl McpManager` 在原文件里是一整块**，切分后每个承载它的文件各写一个同类型
//! `impl` 块（Rust 允许）：`implHead` / `implTail` 显式声明接缝，不靠猜。

use crate::integrations::mcp::{
    project_config_path_for, read_config_file, McpConfigFile, McpManager, McpServerConfig,
    McpStatus,
};

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

impl McpManager {
    /// 断开指定 server（Connected → Idle；drop running 句柄即关闭子进程 / HTTP 连接）。
    /// 返回是否找到该 server。
    ///
    /// 递增 `generation`：让任何有在飞连接的 `connect_many` 在写回时判定失效，
    /// 丢弃那一次连接结果（否则它是「点了停止但它自己又连上」的成因）。
    pub async fn disconnect(&self, cwd: &str, name: &str) -> bool {
        let Some(addr) = self.addr_in_view(cwd, name).await else {
            return false;
        };
        let found = {
            let mut guard = self.servers.write().await;
            match guard.iter_mut().find(|s| s.matches(&addr)) {
                Some(s) => {
                    s.generation = s.generation.wrapping_add(1);
                    s.status = McpStatus::Idle;
                    tracing::info!(server = %name, root = addr.root.as_deref().unwrap_or(""), "MCP server 已断开");
                    true
                }
                None => false,
            }
        };
        if found {
            // 断开使该 server 的工具从下发集合消失：通知每个工具轮重建。
            self.bump_revision();
        }
        found
    }

    /// 断开并立即重连指定 server（设置页「重连」按钮）。
    pub async fn reconnect(&self, cwd: &str, name: &str) {
        let Some(addr) = self.addr_in_view(cwd, name).await else {
            return;
        };
        self.disconnect(cwd, name).await;
        self.connect_many(&[addr]).await;
    }

    /// 重连单个 server 并返回**可展示的结构化结果**（供 `mcp_reconnect` 工具返回）。
    /// 成功：`{ok: true, name, status: "connected", tools: [...], tools_count}`；
    /// 失败：`{ok: false, name, error}`（status 仍为 idle/failed）。
    pub async fn reconnect_status(&self, cwd: &str, name: &str) -> serde_json::Value {
        self.reconnect(cwd, name).await;
        let addr = self.addr_in_view(cwd, name).await;
        let guard = self.servers.read().await;
        let Some(s) = addr
            .as_ref()
            .and_then(|a| guard.iter().find(|s| s.matches(a)))
        else {
            return serde_json::json!({ "ok": false, "name": name, "error": format!("未找到 MCP server `{name}`") });
        };
        match &s.status {
            McpStatus::Connected { tools, .. } => {
                let names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
                serde_json::json!({
                    "ok": true, "name": name, "status": "connected",
                    "tools": names, "tools_count": names.len(),
                })
            }
            McpStatus::Failed { error, .. } => {
                serde_json::json!({ "ok": false, "name": name, "status": "failed", "error": error })
            }
            _ => {
                serde_json::json!({ "ok": false, "name": name, "status": "idle", "error": "连接未建立（lazy 未触发或已断开）" })
            }
        }
    }

    /// 启用/禁用 server：更新内存配置 → 写回 mcp.json → 禁用则断开、启用则立即连接。
    ///
    /// 写回目标是 [`crate::integrations::mcp::McpServer::config_root`] 指向的那份文件（不是靠 `source` 猜）：
    /// 同名条目在全局层与多个项目层可以共存，只看 `source` 会把所有项目条目写进
    /// 「最近一个根」的配置文件。
    pub async fn set_enabled(&self, cwd: &str, name: &str, enabled: bool) -> Result<(), String> {
        let Some(addr) = self.addr_in_view(cwd, name).await else {
            return Err(format!("未找到 MCP server `{name}`"));
        };
        {
            let mut guard = self.servers.write().await;
            let Some(s) = guard.iter_mut().find(|s| s.matches(&addr)) else {
                return Err(format!("未找到 MCP server `{name}`"));
            };
            s.config.enabled = enabled;
            if !enabled {
                // 递增 generation：禁用是有意要让该 server 停下来，
                // 在飞的连接不得把状态拨回 Connected（那等于静默恢复已禁用项）。
                s.generation = s.generation.wrapping_add(1);
                s.status = McpStatus::Idle;
            }
        }
        self.persist_config()
            .await
            .map_err(|e| format!("写回 mcp.json 失败: {e}"))?;
        if enabled {
            tracing::info!(server = %name, "MCP server 已启用，立即连接");
            self.connect_many(&[addr]).await;
        } else {
            // 禁用即断开：其工具必须从下一个工具轮起从下发集合消失。连接路径自己会
            // 在写回 Connected 时递增代次，禁用这条路径（直接置 Idle）得自己来。
            self.bump_revision();
            tracing::info!(server = %name, "MCP server 已禁用");
        }
        Ok(())
    }

    /// 把当前内存配置按**归属**写回各自的文件（保持与 pi / Claude Desktop 兼容的 camelCase 格式）：
    /// - `source = Global` 的条目 → `<数据目录>/mcp.json`；
    /// - `source = Project` 的条目 → **它自己那个根**的 `<根>/.coder/mcp.json`。
    ///
    /// 这样项目级配置不会被全局设置页的开关「拉平」到全局文件，也不会把 A 工程的条目
    /// 写进 B 工程的配置文件（多根共存后后者是必然发生的，只要按 `source` 一刀切）。
    async fn persist_config(&self) -> anyhow::Result<()> {
        let snapshot: Vec<(String, McpServerConfig, Option<PathBuf>)> = {
            let guard = self.servers.read().await;
            guard
                .iter()
                .map(|s| (s.name.clone(), s.config.clone(), s.config_root.clone()))
                .collect()
        };
        // 根键 → 原始路径（落盘要用原始路径，归一化键只是标识）。
        let root_paths: BTreeMap<String, PathBuf> = {
            let guard = self.roots.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .map(|(k, r)| (k.clone(), r.path.clone()))
                .collect()
        };
        let mut global: BTreeMap<String, McpServerConfig> = BTreeMap::new();
        let mut projects: BTreeMap<String, BTreeMap<String, McpServerConfig>> = BTreeMap::new();
        for (name, config, root) in snapshot {
            match root.as_deref().and_then(std::path::Path::to_str) {
                None => {
                    global.insert(name, config);
                }
                Some(key) => {
                    projects
                        .entry(key.to_string())
                        .or_default()
                        .insert(name, config);
                }
            }
        }
        // 写回是「以内存快照**整份覆盖**盘上那份」，所以先确认这份快照真的是从盘上读出来的。
        //
        // 护栏（2026-12 对抗审查 P1，不可逆数据丢失）：若某 scope 的上一次读盘失败，
        // 内存里它那份是**空的**（或上一次成功读到的旧值）+ 本次改动。用空的那份去写，
        // 就是把用户整份配置抹成 `{"mcpServers": {}}`——写回成功、界面全绿、无副本。
        // 现实触发序列：改 mcp.json 时把一个字段写成字符串（`"enabled": "false"`），
        // 整份解析失败 → 内存空 → 用户下次在设置页点「禁用」→ 盘上一条不剩。
        let failed: BTreeSet<String> = {
            let guard = self.read_failed.lock().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        let scope_failed = |key: &str| failed.contains(key);
        if scope_failed("") {
            anyhow::bail!(
                "全局 mcp.json 当前读不出来（语法或字段类型错误），为免抹掉已有配置，本次改动没有写回。\
                 先修好 {} 再重试。",
                self.config_path().display()
            );
        }
        // 仅当该来源有条目、或该文件原本就存在时才写回：避免凭空创建空的 mcp.json
        // （例：只在全局配置了 server 时，不能凭空在每个工作区里造出空项目文件）。
        write_config_if_needed(&self.config_path(), global)?;
        for (key, entries) in projects {
            let Some(path) = root_paths.get(&key) else {
                // 根已不在注册表（被回收）却有归属于它的条目：说明对账漏了一处。
                // 不写回（会凭空造出一个工作区的配置文件），但必须让它可被归因。
                tracing::error!(root = %key, "MCP 条目所属的工作区根不在注册表里，跳过写回");
                continue;
            };
            if scope_failed(&key) {
                anyhow::bail!(
                    "工作区 {key} 的 .coder/mcp.json 当前读不出来（语法或字段类型错误），\
                     为免抹掉已有配置，本次改动没有写回。先修好那份文件再重试。"
                );
            }
            write_config_if_needed(&project_config_path_for(path), entries)?;
        }
        Ok(())
    }
}

/// 有条目或文件已存在时写回；否则什么都不做。
///
/// 写回前**重读原文件取走本仓不认识的顶层键**（[`McpConfigFile::extra`]）：不带上就等于
/// 把它们静默删掉（写回是整份覆盖）。这里读失败不回退到拒绝写回——调用方已经单独
/// 确认过该层读盘是成功的（`read_failed` 护栏），此处的失败只能是极罕见的第二次 I/O 意外；
/// 而「读不到就丢失未知键」比「因为多一层读而写不回去」更接近原状。
fn write_config_if_needed(
    path: &std::path::Path,
    mut entries: BTreeMap<String, McpServerConfig>,
) -> anyhow::Result<()> {
    let exists = path.exists();
    if entries.is_empty() && !exists {
        return Ok(());
    }
    // 一次读就把两件事办完：顶层未知键、以及**其它条目**的未知键（本次只改一个条目时，
    // 其余条目在内存里的 `extra` 可能已丢失）。
    let (extra, prev_servers) = if exists {
        match read_config_file(path) {
            Ok(prev) => (prev.extra, prev.mcp_servers),
            Err(e) => {
                tracing::warn!(path = %path.display(), "写回前重读失败，未知键无法合并保留: {e}");
                (BTreeMap::new(), std::collections::HashMap::new())
            }
        }
    } else {
        (BTreeMap::new(), std::collections::HashMap::new())
    };
    for (name, prev_cfg) in prev_servers {
        if let Some(cur) = entries.get_mut(&name) {
            for (k, v) in prev_cfg.extra {
                cur.extra.entry(k).or_insert(v);
            }
        }
    }
    let cfg = McpConfigFile {
        mcp_servers: entries.into_iter().collect(),
        extra,
    };
    let json = serde_json::to_string_pretty(&cfg)?;
    crate::platform::text::write_atomic(path, &json)
}
