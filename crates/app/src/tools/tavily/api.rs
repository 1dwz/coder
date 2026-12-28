//! Tavily REST 客户端：鉴权、超时、错误分类与错误体解析。
//!
//! 覆盖 Tavily 公开 REST 端点（依据 <https://docs.tavily.com/llms-full.txt> 与各 endpoint 的 OpenAPI）：
//! `POST /search`、`POST /extract`、`POST /crawl`、`POST /map`、`POST /research`、
//! `GET /research/{request_id}`、`GET /usage`、`POST /feedback`。
//!
//! **有意不接入**：`/logs`（仅付费计划）、`/agent/jobs`（Web Agents 私有 beta）、
//! `/generate-keys`、`/deactivate-keys` 等密钥管理接口（不应由 LLM 调用）。
//!
//! 所有请求失败都归一成 [`TavilyError`]：
//! - `retryable = true` → 密钥池会轮换到下一个密钥重试
//!   （429 限流 / 401 鉴权 / 432 密钥或计划额度 / 433 PayGo 额度 / 434 Flex 容量 / 5xx / 网络 / 超时）
//! - `retryable = false` → 参数类或资源类错误（400 / 403 / 404 / 422），换密钥没用，直接失败
//! - `retry_after_ms` → 响应带 `Retry-After` 时，密钥池按它冷却

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

/// Tavily API 根地址。
pub const BASE_URL: &str = "https://api.tavily.com";

/// 一次请求失败（见模块文档的 retryable / retry_after_ms 语义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TavilyError {
    pub message: String,
    /// HTTP 状态码；`0` = 网络 / 超时 / 本地错误（没有响应可看）。
    pub status: u16,
    /// 换密钥重试是否有意义。
    pub retryable: bool,
    /// 服务端 `Retry-After` 折合毫秒（若有）。
    pub retry_after_ms: Option<u64>,
}

impl TavilyError {
    /// 网络 / 超时 / 解析失败：一律可换密钥重试。
    pub fn net(message: String) -> Self {
        Self {
            message,
            status: 0,
            retryable: true,
            retry_after_ms: None,
        }
    }
}

impl std::fmt::Display for TavilyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// 换密钥重试是否有意义：
/// - 401（该密钥失效）、429（该密钥限流）、432/433（额度）、434（容量）、5xx：换/稍后重试
/// - 400/403/404/422：请求本身或 URL 不支持（如 crawl 的 "URL is not supported"），换密钥无用
pub fn is_retryable_status(status: u16) -> bool {
    matches!(status, 401 | 429 | 432 | 433 | 434) || status >= 500
}

/// 解析 `Retry-After`（秒数或 HTTP 日期）→ 毫秒。
///
/// 秒数：`> 0` 才有效（`0` 与负数返回 `None`，与上游语义一致）；日期：解析失败返回 `None`，
/// 时间已过返回 `Some(0)`（调用方以 `> 0` 判定「听服务的」，`0` 会回落默认冷却）。
pub fn parse_retry_after(raw: &str) -> Option<u64> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<f64>() {
        if n.is_finite() && n > 0.0 {
            return Some((n * 1000.0).round() as u64);
        }
        return None;
    }
    // HTTP-date（RFC 7231 IMF-fixdate）：`Wed, 21 Oct 2015 07:28:00 GMT`。
    // chrono 的 rfc2822 解析接受 `GMT` 这个时区名（见测试 `HTTP日期形式的RetryAfter`）。
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(t) {
        let delta = dt.with_timezone(&chrono::Utc) - chrono::Utc::now();
        return Some(delta.num_milliseconds().max(0) as u64);
    }
    None
}

/// 把任意 JSON 值转成展示文本（字符串直出、其余走紧凑 JSON）。
fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// 提取错误消息。Tavily 错误体形如：
/// `{"detail": {"error": "..."}}` | `{"detail": [{loc,msg,...}]}` (422) | `{"detail": "..."}`。
/// 直接把 `detail` 当字符串会得到 `[object Object]`，这里逐层解开。
pub fn extract_error_message(status: u16, raw: &str) -> String {
    if raw.trim().is_empty() {
        return format!("HTTP {status}");
    }
    if let Ok(j) = serde_json::from_str::<Value>(raw) {
        if let Some(d) = j.get("detail") {
            if let Some(s) = d.as_str() {
                return s.to_string();
            }
            if let Some(arr) = d.as_array() {
                let msgs: Vec<String> = arr
                    .iter()
                    .map(|x| {
                        if let Some(s) = x.as_str() {
                            s.to_string()
                        } else {
                            x.get("msg")
                                .map(value_text)
                                .or_else(|| x.get("error").map(value_text))
                                .unwrap_or_default()
                        }
                    })
                    .filter(|s| !s.is_empty())
                    .collect();
                if !msgs.is_empty() {
                    return msgs.join("; ");
                }
            }
            if d.is_object() {
                if let Some(s) = d.get("error").and_then(Value::as_str) {
                    return s.to_string();
                }
                if let Some(s) = d.get("message").and_then(Value::as_str) {
                    return s.to_string();
                }
                return clip_chars(&d.to_string(), 400);
            }
        }
        if let Some(s) = j.get("error").and_then(Value::as_str) {
            return s.to_string();
        }
        if let Some(s) = j.get("message").and_then(Value::as_str) {
            return s.to_string();
        }
    }
    // 响应体不是 JSON（或没有可解的字段）→ 走原文截断
    clip_chars(raw, 400)
}

/// 按字符截断（不补省略号）：错误消息上限 400 字符，与上游 `slice(0, 400)` 同口径。
fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

/// 共享 HTTP 客户端（连接池复用；超时由每次请求自己的 `tokio::time::timeout` 控制）。
fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// URL 路径段转义（`request_id` 等）：只保留 RFC 3986 unreserved 字符，其余按 UTF-8 字节 %XX。
fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// 发一次请求并解析 JSON 响应。
///
/// `timeout_ms` 包住整个「发出 → 读完响应体」（与上游 `AbortController` 包住 fetch+body 一致）。
async fn request(
    api_key: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<&Value>,
    query: &[(&str, &str)],
    timeout_ms: u64,
) -> Result<Value, TavilyError> {
    // 手拼 query（只有 `include_usage=true` 这种 ASCII 键值，无需引入 reqwest 的 query 特性）。
    let mut url = format!("{BASE_URL}{path}");
    if !query.is_empty() {
        let qs = query
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        url.push('?');
        url.push_str(&qs);
    }
    let req = client()
        .request(method, &url)
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Content-Type", "application/json");
    let req = match body {
        Some(b) => req.json(b),
        None => req,
    };

    let send = async {
        let resp = req
            .send()
            .await
            .map_err(|e| TavilyError::net(format!("网络错误: {e}")))?;
        let status = resp.status();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after);
        let text = resp
            .text()
            .await
            .map_err(|e| TavilyError::net(format!("读取响应失败: {e}")))?;
        Ok::<_, TavilyError>((status, retry_after, text))
    };

    let (status, retry_after_ms, text) =
        match tokio::time::timeout(Duration::from_millis(timeout_ms), send).await {
            Ok(r) => r?,
            Err(_) => {
                return Err(TavilyError::net(format!(
                    "请求超时（{}s）",
                    (timeout_ms + 500) / 1000
                )))
            }
        };

    if !status.is_success() {
        let code = status.as_u16();
        return Err(TavilyError {
            message: extract_error_message(code, &text),
            status: code,
            retryable: is_retryable_status(code),
            retry_after_ms,
        });
    }
    serde_json::from_str(&text).map_err(|e| TavilyError::net(format!("解析响应失败: {e}")))
}

// ---------------------------------------------------------------------------
// Endpoints
// ---------------------------------------------------------------------------

/// `POST /search`（超时 30s）。
pub async fn tavily_search(api_key: &str, params: &Value) -> Result<Value, TavilyError> {
    request(
        api_key,
        reqwest::Method::POST,
        "/search",
        Some(params),
        &[],
        30_000,
    )
    .await
}

/// `POST /extract`：服务端默认 10s (basic) / 30s (advanced)；给了 timeout 时按它 + 10s 余量。
pub async fn tavily_extract(api_key: &str, params: &Value) -> Result<Value, TavilyError> {
    let timeout_ms = match params.get("timeout").and_then(Value::as_f64) {
        Some(t) if t > 0.0 => (((t + 10.0) * 1000.0).min(90_000.0)) as u64,
        _ => 60_000,
    };
    request(
        api_key,
        reqwest::Method::POST,
        "/extract",
        Some(params),
        &[],
        timeout_ms,
    )
    .await
}

/// `POST /crawl`：服务端 timeout 默认 150s（10-150），客户端按它 + 30s 余量（上限 200s）。
pub async fn tavily_crawl(api_key: &str, params: &Value) -> Result<Value, TavilyError> {
    let server_timeout = params
        .get("timeout")
        .and_then(Value::as_f64)
        .unwrap_or(150.0);
    let timeout_ms = (((server_timeout + 30.0) * 1000.0).min(200_000.0)) as u64;
    request(
        api_key,
        reqwest::Method::POST,
        "/crawl",
        Some(params),
        &[],
        timeout_ms,
    )
    .await
}

/// `POST /map`（超时口径同 crawl）。
pub async fn tavily_map(api_key: &str, params: &Value) -> Result<Value, TavilyError> {
    let server_timeout = params
        .get("timeout")
        .and_then(Value::as_f64)
        .unwrap_or(150.0);
    let timeout_ms = (((server_timeout + 30.0) * 1000.0).min(200_000.0)) as u64;
    request(
        api_key,
        reqwest::Method::POST,
        "/map",
        Some(params),
        &[],
        timeout_ms,
    )
    .await
}

/// `POST /research`（创建研究任务；超时 60s）。
pub async fn tavily_research(api_key: &str, params: &Value) -> Result<Value, TavilyError> {
    request(
        api_key,
        reqwest::Method::POST,
        "/research",
        Some(params),
        &[],
        60_000,
    )
    .await
}

/// `GET /research/{request_id}`（轮询 / 取回结果；超时 30s）。
pub async fn tavily_research_get(
    api_key: &str,
    request_id: &str,
    include_usage: bool,
) -> Result<Value, TavilyError> {
    let path = format!("/research/{}", encode_path_segment(request_id));
    let query: Vec<(&str, &str)> = if include_usage {
        vec![("include_usage", "true")]
    } else {
        Vec::new()
    };
    request(api_key, reqwest::Method::GET, &path, None, &query, 30_000).await
}

/// `GET /usage`：密钥 / 账号用量（健康检查与 `tavily_usage` 共用；超时 10s）。
pub async fn tavily_usage(api_key: &str) -> Result<Value, TavilyError> {
    request(api_key, reqwest::Method::GET, "/usage", None, &[], 10_000).await
}

/// `POST /feedback`（beta，免费；超时 30s）。
pub async fn tavily_feedback(api_key: &str, params: &Value) -> Result<Value, TavilyError> {
    request(
        api_key,
        reqwest::Method::POST,
        "/feedback",
        Some(params),
        &[],
        30_000,
    )
    .await
}
