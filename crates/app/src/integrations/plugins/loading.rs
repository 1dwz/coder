//! 配置加载与对账：load / reload / reconcile
//!

use crate::integrations::plugins::{parse_plugins_file, Plugin, PluginManager, PluginStatus};

use crate::platform::hot_reload::config_eq;
use crate::platform::hot_reload::ReloadOutcome;
use std::path::Path;
use tokio::sync::RwLock;
impl PluginManager {
    /// 当前**工具集合代次**（见 [`PluginManager::revision`] 字段）。
    ///
    /// 无锁读，供 agent 循环每轮比对用（与 `mcp.revision()` 同一形态）。
    pub fn revision(&self) -> u64 {
        self.revision.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 已连接插件及其工具清单**可能**已变化：代次 +1。
    ///
    /// 所有改变连接状态的地方都必须调用——连接写回、断开、禁用、热重载对账。
    /// 漏一处不会报错，症状是「那个动作之后模型仍看到旧工具清单」。
    pub(in crate::integrations::plugins) fn bump_revision(&self) {
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    /// 加载 `data_dir/plugins.json`。配置缺失 → 空管理器；配置损坏 → 记录错误，空管理器
    /// （不阻塞服务启动）。`http` 为共享客户端（见 `llm::build_client`）。
    ///
    /// 记录文件指纹，供 [`PluginManager::reload_if_changed`] 判定后续变更。
    /// **读不出来时不记录指纹**：一旦记下，`current == known` 就会直接 return，
    /// 用户修好文件也不重读（只能手动重载）。不记则周期任务下一轮自然重试。
    pub fn load(data_dir: &Path, http: reqwest::Client) -> Self {
        let path = data_dir.join("plugins.json");
        let (plugins, fp, read_failed) = match parse_plugins_file(&path) {
            Ok(v) => (v, crate::platform::hot_reload::fingerprint_of(&path), false),
            Err(e) => {
                tracing::warn!("plugins.json 读不出来，按空配置启动且不记指纹（下一轮重试）: {e}");
                (Vec::new(), None, true)
            }
        };
        Self {
            data_dir: data_dir.to_path_buf(),
            plugins: RwLock::new(plugins),
            http,
            fingerprint: std::sync::Mutex::new(fp),
            read_failed: std::sync::atomic::AtomicBool::new(read_failed),
            revision: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// 文件监测：比较 `plugins.json` 指纹，变化则重读并**差量对账**。
    ///
    /// 返回 `Some(ReloadOutcome)` 表示确实发生了重载（即使条目无变化，如仅格式变动），
    /// `None` 表示文件未变化（绝大多数轮次走此路径，仅一次 `metadata` 调用）。
    ///
    /// 这是「AI 自己写/改 `plugins.json` 指向自建插件服务器，无需重启即可调试」的实现基础，
    /// 也是 7x24 不重启下配置漂移的自愈路径（对齐 `mcp.rs` 的同名机制）。
    ///
    /// 对账规则（以重读后的文件为准，内存为差量）：
    /// - 新增的插件 → 加入并（enabled 时）连接；
    /// - 删除的插件 → 移除；
    /// - 配置变更（url / vars / enabled）→ 保留名称，更新配置并重连以拉取新 manifest；
    /// - 配置未变 → 保留现有连接状态，不做任何多余重连。
    pub async fn reload_if_changed(&self) -> Option<ReloadOutcome> {
        let path = self.config_path();
        let current = crate::platform::hot_reload::fingerprint_of(&path);
        {
            let known = self.fingerprint.lock().unwrap_or_else(|e| e.into_inner());
            if *known == current {
                return None;
            }
        }
        // **指纹必须取在读之前**（与 `mcp::McpManager::reload_if_changed` 同一纪律）：
        // `reload` 内部要 `connect_many`（拉 HTTP manifest，秒级窗口），
        // 若在对账**之后**才取指纹，这整段窗口里对文件的改动会被当成「已生效」记下——
        // 内存是 A、盘上是 B、指纹相等 → 永不重载，无任何提示。
        Some(self.reload_with_fp(current).await)
    }

    /// 无条件重读配置并对账（不受指纹限制）。供手动重载 API 使用。
    pub async fn reload(&self) -> ReloadOutcome {
        let fp = crate::platform::hot_reload::fingerprint_of(&self.config_path());
        self.reload_with_fp(fp).await
    }

    /// `fp` 是**开始读之前**取下的指纹（见 [`PluginManager::reload_if_changed`]）。
    ///
    /// 读不出来就**什么都不动**：不对账（那会把内存里的好插件当「文件里删了」而清空）、
    /// 不推进指纹（推进了就是「把这次没读成记成已生效」，文件完好却永不重读）。
    async fn reload_with_fp(
        &self,
        fp: crate::platform::hot_reload::FileFingerprint,
    ) -> ReloadOutcome {
        let path = self.config_path();
        match parse_plugins_file(&path) {
            Ok(desired) => {
                let recovered = self
                    .read_failed
                    .swap(false, std::sync::atomic::Ordering::AcqRel);
                if recovered {
                    tracing::info!("plugins.json 恢复可读，重新对账");
                }
                let outcome = self.reconcile(desired).await;
                // 对账成功后刷新指纹（读前那只）：否则文件不变时会每轮重复重载。
                *self.fingerprint.lock().unwrap_or_else(|e| e.into_inner()) = fp;
                outcome
            }
            Err(e) => {
                let first = !self
                    .read_failed
                    .swap(true, std::sync::atomic::Ordering::AcqRel);
                // 只在**首次**失败时 warn：周期任务每轮都重试，逐轮打日志会把一个
                // 静态的坏文件刷成一片噪声，而真正的新信息只有「开始坏了」。
                if first {
                    tracing::warn!("plugins.json 读不出来，条目与指纹保持不变: {e}");
                }
                ReloadOutcome::default()
            }
        }
    }

    /// 把当前内存条目对账到 `desired`（重读后的文件视图）。返回变更摘要。
    ///
    /// 解析前的临时状态：新读入的条目一律 `Idle`，需要连接的名字在锁外统一
    /// `connect_many`，避免持锁等待网络。
    async fn reconcile(&self, desired: Vec<Plugin>) -> ReloadOutcome {
        let mut added: Vec<String> = Vec::new();
        let mut changed: Vec<String> = Vec::new();
        let mut removed: Vec<String> = Vec::new();
        let mut to_connect: Vec<String> = Vec::new();
        {
            let mut guard = self.plugins.write().await;
            let mut next: Vec<Plugin> = Vec::with_capacity(desired.len());
            for want in desired {
                let eager = want.config.enabled;
                match guard.iter().position(|p| p.config.name == want.config.name) {
                    None => {
                        let name = want.config.name.clone();
                        next.push(want);
                        added.push(name.clone());
                        if eager {
                            to_connect.push(name);
                        }
                    }
                    Some(idx) => {
                        let existing = guard.remove(idx);
                        let existing_generation = existing.generation;
                        let name = want.config.name.clone();
                        if config_eq(&existing.config, &want.config) {
                            // 未变：保留现有连接状态（不断开、不重连）
                            next.push(existing);
                        } else {
                            // 变更：置 Idle（丢弃旧工具集），稍后按 eager 重连拉新 manifest。
                            // 代次继续递增（不从 0 重计）：让变更前发出的在飞连接也失效，
                            // 否则旧配置的连接结果会写到新条目上。
                            next.push(Plugin {
                                config: want.config,
                                status: PluginStatus::Idle,
                                generation: existing_generation.wrapping_add(1),
                            });
                            changed.push(name.clone());
                            if eager {
                                to_connect.push(name);
                            }
                        }
                    }
                }
            }
            // 剩下的都是被文件删除的插件
            for p in guard.drain(..) {
                removed.push(p.config.name);
            }
            *guard = next;
        }
        if !to_connect.is_empty() {
            self.connect_many(&to_connect).await;
        }
        // 增删改都可能改变工具集合（改配置也许换了 url、删掉的插件工具要消失）：
        // 有变更就递增代次（与 `mcp::reconcile_scope` 同条）。
        if !added.is_empty() || !changed.is_empty() || !removed.is_empty() {
            self.bump_revision();
        }
        let outcome = ReloadOutcome {
            added,
            changed,
            removed,
        };
        outcome.log_if_changed("插件");
        outcome
    }
}
