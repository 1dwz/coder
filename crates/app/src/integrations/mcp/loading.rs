//! 配置加载与对账：load / 根登记 / reload / 根回收 / reconcile
//!
//! **`impl McpManager` 在原文件里是一整块**，切分后每个承载它的文件各写一个同类型
//! `impl` 块（Rust 允许）：`implHead` / `implTail` 显式声明接缝，不靠猜。

use crate::integrations::mcp::{
    project_config_path_for, read_scope, root_key, EntryKey, McpManager, McpServer, McpStatus,
    RootEntry, MAX_PROJECT_ROOTS, PROJECT_ROOT_IDLE_KEEP,
};

use crate::platform::hot_reload::{fingerprint_of, FileFingerprint, ReloadOutcome};

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;
use tokio::sync::RwLock;

impl McpManager {
    /// 加载**全局**配置（`<数据目录>/mcp.json`）。
    ///
    /// 项目层不在这里加载：它按会话 cwd 解析（见模块文档），由
    /// [`McpManager::ensure_eager_connected`] / [`McpManager::reload`] /
    /// [`McpManager::reload_if_changed`] 按需登记根。
    /// 启动期把某个目录当成「项目根」加载成单例，正是「换目录开会话被完全忽略」的成因。
    pub fn load(data_dir: &Path) -> Self {
        Self::assemble(data_dir, Vec::new())
    }

    /// 同 [`McpManager::load`]，额外把一个工作区根登记进注册表（**不建立连接**）。
    ///
    /// 仅测试用：生产路径不预登记根，根由真实会话的 cwd 带进来
    /// （见 `McpManager::ensure_eager_connected`）——预登记一个目录正是「启动期把某个
    /// 目录当项目根」的旧形态。
    #[cfg(test)]
    pub fn load_with_project(data_dir: &Path, project_dir: &Path) -> Self {
        let roots: Vec<(String, PathBuf)> = root_key(&project_dir.to_string_lossy())
            .into_iter()
            .map(|k| (k, project_dir.to_path_buf()))
            .collect();
        Self::assemble(data_dir, roots)
    }

    /// 构造：读全局文件 + 逐个读已给定的项目根。
    ///
    /// 读不出来的 scope 记入 [`McpManager::read_failed`] 并**不记录它的指纹**：
    /// 指纹一旦记下，下一轮 `current == known` 就直接 `continue`，这个 scope 会永久失配
    /// （用户修好文件也不生效，只能手动 `POST /api/mcp/reload`）。不记则下一轮自然重试。
    fn assemble(data_dir: &Path, roots: Vec<(String, PathBuf)>) -> Self {
        let global = data_dir.join("mcp.json");
        let mut failed: BTreeSet<String> = BTreeSet::new();
        let (mut servers, global_fp) = match read_scope(&global, None) {
            Ok(v) => (v, fingerprint_of(&global)),
            Err(_) => {
                failed.insert(String::new());
                (Vec::new(), None)
            }
        };
        let mut registry: BTreeMap<String, RootEntry> = BTreeMap::new();
        for (key, path) in roots {
            let file = project_config_path_for(&path);
            let fp = match read_scope(&file, Some(&key)) {
                Ok(v) => {
                    servers.extend(v);
                    fingerprint_of(&file)
                }
                Err(_) => {
                    failed.insert(key.clone());
                    None
                }
            };
            registry.insert(
                key,
                RootEntry {
                    path,
                    fp,
                    last_used: Instant::now(),
                },
            );
        }
        sort_entries(&mut servers);
        Self {
            data_dir: data_dir.to_path_buf(),
            servers: RwLock::new(servers),
            roots: Mutex::new(registry),
            global_fp: Mutex::new(global_fp),
            read_failed: Mutex::new(failed),
            revision: AtomicU64::new(0),
        }
    }

    /// 当前工具集合代次（见字段文档）。读取代次是廉价的无锁读。
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// 工具集合可能已变化：代次 +1。所有改变连接状态的地方都要调用。
    pub(in crate::integrations::mcp) fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }

    /// 全局配置文件路径（`<数据目录>/mcp.json`）。
    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("mcp.json")
    }

    /// 某个工作区的项目级配置文件路径（`<cwd>/.coder/mcp.json`）。
    ///
    /// `cwd` 为空（没有工作区）⇒ `None`：**没有**「默认项目根」这回事。
    /// 旧实现返回进程启动目录下的那一份，是「换了目录开会话却仍读启动目录配置」的病根。
    pub fn project_config_path(&self, cwd: &str) -> Option<PathBuf> {
        root_key(cwd).map(|_| project_config_path_for(Path::new(cwd.trim())))
    }

    /// 全局与项目配置文件路径（供前端展示与日志）。项目那侧 `None` = 当前没有工作区。
    pub fn config_paths(&self, cwd: &str) -> (PathBuf, Option<PathBuf>) {
        (self.config_path(), self.project_config_path(cwd))
    }

    /// 登记一个工作区根（若未登记）并刷新它的 LRU 时刻；**若其项目文件有变化则对账**。
    ///
    /// 这是「项目层随会话出现」的唯一入口：一个根第一次被需要时在这里登记，
    /// 之后由 [`McpManager::reload_if_changed`] 负责守护它。
    ///
    /// 返回 `Some(outcome)` 表示本次确实读入/变更过（新根或文件变了）。
    ///
    /// `pub(crate)`：清单类端点也要先登记根（设置页常在没有活跃任务时打开，
    /// 不登记就只列全局层——用户会以为「项目里配的 server 凭空没了」）。
    pub(crate) async fn ensure_root(&self, cwd: &str) -> Option<ReloadOutcome> {
        let key = root_key(cwd)?;
        let (path, known, is_new) = {
            let mut guard = self.roots.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get_mut(&key) {
                Some(entry) => {
                    entry.last_used = Instant::now();
                    (entry.path.clone(), entry.fp, false)
                }
                None => {
                    let path = PathBuf::from(cwd.trim());
                    let file = project_config_path_for(&path);
                    let fp = fingerprint_of(&file);
                    guard.insert(
                        key.clone(),
                        RootEntry {
                            path: path.clone(),
                            fp,
                            last_used: Instant::now(),
                        },
                    );
                    (path, fp, true)
                }
            }
        };
        let file = project_config_path_for(&path);
        let current = fingerprint_of(&file);
        // 新登记的根即使文件不存在、没有条目，也算「处理过」——它现在被注册表盯着了，
        // 文件以后出现时周期任务会发现（这正是「刚创建的项目配置立刻可用」的基础）。
        if !is_new && current == known {
            return None;
        }
        // 读失败时不推进指纹（否则下一轮 `current == known` 直接 continue，永久失配），
        // 也不假装「处理过了」——返回 None 让调用方知道什么都没发生。
        let outcome = self.reload_scope(Some(&key), &file).await?;
        if let Some(r) = self
            .roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&key)
        {
            r.fp = current;
        }
        Some(outcome)
    }

    /// 文件监测：比较全局文件与**每个已登记根**的项目文件指纹，变化则重读并差量对账；
    /// 并把注册表收敛到 `active_roots`（登记新根、回收无引用的根）。
    ///
    /// 返回 `Some(ReloadOutcome)` 表示确实发生了重载（即使条目无变化，如仅格式变动），
    /// `None` 表示没有变化（绝大多数轮次走此路径，仅若干次 `metadata` 调用）。
    ///
    /// 对账规则（以重读后的文件为准，内存为差量）：
    /// - 新增的 server → 加入并（enabled 时）连接；
    /// - 删除的 server → 移除（drop 连接句柄即断开子进程 / HTTP）；
    /// - 配置变更（比较序列化后的条目）→ 保留名称，更新配置并重连；
    /// - 配置未变 → 保留现有连接状态，不做任何多余重连。
    ///
    /// 这是「外部改/恢复 `mcp.json` 无需重启」的实现基础，也是 7x24 不重启下
    /// 配置漂移的自愈路径。
    pub async fn reload_if_changed(&self, active_roots: &[String]) -> Option<ReloadOutcome> {
        let mut outcome = ReloadOutcome::default();
        let mut touched = false;
        // ① 活跃根：登记（新根要立刻读入，否则它的项目配置要等下次有人来才生效）。
        for cwd in active_roots {
            if let Some(o) = self.ensure_root(cwd).await {
                outcome.merge(o);
                touched = true;
            }
        }
        // ② 全局文件。
        let global = self.config_path();
        let current = fingerprint_of(&global);
        if *self.global_fp.lock().unwrap_or_else(|e| e.into_inner()) != current {
            // 读失败：**不推进指纹、不动内存条目**。
            // 推进了指纹 = 把「这次没读成」记成「已生效」，文件完好却永远不再重读；
            // 动内存 = 把 I/O 抖动变成「服务器全消失」（连接被 drop）。
            if let Some(o) = self.reload_scope(None, &global).await {
                outcome.merge(o);
                *self.global_fp.lock().unwrap_or_else(|e| e.into_inner()) = current;
                touched = true;
            }
        }
        // ③ 已登记根：**未变化的根一个连接都不动**（否则热重载会退化成全量重连）。
        let roots: Vec<(String, PathBuf, FileFingerprint)> = {
            let guard = self.roots.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .map(|(k, r)| (k.clone(), r.path.clone(), r.fp))
                .collect()
        };
        for (key, path, known) in roots {
            let file = project_config_path_for(&path);
            let current = fingerprint_of(&file);
            if current == known {
                continue;
            }
            let outcome = self.reload_scope(Some(&key), &file).await;
            if outcome.is_none() {
                continue;
            }
            if let Some(r) = self
                .roots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&key)
            {
                r.fp = current;
            }
            touched = true;
        }
        // ④ 回收无引用的根。
        let pruned = self.prune_roots(active_roots).await;
        if pruned.has_changes() {
            outcome.merge(pruned);
            touched = true;
        }
        touched.then_some(outcome)
    }

    /// 无条件重读配置并对账（不受指纹限制）。供手动重载 API 使用。
    ///
    /// `cwd` 非空 ⇒ 重载全局层 + 该工作区的项目层；`cwd` 为空 ⇒ 重读全局层与
    /// **全部已登记根**（「重载配置」按钮的语义是「刷新我看到的全部配置」）。
    ///
    /// **指纹必须在读配置的同一时刻取下**，否则对账窗口内的变更会被永久丢弃——
    /// `reconcile_scope` 内部会 await 连接（本机实测 `requestTimeoutMs` 可达分钟级），
    /// 若在对账**之后**才读指纹，这整段窗口里对文件的改动会被当成「已生效」记进指纹。
    pub async fn reload(&self, cwd: &str) -> ReloadOutcome {
        // **先登记根**（可能是新的）再读：否则它的条目会落在一个不在注册表里的 scope 上，
        // 而回收只遍历注册表——那些条目与连接就永远留着（静默内存泄漏），
        // `persist_config` 也找不到它的文件路径。
        let mut outcome = self.ensure_root(cwd).await.unwrap_or_default();
        let global = self.config_path();
        let global_fp = fingerprint_of(&global);
        // 读失败不推进指纹：强制重载如果也把「这次没读成」记成「已生效」，
        // 用户修好文件后反而要再手动重载一次才生效。
        if let Some(o) = self.reload_scope(None, &global).await {
            outcome.merge(o);
            *self.global_fp.lock().unwrap_or_else(|e| e.into_inner()) = global_fp;
        }
        let roots: Vec<(String, PathBuf)> = match root_key(cwd) {
            Some(key) => {
                let registered = self
                    .roots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&key)
                    .map(|r| r.path.clone());
                match registered {
                    Some(path) => vec![(key, path)],
                    // 理论不可达（上面已登记）；万一注册失败也不凭空造路径，
                    // 只读全局层并留一行错误日志。
                    None => {
                        tracing::error!(cwd, "MCP 工作区根登记失败，本次只重载全局层");
                        Vec::new()
                    }
                }
            }
            None => {
                let guard = self.roots.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .iter()
                    .map(|(k, r)| (k.clone(), r.path.clone()))
                    .collect()
            }
        };
        for (key, path) in roots {
            let file = project_config_path_for(&path);
            let fp = fingerprint_of(&file);
            if self.reload_scope(Some(&key), &file).await.is_none() {
                continue;
            }
            if let Some(r) = self
                .roots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&key)
            {
                r.fp = fp;
            }
        }
        outcome
    }

    /// 回收「不再被引用」的项目根：不在 `active_roots` 里、且按 TTL / 上限该走的那些。
    ///
    /// 判据（有界性的唯一实现）：
    /// 1. `active_roots` 里的根**永不回收**——它们随时会被用到，丢了只会在下一次任务开始时
    ///    白付一次 stdio 冷启动；
    /// 2. 其余根空闲超过 [`PROJECT_ROOT_IDLE_KEEP`] 即回收；
    /// 3. 若剩余根数仍超过 [`MAX_PROJECT_ROOTS`]，按 LRU 补收到上限。
    ///
    /// 因此上界 = `min(活跃根数 + 上限内最近用过的根, 活跃根数 + MAX_PROJECT_ROOTS)`：
    /// 「只有活跃根」那一项由任务并发度决定（每会话至多一个活跃 run），
    /// 「最近用过的根」那一项被显式常量铐住——**不随历史会话数增长**。
    async fn prune_roots(&self, active_roots: &[String]) -> ReloadOutcome {
        let active: std::collections::BTreeSet<String> =
            active_roots.iter().filter_map(|c| root_key(c)).collect();
        let mut victims: Vec<(String, PathBuf)> = Vec::new();
        {
            let mut guard = self.roots.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let mut idle: Vec<(String, Instant)> = guard
                .iter()
                .filter(|(k, _)| !active.contains(*k))
                // 新登记的根 `last_used` 就是现在，TTL 天然保护「刚打开就结束」的会话。
                .map(|(k, r)| (k.clone(), r.last_used))
                .collect();
            // ① TTL：空闲太久的直接走。
            let mut chosen: Vec<String> = idle
                .iter()
                .filter(|(_, t)| now.saturating_duration_since(*t) >= PROJECT_ROOT_IDLE_KEEP)
                .map(|(k, _)| k.clone())
                .collect();
            // ② 上限：仍超出时按「最久未用」补收。
            if guard.len() - chosen.len() > MAX_PROJECT_ROOTS {
                idle.sort_by_key(|(_, t)| *t);
                for (k, _) in idle {
                    if guard.len() - chosen.len() <= MAX_PROJECT_ROOTS {
                        break;
                    }
                    if !chosen.contains(&k) {
                        chosen.push(k);
                    }
                }
            }
            for key in &chosen {
                if let Some(r) = guard.remove(key) {
                    victims.push((key.clone(), r.path));
                }
            }
        }
        if victims.is_empty() {
            return ReloadOutcome::default();
        }
        tracing::info!(
            roots = victims.len(),
            remaining = self.roots.lock().unwrap_or_else(|e| e.into_inner()).len(),
            "回收无引用的 MCP 项目根"
        );
        // 从注册表摘除后再丢条目：顺序反过来会让 `persist_config` 看到一个「有条目
        // 却没有根路径」的中间态并报错。
        let mut outcome = ReloadOutcome::default();
        for (key, path) in victims {
            tracing::info!(root = %path.display(), "MCP 项目根已回收（其条目与连接一并释放）");
            outcome.merge(self.reconcile_scope(Some(&key), Vec::new(), false).await);
        }
        outcome
    }

    /// 读 `path` 这一份配置文件，把它的条目对账到 `scope`（`None` = 全局层）。
    ///
    /// 指纹的形状与存储槽位（全局一个槽 / 每个根一个槽）由调用方负责——两者形状不同，
    /// 而「取指纹与读配置必须在同一瞬间」的纪律由调用方保证（它在读之前取、写回同一个值）。
    ///
    /// **读不出来就返回 `None` 且什么都没动**：既不对账（那会把内存里的好条目当「文件里
    /// 删了」而丢掉连接），也不清 `read_failed`（写回护栏还指着它）。
    async fn reload_scope(&self, scope: Option<&str>, path: &Path) -> Option<ReloadOutcome> {
        let key = scope.unwrap_or_default().to_string();
        match read_scope(path, scope) {
            Ok(desired) => {
                let recovered = self
                    .read_failed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                if recovered {
                    tracing::info!(scope = %key, "MCP 配置恢复可读，该层重新对账");
                }
                Some(self.reconcile_scope(scope, desired, true).await)
            }
            Err(e) => {
                let first = self
                    .read_failed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.clone());
                // 只在**首次**失败时 warn：周期任务每轮都会重试，逐轮打日志会把
                // 一个静态的坏文件刷成一片噪声，而真正的新信息只有「开始坏了」。
                if first {
                    tracing::warn!(
                        scope = %key,
                        "MCP 配置读不出来，该层条目与指纹保持不变（不按空配置对账）: {e}"
                    );
                }
                None
            }
        }
    }

    /// 把 `scope` 的条目对账到 `desired`（重读后的文件视图）。返回变更摘要。
    ///
    /// **只碰本 scope 的条目**：其他根与全局层的条目原样留在 `servers` 里。旧实现把
    /// 「重读后的文件视图」当成整张表，于是任意一个根的对账都会把别的根的条目当「被删除」
    /// 清掉——多根共存后这等于轮流互相清空。
    ///
    /// 需要连接的条目在锁外统一 `connect_many`，避免持锁等待网络。
    pub(in crate::integrations::mcp) async fn reconcile_scope(
        &self,
        scope: Option<&str>,
        desired: Vec<McpServer>,
        connect: bool,
    ) -> ReloadOutcome {
        let mut added: Vec<String> = Vec::new();
        let mut changed: Vec<String> = Vec::new();
        let mut removed: Vec<String> = Vec::new();
        let mut to_connect: Vec<EntryKey> = Vec::new();
        {
            let mut guard = self.servers.write().await;
            // 摘下本 scope 的现有条目，其余原样保留。
            let mut existing: Vec<McpServer> = Vec::new();
            let mut next: Vec<McpServer> = Vec::with_capacity(guard.len() + desired.len());
            for s in guard.drain(..) {
                if s.root_key() == scope {
                    existing.push(s);
                } else {
                    next.push(s);
                }
            }
            for want in desired {
                // 新增/变更后是否立即连接：仅 eager（默认）且 enabled 才连。
                // lazy 是**按需**：不自动连接（既不在这里，也不在任务开始），
                // 只由显式请求触发（AI 调 `mcp_reconnect` / 设置页重连或启用）。
                let eager = want.config.enabled && want.config.lifecycle.as_deref() != Some("lazy");
                let addr = EntryKey::of(&want);
                match existing.iter().position(|s| s.name == want.name) {
                    None => {
                        let name = want.name.clone();
                        next.push(want);
                        added.push(name);
                        if eager {
                            to_connect.push(addr);
                        }
                    }
                    Some(idx) => {
                        let old = existing.remove(idx);
                        // 比较**连接参数**而不是整份配置：`whenUse` 是纯展示字段，用户改一句
                        // 提示不该让在跑的任务丢掉这个 server 的工具（断连 -> 工具短暂不可用）。
                        // 口径住 `McpServerConfig::connect_eq`（含排除清单与漂移护栏）。
                        let same = old.config.connect_eq(&want.config);
                        let name = want.name.clone();
                        if same && old.source == want.source {
                            // 连接参数未变：**连接留着**（不断开、不重连）；但配置换成新的——
                            // 展示字段变了，新会话的上下文段与设置页要拿到新值。
                            // 代次与状态不动：工具集合没变，本次 run 不必重建 schemas。
                            next.push(McpServer {
                                name,
                                config: want.config,
                                source: want.source,
                                config_root: want.config_root,
                                status: old.status,
                                generation: old.generation,
                            });
                        } else {
                            // 变更：丢掉旧连接（drop 即断开），置 Idle 等待重连
                            next.push(McpServer {
                                name: name.clone(),
                                config: want.config,
                                source: want.source,
                                config_root: want.config_root,
                                status: McpStatus::Idle,
                                // 代次继续递增（不从 0 重计）：让配置变更前发出的
                                // 在飞连接也失效——否则旧配置的连接结果会写到新条目上。
                                generation: old.generation.wrapping_add(1),
                            });
                            changed.push(name);
                            if eager {
                                to_connect.push(addr);
                            }
                        }
                    }
                }
            }
            // 剩下的都是被文件删除的 server：drop 连接句柄即断开
            for s in existing.drain(..) {
                removed.push(s.name);
            }
            sort_entries(&mut next);
            *guard = next;
        }
        if connect && !to_connect.is_empty() {
            self.connect_many(&to_connect).await;
        }
        // 增删改都可能改变工具集合（改配置也许换了 command、删掉的 server 工具要消失）：
        // 有变更就递增代次。`connect_many` 里的成功写回还会再递增一次，重复无害。
        if !added.is_empty() || !changed.is_empty() || !removed.is_empty() {
            self.bump_revision();
        }
        let outcome = ReloadOutcome {
            added,
            changed,
            removed,
        };
        outcome.log_if_changed("MCP");
        outcome
    }
}

/// 条目排序：先按名、再按归属根（`None` = 全局在前）。
///
/// 为什么必须确定性：`tool_defs` 的下发顺序直接进请求体，顺序抖动会击穿上游前缀缓存；
/// 同名条目分属不同根时，只按名排会得到「两段等价顺序」的随机交错。
fn sort_entries(servers: &mut [McpServer]) {
    servers.sort_by(|a, b| {
        (a.name.as_str(), a.config_root.as_ref()).cmp(&(b.name.as_str(), b.config_root.as_ref()))
    });
}
