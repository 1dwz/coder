//! 连接编排：eager 连接、批量连接、卡死收敛
//!

use crate::integrations::plugins::{connect_plugin, Plugin, PluginManager, PluginStatus};

impl PluginManager {
    /// 连接全部 enabled 插件（并发），失败仅标记。
    pub async fn connect_eager(&self) {
        let names: Vec<String> = self
            .plugins
            .read()
            .await
            .iter()
            .filter(|p| p.config.enabled)
            .map(|p| p.config.name.clone())
            .collect();
        self.connect_many(&names).await;
    }

    /// 尝试连接全部未连接的 enabled 插件（任务开始时调用；连接失败重试）。
    pub async fn ensure_all_connected(&self) {
        let names: Vec<String> = self
            .plugins
            .read()
            .await
            .iter()
            .filter(|p| p.config.enabled && !p.is_connected())
            .map(|p| p.config.name.clone())
            .collect();
        self.connect_many(&names).await;
    }

    /// 并发连接指定插件（每个失败独立记录，互不影响）。
    /// 并发连接指定插件（每个失败独立记录）。
    ///
    /// **写回连接结果时必须校验「期望代次」**（见 `Plugin::generation`）：连接是异步且慢的，
    /// 而期间用户可能按「断开」或「禁用」——若写回只看名字，在飞连接会把刚置下的 `Idle`
    /// 又拨回 `Connected`（界面上表现为「点了断开，过一会它自己又连上了」）。
    pub(in crate::integrations::plugins) async fn connect_many(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        // 标记 Connecting 并取回各自的期望代次；代次在此递增而非写回时比名字。
        let mut want_generation: Vec<(String, u64)> = Vec::with_capacity(names.len());
        {
            let mut guard = self.plugins.write().await;
            for p in guard.iter_mut() {
                if names.contains(&p.config.name) && p.config.enabled && !p.is_connected() {
                    p.generation = p.generation.wrapping_add(1);
                    let gen = p.generation;
                    p.status = PluginStatus::Connecting;
                    want_generation.push((p.config.name.clone(), gen));
                }
            }
        }
        let mut set = tokio::task::JoinSet::new();
        let mut pending: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            let name = name.clone();
            let cfg = {
                let guard = self.plugins.read().await;
                guard
                    .iter()
                    .find(|p| p.config.name == name)
                    .map(|p| p.config.clone())
            };
            let Some(cfg) = cfg else { continue };
            pending.push(name.clone());
            let http = self.http.clone();
            set.spawn(async move {
                let r = connect_plugin(&http, &cfg).await;
                (name.clone(), r)
            });
        }
        let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(res) = set.join_next().await {
            match res {
                Ok((name, Ok((manifest, tools)))) => {
                    claimed.insert(name.clone());
                    let mut guard = self.plugins.write().await;
                    if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
                        // 代次/状态校验：期间被断开、禁用或重建过的插件不认这次结果，
                        // 直接丢弃（否则是「点了断开它自己又连上」的成因）。
                        if !Self::accepts_connect_result(p, &want_generation) {
                            tracing::info!(
                                plugin = %name,
                                "连接完成时该插件已被断开/禁用/重建，丢弃本次连接结果（不复活）"
                            );
                            continue;
                        }
                        tracing::info!(plugin = %name, tools = tools.len(), "插件已连接");
                        p.status = PluginStatus::Connected { manifest, tools };
                        // 工具集合变了：让每个工具轮的能力边界比较察觉
                        // （与 `mcp` 侧连接成功时同一条，见 `McpManager::bump_revision`）。
                        self.bump_revision();
                    }
                }
                Ok((name, Err(error))) => {
                    claimed.insert(name.clone());
                    tracing::error!(plugin = %name, "插件连接失败: {error}");
                    let mut guard = self.plugins.write().await;
                    if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
                        // 同样要校验：被断开/禁用的插件不应因一个失败的在飞连接而被标成 Failed。
                        if Self::accepts_connect_result(p, &want_generation) {
                            p.status = PluginStatus::Failed { error };
                        }
                    }
                }
                Err(e) => {
                    // 任务 panic/取消：从 pending 中挑一个尚未被认领的名字标记 Failed，
                    // 否则该插件永久停留在 Connecting（状态机必须收敛到终态）。
                    let orphan = pending.iter().find(|n| !claimed.contains(*n)).cloned();
                    match orphan {
                        Some(name) => {
                            claimed.insert(name.clone());
                            tracing::error!(plugin = %name, "插件连接任务 panic 或被取消: {e}");
                            let mut guard = self.plugins.write().await;
                            if let Some(p) = guard.iter_mut().find(|p| p.config.name == name) {
                                if Self::accepts_connect_result(p, &want_generation) {
                                    p.status = PluginStatus::Failed {
                                        error: format!("连接任务异常终止: {e}"),
                                    };
                                }
                            }
                        }
                        None => tracing::error!("插件连接任务 panic，但无法定位对应插件: {e}"),
                    }
                }
            }
        }
        self.fail_stuck_connecting(&want_generation).await;
    }

    /// 本次连接结果是否该被写回：该插件仍处于「本次尝试标记的 Connecting」且代次未变。
    ///
    /// 三种使它失效的情形：`disconnect`（→ Idle）、`set_enabled(false)`（→ Idle）、
    /// `reconcile` 重建条目（配置变了），以及另一轮 `connect_many` 抢先（代次已递增）。
    fn accepts_connect_result(p: &Plugin, want: &[(String, u64)]) -> bool {
        matches!(p.status, PluginStatus::Connecting)
            && want
                .iter()
                .any(|(n, g)| *n == p.config.name && *g == p.generation)
    }

    /// 收尾兜底：把 `targets` 中仍停留在「本次尝试标记的 `Connecting`」的插件标记为 `Failed`。
    ///
    /// **判据必须复用 [`Self::accepts_connect_result`]**（状态 + 代次）：只看状态时会把
    /// 「另一轮已经在飞」的连接判成失败，并把它真正的结果丢掉（MCP 侧同形，注释在
    /// `mcp/connect.rs::fail_stuck_connecting`）。
    async fn fail_stuck_connecting(&self, targets: &[(String, u64)]) {
        let mut guard = self.plugins.write().await;
        for p in guard.iter_mut() {
            if Self::accepts_connect_result(p, targets) {
                tracing::error!(plugin = %p.config.name, "插件连接未返回结果，标记为失败");
                p.status = PluginStatus::Failed {
                    error: "连接未返回结果（任务异常终止）".to_string(),
                };
            }
        }
    }
}
