//! 插件生命周期管理：扫描 addon/ 拉起、注册表、心跳监控、崩溃重启、.new 哨兵热替换。
//!
//! 热替换流程（Windows 运行中的 exe 无法被覆盖，故走哨兵文件）：
//! 1. 主程序监听 addon/xxx-tool.exe.new 出现
//! 2. kill 旧进程 → 旧 exe rename 为 .old → .new rename 为 .exe
//! 3. 重新拉起，等待注册 + 心跳恢复正常后自动删除 .old

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{RegisterRequest, ToolDef, ToolManifest};
use tokio::process::Child;
use tokio::sync::RwLock;

#[derive(Clone)]
pub struct PluginEntry {
    pub manifest: ToolManifest,
    pub base_url: String,
    pub last_seen: Instant,
}

struct PluginHandle {
    child: Child,
}

pub struct PluginManager {
    addon_dir: PathBuf,
    main_url: String,
    http: reqwest::Client,
    handles: RwLock<HashMap<String, PluginHandle>>,
    entries: RwLock<HashMap<String, PluginEntry>>,
    /// 等待验证后清理的旧版本文件：插件名 → .old 路径
    pending_old: RwLock<HashMap<String, PathBuf>>,
    /// 每个插件最近一次重启时间，用于重启限流
    last_restart: RwLock<HashMap<String, Instant>>,
}

fn exe_stem(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().to_string()
}

impl PluginManager {
    pub fn new(addon_dir: PathBuf, main_url: String, http: reqwest::Client) -> Self {
        Self {
            addon_dir,
            main_url,
            http,
            handles: RwLock::new(HashMap::new()),
            entries: RwLock::new(HashMap::new()),
            pending_old: RwLock::new(HashMap::new()),
            last_restart: RwLock::new(HashMap::new()),
        }
    }

    /// 启动：处理遗留的 .new/.old，扫描并拉起全部插件，启动心跳与热替换监视循环。
    pub async fn start(self: &Arc<Self>) {
        std::fs::create_dir_all(&self.addon_dir).ok();
        // 遗留清理：上次未完成的换名残留
        if let Ok(rd) = std::fs::read_dir(&self.addon_dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.ends_with(".exe.new") {
                    let base = name.trim_end_matches(".exe.new").to_string();
                    tracing::info!(plugin = %base, "启动时发现待替换的 .new 哨兵，执行热替换");
                    // 启动阶段只做文件替换，进程统一由随后的 spawn_all 拉起（避免双重拉起）
                    if self.swap_files(&base).await {
                        let old_path = self.addon_dir.join(format!("{base}.exe.old"));
                        self.pending_old.write().await.insert(base.clone(), old_path);
                    }
                } else if name.ends_with(".exe.old") {
                    // 基础 exe 存在才允许删 .old；否则从 .old 恢复
                    let base = name.trim_end_matches(".old");
                    let base_path = self.addon_dir.join(base);
                    if base_path.exists() {
                        let _ = std::fs::remove_file(e.path());
                        tracing::info!(file = %name, "清理遗留 .old");
                    } else {
                        let _ = std::fs::rename(e.path(), &base_path);
                        tracing::warn!(file = %name, "主 exe 缺失，从 .old 恢复");
                    }
                }
            }
        }
        self.spawn_all().await;
        {
            let this = self.clone();
            tokio::spawn(async move { this.heartbeat_loop().await });
        }
        {
            let this = self.clone();
            tokio::spawn(async move { this.swap_watcher_loop().await });
        }
    }

    async fn scan_exes(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.addon_dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name.ends_with(".exe") {
                    out.push(e.path());
                }
            }
        }
        out.sort();
        out
    }

    async fn spawn_all(&self) {
        for exe in self.scan_exes().await {
            let name = exe_stem(&exe);
            self.spawn_plugin(&name, &exe).await;
        }
    }

    /// 分配空闲临时端口并拉起插件进程
    async fn spawn_plugin(&self, name: &str, exe_path: &Path) {
        // 防重入：同名插件已在运行则跳过（心跳重启流程会先移除句柄）
        if self.handles.read().await.contains_key(name) {
            return;
        }
        if !exe_path.exists() {
            tracing::warn!(plugin = %name, "插件 exe 不存在，跳过");
            return;
        }
        let port = match free_port() {
            Some(p) => p,
            None => {
                tracing::error!(plugin = %name, "无法分配空闲端口");
                return;
            }
        };
        tracing::info!(plugin = %name, port, exe = %exe_path.display(), "拉起插件进程");
        match tokio::process::Command::new(exe_path)
            .env("CODER_PLUGIN_PORT", port.to_string())
            .env("CODER_MAIN_URL", &self.main_url)
            .current_dir(exe_path.parent().unwrap_or(Path::new(".")))
            .spawn()
        {
            Ok(child) => {
                self.handles.write().await.insert(
                    name.to_string(),
                    PluginHandle { child },
                );
            }
            Err(e) => tracing::error!(plugin = %name, "拉起失败: {e}"),
        }
    }

    /// 主进程收到插件注册
    pub async fn register(&self, req: RegisterRequest) {
        let name = req.manifest.name.clone();
        let n_tools = req.manifest.tools.len();
        tracing::info!(plugin = %name, tools = n_tools, base = %req.base_url, "插件已注册");
        self.entries.write().await.insert(
            name.clone(),
            PluginEntry {
                manifest: req.manifest,
                base_url: req.base_url,
                last_seen: Instant::now(),
            },
        );
        // 新进程注册成功，之前热替换留下的 .old 可以清理了
        if let Some(old_path) = self.pending_old.write().await.remove(&name) {
            match std::fs::remove_file(&old_path) {
                Ok(_) => tracing::info!(plugin = %name, "新版本验证通过，已清理旧版本"),
                Err(e) => tracing::warn!(plugin = %name, "清理旧版本失败: {e}"),
            }
        }
    }

    /// 心跳循环：每 5s 轮询全部在线插件；失败则标记离线并重启进程（限流 10s）。
    async fn heartbeat_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let entries = self.entries.read().await.clone();
            for (name, entry) in entries {
                let alive = self
                    .http
                    .get(format!("{}/healthz", entry.base_url))
                    .timeout(Duration::from_secs(2))
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success());
                if alive {
                    if let Some(e) = self.entries.write().await.get_mut(&name) {
                        e.last_seen = Instant::now();
                    }
                } else {
                    tracing::warn!(plugin = %name, "心跳失败，标记离线");
                    // 限流：距上次重启不足 10s 不重复重启
                    {
                        let lr = self.last_restart.read().await;
                        if lr.get(&name).is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
                            continue;
                        }
                    }
                    self.last_restart.write().await.insert(name.clone(), Instant::now());
                    tracing::warn!(plugin = %name, "重启插件进程");
                    if let Some(mut h) = self.handles.write().await.remove(&name) {
                        let _ = h.child.kill().await;
                    }
                    let exe = self.addon_dir.join(format!("{name}.exe"));
                    self.spawn_plugin(&name, &exe).await;
                }
            }
            // 清理长时间未验证的 pending_old（>5 分钟，避免残留）
            let expired: Vec<String> = {
                let po = self.pending_old.read().await;
                po.iter()
                    .filter(|(_, p)| {
                        p.metadata().ok().and_then(|m| m.modified().ok()).is_none_or(|t| {
                            t.elapsed().map(|e| e > Duration::from_secs(300)).unwrap_or(false)
                        })
                    })
                    .map(|(k, _)| k.clone())
                    .collect()
            };
            for name in expired {
                if let Some(p) = self.pending_old.write().await.remove(&name) {
                    let _ = std::fs::remove_file(&p);
                    tracing::warn!(plugin = %name, "新版本 5 分钟未注册成功，清理旧版本文件");
                }
            }
        }
    }

    /// .new 哨兵监视循环：1s 扫描一次 addon 目录
    async fn swap_watcher_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Ok(rd) = std::fs::read_dir(&self.addon_dir) else { continue };
            let mut targets = Vec::new();
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.ends_with(".exe.new") {
                    targets.push(name.trim_end_matches(".exe.new").to_string());
                }
            }
            for base in targets {
                tracing::info!(plugin = %base, "发现 .new 哨兵，执行热替换");
                self.swap(&base).await;
            }
        }
    }

    /// 运行时热替换：kill → 换文件 → 重新拉起
    async fn swap(&self, name: &str) {
        // 1. 杀掉旧进程并摘除注册
        if let Some(mut h) = self.handles.write().await.remove(name) {
            let _ = h.child.kill().await;
        }
        self.entries.write().await.remove(name);
        // 2. 文件替换
        if !self.swap_files(name).await {
            return;
        }
        // 3. 重新拉起，.old 留待注册成功后清理
        let old_path = self.addon_dir.join(format!("{name}.exe.old"));
        self.pending_old.write().await.insert(name.to_string(), old_path);
        let base_path = self.addon_dir.join(format!("{name}.exe"));
        self.spawn_plugin(name, &base_path).await;
    }

    /// 纯文件替换：旧 exe → .old，.new → .exe。失败时自动回滚。
    async fn swap_files(&self, name: &str) -> bool {
        let base_path = self.addon_dir.join(format!("{name}.exe"));
        let new_path = self.addon_dir.join(format!("{name}.exe.new"));
        let old_path = self.addon_dir.join(format!("{name}.exe.old"));
        if !new_path.exists() {
            return false;
        }
        // 旧 exe → .old（运行中进程退出有延迟，重试 rename）
        let mut renamed = false;
        for _ in 0..10 {
            let _ = std::fs::remove_file(&old_path);
            match std::fs::rename(&base_path, &old_path) {
                Ok(_) => {
                    renamed = true;
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
        if !renamed {
            tracing::error!(plugin = %name, "旧 exe 重命名失败（进程可能未退出），放弃本次替换");
            return false;
        }
        // .new → .exe
        if let Err(e) = std::fs::rename(&new_path, &base_path) {
            tracing::error!(plugin = %name, "新 exe 落位失败: {e}，尝试从 .old 回滚");
            let _ = std::fs::rename(&old_path, &base_path);
            return false;
        }
        true
    }

    /// 展平全部在线工具（供 Agent 循环与前端使用）
    pub async fn all_tools(&self) -> Vec<(String, String, ToolDef)> {
        let entries = self.entries.read().await;
        let mut out = Vec::new();
        for (plugin, entry) in entries.iter() {
            for t in &entry.manifest.tools {
                out.push((t.name.clone(), plugin.clone(), t.clone()));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// 通过 HTTP 调用插件执行工具
    pub async fn execute_tool(
        &self,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let (plugin, base_url) = {
            let entries = self.entries.read().await;
            let mut found = None;
            for (p, e) in entries.iter() {
                if e.manifest.tools.iter().any(|t| t.name == tool) {
                    found = Some((p.clone(), e.base_url.clone()));
                    break;
                }
            }
            found.ok_or_else(|| format!("工具未注册或插件离线: {tool}"))?
        };
        // cwd 注入统一由 Agent 循环完成（会话工作目录），这里原样转发
        let req = common::ExecuteRequest { tool: tool.to_string(), args };
        let resp: common::ExecuteResponse = self
            .http
            .post(format!("{base_url}/execute"))
            .json(&req)
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|e| format!("调用插件 {plugin} 失败: {e}"))?
            .json()
            .await
            .map_err(|e| format!("解析插件响应失败: {e}"))?;
        if resp.ok {
            Ok(serde_json::json!({ "ok": true, "output": resp.output.unwrap_or_default() }))
        } else {
            // 失败结果也保留 output：非零退出码/超时等场景插件会把完整输出与退出码放在 output 里
            Ok(serde_json::json!({
                "ok": false,
                "error": resp.error.clone().unwrap_or_else(|| "工具执行失败（详见 output）".into()),
                "output": resp.output,
            }))
        }
    }

    /// 插件状态列表（前端展示）
    pub async fn status(&self) -> Vec<serde_json::Value> {
        let entries = self.entries.read().await;
        entries
            .iter()
            .map(|(name, e)| {
                serde_json::json!({
                    "name": name,
                    "version": e.manifest.version,
                    "base_url": e.base_url,
                    "tools": e.manifest.tools.iter().map(|t| serde_json::json!({
                        "name": t.name, "description": t.description
                    })).collect::<Vec<_>>(),
                })
            })
            .collect()
    }
}

fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .ok()?
        .local_addr()
        .ok()
        .map(|a| a.port())
}
