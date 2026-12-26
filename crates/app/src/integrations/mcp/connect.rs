//! 连接编排：eager 连接、批量连接、卡死收敛
//!
//! **`impl McpManager` 在原文件里是一整块**，切分后每个承载它的文件各写一个同类型
//! `impl` 块（Rust 允许）：`implHead` / `implTail` 显式声明接缝，不靠猜。

use crate::integrations::mcp::{
    classify_failure, connect_server, EntryKey, McpFailureKind, McpManager, McpServer, McpStatus,
};

use std::sync::Arc;

impl McpManager {
    /// 启动时连接全部 eager server（并发）；lazy 是**按需**的，不在此列，也不在任务开始连接
    /// （只由显式请求触发，见 [`McpManager::ensure_eager_connected`]）。
    ///
    /// 启动期只有全局条目（项目根由会话 cwd 带进来），因此本函数实际连的是全局 eager 条目。
    pub async fn connect_eager(&self) {
        let targets: Vec<EntryKey> = self
            .servers
            .read()
            .await
            .iter()
            .filter(|s| s.config.enabled && !s.is_lazy())
            .map(EntryKey::of)
            .collect();
        self.connect_many(&targets).await;
    }

    /// 任务开始时重试连接 **eager** server（`eager` 启动时可能失败，这里给第二次机会）。
    ///
    /// **`lazy` 不在此列**（2026-10-11 改）：它现在是**按需**——不自动连接、工具不下发，
    /// 只由显式请求触发（AI 调 `mcp_reconnect`，或设置页「重连」/「启用」）。
    ///
    /// 改前语义是「lazy = 首个任务前连接」，但**任务开始前**这个时机没有任何用处：
    /// 模型在自己的第一轮就看到了全部 lazy server 的工具，与 eager 的差别只剩「晚连几秒」。
    /// 代价却是实打实的——实测 5 个 server 394 个工具 ≈ 21 万 token 固定注入每个请求，
    /// 而其中绝大多数（IDA 分析、逆向工具链、浏览器自动化）与当前任务毫无关系。
    ///
    /// 为什么用「显式请求」而不是「自动判断相关性」：宿主判不了相关性。工具 schema 是模型
    /// 据以决策的**输入**，在它看到 schema 之前，宿主没有任何依据知道它这次要不要用 IDA。
    /// 把判断权交给模型（它知道任务），把连接权交给一次显式工具调用（它可验证结果）。
    pub async fn ensure_eager_connected(&self, cwd: &str) {
        // 任务开始 = 这个工作区的根「被需要」的明确信号：登记它并刷新其项目层。
        // 不在这里刷新的后果：新建的工作区第一次跑任务时看不到自己的项目配置
        // （要等周期任务那 5 秒窗口，而首轮上下文与 tools 已经生成了）。
        self.ensure_root(cwd).await;
        let targets: Vec<EntryKey> = {
            let guard = self.servers.read().await;
            Self::visible(&guard, cwd)
                .into_iter()
                .filter(|s| s.config.enabled && !s.is_lazy() && !s.is_connected())
                .map(EntryKey::of)
                .collect()
        };
        self.connect_many(&targets).await;
    }

    /// 已配置但**当前未连接**的 server 清单 `(名称, 传输, whenUse 提示)`，供首轮上下文告知模型
    /// 「哪些外部能力可按需加载、各自适合什么场景」。
    ///
    /// 只列 `enabled` 的：禁用项模型调了也连不上，列出来只会骗它去试一个必然失败的调用。
    /// 已连接的也不列（其工具已经在 `tools` 里，再列一遍等于让模型重复加载）。
    /// 按 `cwd` 过滤：清单里的一项就是模型能 `mcp_reconnect` 的一个目标，
    /// 列出别的工程的项目 server 只会让它去试一个本工作区里不该存在的名字。
    /// 排序输出，保证同一配置产出的上下文逐字节稳定（上游 KV cache 前缀）。
    pub async fn loadable_servers(&self, cwd: &str) -> Vec<(String, String, String)> {
        let guard = self.servers.read().await;
        let mut out: Vec<(String, String, String)> = Self::visible(&guard, cwd)
            .into_iter()
            .filter(|s| s.config.enabled && !s.is_connected())
            .map(|s| {
                (
                    s.name.clone(),
                    if s.config.url.is_some() {
                        "http"
                    } else {
                        "stdio"
                    }
                    .to_string(),
                    s.config.when_use_text(),
                )
            })
            .collect();
        out.sort();
        out
    }

    /// 并发连接指定条目（每个失败独立记录，互不影响）。
    ///
    /// **写回连接结果时必须校验「期望代次」**（见 `Connecting` 里的 `generation`）：连接是
    /// 异步且慢的（实测 http server 握手可长达分钟级），而期间用户可能按了「断开」或
    /// 「禁用」——若写回只看名字，一个在飞的连接会把刚置下的 `Idle` 又拨回 `Connected`，
    /// 界面上表现为「点了停止，过一会儿它自己又连上了」（且禁用态被静默恢复）。
    ///
    /// 目标用 [`EntryKey`] 而不是名字：同名条目在全局层与项目层各存一份时，按名定位会
    /// 把结果写回错的那一条。
    pub(in crate::integrations::mcp) async fn connect_many(&self, targets: &[EntryKey]) {
        if targets.is_empty() {
            return;
        }
        // 逐个标记 Connecting（并发写锁内只改状态，不 await 网络），并取回各自的期望代次。
        // 代次在这里递增（而不是在写回时比较名字）：它代表「本次连接尝试」，
        // 任何使它失效的改动（disconnect / set_enabled(false) / reconcile 重建）
        // 都会把状态换掉，因此写回时只认「状态仍是 Connecting 且代次相同」。
        let mut want_generation: Vec<(EntryKey, u64)> = Vec::with_capacity(targets.len());
        {
            let mut guard = self.servers.write().await;
            for s in guard.iter_mut() {
                if targets.iter().any(|t| s.matches(t)) && s.config.enabled && !s.is_connected() {
                    s.generation = s.generation.wrapping_add(1);
                    let gen = s.generation;
                    s.status = McpStatus::Connecting;
                    want_generation.push((EntryKey::of(s), gen));
                }
            }
        }
        let mut set = tokio::task::JoinSet::new();
        // 记录每个并发任务负责的地址：任务 panic/取消（join_next 返回 Err）时
        // 无法从 JoinError 取回它，用 spawn 顺序下标反查，避免该条目永久卡在 Connecting。
        let mut pending: Vec<EntryKey> = Vec::with_capacity(targets.len());
        for addr in targets {
            let addr = addr.clone();
            let cfg = {
                let guard = self.servers.read().await;
                guard
                    .iter()
                    .find(|s| s.matches(&addr))
                    .map(|s| s.config.clone())
            };
            let Some(cfg) = cfg else { continue };
            pending.push(addr.clone());
            let name = addr.name.clone();
            set.spawn(async move { (addr, connect_server(&name, &cfg).await) });
        }
        // spawn 顺序 == pending 顺序，但 join_next 完成顺序任意；用 JoinSet 的
        // 任务返回值定位成功/失败，用「未被任何返回值认领的地址」定位 panic 的任务。
        let mut claimed: Vec<EntryKey> = Vec::new();
        while let Some(res) = set.join_next().await {
            match res {
                Ok((addr, Ok((running, tools)))) => {
                    claimed.push(addr.clone());
                    let mut guard = self.servers.write().await;
                    if let Some(s) = guard.iter_mut().find(|s| s.matches(&addr)) {
                        // 代次/状态校验：期间被断开、禁用或重建过的 server 不认这次结果，
                        // 直接丢弃连接（`running` 随本次迭代结束而 drop，子进程一并回收）。
                        if !Self::accepts_connect_result(s, &want_generation) {
                            tracing::info!(
                                server = %addr.name,
                                root = addr.root.as_deref().unwrap_or(""),
                                "连接完成时该 server 已被断开/禁用/重建，丢弃本次连接结果（不复活）"
                            );
                            continue;
                        }
                        tracing::info!(
                            server = %addr.name,
                            root = addr.root.as_deref().unwrap_or(""),
                            tools = tools.len(),
                            "MCP server 已连接"
                        );
                        s.status = McpStatus::Connected {
                            running: Arc::new(running),
                            tools,
                        };
                        // 工具集合变了：让每个工具轮的能力边界比较察觉（AI 中途
                        // `mcp_reconnect` 加载的 server，其工具从**下一轮**起下发）。
                        self.bump_revision();
                    }
                }
                Ok((addr, Err(error))) => {
                    claimed.push(addr.clone());
                    // 分类只在这里做一次：错误串由 `connect_server` 拼装，种类由
                    // `classify_failure` 判定，两处都不重复实现对方的那一半。
                    let kind = classify_failure(&error);
                    tracing::error!(
                        server = %addr.name,
                        kind = kind.as_str(),
                        "MCP server 连接失败: {error}"
                    );
                    let mut guard = self.servers.write().await;
                    if let Some(s) = guard.iter_mut().find(|s| s.matches(&addr)) {
                        // 同样要校验：被断开/禁用的 server 不应该因为一个失败的
                        // 在飞连接而被标成 Failed（那会让它出现在健康降级里，
                        // 而它实际上是用户主动关掉的）。
                        if Self::accepts_connect_result(s, &want_generation) {
                            s.status = McpStatus::Failed { error, kind };
                        }
                    }
                }
                Err(e) => {
                    // 任务 panic/取消：从 pending 中挑一个尚未被认领的地址，标记为 Failed，
                    // 否则该条目会永远停留在 Connecting（前端误导 + 无终态可重试）。
                    let orphan = pending
                        .iter()
                        .find(|n| !claimed.iter().any(|c| c == *n))
                        .cloned();
                    match orphan {
                        Some(addr) => {
                            claimed.push(addr.clone());
                            tracing::error!(
                                server = %addr.name,
                                "MCP 连接任务 panic 或被取消: {e}"
                            );
                            let mut guard = self.servers.write().await;
                            if let Some(s) = guard.iter_mut().find(|s| s.matches(&addr)) {
                                if Self::accepts_connect_result(s, &want_generation) {
                                    s.status = McpStatus::Failed {
                                        error: format!("连接任务异常终止: {e}"),
                                        // 任务被 panic/取消不是配置错误，下一轮重连有意义。
                                        kind: McpFailureKind::Transient,
                                    };
                                }
                            }
                        }
                        None => tracing::error!("MCP 连接任务 panic，但无法定位对应 server: {e}"),
                    }
                }
            }
        }
        // 收尾兜底：任何仍处于「本次尝试标记的 Connecting」的条目（如任务 panic / spawn 后
        // 从未被 join 到）置为 Failed，保证状态机收敛到终态，杜绝「永久 connecting」。
        // 传**带代次的**清单：只看状态的旧实现会把「另一轮已经在飞」的连接判成失败
        // （见 `fail_stuck_connecting` 的注释）。
        self.fail_stuck_connecting(&want_generation).await;
    }

    /// 本次连接结果是否该被写回：该条目仍处于「本次尝试标记的 Connecting」且代次未变。
    ///
    /// 三种使它失效的情形各对应一类用户/编排动作，都必须丢弃结果：
    /// - `disconnect`（→ Idle）或 `set_enabled(false)`（→ Idle）；
    /// - `reconcile` 重建条目（配置变了 → 新 Idle + 新代次）；
    /// - 另一轮 `connect_many` 抢先（代次已递增）。
    pub(in crate::integrations::mcp) fn accepts_connect_result(
        s: &McpServer,
        want: &[(EntryKey, u64)],
    ) -> bool {
        matches!(s.status, McpStatus::Connecting)
            && want.iter().any(|(k, g)| s.matches(k) && *g == s.generation)
    }

    /// 收尾兜底：把 `targets` 中仍停留在「本次尝试标记的 `Connecting`」的条目标记为 `Failed`。
    ///
    /// 独立成方法以便直接单测：无论并发连接任务以何种方式终结（Err 返回 / panic / 被取消），
    /// 只要状态机没收敛，这里都会兜住——这是「永不残留 connecting」不变量的最后保证。
    ///
    /// **判据必须复用 [`Self::accepts_connect_result`]**（状态 + 代次），不写第二份：
    /// 只看状态时会把「**另一轮已经在飞**的连接」判成失败——后一轮还在握手，前一轮的
    /// 收尾看到条目仍是 `Connecting` 就把它标 `Failed`；等后一轮真的连上时
    /// `accepts_connect_result` 又因「状态已不是 Connecting」拒收，连接被 drop
    /// （stdio server 子进程随之被杀）。净效果：两次握手都成功，界面与健康读数却是
    /// failed +「连接未返回结果」，工具要到下一个任务开始才下发（2026-12 审查 P2）。
    pub(in crate::integrations::mcp) async fn fail_stuck_connecting(
        &self,
        targets: &[(EntryKey, u64)],
    ) {
        let mut guard = self.servers.write().await;
        for s in guard.iter_mut() {
            if Self::accepts_connect_result(s, targets) {
                tracing::error!(server = %s.name, "MCP 连接未返回结果，标记为失败");
                s.status = McpStatus::Failed {
                    error: "连接未返回结果（任务异常终止）".to_string(),
                    // 同上：终止不等于配置坏，重试有意义。
                    kind: McpFailureKind::Transient,
                };
            }
        }
    }
}
