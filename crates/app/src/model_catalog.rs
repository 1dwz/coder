//! models.dev 模型目录：上游模型参数的事实源（本地缓存 + 查询）。
//!
//! 为什么需要：设置页新建/修改模型时要填「上下文窗口 / 最大输出 / 是否支持图片 /
//! 支持哪些思考强度」，这些**都是上游模型的事实**，凭记忆手填既费事又常填错——
//! 上下文填超了上游直接 400，填成上游不认的思考档位会被静默忽略（用户以为设了）。
//! models.dev 的 `api.json` 聚合了这些字段，这里把它缓存到本地并对外提供查询。
//!
//! # 7x24 有界性（`.coder/rules/7x24服务器标准.md`）
//!
//! - **内存有界**：只保留**精简后**的条目（[`CatalogEntry`] 只留界面要用的字段），
//!   且条目数硬上限 [`MAX_ENTRIES`]；上游异常增长时截断，不无界增长。
//! - **磁盘有界**：缓存是数据目录下的**单个** [`CACHE_FILE`]，每次刷新整体覆盖写，
//!   不追加、不累积，因此没有需要回收的过期产物。
//! - **句柄有界**：下载走共享 `reqwest::Client`（`AppState.http`），单次请求带整体超时
//!   （[`FETCH_TIMEOUT_SECS`]）与响应体上限（[`MAX_DOWNLOAD_BYTES`]），用完即释放。
//! - **状态可自愈**：刷新挂在 `main.rs::spawn_maintenance` 的周期轮里（按 [`REFRESH_SECS`]
//!   判据跳过未过期的轮次），失败只记日志、下轮重试；拉取不到时**保留**上一次的内存
//!   快照与磁盘缓存，绝不清空（清空会让用户正在用的候选列表突然消失）。
//! - **故障可观测**：`/api/health` 的 `catalog` 段给出 `{ok, updated_at, models, age_secs}`。
//!
//! # 归并口径（同一模型在多个供应商处重复声明）
//!
//! `glm-5.3` 在目录里出现 103 次（每家供应商一条），字段值并不一致（上下文实测有
//! 1000000 / 1048576 / 327680 三种）。按 `id` 归并成一条时：
//!
//! - `context` / `output` 取**众数**（平票取较大）——对「这个模型通常多大」最忠实，
//!   且不会被某一家特立独行的供应商带偏；
//! - `vision` 取「任一为真」，`reasoning` 取多数；
//! - `effort` 取并集；
//! - `providers` 如实带出该 id 的供应商家数（界面显示「N 家供应商」）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 上游数据源（models.dev 的全量模型目录）。
pub const SOURCE_URL: &str = "https://models.dev/api.json";
/// 缓存文件名（落在数据目录下；整体覆盖写，不追加）。
pub const CACHE_FILE: &str = "model_catalog.json";
/// 距上次**成功**刷新超过此时长才重新拉取。
///
/// 刷新任务是分钟级 tick，因此实际节奏由本判据与 [`RETRY_SECS`] 共同决定：
/// 成功过就是「每天一次」，失败时按 [`RETRY_SECS`] 重试。
pub const REFRESH_SECS: u64 = 24 * 3600;
/// 上一次尝试之后至少间隔这么久才允许再试。
///
/// **为什么必须有**：本机实测这条链路**间歇性失败**（6 次 curl 里 4 次在下载中途卡死，
/// 只有 2 次完整成功）。若只在成功时记时间戳，那么「从未成功」状态下每轮都会撞一次上游，
/// 失败时又没有任何节流；而若按 [`REFRESH_SECS`] 才重试，首次拉取失败后用户要等一整天
/// ——对「设置页打开就该有候选」这个需求等于不可用。
pub const RETRY_SECS: u64 = 300;
/// 单次刷新内的尝试次数上限。
///
/// 与 [`crate::llm`] 的重试口径一致（有限次 + 递增等待）：失败形态是**间歇**的，
/// 重试是最直接的解；但必须有上限，否则上游持续不可用时这一轮会无限拖。
pub const FETCH_ATTEMPTS: usize = 3;
/// 重试前的等待基数（秒）：第 n 次重试等 `基数 × 2^(n-1)`（3s / 6s）。
pub const RETRY_BACKOFF_SECS: u64 = 3;
/// 单次下载的整体超时。
///
/// 实测完整成功只需 6~11 秒；卡死时的表现是「收到一部分就停住」，因此这个值只需
/// 覆盖「慢但成功」的情形，不必给到分钟级——给太长会让一轮刷新把常驻任务拖到停摆判定之外。
pub const FETCH_TIMEOUT_SECS: u64 = 60;
/// 单次下载的响应体上限（源文件实测 5.4 MB）：防上游异常膨胀吃满内存。
pub const MAX_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;
/// 归并后条目数上限（防上游异常增长导致内存无界）。
pub const MAX_ENTRIES: usize = 30_000;
/// 查询返回条数上限与缺省值。
pub const MAX_SEARCH_LIMIT: usize = 50;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;

/// 思考档位的规范顺序（与 `thinking::Level::ALL` 一致，本模块只做文本排序，不引依赖）。
const LEVEL_ORDER: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 对外结构
// ---------------------------------------------------------------------------

/// 一条**归并后**的目录条目（同一模型 id 在多个供应商处的声明已合并）。
///
/// 字段刻意只有这些：界面填的是这几个，多留一个字段就多一份要维护的漂移面。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogEntry {
    /// 目录里的模型 id（`glm-5.3` / `z-ai/glm-5.3` 这种带供应商前缀的形态都有）。
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// 供应商键（`zai` / `openrouter`）。
    #[serde(default)]
    pub provider: String,
    /// 供应商显示名（`Z.AI` / `OpenRouter`）。
    #[serde(default)]
    pub provider_name: String,
    /// 供应商官方 API 地址（只作候选行上的参考信息，**不**自动填进 Base URL）。
    #[serde(default)]
    pub api: String,
    /// 跨供应商的规范 id（`zhipuai/glm-5.3`），空 = 目录未给。
    #[serde(default)]
    pub canonical: String,
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
    /// 该模型可指定的思考强度（目录里的 `reasoning_options` 中 `type=effort` 的取值并集）。
    #[serde(default)]
    pub effort: Vec<String>,
    /// 归并前该 id 出现的供应商家数。
    #[serde(default)]
    pub providers: usize,
}

/// 一份目录快照（内存里整体替换，读侧 `Arc` 克隆后无需持锁）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    /// 本次成功拉取的时刻（Unix 秒）。判「过期」与界面显示「更新于」都用它。
    pub updated_at: u64,
    /// 归并前的条目数（如实报出，便于判断上游是否异常膨胀）。
    #[serde(default)]
    pub raw_total: usize,
    pub entries: Vec<CatalogEntry>,
}

impl CatalogSnapshot {
    pub fn age_secs(&self) -> Option<u64> {
        if self.updated_at == 0 {
            return None;
        }
        Some(now_secs().saturating_sub(self.updated_at))
    }
}

/// 目录缓存句柄（挂在 `AppState.catalog`）。
///
/// 挂状态而不是进程级 `static`：测试会并发装配多个 `SharedState`，
/// 进程级读数会互相覆盖（与 `Db` 完整性读数、`resident` 注册表同一理由）。
#[derive(Debug, Default)]
pub struct ModelCatalog {
    inner: Mutex<CatalogInner>,
}

/// 缓存内部状态：快照 + 最近一次**尝试**的时刻。
///
/// 为什么尝试时刻要单独记（不复用快照的 `updated_at`）：这条链路实测**间歇失败**，
/// 「从未成功」与「刚失败过」必须能区分，否则要么每轮都撞上游、要么失败后干等一整天。
/// 见 [`RETRY_SECS`] 的理由。
#[derive(Debug, Default)]
struct CatalogInner {
    snapshot: Option<Arc<CatalogSnapshot>>,
    /// 最近一次刷新**尝试**的时刻（成功或失败都记）；0 = 从未尝试过。
    last_attempt: u64,
}

impl ModelCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前快照；`None` = 还没有任何可用目录（从未拉到，或缓存文件也不存在）。
    pub fn snapshot(&self) -> Option<Arc<CatalogSnapshot>> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot
            .clone()
    }

    fn store(&self, snap: Arc<CatalogSnapshot>) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.snapshot = Some(snap);
        g.last_attempt = now_secs();
    }

    /// 记一次失败的尝试（**不**动快照）。
    fn note_attempt(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.last_attempt = now_secs();
    }

    /// 最近一次尝试距今的秒数；`None` = 从未尝试过（判据：一律视为「该试」）。
    fn attempt_age_secs(&self) -> Option<u64> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.last_attempt == 0 {
            return None;
        }
        Some(now_secs().saturating_sub(g.last_attempt))
    }

    /// 直接放一份快照进内存（**仅测试**：让端点的读侧不必真去下载上游）。
    ///
    /// 与 `resident::backdate_for_test` 同一形态：只暴露给测试的入口，
    /// 生产路径唯一的写入口是 [`refresh`]（它负责「上游为空时拒绝替换」这条判据）。
    #[cfg(test)]
    pub(crate) fn store_for_test(&self, snap: CatalogSnapshot) {
        self.store(Arc::new(snap));
    }

    /// 距上次成功刷新的秒数；没有快照时为 `None`（判据：`None` 一律视为「需要刷新」）。
    pub fn age_secs(&self) -> Option<u64> {
        self.snapshot()?.age_secs()
    }

    /// 从数据目录载入缓存（进程启动时调用一次）。返回载入的条目数，0 = 没有可用缓存。
    ///
    /// 文件缺失或坏掉时**静默返回 0**（只记 debug）：这只是缓存，缺了不影响任何既有功能，
    /// 首轮维护会重新拉取。
    pub fn load_from_disk(&self, data_dir: &Path) -> usize {
        let path = data_dir.join(CACHE_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                tracing::debug!(path = %path.display(), "模型目录缓存不可读（将重新拉取）: {e}");
                return 0;
            }
        };
        match serde_json::from_slice::<CatalogSnapshot>(&bytes) {
            Ok(snap) => {
                let n = snap.entries.len();
                self.store(Arc::new(snap));
                n
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), "模型目录缓存解析失败（将重新拉取）: {e}");
                0
            }
        }
    }

    /// `/api/health` 的 `catalog` 段（真实读数；不参与 `status` 判定）。
    pub fn health_json(&self) -> serde_json::Value {
        match self.snapshot() {
            Some(s) => serde_json::json!({
                "ok": true,
                "updated_at": s.updated_at,
                "age_secs": s.age_secs(),
                "models": s.entries.len(),
                "raw_total": s.raw_total,
            }),
            None => serde_json::json!({
                "ok": false,
                "updated_at": null,
                "age_secs": null,
                "models": 0,
                "raw_total": 0,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// 原始 JSON（models.dev 的形状）
// ---------------------------------------------------------------------------
//
// **一律按 `serde_json::Value` 防御式取值，不用强类型 `derive(Deserialize)`。**
//
// 理由是实测出来的：上游是**外部数据**，形状会漂移，而强类型反序列化对任何一处不符
// 都会让**整份**目录解析失败——一个畸形字段就让「所有模型都没有候选」，且报错指向
// 1.5 MB 的 JSON 里某一行，完全无法定位是哪个模型。
//
// 实际踩过的两次（同一份 `api.json`）：
//   ① `reasoning_options` 有「单对象」与「对象数组」两种形态（实测 752 : 3528）；
//   ② `values` 数组里**混有 `null`**（`{"type":"effort","values":[null,"low","medium","high"]}`）
//      —— 一个字段就把整份解析打成 `data did not match any variant of untagged enum`。
//
// 因此这里的取舍是：**字段级宽容**（读不出就用默认值），而不是整份失败。
// 单个模型少一个字段的代价，远小于整个候选列表消失。

/// 读字符串字段（非字符串/缺失 → 空串）。
fn jstr(v: Option<&serde_json::Value>) -> String {
    v.and_then(|x| x.as_str()).unwrap_or_default().to_string()
}

/// 读无符号整数字段（非数字/缺失/负数 → 0）。
fn ju64(v: Option<&serde_json::Value>) -> u64 {
    v.and_then(|x| x.as_u64()).unwrap_or(0)
}

/// 读布尔字段（非布尔/缺失 → false）。
fn jbool(v: Option<&serde_json::Value>) -> bool {
    v.and_then(|x| x.as_bool()).unwrap_or(false)
}

/// 取 `type=effort` 的取值（去重 + 规范排序），对两种形态与脏值都宽容。
///
/// `values` 允许两种写法：字符串数组，或**空格分隔的字符串**（上游两种都出现过）；
/// 数组里的非字符串项（实测有 `null`）逐个跳过，不影响同一条目的其余取值。
fn collect_effort(opts: Option<&serde_json::Value>) -> Vec<String> {
    let Some(opts) = opts else {
        return Vec::new();
    };
    // 单对象与对象数组都归一成「待遍历的若干选项」
    let single;
    let list: &[serde_json::Value] = match opts {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(_) => {
            single = [opts.clone()];
            &single
        }
        _ => return Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for o in list {
        let kind = jstr(o.get("type"));
        if !kind.eq_ignore_ascii_case("effort") {
            continue;
        }
        match o.get("values") {
            Some(serde_json::Value::Array(a)) => {
                for v in a {
                    if let Some(s) = v.as_str() {
                        push_level(&mut out, s);
                    }
                }
            }
            Some(serde_json::Value::String(s)) => {
                // 空格 / 逗号分隔的字符串写法
                for part in s.split([' ', ',', ';']) {
                    push_level(&mut out, part);
                }
            }
            _ => {}
        }
    }
    sort_effort(&mut out);
    out
}

/// 收一个等级名（小写、去空白、去重），并把上游口径归一成本仓等级名。
///
/// **`none` → `off`**：目录用 `none` 表示「可以关掉思考」，而本仓的关闭档叫 `off`
/// （`thinking::Level::Off`）。不归一会有两个后果：① 摘要上显示 `none` 而填进
/// `thinking_map` 的是被 `levelsToSpec` 过滤后的集合，用户看到的与拿到的对不上；
/// ② 「关闭思考」这一档被声明为不支持，用户在界面上点「关闭」会被告知该模型不支持。
fn push_level(out: &mut Vec<String>, raw: &str) {
    let v = raw.trim().to_ascii_lowercase();
    let v = if v == "none" { "off".to_string() } else { v };
    if !v.is_empty() && !out.contains(&v) {
        out.push(v);
    }
}

// ---------------------------------------------------------------------------
// 解析与归并
// ---------------------------------------------------------------------------

/// 把原始 JSON 解析成归并后的条目表（供测试直接喂小样本）。
///
/// 返回 `(条目, 归并前的原始条目数)`：后者如实带进快照，用来判断上游是否异常膨胀。
///
/// 只对**顶层形状**（`{供应商键: {models: {...}}}`）做结构断言：这一层不对说明拿到的
/// 根本不是目录（比如一份错误页 JSON），此时整份失败是正确的——继续下去只会得到空表，
/// 而「空表」与「上游真的没有模型」在读数上分不开。
fn parse(raw: &[u8], max: usize) -> anyhow::Result<(Vec<CatalogEntry>, usize)> {
    let root: serde_json::Value = serde_json::from_slice(raw)?;
    let providers = root
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("目录顶层不是对象"))?;
    let mut flat: Vec<CatalogEntry> = Vec::new();
    for (provider_key, p) in providers {
        let Some(models) = p.get("models").and_then(|m| m.as_object()) else {
            continue;
        };
        let provider_name = jstr(p.get("name"));
        let api = jstr(p.get("api"));
        for (model_key, m) in models {
            let input = m
                .get("modalities")
                .and_then(|mo| mo.get("input"))
                .and_then(|i| i.as_array());
            flat.push(CatalogEntry {
                id: model_key.clone(),
                name: jstr(m.get("name")),
                provider: provider_key.clone(),
                provider_name: provider_name.clone(),
                api: api.clone(),
                canonical: jstr(m.get("canonical_model_id")),
                context: ju64(m.get("limit").and_then(|l| l.get("context"))),
                output: ju64(m.get("limit").and_then(|l| l.get("output"))),
                vision: input.is_some_and(|a| {
                    a.iter()
                        .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
                }),
                reasoning: jbool(m.get("reasoning")),
                effort: collect_effort(m.get("reasoning_options")),
                providers: 1,
            });
        }
    }
    let raw_total = flat.len();
    Ok((merge_entries(flat, max), raw_total))
}

/// 按 [`LEVEL_ORDER`] 排序；不认识的取值排在其后（保持原相对次序）。
fn sort_effort(items: &mut [String]) {
    items.sort_by_key(|v| {
        LEVEL_ORDER
            .iter()
            .position(|l| l == v)
            .unwrap_or(LEVEL_ORDER.len())
    });
}

/// 按 `id` 归并并截断到 `max` 条（口径见模块文档）。
fn merge_entries(raw: Vec<CatalogEntry>, max: usize) -> Vec<CatalogEntry> {
    let mut groups: HashMap<String, Vec<CatalogEntry>> = HashMap::new();
    for e in raw {
        if e.id.is_empty() {
            continue;
        }
        groups.entry(e.id.clone()).or_default().push(e);
    }
    let mut out: Vec<CatalogEntry> = groups
        .into_iter()
        .map(|(id, mut list)| {
            let providers = list.len();
            // 代表条目的选择必须**确定性**：HashMap 迭代顺序不定，直接取第一个会让
            // 「同一份数据两次解析得到不同的 provider 名」——那种不稳定最难排查。
            list.sort_by(|a, b| a.provider.cmp(&b.provider));
            let rep = list
                .iter()
                .find(|e| !e.api.is_empty())
                .unwrap_or(&list[0])
                .clone();
            let context = mode_u64(list.iter().map(|e| e.context));
            let output = mode_u64(list.iter().map(|e| e.output));
            let vision = list.iter().any(|e| e.vision);
            let reasoning = majority_true(list.iter().map(|e| e.reasoning));
            let mut effort: Vec<String> = Vec::new();
            for e in &list {
                for v in &e.effort {
                    if !effort.contains(v) {
                        effort.push(v.clone());
                    }
                }
            }
            sort_effort(&mut effort);
            let canonical = list
                .iter()
                .map(|e| e.canonical.clone())
                .find(|c| !c.is_empty())
                .unwrap_or_default();
            CatalogEntry {
                id,
                name: rep.name,
                provider: rep.provider,
                provider_name: rep.provider_name,
                api: rep.api,
                canonical,
                context,
                output,
                vision,
                reasoning,
                effort,
                providers,
            }
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.truncate(max);
    out
}

/// 众数（只统计 >0 的值）；平票取**较大**值。无有效值返回 0。
fn mode_u64(values: impl Iterator<Item = u64>) -> u64 {
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for v in values {
        if v > 0 {
            *counts.entry(v).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(v, c)| (*c, *v))
        .map(|(v, _)| v)
        .unwrap_or(0)
}

/// 多数为真（平票取真）。
fn majority_true(values: impl Iterator<Item = bool>) -> bool {
    let (mut t, mut f) = (0usize, 0usize);
    for v in values {
        if v {
            t += 1
        } else {
            f += 1
        }
    }
    t >= f
}

// ---------------------------------------------------------------------------
// 查询
// ---------------------------------------------------------------------------

fn norm(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

/// id 的模型名部分：`z-ai/glm-5.3` → `glm-5.3`。
fn tail(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// 匹配档位（越小越优先）：0 逐字相等，1 末段相等，2 前缀，3 包含。
fn match_rank(e: &CatalogEntry, q: &str) -> Option<u8> {
    let id = norm(&e.id);
    if id == q {
        return Some(0);
    }
    if !e.canonical.is_empty() && norm(&e.canonical) == q {
        return Some(0);
    }
    let t = norm(tail(&e.id));
    if t == q {
        return Some(1);
    }
    if id.starts_with(q) || t.starts_with(q) {
        return Some(2);
    }
    if id.contains(q)
        || t.contains(q)
        || norm(&e.name).contains(q)
        || norm(&e.canonical).contains(q)
    {
        return Some(3);
    }
    None
}

/// 按输入查询候选（空输入返回空表；排序见 [`match_rank`]）。
///
/// 排序里的次级判据是「供应商家数降序」：同一个精确度下，被越多供应商收录的条目
/// 越可能是用户要找的那个（冷门分支往往是某一家自己加的后缀变体）。
pub fn search(snap: &CatalogSnapshot, q: &str, limit: usize) -> Vec<CatalogEntry> {
    let q = norm(q);
    if q.is_empty() {
        return Vec::new();
    }
    let limit = limit.clamp(1, MAX_SEARCH_LIMIT);
    let mut hits: Vec<(u8, &CatalogEntry)> = snap
        .entries
        .iter()
        .filter_map(|e| match_rank(e, &q).map(|r| (r, e)))
        .collect();
    hits.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.providers.cmp(&a.1.providers))
            .then_with(|| a.1.id.len().cmp(&b.1.id.len()))
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    hits.into_iter()
        .take(limit)
        .map(|(_, e)| e.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// 拉取与刷新
// ---------------------------------------------------------------------------

/// 下载全量目录（带整体超时与体积上限）。
async fn fetch_once(client: &reqwest::Client) -> anyhow::Result<Vec<u8>> {
    let resp = client
        .get(SOURCE_URL)
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("上游返回 {}", resp.status());
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_DOWNLOAD_BYTES as u64 {
            anyhow::bail!("响应体过大（{len} 字节 > {MAX_DOWNLOAD_BYTES}）");
        }
    }
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_DOWNLOAD_BYTES {
        anyhow::bail!("响应体过大（{} 字节）", bytes.len());
    }
    Ok(bytes.to_vec())
}

/// 带有限重试的下载。
///
/// **为什么必须重试**（实测，2026-10-11）：本机这条链路是**间歇**失败的——连续 6 次
/// `curl` 里 4 次在下载中途卡死（收到 62 KB ~ 1.8 MB 后停住），只有 2 次完整成功。
/// 一次尝试的实现会让「设置页打开就该有候选」这个需求在多数情况下落空。
///
/// 上限 [`FETCH_ATTEMPTS`] 次 + 递增等待（[`RETRY_BACKOFF_SECS`] 的 1× / 2×）；
/// 全部失败返回**最后一次**的错误（真实原因，不拿第一次的顶替）。
async fn fetch(client: &reqwest::Client) -> anyhow::Result<Vec<u8>> {
    let mut last: Option<anyhow::Error> = None;
    for attempt in 0..FETCH_ATTEMPTS {
        if attempt > 0 {
            let wait = RETRY_BACKOFF_SECS * (1 << (attempt - 1));
            tracing::debug!(attempt, wait_secs = wait, "模型目录下载失败，稍后重试");
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        match fetch_once(client).await {
            Ok(bytes) => return Ok(bytes),
            Err(e) => {
                tracing::warn!(attempt = attempt + 1, "模型目录下载失败: {e:#}");
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("下载模型目录失败（无错误详情）")))
}

/// 把快照写进数据目录（整体覆盖；写失败只记日志，内存快照仍可用）。
///
/// **原子写**：这是「整体覆盖」，裸 `fs::write` 中途被杀会留下半截 JSON。
/// 读取侧能容忍它（解析失败按「没有缓存」重拉），代价只是每次异常重启都白丢一次缓存、
/// 而且要靠上游重新下载——原子写的成本是零，没有理由不做。
/// `write_atomic` 用 `write` 写临时文件、不用 `tokio`，因此不改变本函数的同步语义。
fn save_to_disk(data_dir: &Path, snap: &CatalogSnapshot) -> anyhow::Result<()> {
    let path = data_dir.join(CACHE_FILE);
    // UTF-8 无 BOM：与其余配置文件的保存口径一致（见 `.coder/rules/系统指令构建.md`）。
    crate::text::write_atomic(&path, &serde_json::to_string(snap)?)?;
    Ok(())
}

/// 无条件拉取一次并替换内存快照。返回条目数。
///
/// 无论成败都会记一次「尝试时刻」（[`ModelCatalog::note_attempt`]），
/// 供 [`refresh_if_stale`] 在失败后按 [`RETRY_SECS`] 节流重试。
pub async fn refresh(
    cat: &ModelCatalog,
    http: &reqwest::Client,
    data_dir: &Path,
) -> anyhow::Result<usize> {
    let result = refresh_inner(cat, http, data_dir).await;
    if result.is_err() {
        cat.note_attempt();
    }
    result
}

async fn refresh_inner(
    cat: &ModelCatalog,
    http: &reqwest::Client,
    data_dir: &Path,
) -> anyhow::Result<usize> {
    let bytes = fetch(http).await?;
    let (entries, raw_total) = parse(&bytes, MAX_ENTRIES)?;
    if entries.is_empty() {
        // 上游返回了一份能解析但没有任何模型的 JSON：拒绝替换，
        // 否则用户正在用的候选列表会突然变空，且看不出为什么。
        anyhow::bail!("上游目录为空，保留现有缓存");
    }
    let snap = Arc::new(CatalogSnapshot {
        updated_at: now_secs(),
        raw_total,
        entries,
    });
    let n = snap.entries.len();
    if let Err(e) = save_to_disk(data_dir, &snap) {
        tracing::warn!("模型目录缓存写盘失败（内存中仍可用）: {e:#}");
    }
    cat.store(snap);
    Ok(n)
}

/// 是否该刷新。
///
/// 两条判据（`age` 是「距上次**成功**」，`attempt` 是「距上次**尝试**」）：
/// - 没有快照：从未成功 → 只要距上次尝试过了 [`RETRY_SECS`] 就再试
///   （首次失败后 5 分钟重试，而不是干等一整天）；
/// - 有快照：成功过 → 距上次成功超过 [`REFRESH_SECS`] 才试，
///   且仍受 [`RETRY_SECS`] 节流（避免上游持续不可用时每分钟撞一次）。
///
/// 抽成纯函数只为可测：另一半是真实网络调用，而「什么时候该拉」必须能脱离网络被钉住。
fn needs_refresh(age_secs: Option<u64>, attempt_secs: Option<u64>) -> bool {
    let throttled = matches!(attempt_secs, Some(a) if a < RETRY_SECS);
    if throttled {
        return false;
    }
    match age_secs {
        Some(age) => age >= REFRESH_SECS,
        None => true,
    }
}

/// 按 [`needs_refresh`] 的判据刷新一次。
///
/// 返回 `None` = 本轮跳过（还没到期或正在节流）；`Some(Ok(n))` = 刷新成功；
/// `Some(Err(_))` = 失败。调用方（维护轮）据此记日志，不做任何重试编排——下一轮自然重试。
///
/// 只接收它真正需要的三样（缓存句柄 / HTTP 客户端 / 数据目录），不接收整个 `SharedState`：
/// 后者会让 `model_catalog` 反向依赖装配层（`AppState` 又持有本模块，两者成环）。
pub async fn refresh_if_stale(
    cat: &ModelCatalog,
    http: &reqwest::Client,
    data_dir: &Path,
) -> Option<anyhow::Result<usize>> {
    if !needs_refresh(cat.age_secs(), cat.attempt_age_secs()) {
        return None;
    }
    Some(refresh(cat, http, data_dir).await)
}

#[cfg(test)]
mod tests;
