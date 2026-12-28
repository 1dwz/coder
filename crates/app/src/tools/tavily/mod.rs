//! Tavily 网络能力（8 个内置工具）：搜索 / 提取 / 爬取 / 站点地图 / 深度研究 / 用量 / 反馈 / 密钥池状态。
//!
//! 2026-12 从 pi 扩展 `~/.pi/agent/extensions/tavily`（TypeScript：`index.ts` / `api.ts` / `keys.ts`）
//! 整份移植为 coder 的**内置工具**——不是 MCP server，也不是 HTTP 插件：模型直接看到
//! `tavily_*` 工具名（无 `mcp__` / `ex__` 前缀），不需要外部进程，也不需要 `mcp.json`
//! 条目。
//!
//! 能力与上游一致：
//! - 8 个工具：[`TOOL_NAMES`]（含 `tavily_keys_status` 这类本地只读工具，不发请求）
//! - 多 API 密钥池：轮询 + 可重试错误换密钥故障转移 + 冷却（[`pool`]）
//! - 客户端节流：search 每条原文 2 万字、crawl 单页 6 千字、research 报告 20 万字（[`format`]）
//! - 取消：`ToolContext.cancel` 一置位，长请求 / research 轮询立即返回「操作已取消」
//!
//! # 与上游的两处有意差异
//!
//! 1. **没有 `/tavily-status` 与 `/tavily-usage` 两个斜杠命令**：coder 的命令是
//!    `.coder/commands/*.md` 的提示词，不是可执行 handler（见 `prompt::commands`）。
//!    等价的读数由 `tavily_keys_status` 与 `tavily_usage` 两个工具给出。
//! 2. **没有 `promptSnippet` / `promptGuidelines` 字段**：coder 的工具定义只有
//!    `description`；上游的指南（省钱口径、先搜后读、research 很贵）已并入各工具描述。
//!
//! # 参数校验
//!
//! 参数在进密钥池之前先验（缺必填 → 直接 `参数错误`，不浪费一次密钥轮换）；参数白名单
//! 之外的多余键（如模型幻觉出的 `_coder`）不会转发给 Tavily API。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::ToolContext;
use crate::contracts::{ExecuteResponse, ToolDef};

pub mod api;
pub mod format;
pub mod pool;

use api::TavilyError;
use pool::{KeyPool, PoolSuccess};

/// 8 个工具名（唯一清单：`defs()`、分发与「是不是 tavily 工具」都读它）。
pub const TOOL_NAMES: &[&str] = &[
    "tavily_search",
    "tavily_extract",
    "tavily_crawl",
    "tavily_map",
    "tavily_research",
    "tavily_usage",
    "tavily_feedback",
    "tavily_keys_status",
];

/// 该名字是不是本模块的工具。
pub fn is_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

/// research 轮询间隔（秒）：每次 `GET /research/{id}` 之间等这么久（上游常量）。
const RESEARCH_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// `research 任务 → 创建它的密钥` 映射的上限。
///
/// 任务只能在**创建它的账号**下查询，所以必须记住用的是哪个密钥。这是长期存活的进程级
/// 表，必须有界（7x24 标准）：超过上限丢最早的一批（`order` 队首）。
const MAX_RESEARCH_KEYS: usize = 200;

#[derive(Default)]
struct ResearchKeys {
    map: HashMap<String, String>,
    order: VecDeque<String>,
}

impl ResearchKeys {
    fn get(&self, id: &str) -> Option<String> {
        self.map.get(id).cloned()
    }

    fn set(&mut self, id: &str, key: &str) {
        if !self.map.contains_key(id) {
            if self.map.len() >= MAX_RESEARCH_KEYS {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
            self.order.push_back(id.to_string());
        }
        self.map.insert(id.to_string(), key.to_string());
    }
}

/// 进程级密钥池：首次真正调用 tavily 工具时加载（上游在扩展加载时加载一次）。
/// 设置页保存新密钥后会整份**重建**（[`reload_pool`]），所以取的是 `Arc` 而不是 `&'static`。
fn pool() -> Arc<KeyPool> {
    pool_cell()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn pool_cell() -> &'static std::sync::RwLock<Arc<KeyPool>> {
    static POOL: OnceLock<std::sync::RwLock<Arc<KeyPool>>> = OnceLock::new();
    POOL.get_or_init(|| std::sync::RwLock::new(Arc::new(KeyPool::load_with(&settings_keys()))))
}

/// `settings` 表里存 Tavily API 密钥的键（值是 JSON 字符串数组）。
///
/// 与 `llm_models` 同族：真实值存在 settings 表里，`GET /api/settings` 回显、
/// 设置页（设置 → 扩展 → Tavily 密钥）编辑；`PUT /api/settings` 写库后立即重建密钥池。
pub const SETTING_TAVILY_API_KEYS: &str = "tavily_api_keys";

/// 设置层密钥（`settings` 表的 `tavily_api_keys`）在进程内的缓存。
///
/// 为什么需要缓存而不是每次读库：工具分发（`tools::tavily::run`）拿不到 `Db`/`AppState`
/// ——工具层没有状态句柄，只有 `ToolContext`（cwd / 取消 / 提问通道）。所以：
/// - 启动时 `boot::bootstrap` 把库里的值灌进来（[`seed_settings_keys`]）；
/// - 设置页保存时 `PUT /api/settings` 写库后调 [`set_settings_keys`]（缓存 + 重建池）。
fn settings_keys_slot() -> &'static std::sync::RwLock<Vec<String>> {
    static KEYS: OnceLock<std::sync::RwLock<Vec<String>>> = OnceLock::new();
    KEYS.get_or_init(|| std::sync::RwLock::new(Vec::new()))
}

/// 清洗一份密钥列表：去首尾空白、丢空串、按原顺序去重（与目录/环境变量同一口径，
/// 走 `normalize_key_line`：引号与 `#` 注释行同样处理）。
pub fn clean_keys(keys: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in keys {
        if let Some(k) = pool::normalize_key_line(raw) {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

/// 当前设置层密钥（缓存里的那份；池加载与诊断用）。
pub fn settings_keys() -> Vec<String> {
    settings_keys_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 启动时灌入设置层密钥（只写缓存，不重建池——池仍是懒加载的）。
pub fn seed_settings_keys(keys: Vec<String>) {
    *settings_keys_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = clean_keys(&keys);
}

/// 设置层密钥变更：写缓存并**立即重建密钥池**（设置页保存后调用；清掉旧池的冷却/计数）。
pub fn set_settings_keys(keys: Vec<String>) {
    seed_settings_keys(keys);
    reload_pool();
}

/// 从 `settings` 表读 `tavily_api_keys`（读库失败上抛——不得拿空列表当「没配」）。
pub fn load_settings_keys(db: &crate::platform::db::Db) -> anyhow::Result<Vec<String>> {
    crate::config::settings::kv::kv_load::<String>(db, SETTING_TAVILY_API_KEYS)
        .map(|k| clean_keys(&k))
}

/// 写 `tavily_api_keys` 到 `settings` 表（调用方负责再调 [`set_settings_keys`]）。
pub fn save_settings_keys(db: &crate::platform::db::Db, keys: &[String]) -> anyhow::Result<()> {
    let cleaned = clean_keys(keys);
    db.set_setting(SETTING_TAVILY_API_KEYS, &serde_json::to_string(&cleaned)?)
}

/// 重建密钥池：设置层密钥变更后调用（丢掉旧池的冷却 / 计数状态，按来源优先级重新加载）。
///
/// 同时清掉一次性健康检查标志——新密钥应当重新校验一遍（旧池的「已检查」不能沿用）。
pub fn reload_pool() {
    let fresh = Arc::new(KeyPool::load_with(&settings_keys()));
    *pool_cell().write().unwrap_or_else(|e| e.into_inner()) = fresh;
    HEALTH_CHECKED.store(false, Ordering::SeqCst);
}

/// 懒健康检查是否已触发过（一次性；[`reload_pool`] 会重置）。
static HEALTH_CHECKED: AtomicBool = AtomicBool::new(false);

/// 进程级 `research 任务 → 密钥` 映射。
fn research_keys() -> &'static Mutex<ResearchKeys> {
    static KEYS: OnceLock<Mutex<ResearchKeys>> = OnceLock::new();
    KEYS.get_or_init(|| Mutex::new(ResearchKeys::default()))
}

fn remember_research_key(id: &str, key: &str) {
    if !id.is_empty() {
        research_keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(id, key);
    }
}

fn stored_research_key(id: &str) -> Option<String> {
    research_keys()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
}

/// 懒健康检查：首次真正调用 tavily 工具时起一个**一次性**后台任务逐个 `/usage` 校验
/// 密钥（上游 `session_start` 钩子的等价物）。失败只记日志，不影响本次调用。
fn ensure_health_check() {
    if HEALTH_CHECKED.swap(true, Ordering::SeqCst) {
        return;
    }
    let p = pool();
    if p.is_empty() {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let _ = p
                .health_check(|key| {
                    let key = key.to_string();
                    async move { api::tavily_usage(&key).await }
                })
                .await;
        });
    }
}

// ---------------------------------------------------------------------------
// 分发
// ---------------------------------------------------------------------------

/// 工具分发入口：按 `tool` 名执行并返回统一的 [`ExecuteResponse`]。
pub async fn run(tool: &str, args: &Value, ctx: &ToolContext) -> ExecuteResponse {
    ensure_health_check();
    match tool {
        "tavily_search" => search(args, ctx).await,
        "tavily_extract" => extract(args, ctx).await,
        "tavily_crawl" => crawl(args, ctx).await,
        "tavily_map" => map(args, ctx).await,
        "tavily_research" => research(args, ctx).await,
        "tavily_usage" => usage(ctx).await,
        "tavily_feedback" => feedback(args, ctx).await,
        "tavily_keys_status" => ExecuteResponse::ok(pool().status_lines().join("\n")),
        other => ExecuteResponse::err(format!("未知工具: {other}")),
    }
}

/// 取白名单里出现的非 null 参数（多余键不转发给上游 API）。
fn pick(args: &Value, keys: &[&str]) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(obj) = args.as_object() {
        for key in keys {
            if let Some(v) = obj.get(*key) {
                if !v.is_null() {
                    out.insert((*key).to_string(), v.clone());
                }
            }
        }
    }
    out
}

/// 取一个非空字符串参数（去首尾空白）。
fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 用户取消 → `Err("操作已取消")`（不当作密钥故障）。
async fn with_cancel<Fut, T>(ctx: &ToolContext, fut: Fut) -> Result<T, String>
where
    Fut: std::future::Future<Output = Result<T, TavilyError>>,
{
    if ctx.is_cancelled() {
        return Err("操作已取消".into());
    }
    tokio::select! {
        biased;
        _ = ctx.cancelled() => Err("操作已取消".to_string()),
        r = fut => r.map_err(|e| e.message),
    }
}

/// 在密钥池上执行一次（轮换 + 故障转移），并尊重取消信号。
async fn call_on_pool<T, F, Fut>(ctx: &ToolContext, f: F) -> Result<PoolSuccess<T>, String>
where
    F: Fn(&str) -> Fut,
    Fut: std::future::Future<Output = Result<T, TavilyError>>,
{
    if ctx.is_cancelled() {
        return Err("操作已取消".into());
    }
    let p = pool();
    tokio::select! {
        biased;
        _ = ctx.cancelled() => Err("操作已取消".to_string()),
        r = p.execute(f) => r,
    }
}

// ---------------------------------------------------------------------------
// 单工具实现
// ---------------------------------------------------------------------------

const SEARCH_KEYS: &[&str] = &[
    "search_depth",
    "chunks_per_source",
    "max_results",
    "topic",
    "time_range",
    "start_date",
    "end_date",
    "include_published_date",
    "filter_by_published_date",
    "max_age_hours",
    "include_answer",
    "include_raw_content",
    "include_images",
    "include_image_descriptions",
    "include_favicon",
    "include_domains",
    "exclude_domains",
    "include_domains_mode",
    "country",
    "language",
    "filter_by_language",
    "auto_parameters",
    "exact_match",
    "include_usage",
    "safe_search",
];

async fn search(args: &Value, ctx: &ToolContext) -> ExecuteResponse {
    let Some(query) = arg_str(args, "query") else {
        return ExecuteResponse::err("参数错误：query 必填（非空字符串）");
    };
    let mut body = pick(args, SEARCH_KEYS);
    body.insert("query".into(), json!(query));
    // 上游默认值：max_results 5、include_answer true、include_raw_content false
    body.entry("max_results".to_string()).or_insert(json!(5));
    body.entry("include_answer".to_string())
        .or_insert(json!(true));
    body.entry("include_raw_content".to_string())
        .or_insert(json!(false));
    let params = Value::Object(body);
    let r = call_on_pool(ctx, move |key: &str| {
        let key = key.to_string();
        let params = params.clone();
        async move { api::tavily_search(&key, &params).await }
    })
    .await;
    match r {
        Ok(ok) => ExecuteResponse::ok(format::format_search(&ok.data)),
        Err(e) => ExecuteResponse::err(e),
    }
}

const EXTRACT_KEYS: &[&str] = &[
    "urls",
    "query",
    "chunks_per_source",
    "extract_depth",
    "include_images",
    "include_favicon",
    "include_published_date",
    "format",
    "timeout",
    "include_usage",
];

async fn extract(args: &Value, ctx: &ToolContext) -> ExecuteResponse {
    let body = pick(args, EXTRACT_KEYS);
    let urls_ok = match body.get("urls") {
        Some(Value::Array(a)) => {
            !a.is_empty()
                && a.iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
        }
        Some(Value::String(s)) => !s.trim().is_empty(),
        _ => false,
    };
    if !urls_ok {
        return ExecuteResponse::err("参数错误：urls 必填（1-20 个 URL 的列表）");
    }
    let params = Value::Object(body);
    let r = call_on_pool(ctx, move |key: &str| {
        let key = key.to_string();
        let params = params.clone();
        async move { api::tavily_extract(&key, &params).await }
    })
    .await;
    match r {
        Ok(ok) => ExecuteResponse::ok(format::format_extract(&ok.data)),
        Err(e) => ExecuteResponse::err(e),
    }
}

const CRAWL_KEYS: &[&str] = &[
    "instructions",
    "chunks_per_source",
    "max_depth",
    "max_breadth",
    "limit",
    "select_paths",
    "select_domains",
    "exclude_paths",
    "exclude_domains",
    "allow_external",
    "include_images",
    "extract_depth",
    "format",
    "include_favicon",
    "timeout",
    "include_usage",
];

async fn crawl(args: &Value, ctx: &ToolContext) -> ExecuteResponse {
    let Some(url) = arg_str(args, "url") else {
        return ExecuteResponse::err("参数错误：url 必填（爬取的入口 URL）");
    };
    let mut body = pick(args, CRAWL_KEYS);
    body.insert("url".into(), json!(url));
    let params = Value::Object(body);
    let r = call_on_pool(ctx, move |key: &str| {
        let key = key.to_string();
        let params = params.clone();
        async move { api::tavily_crawl(&key, &params).await }
    })
    .await;
    match r {
        Ok(ok) => ExecuteResponse::ok(format::format_crawl(&ok.data)),
        Err(e) => ExecuteResponse::err(e),
    }
}

const MAP_KEYS: &[&str] = &[
    "instructions",
    "max_depth",
    "max_breadth",
    "limit",
    "select_paths",
    "select_domains",
    "exclude_paths",
    "exclude_domains",
    "allow_external",
    "timeout",
    "include_usage",
];

async fn map(args: &Value, ctx: &ToolContext) -> ExecuteResponse {
    let Some(url) = arg_str(args, "url") else {
        return ExecuteResponse::err("参数错误：url 必填（站点的入口 URL）");
    };
    let mut body = pick(args, MAP_KEYS);
    body.insert("url".into(), json!(url));
    let params = Value::Object(body);
    let r = call_on_pool(ctx, move |key: &str| {
        let key = key.to_string();
        let params = params.clone();
        async move { api::tavily_map(&key, &params).await }
    })
    .await;
    match r {
        Ok(ok) => ExecuteResponse::ok(format::format_map(&ok.data)),
        Err(e) => ExecuteResponse::err(e),
    }
}

const RESEARCH_KEYS: &[&str] = &[
    "input",
    "model",
    "citation_format",
    "include_domains",
    "exclude_domains",
    "output_length",
    "output_schema",
    "files",
];

/// 等一段时长；期间被取消返回 `true`。
async fn sleep_or_cancelled(dur: Duration, ctx: &ToolContext) -> bool {
    if ctx.is_cancelled() {
        return true;
    }
    tokio::select! {
        biased;
        _ = ctx.cancelled() => true,
        _ = tokio::time::sleep(dur) => ctx.is_cancelled(),
    }
}

fn status_of(task: &Value) -> &str {
    task.get("status").and_then(Value::as_str).unwrap_or("")
}

fn task_id_of(task: &Value) -> &str {
    task.get("request_id").and_then(Value::as_str).unwrap_or("")
}

async fn research(args: &Value, ctx: &ToolContext) -> ExecuteResponse {
    let max_wait_secs = args
        .get("max_wait_seconds")
        .and_then(Value::as_i64)
        .unwrap_or(120)
        .clamp(0, 300) as u64;
    let started = Instant::now();

    let request_id = arg_str(args, "request_id");
    let mut task: Value;

    if let Some(rid) = request_id {
        // 任务只能在创建它的密钥下查询：记住的密钥就直接查（不轮换）。
        let stored = stored_research_key(&rid);
        match stored {
            Some(key) => match with_cancel(ctx, api::tavily_research_get(&key, &rid, true)).await {
                Ok(t) => task = t,
                Err(e) => return ExecuteResponse::err(e),
            },
            None => {
                let rid_for_store = rid.clone();
                let r = call_on_pool(ctx, move |key: &str| {
                    let key = key.to_string();
                    let rid = rid.clone();
                    async move { api::tavily_research_get(&key, &rid, true).await }
                })
                .await;
                match r {
                    Ok(ok) => {
                        // 响应里没带 request_id 时（理论上不会）仍按传入的 id 记住密钥。
                        let id = task_id_of(&ok.data);
                        let id = if id.is_empty() {
                            rid_for_store.as_str()
                        } else {
                            id
                        };
                        remember_research_key(id, &ok.key);
                        task = ok.data;
                    }
                    Err(e) => return ExecuteResponse::err(e),
                }
            }
        }
    } else {
        let Some(input) = arg_str(args, "input") else {
            return ExecuteResponse::err(
                "需要提供 input 创建研究任务，或提供 request_id 查询已有任务",
            );
        };
        let mut body = pick(args, RESEARCH_KEYS);
        body.insert("input".into(), json!(input));
        let params = Value::Object(body);
        let r = call_on_pool(ctx, move |key: &str| {
            let key = key.to_string();
            let params = params.clone();
            async move { api::tavily_research(&key, &params).await }
        })
        .await;
        match r {
            Ok(ok) => {
                remember_research_key(task_id_of(&ok.data), &ok.key);
                task = ok.data;
            }
            Err(e) => return ExecuteResponse::err(e),
        }
    }

    // 轮询直到完成 / 失败 / 等待上限（未完成时返回 request_id，供下次调用继续等）
    if max_wait_secs > 0
        && matches!(status_of(&task), "pending" | "in_progress")
        && !task_id_of(&task).is_empty()
    {
        let task_id = task_id_of(&task).to_string();
        if let Some(poll_key) = stored_research_key(&task_id) {
            while started.elapsed() < Duration::from_secs(max_wait_secs) {
                let remaining =
                    Duration::from_secs(max_wait_secs).saturating_sub(started.elapsed());
                let wait = remaining.min(RESEARCH_POLL_INTERVAL);
                if sleep_or_cancelled(wait, ctx).await {
                    return ExecuteResponse::err("操作已取消");
                }
                match with_cancel(ctx, api::tavily_research_get(&poll_key, &task_id, true)).await {
                    Ok(t) => task = t,
                    Err(e) => return ExecuteResponse::err(e),
                }
                if matches!(status_of(&task), "completed" | "failed") {
                    break;
                }
            }
        }
    }

    let waited = started.elapsed().as_secs();
    let text = format::format_research_report(&task);
    let prefix = if waited > 0 && matches!(status_of(&task), "pending" | "in_progress") {
        format!("已等待 {waited}s\n")
    } else {
        String::new()
    };
    ExecuteResponse::ok(format!("{prefix}{text}"))
}

async fn usage(ctx: &ToolContext) -> ExecuteResponse {
    let keys = pool().snapshot();
    let mut entries: Vec<format::UsageEntry> = Vec::with_capacity(keys.len());
    for k in keys {
        if ctx.is_cancelled() {
            return ExecuteResponse::err("操作已取消");
        }
        match with_cancel(ctx, api::tavily_usage(&k.key)).await {
            Ok(u) => entries.push(format::UsageEntry {
                label: k.label,
                usage: Some(u),
                error: None,
            }),
            Err(e) => {
                if ctx.is_cancelled() {
                    return ExecuteResponse::err("操作已取消");
                }
                entries.push(format::UsageEntry {
                    label: k.label,
                    usage: None,
                    error: Some(e),
                });
            }
        }
    }
    ExecuteResponse::ok(format::format_usage(&entries))
}

const FEEDBACK_KEYS: &[&str] = &[
    "request_id",
    "session_id",
    "agent_score",
    "human_score",
    "comment",
    "used_ids",
    "used_urls",
    "urls_scores",
];

async fn feedback(args: &Value, ctx: &ToolContext) -> ExecuteResponse {
    let params = Value::Object(pick(args, FEEDBACK_KEYS));
    let r = call_on_pool(ctx, move |key: &str| {
        let key = key.to_string();
        let params = params.clone();
        async move { api::tavily_feedback(&key, &params).await }
    })
    .await;
    match r {
        Ok(ok) => {
            let data = &ok.data;
            let flag = |name: &str| data.get(name).and_then(Value::as_bool) == Some(true);
            let accepted = flag("accepted") || flag("success");
            let feedback_id = data
                .get("feedback_id")
                .or_else(|| data.get("id"))
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
            let text = if accepted {
                format!(
                    "反馈已接受（id: {}）",
                    feedback_id.as_deref().unwrap_or("n/a")
                )
            } else {
                format!(
                    "反馈已提交（响应: {}）",
                    serde_json::to_string(data).unwrap_or_default()
                )
            };
            ExecuteResponse::ok(text)
        }
        Err(e) => ExecuteResponse::err(e),
    }
}

// ---------------------------------------------------------------------------
// 工具定义
// ---------------------------------------------------------------------------

const SEARCH_DESC: &str = concat!(
    "使用 Tavily 搜索引擎进行实时网络搜索，返回带相关性评分的网页结果（标题、URL、内容摘要）。",
    "支持深度/时间/话题（general/news/finance）/域名黑白名单/语言/精确匹配/自动参数，",
    "可附带 AI 答案（include_answer）、页面原文（include_raw_content）与图片。",
    "计费：basic/fast/ultra-fast 1 credit，advanced 2 credits。支持多密钥自动轮换与故障转移。\n",
    "• 用于实时/近期信息（新闻、价格、版本发布、文档、人物、事件、模型截止后的事实）；query 用预期来源的语言写。\n",
    "• 有成本：basic/fast/ultra-fast = 1 credit，advanced = 2 credits（每密钥免费额度 1000 credits/月）。",
    "除非确实需要更高召回，否则保持 search_depth=basic；新闻用 topic=news + time_range。\n",
    "• 精确短语匹配用 exact_match=true 并把短语用引号包进 query；max_results 默认 5，保持小。\n",
    "• 搜索片段不够时，对最相关的 1-N 个 URL 调 tavily_extract（整站用 tavily_crawl）深读，不要反复换关键词搜索。"
);

const EXTRACT_DESC: &str = concat!(
    "从指定 URL 批量提取干净的网页正文内容（一次最多 20 个 URL，可带 query 做片段相关性重排）。",
    "计费：basic 1 credit/5 个成功 URL，advanced 2 credits/5 个。支持多密钥自动轮换与故障转移。\n",
    "• 需要整页正文时优先用它（一次最多 20 个 URL 批量提取），而不是反复搜索。\n",
    "• 要聚焦某个问题：同时传 query 与 chunks_per_source（1-5，仅配合 query 有效）；批量更省（1 credit / 5 URL，advanced 翻倍）。\n",
    "• **必填**：urls（1-20 个 URL 的数组）。"
);

const CRAWL_DESC: &str = concat!(
    "从站点入口 URL 爬取多个页面并同时提取正文（图遍历式，可并行探索数百条路径）。",
    "支持 instructions 自然语言聚焦、路径/域名正则过滤、深度/广度/页数上限。",
    "计费 = map 费用（1 credit/10 页，带 instructions 2）+ extract 费用（1 credit/5 页，advanced 2）。\n",
    "• 只在需要同一站点多个页面的内容时用；1-5 个页面用 tavily_extract，只要 URL 列表用 tavily_map。\n",
    "• 成本 = 建图（1 credit/10 页，带 instructions 2）+ 提取（1 credit/5 页，advanced 2）；",
    "把 limit / max_depth 保持小，并用 instructions 与 select_paths / exclude_paths 保持聚焦。\n",
    "• **必填**：url（爬取的入口 URL）。"
);

const MAP_DESC: &str = concat!(
    "发现一个网站的结构：从入口 URL 出发返回可访问的 URL 列表（不含正文）。",
    "支持 instructions 自然语言聚焦与路径/域名正则过滤。计费：1 credit/10 页（带 instructions 2）。\n",
    "• 先用 tavily_map 发现站点的 URL，再对真正需要的 URL 调 tavily_extract；tavily_map 只返回 URL（不含内容）。\n",
    "• 成本 1 credit / 10 页（带 instructions 每 10 页 2）；limit 保持小（如 20）并用 select_paths / exclude_paths 正则过滤。\n",
    "• **必填**：url（站点的入口 URL）。"
);

const RESEARCH_DESC: &str = concat!(
    "创建（或继续查询）Tavily 深度研究任务：自动多轮搜索、分析来源并生成带引用的详细研究报告。",
    "异步：创建后返回 request_id；未完成时再次调用并传 request_id 继续等待。",
    "费用较高：model=mini 4-110 credits，pro 15-250 credits。仅在用户明确要求深度/全面调研时使用。\n",
    "• 只在用户明确要求深度或全面调研时用（一次任务 mini = 4-110 credits、pro = 15-250 credits）——",
    "通常两三次 tavily_search + tavily_extract 更便宜。\n",
    "• 异步：返回 pending / in_progress 状态与 request_id 时，再用同一 request_id 调 tavily_research（配 max_wait_seconds）继续轮询——不要重复创建任务。\n",
    "• **至少给一个**：创建新任务给 input；轮询已有任务给 request_id。"
);

const USAGE_DESC: &str = concat!(
    "查看每个 Tavily API 密钥的用量与额度（GET /usage）：密钥已用/限额、分项（search/extract/crawl/map/research）、账号计划与 PayGo 用量。\n",
    "• 在重的 tavily_research / tavily_crawl 调用之前，或 Tavily 调用报额度错误（432/433）时用它查余额。"
);

const FEEDBACK_DESC: &str = concat!(
    "向 Tavily 提交某次搜索/会话的结果相关性反馈（POST /feedback，beta，免费不计 credits）。",
    "可给 agent_score/human_score、评论、实际使用过的 id/url 与逐条评分。失败不应阻塞任务。\n",
    "• 可以在 tavily_search 之后、用户评价结果有用性时调用（免费，beta）；不要阻塞主任务等待它的响应。"
);

const KEYS_STATUS_DESC: &str = concat!(
    "查看 Tavily 多密钥池的状态：每个密钥的健康状况（可用/冷却/错误）、请求与错误计数、冷却剩余时间、最近错误。\n",
    "• Tavily 调用失败时，或想了解多密钥池的冷却状态时用它。"
);

/// 8 个工具的完整定义（名称 / 描述 / JSON Schema）。
///
/// 参数 schema 用手写 `json!`（与 `search_code` / `run_command` 同一写法）：`schema` DSL
/// 目前没有 integer / number / anyOf / default 这些节点，硬套会丢语义。对象根不写
/// `additionalProperties`（OpenAI 协议里参数根是开放对象）。
pub fn defs() -> Vec<ToolDef> {
    let any_object = json!({ "type": "object", "properties": {} });
    vec![
        ToolDef {
            name: "tavily_search".into(),
            description: SEARCH_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "搜索查询（不超过 1500 字符；精确短语用引号包裹）"},
                    "search_depth": {
                        "type": "string", "enum": ["basic", "advanced", "fast", "ultra-fast"], "default": "basic",
                        "description": "搜索深度: basic/fast/ultra-fast=1 credit，advanced=2 credits（更全面更慢）。默认 basic"
                    },
                    "chunks_per_source": {"type": "integer", "minimum": 1, "maximum": 3, "description": "每个来源返回的相关片段数（1-3；仅 basic/advanced/fast 生效，默认 3）"},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 20, "default": 5, "description": "返回结果数量（默认 5；服务端默认 10，最大 20）"},
                    "topic": {"type": "string", "enum": ["general", "news", "finance"], "description": "内容类型过滤（news 会自动附带 published_date）"},
                    "time_range": {"type": "string", "enum": ["day", "week", "month", "year", "d", "w", "m", "y"], "description": "按相对时间过滤结果（day/week/month/year 或 d/w/m/y）"},
                    "start_date": {"type": "string", "description": "开始日期，格式 YYYY-MM-DD（按发布日期）"},
                    "end_date": {"type": "string", "description": "结束日期，格式 YYYY-MM-DD（按发布日期）"},
                    "include_published_date": {"type": "boolean", "default": false, "description": "在每个结果里加 published_date 字段（beta；topic=news 自动开启）"},
                    "filter_by_published_date": {"type": "boolean", "default": false, "description": "严格用 time_range/start_date/end_date 过滤实测发布日期，无日期的结果也会被移除（会自动开启 include_published_date）"},
                    "max_age_hours": {"type": "integer", "minimum": -1, "maximum": 720, "description": "缓存副本最大年龄（小时）：1-720；0=总是实时抓取；-1=永不实时抓取。适合价格/天气等持续更新的页面"},
                    "include_answer": {
                        "anyOf": [{"type": "boolean"}, {"type": "string", "enum": ["basic", "advanced"]}],
                        "default": true,
                        "description": "是否附带 AI 生成答案：false / true(=basic 简短) / basic / advanced（更详细）。默认 true"
                    },
                    "include_raw_content": {
                        "anyOf": [{"type": "boolean"}, {"type": "string", "enum": ["markdown", "text"]}],
                        "default": false,
                        "description": "是否返回每条结果的完整页面原文：false / true(=markdown) / markdown / text。默认 false（体积大）"
                    },
                    "include_images": {"type": "boolean", "default": false, "description": "返回图片（顶层查询相关图片 + 每条结果页内图片）。默认 false"},
                    "include_image_descriptions": {"type": "boolean", "default": false, "description": "include_images=true 时给每张图加描述文字。默认 false"},
                    "include_favicon": {"type": "boolean", "default": false, "description": "每条结果附带 favicon URL。默认 false"},
                    "include_domains": {"type": "array", "items": {"type": "string"}, "description": "仅（或优先）搜索这些域名，如 [\"linkedin.com/in\"]，最多 300 个"},
                    "exclude_domains": {"type": "array", "items": {"type": "string"}, "description": "排除这些域名，最多 150 个"},
                    "include_domains_mode": {
                        "type": "string", "enum": ["restrict", "prefer"], "default": "restrict",
                        "description": "include_domains 的用法：restrict=硬过滤（默认）；prefer=优先但不排除其它网页"
                    },
                    "country": {"type": "string", "description": "优先返回该国家/地区的结果（英文全称，如 china / united states；仅 topic=general）"},
                    "language": {"type": "string", "description": "偏好语言：ISO 639-1（en/fr/zh-cn）或英文名（english/chinese）"},
                    "filter_by_language": {"type": "boolean", "default": false, "description": "严格只保留匹配 language 的结果（需先设 language）"},
                    "auto_parameters": {"type": "boolean", "default": false, "description": "让 Tavily 按查询自动调参（可能把 search_depth 提到 advanced=2 credits）；显式参数优先"},
                    "exact_match": {"type": "boolean", "default": false, "description": "只返回包含查询中引号内精确短语的结果（绕过同义词）；短语要用引号包住。默认 false"},
                    "include_usage": {"type": "boolean", "default": false, "description": "响应中返回 credits 用量信息。默认 false"},
                    "safe_search": {"type": "boolean", "default": false, "description": "过滤成人/不安全内容（fast/ultra-fast 不支持）。默认 false"}
                },
                "required": ["query"]
            }),
        },
        ToolDef {
            name: "tavily_extract".into(),
            description: EXTRACT_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "urls": {
                        "type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 20,
                        "description": "要提取的 URL 列表（1-20 个）"
                    },
                    "query": {"type": "string", "description": "用户意图：按相关性重排提取的片段（配合 chunks_per_source 用）"},
                    "chunks_per_source": {"type": "integer", "minimum": 1, "maximum": 5, "description": "每个来源返回的相关片段数（1-5，仅在给了 query 时生效，默认 3）"},
                    "extract_depth": {
                        "type": "string", "enum": ["basic", "advanced"], "default": "basic",
                        "description": "提取深度：basic=1 credit/5 URL；advanced=2 credits/5 URL（含表格/嵌入内容，更慢）。默认 basic"
                    },
                    "include_images": {"type": "boolean", "default": false, "description": "返回页面中的图片 URL。默认 false"},
                    "include_favicon": {"type": "boolean", "default": false, "description": "每条结果附带 favicon URL。默认 false"},
                    "include_published_date": {"type": "boolean", "default": false, "description": "每条结果附带 published_date（beta）。默认 false"},
                    "format": {"type": "string", "enum": ["markdown", "text"], "default": "markdown", "description": "正文格式：markdown（默认）或 text（更慢）"},
                    "timeout": {"type": "number", "minimum": 1, "maximum": 60, "description": "服务端等待每个 URL 提取的超时秒数（1-60；默认 basic 10s / advanced 30s）"},
                    "include_usage": {"type": "boolean", "default": false, "description": "响应中返回 credits 用量信息。默认 false"}
                },
                "required": ["urls"]
            }),
        },
        ToolDef {
            name: "tavily_crawl".into(),
            description: CRAWL_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "爬取的入口 URL"},
                    "instructions": {"type": "string", "description": "自然语言指令，让爬虫聚焦（如 \"Find all pages about the Python SDK\"）；会提高费用到 2 credits/10 页"},
                    "chunks_per_source": {"type": "integer", "minimum": 1, "maximum": 5, "description": "每个来源返回的片段数（1-5，仅在有 instructions 时可用，默认 3）"},
                    "max_depth": {"type": "integer", "minimum": 1, "maximum": 5, "description": "从入口算起的最大深度（1-5，默认 1）"},
                    "max_breadth": {"type": "integer", "minimum": 1, "maximum": 500, "description": "每页最多跟随的链接数（1-500，默认 20）"},
                    "limit": {"type": "integer", "minimum": 1, "description": "最多处理的链接总数（默认 50）"},
                    "select_paths": {"type": "array", "items": {"type": "string"}, "description": "只选路径匹配的 URL（正则，如 [\"/docs/.*\", \"/api/.*\"]）"},
                    "select_domains": {"type": "array", "items": {"type": "string"}, "description": "只选匹配这些域名的 URL（正则，如 [\"^docs\\\\.example\\\\.com$\"]）"},
                    "exclude_paths": {"type": "array", "items": {"type": "string"}, "description": "排除路径匹配的 URL（正则，如 [\"/private/.*\"]）"},
                    "exclude_domains": {"type": "array", "items": {"type": "string"}, "description": "排除匹配这些域名的 URL（正则）"},
                    "allow_external": {"type": "boolean", "default": true, "description": "是否在结果中包含外部域名链接（默认 true）"},
                    "include_images": {"type": "boolean", "default": false, "description": "返回页面图片。默认 false"},
                    "extract_depth": {"type": "string", "enum": ["basic", "advanced"], "default": "basic", "description": "提取深度：basic（1 credit/5 页）或 advanced（2 credits/5 页）"},
                    "format": {"type": "string", "enum": ["markdown", "text"], "default": "markdown", "description": "正文格式：markdown（默认）或 text"},
                    "include_favicon": {"type": "boolean", "default": false, "description": "每条结果附带 favicon URL。默认 false"},
                    "timeout": {"type": "number", "minimum": 10, "maximum": 150, "description": "服务端整体超时秒数（10-150，默认 150）"},
                    "include_usage": {"type": "boolean", "default": false, "description": "返回 credits 用量信息。默认 false"}
                },
                "required": ["url"]
            }),
        },
        ToolDef {
            name: "tavily_map".into(),
            description: MAP_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "站点的入口 URL"},
                    "instructions": {"type": "string", "description": "自然语言指令，让 map 聚焦（会提高费用到 2 credits/10 页）"},
                    "max_depth": {"type": "integer", "minimum": 1, "maximum": 5, "description": "最大深度（1-5，默认 1）"},
                    "max_breadth": {"type": "integer", "minimum": 1, "maximum": 500, "description": "每层最多跟随的链接数（1-500，默认 20）"},
                    "limit": {"type": "integer", "minimum": 1, "description": "最多处理的链接总数（默认 50）"},
                    "select_paths": {"type": "array", "items": {"type": "string"}, "description": "只选路径匹配的 URL（正则，如 [\"/docs/.*\"]）"},
                    "select_domains": {"type": "array", "items": {"type": "string"}, "description": "只选匹配这些域名的 URL（正则）"},
                    "exclude_paths": {"type": "array", "items": {"type": "string"}, "description": "排除路径匹配的 URL（正则，如 [\"/blog/.*\"]）"},
                    "exclude_domains": {"type": "array", "items": {"type": "string"}, "description": "排除匹配这些域名的 URL（正则）"},
                    "allow_external": {"type": "boolean", "default": true, "description": "是否包含外部域名链接（默认 true）"},
                    "timeout": {"type": "number", "minimum": 10, "maximum": 150, "description": "服务端超时秒数（10-150，默认 150）"},
                    "include_usage": {"type": "boolean", "default": false, "description": "返回 credits 用量信息。默认 false"}
                },
                "required": ["url"]
            }),
        },
        ToolDef {
            name: "tavily_research".into(),
            description: RESEARCH_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "input": {"type": "string", "description": "研究问题/主题（创建新任务时必填）。提供 request_id 时忽略"},
                    "request_id": {"type": "string", "description": "已创建任务的 ID：用于轮询/取回结果，不会重新计费"},
                    "model": {"type": "string", "enum": ["mini", "pro", "auto"], "default": "auto", "description": "研究模型：mini（4-110 credits，窄问题）/ pro（15-250，复杂多角度）/ auto（默认）"},
                    "citation_format": {"type": "string", "enum": ["numbered", "mla", "apa", "chicago"], "description": "引用格式（默认 numbered）"},
                    "include_domains": {"type": "array", "items": {"type": "string"}, "description": "软偏好域名（最多 20 个），仍可能引用其它域名"},
                    "exclude_domains": {"type": "array", "items": {"type": "string"}, "description": "硬屏蔽域名（最多 20 个），含其子域"},
                    "output_length": {"type": "string", "enum": ["short", "standard", "long"], "description": "报告长度目标（默认 standard）"},
                    "output_schema": {"description": "可选 JSON Schema（必须含 properties，可含 required），让报告按此结构输出为对象"},
                    "files": {
                        "type": "array",
                        "description": "随研究任务附带的文件（最多 5 个，仅 .txt/.md/.json）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string", "description": "文件名（.txt/.md/.json）"},
                                "data": {"type": "string", "description": "base64 编码的文件内容"},
                                "type": {"type": "string", "enum": ["base64"], "description": "编码方式（默认 base64）"}
                            },
                            "required": ["name", "data"],
                            "additionalProperties": true
                        }
                    },
                    "max_wait_seconds": {"type": "integer", "minimum": 0, "maximum": 300, "default": 120, "description": "本次调用最多等待多少秒（0-300，默认 120；0 = 立即返回 request_id）"}
                }
            }),
        },
        ToolDef {
            name: "tavily_usage".into(),
            description: USAGE_DESC.into(),
            parameters: any_object.clone(),
        },
        ToolDef {
            name: "tavily_feedback".into(),
            description: FEEDBACK_DESC.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "request_id": {"type": "string", "description": "要反馈的搜索请求 id（tavily_search 输出里给的 request_id）"},
                    "session_id": {"type": "string", "description": "不传 request_id 时按会话反馈（你在 X-Session-Id 里用过的值）"},
                    "agent_score": {"anyOf": [{"type": "number"}, {"type": "string"}], "description": "结果对任务的相关性/有用性总分（数值或短标签）"},
                    "human_score": {"anyOf": [{"type": "number"}, {"type": "string"}], "description": "终端用户给的评分（如果有）"},
                    "comment": {"type": "string", "description": "自由文本说明（≤10000 字符）"},
                    "used_ids": {"type": "array", "items": {"type": "string"}, "description": "回答实际用到的结果 id 列表（与 used_urls 二选一）"},
                    "used_urls": {"type": "array", "items": {"type": "string"}, "description": "回答实际用到的结果 URL 列表"},
                    "urls_scores": {
                        "type": "array",
                        "description": "逐条结果反馈（每项需带 id 或 url）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "url": {"type": "string"},
                                "agent_score": {"anyOf": [{"type": "number"}, {"type": "string"}]},
                                "comment": {"type": "string"}
                            },
                            "additionalProperties": true
                        }
                    }
                }
            }),
        },
        ToolDef {
            name: "tavily_keys_status".into(),
            description: KEYS_STATUS_DESC.into(),
            parameters: any_object,
        },
    ]
}

#[cfg(test)]
mod tests;
