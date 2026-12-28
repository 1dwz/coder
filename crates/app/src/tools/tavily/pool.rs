//! Tavily 多密钥池：加载来源、轮询调度、故障转移、冷却与健康检查。
//!
//! 摊薄免费额度、避免单个密钥限流导致失败（2026-12 从 pi 的 `tavily/keys.ts` 移植）。
//!
//! # 密钥来源（优先级从高到低，取第一个命中的来源）
//!
//! 1. **设置层**：`settings` 表 `tavily_api_keys`（JSON 字符串数组；设置 → 扩展 → Tavily 密钥，
//!    `PUT /api/settings` 保存后立即重建池）
//! 2. 环境变量 `TAVILY_API_KEYS`（逗号 / 分号 / 换行分隔），或单数形式 `TAVILY_API_KEY`
//! 3. 密钥目录（`*.txt`，每行一个密钥，文件名为标签）：
//!    - 环境变量 `TAVILY_KEYS_DIR` 指定的目录
//!    - 缺省 `<数据目录>/tavily-keys/`（`%APPDATA%\coder\tavily-keys`）
//!
//! **绝不打印密钥本身**：日志与状态文本只出现 `label`（文件名 / `settings-1` / `env-1`）与错误消息。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use super::api::TavilyError;

/// 缺省密钥目录名（在 `<数据目录>` 之下）。
pub const KEYS_DIR_NAME: &str = "tavily-keys";

/// 单个密钥的健康状态（`tavily_keys_status` 展示用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStatus {
    /// 尚未用过，也没被健康检查判定过。
    Unknown,
    /// 最近一次调用成功。
    Ok,
    /// 鉴权失败（401）——冷却到期后重新可用。
    Error,
    /// 限流 / 额度 / 5xx / 网络类失败，冷却中。
    Cooldown,
}

impl KeyStatus {
    /// 人读状态（`tavily_keys_status` 文本）。
    fn text(self) -> &'static str {
        match self {
            KeyStatus::Ok => "✓ 可用",
            KeyStatus::Unknown => "? 未检测",
            KeyStatus::Cooldown => "⏳ 冷却中",
            KeyStatus::Error => "✗ 错误",
        }
    }
}

/// 单个密钥的运行时状态。
#[derive(Debug, Clone)]
pub struct KeyState {
    /// 密钥本体（**绝不进日志 / 工具输出**）。
    pub key: String,
    /// 展示标签：文件名（去 `.txt`）或 `env-<序号>`。
    pub label: String,
    pub status: KeyStatus,
    pub consecutive_failures: u32,
    /// 冷却截止时刻（`None` = 未在冷却）。
    pub disabled_until: Option<Instant>,
    pub requests: u64,
    pub errors: u64,
    pub last_used: Option<SystemTime>,
    pub last_error: Option<String>,
}

/// 一次成功调用：数据 + 是哪个密钥干的（`key` 只在进程内用于 research 映射，不进输出）。
pub struct PoolSuccess<T> {
    pub data: T,
    pub key: String,
}

struct PoolInner {
    keys: Vec<KeyState>,
    cursor: usize,
}

/// 多密钥池（进程级共享；内部互斥只包住状态读写，网络请求在锁外进行）。
pub struct KeyPool {
    inner: Mutex<PoolInner>,
}

/// 清洗单行密钥：去空白 / 引号，跳过注释与空行。
pub fn normalize_key_line(line: &str) -> Option<String> {
    let mut v = line.trim();
    if v.is_empty() || v.starts_with('#') {
        return None;
    }
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        v = v[1..v.len() - 1].trim();
    }
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

/// 从文本中拆分多个密钥（支持逗号 / 分号 / 换行分隔）。
pub fn split_keys(text: &str) -> Vec<String> {
    text.split(['\n', ',', ';'])
        .filter_map(normalize_key_line)
        .collect()
}

/// 密钥目录：`TAVILY_KEYS_DIR` 覆盖，缺省 `<数据目录>/tavily-keys`。
pub fn keys_dir() -> PathBuf {
    if let Ok(v) = std::env::var("TAVILY_KEYS_DIR") {
        let v = v.trim();
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    crate::platform::paths::data_dir().join(KEYS_DIR_NAME)
}

/// 扫描目录下的 `*.txt`（每行一个密钥），返回 `(密钥, 标签=文件名去扩展名)`。
///
/// 目录不存在 / 不可读 → 空（「未配置」不是错误）；读取顺序按文件名排序，保证确定。
pub fn scan_keys_dir(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
        })
        .collect();
    files.sort();
    for path in files {
        let label = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        // 编码口径与全仓一致：UTF-8 BOM / UTF-16 等由 decode_file_bytes 统一解码。
        let text = crate::platform::encoding::decode_file_bytes(&bytes).text;
        for key in split_keys(&text) {
            out.push((key, label.clone()));
        }
    }
    out
}

impl KeyPool {
    /// 空池（测试与装配用）。
    pub fn empty() -> Self {
        Self {
            inner: Mutex::new(PoolInner {
                keys: Vec::new(),
                cursor: 0,
            }),
        }
    }

    /// 从显式条目 `(密钥, 标签)` 建池（保证确定性顺序；重复密钥只留首个）。
    #[cfg(test)]
    pub fn from_entries(entries: Vec<(String, String)>) -> Self {
        let mut pool = Self::empty();
        for (k, l) in entries {
            pool.push_key(&k, &l);
        }
        pool
    }

    /// 按来源优先级加载：设置层（`settings` 表）密钥 → 环境变量 → 密钥目录。
    ///
    /// 设置层列表非空时**独占**（与上游 pi 的 settings.keys > env > dir 同口径）；
    /// 空列表（没配 / 用户清空）则回退到环境变量，再回退到目录。
    pub fn load_with(settings_keys: &[String]) -> Self {
        let mut pool = Self::empty();
        for (i, raw) in settings_keys.iter().enumerate() {
            pool.push_key(raw, &format!("settings-{}", i + 1));
        }
        if !pool.is_empty() {
            return pool;
        }
        let env_keys = std::env::var("TAVILY_API_KEYS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("TAVILY_API_KEY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        Self::from_sources(env_keys.as_deref(), &keys_dir())
    }

    /// 纯函数形态（测试可传任意 env 文本与目录，不碰进程环境）。
    pub fn from_sources(env_keys: Option<&str>, dir: &Path) -> Self {
        let mut pool = Self::empty();
        if let Some(text) = env_keys {
            for (i, key) in split_keys(text).into_iter().enumerate() {
                pool.push_key(&key, &format!("env-{}", i + 1));
            }
            if !pool.is_empty() {
                return pool;
            }
        }
        for (key, label) in scan_keys_dir(dir) {
            pool.push_key(&key, &label);
        }
        pool
    }

    fn push_key(&mut self, raw: &str, label: &str) {
        let Some(key) = normalize_key_line(raw) else {
            return;
        };
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        if inner.keys.iter().any(|k| k.key == key) {
            return;
        }
        inner.keys.push(KeyState {
            key,
            label: label.to_string(),
            status: KeyStatus::Unknown,
            consecutive_failures: 0,
            disabled_until: None,
            requests: 0,
            errors: 0,
            last_used: None,
            last_error: None,
        });
    }

    pub fn len(&self) -> usize {
        self.lock().keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PoolInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 全部密钥的状态快照（克隆）。
    pub fn snapshot(&self) -> Vec<KeyState> {
        self.lock().keys.clone()
    }

    /// 按密钥原文找标签（research 映射用它把「记住的密钥」显示回 label）。
    #[cfg(test)]
    pub fn label_of(&self, key: &str) -> Option<String> {
        self.lock()
            .keys
            .iter()
            .find(|k| k.key == key)
            .map(|k| k.label.clone())
    }

    /// 测试夹具：把所有密钥的冷却截止时间拨到过去（模拟冷却到期）。
    #[cfg(test)]
    pub(super) fn expire_cooldowns_for_test(&self) {
        let mut inner = self.lock();
        for k in inner.keys.iter_mut() {
            if k.disabled_until.is_some() {
                k.disabled_until = Some(Instant::now() - Duration::from_secs(1));
            }
        }
    }

    /// 轮询调度：返回下一个可用密钥（跳过冷却中的），没有则 `None`。
    /// 返回的快照里 `requests` / `last_used` 已经记上本次调用。
    fn next_available(&self) -> Option<KeyState> {
        let mut inner = self.lock();
        let n = inner.keys.len();
        if n == 0 {
            return None;
        }
        let now = Instant::now();
        for i in 0..n {
            let idx = (inner.cursor + i) % n;
            if let Some(until) = inner.keys[idx].disabled_until {
                if until > now {
                    continue;
                }
            }
            let snap = {
                let k = &mut inner.keys[idx];
                if k.disabled_until.is_some() {
                    // 冷却到期 → 恢复可用
                    k.disabled_until = None;
                    if matches!(k.status, KeyStatus::Cooldown | KeyStatus::Error) {
                        k.status = KeyStatus::Unknown;
                    }
                }
                k.requests += 1;
                k.last_used = Some(SystemTime::now());
                k.clone()
            };
            inner.cursor = (idx + 1) % n;
            return Some(snap);
        }
        None
    }

    fn mark_success(&self, key: &str) {
        let mut inner = self.lock();
        if let Some(k) = inner.keys.iter_mut().find(|k| k.key == key) {
            k.consecutive_failures = 0;
            k.disabled_until = None;
            k.status = KeyStatus::Ok;
            k.last_error = None;
        }
    }

    fn record_failure(&self, key: &str, err: &TavilyError) {
        let mut inner = self.lock();
        if let Some(k) = inner.keys.iter_mut().find(|k| k.key == key) {
            k.errors += 1;
            k.last_error = Some(err.message.clone());
            k.consecutive_failures = k.consecutive_failures.saturating_add(1);
            let cd = cooldown_ms(k.consecutive_failures, err);
            k.disabled_until = Some(Instant::now() + Duration::from_millis(cd));
            k.status = if err.status == 401 {
                KeyStatus::Error
            } else {
                KeyStatus::Cooldown
            };
        }
    }

    /// 在密钥池上执行操作：自动轮换密钥，遇到可重试错误换下一个密钥。
    ///
    /// 尝试次数 = 密钥总数（`next_available` 会跳过冷却中的，所以实际尝试数 ≤ 总数）。
    /// 参数类错误（`retryable == false`）立即停止，不浪费其它密钥的额度。
    pub async fn execute<T, F, Fut>(&self, f: F) -> Result<PoolSuccess<T>, String>
    where
        F: Fn(&str) -> Fut,
        Fut: std::future::Future<Output = Result<T, TavilyError>>,
    {
        let total = self.len();
        if total == 0 {
            return Err(
                "未加载任何 Tavily 密钥（把密钥放进 <数据目录>/tavily-keys/*.txt，或配置环境变量 TAVILY_API_KEYS）"
                    .into(),
            );
        }
        let attempts = total;
        let mut errors: Vec<String> = Vec::new();

        for i in 0..attempts {
            let Some(snap) = self.next_available() else {
                break; // 所有密钥都在冷却中
            };
            match f(&snap.key).await {
                Ok(data) => {
                    self.mark_success(&snap.key);
                    if i > 0 {
                        tracing::info!(
                            key = %snap.label,
                            attempts = i + 1,
                            errors = %errors.join("；"),
                            "Tavily 密钥故障转移后调用成功"
                        );
                    }
                    return Ok(PoolSuccess {
                        data,
                        key: snap.key,
                    });
                }
                Err(err) => {
                    self.record_failure(&snap.key, &err);
                    errors.push(format!(
                        "[{}] {}{}",
                        snap.label,
                        err.message,
                        if err.status > 0 {
                            format!(" (HTTP {})", err.status)
                        } else {
                            String::new()
                        }
                    ));
                    if !err.retryable {
                        break; // 参数类错误，换密钥无用
                    }
                }
            }
        }

        if errors.is_empty() {
            let soonest = self.soonest_recovery_secs();
            return Err(format!(
                "Tavily 请求失败（当前没有可用密钥，可能都在冷却中{}）",
                if soonest > 0 {
                    format!("，最近 {soonest}s 后恢复")
                } else {
                    String::new()
                }
            ));
        }
        Err(format!(
            "Tavily 请求失败（尝试 {} 个密钥）: {}",
            errors.len(),
            errors.join("；")
        ))
    }

    /// 最早恢复的冷却密钥还剩多少秒（没有冷却中的返回 0）。
    fn soonest_recovery_secs(&self) -> u64 {
        let now = Instant::now();
        let soonest = self
            .lock()
            .keys
            .iter()
            .filter_map(|k| k.disabled_until)
            .filter_map(|until| until.checked_duration_since(now))
            .min();
        match soonest {
            Some(d) => d.as_millis().div_ceil(1000) as u64,
            None => 0,
        }
    }

    /// 健康检查：逐个调用 `/usage` 验证密钥有效性（失败计入冷却）。
    pub async fn health_check<F, Fut>(&self, f: F) -> (usize, usize)
    where
        F: Fn(&str) -> Fut,
        Fut: std::future::Future<Output = Result<Value, TavilyError>>,
    {
        let keys = self.snapshot();
        let (mut ok, mut failed) = (0usize, 0usize);
        for k in keys {
            match f(&k.key).await {
                Ok(_) => {
                    self.mark_success(&k.key);
                    ok += 1;
                }
                Err(e) => {
                    self.record_failure(&k.key, &e);
                    failed += 1;
                    tracing::warn!(label = %k.label, error = %e.message, "Tavily 密钥健康检查失败");
                }
            }
        }
        (ok, failed)
    }

    /// 密钥池状态文本（`tavily_keys_status` 工具输出；与 pi 的 `/tavily-status` 同口径）。
    pub fn status_lines(&self) -> Vec<String> {
        let keys = self.snapshot();
        let mut lines: Vec<String> = Vec::new();
        if keys.is_empty() {
            lines.push("⚠ 没有加载任何 Tavily 密钥".into());
            return lines;
        }
        lines.push(format!("Tavily 密钥池: {} 个", keys.len()));
        let now = Instant::now();
        for k in &keys {
            let cooldown = match k.disabled_until {
                Some(until) if until > now => {
                    let secs = until.duration_since(now).as_millis().div_ceil(1000);
                    format!("（{secs}s 后恢复）")
                }
                _ => String::new(),
            };
            let mut line = format!(
                "• {} [{}{}] 请求 {} / 错误 {}",
                k.label,
                k.status.text(),
                cooldown,
                k.requests,
                k.errors
            );
            if let Some(t) = k.last_used {
                let dt: chrono::DateTime<chrono::Local> = t.into();
                line.push_str(&format!("，最近使用 {}", dt.format("%H:%M:%S")));
            }
            if let Some(e) = &k.last_error {
                line.push_str(&format!("，最近错误: {e}"));
            }
            lines.push(line);
        }
        lines
    }
}

/// 冷却时长（毫秒）：
/// - 服务端给了 `Retry-After` 就听它的（1s 下限、10 分钟上限）
/// - 429：60s → 120s → 240s → 480s（上限 10 分钟）
/// - 401：600s（该密钥失效，冷却 10 分钟）
/// - 432/433/434（额度 / 容量）：300s
/// - 5xx / 网络 / 超时（status 0）：30s → 60s → 120s → 240s（上限 5 分钟）
/// - 其余：30s
pub fn cooldown_ms(consecutive_failures: u32, err: &TavilyError) -> u64 {
    if let Some(ms) = err.retry_after_ms {
        if ms > 0 {
            return ms.clamp(1_000, 600_000);
        }
    }
    let n = consecutive_failures.max(1);
    let exp = |base_ms: u64, cap_ms: u64| -> u64 {
        let shift = (n - 1).min(3);
        (base_ms.saturating_mul(1u64 << shift)).min(cap_ms)
    };
    match err.status {
        429 => exp(60_000, 600_000),
        401 => 600_000,
        432..=434 => 300_000,
        s if s >= 500 || s == 0 => exp(30_000, 300_000),
        _ => 30_000,
    }
}
