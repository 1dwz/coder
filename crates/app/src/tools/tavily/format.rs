//! Tavily 工具结果的人读格式化（2026-12 从 pi 的 `tavily/index.ts` 逐段移植）。
//!
//! 输出直接进模型上下文（`ExecuteResponse::output`），因此每段都有字符上限：
//! - search 每条 `raw_content` ≤ [`MAX_SEARCH_RAW_CHARS`]
//! - crawl 单页正文 ≤ [`MAX_CRAWL_PAGE_CHARS`]
//! - research 报告 ≤ [`MAX_RESEARCH_CHARS`]
//!
//! 超限会注明「已截断 N 字符」，不静默丢内容。更外层的 [`crate::tools::limit`] 还会
//! 按统一预算（50KB / 2000 行）再裁一次并落盘（`stored`），两者不冲突。

use serde_json::Value;

/// 单条搜索结果的 `raw_content` 上限（避免原文把上下文撑爆）。
pub const MAX_SEARCH_RAW_CHARS: usize = 20_000;
/// crawl 单页内容上限。
pub const MAX_CRAWL_PAGE_CHARS: usize = 6_000;
/// research 报告上限。
pub const MAX_RESEARCH_CHARS: usize = 200_000;

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], |a| a.as_slice())
}

/// 折叠空白：连续空白压成一个空格并 trim（与上游 `flatten` 同口径）。
pub fn flatten(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 截断并注明丢了几个字符（不静默截断）。
pub fn clip(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max).collect();
    format!("{head}\n…[已截断 {} 字符]", n - max)
}

/// `（用时 1.2s，消耗 2 credits）` 里的那一段（没有可报的返回 `None`）。
fn credits_note(resp: &Value) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(rt) = resp.get("response_time").and_then(Value::as_f64) {
        parts.push(format!("用时 {rt:.1}s"));
    }
    if let Some(c) = resp
        .get("usage")
        .and_then(|u| u.get("credits"))
        .and_then(Value::as_f64)
    {
        parts.push(format!("消耗 {c} credits"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("，"))
    }
}

/// 图片条目：可能是个 `{url, description?}` 对象，也可能是裸 URL 字符串。
fn image_text(im: &Value) -> Option<String> {
    match im {
        Value::String(u) => Some(u.clone()),
        other => {
            let url = s(other, "url")?;
            match s(other, "description").filter(|d| !d.is_empty()) {
                Some(d) => Some(format!("{url} ({})", flatten(d))),
                None => Some(url.to_string()),
            }
        }
    }
}

/// `tavily_search` 的结果文本。
pub fn format_search(resp: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(format!("查询: {}", s(resp, "query").unwrap_or("")));
    if let Some(a) = s(resp, "answer").filter(|a| !a.is_empty()) {
        parts.push(format!("答案: {}", flatten(a)));
    }
    let results = arr(resp, "results");
    if results.is_empty() {
        parts.push("（无结果）".into());
    } else {
        parts.push(format!("结果 ({} 条):", results.len()));
        for (i, r) in results.iter().enumerate() {
            let score = r
                .get("score")
                .and_then(Value::as_f64)
                .map(|x| format!("{x:.2}"))
                .unwrap_or_else(|| "N/A".into());
            let date = s(r, "published_date")
                .filter(|d| !d.is_empty())
                .map(|d| format!("（{d}）"))
                .unwrap_or_default();
            let id = s(r, "id")
                .filter(|x| !x.is_empty())
                .map(|x| format!(" [id={x}]"))
                .unwrap_or_default();
            parts.push(format!(
                "{}. [{}] {}{}{}\n   {}",
                i + 1,
                score,
                s(r, "title").unwrap_or(""),
                date,
                id,
                s(r, "url").unwrap_or("")
            ));
            if let Some(c) = s(r, "content").filter(|c| !c.is_empty()) {
                parts.push(format!("   {}", flatten(c)));
            }
            if let Some(rc) = s(r, "raw_content").filter(|c| !c.is_empty()) {
                parts.push(format!(
                    "   原文: {}",
                    clip(&flatten(rc), MAX_SEARCH_RAW_CHARS)
                ));
            }
            let imgs = arr(r, "images");
            if !imgs.is_empty() {
                let img_text = imgs
                    .iter()
                    .take(5)
                    .filter_map(image_text)
                    .collect::<Vec<_>>()
                    .join("; ");
                parts.push(format!("   图片({}): {img_text}", imgs.len()));
            }
        }
    }
    let top_images = arr(resp, "images");
    if !top_images.is_empty() {
        let urls = top_images
            .iter()
            .take(5)
            .filter_map(image_text)
            .collect::<Vec<_>>()
            .join("; ");
        parts.push(format!("相关图片 ({}): {urls}", top_images.len()));
    }
    if let Some(note) = credits_note(resp) {
        parts.push(format!("（{note}）"));
    }
    if let Some(rid) = s(resp, "request_id").filter(|r| !r.is_empty()) {
        parts.push(format!("request_id: {rid}"));
    }
    parts.join("\n")
}

/// `tavily_extract` 的结果文本。
pub fn format_extract(resp: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    let ok = arr(resp, "results");
    let failed = arr(resp, "failed_results");
    if ok.is_empty() && failed.is_empty() {
        parts.push("（无结果）".into());
    } else {
        parts.push(format!("提取成功 {} 个 URL:", ok.len()));
        for r in ok {
            let content = flatten(s(r, "raw_content").unwrap_or(""));
            parts.push(format!("\n■ {}", s(r, "url").unwrap_or("")));
            let mut meta: Vec<String> = Vec::new();
            if let Some(d) = s(r, "published_date").filter(|d| !d.is_empty()) {
                meta.push(format!("发布: {d}"));
            }
            if let Some(f) = s(r, "favicon").filter(|f| !f.is_empty()) {
                meta.push(format!("favicon: {f}"));
            }
            if !meta.is_empty() {
                parts.push(format!("  {}", meta.join("；")));
            }
            let imgs = arr(r, "images");
            if !imgs.is_empty() {
                parts.push(format!("  图片: {} 张", imgs.len()));
            }
            if content.is_empty() {
                parts.push("  （未提取到内容）".into());
            } else {
                parts.push(content);
            }
        }
        if !failed.is_empty() {
            parts.push(format!("\n失败 {} 个:", failed.len()));
            for f in failed {
                parts.push(format!(
                    "• {}: {}",
                    s(f, "url").unwrap_or(""),
                    s(f, "error").unwrap_or("")
                ));
            }
        }
    }
    if let Some(note) = credits_note(resp) {
        parts.push(format!("\n（{note}）"));
    }
    if let Some(rid) = s(resp, "request_id").filter(|r| !r.is_empty()) {
        parts.push(format!("request_id: {rid}"));
    }
    parts.join("\n")
}

/// `tavily_crawl` 的结果文本。
pub fn format_crawl(resp: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(format!("爬取入口: {}", s(resp, "base_url").unwrap_or("")));
    let results = arr(resp, "results");
    if results.is_empty() {
        parts.push("（未爬到任何页面）".into());
    } else {
        parts.push(format!("共 {} 页:", results.len()));
        for (i, r) in results.iter().enumerate() {
            parts.push(format!("\n■ [{}] {}", i + 1, s(r, "url").unwrap_or("")));
            if let Some(f) = s(r, "favicon").filter(|f| !f.is_empty()) {
                parts.push(format!("  favicon: {f}"));
            }
            let content = flatten(s(r, "raw_content").unwrap_or(""));
            if content.is_empty() {
                parts.push("  （未提取到内容）".into());
            } else {
                parts.push(clip(&content, MAX_CRAWL_PAGE_CHARS));
            }
        }
    }
    if let Some(note) = credits_note(resp) {
        parts.push(format!("\n（{note}）"));
    }
    if let Some(rid) = s(resp, "request_id").filter(|r| !r.is_empty()) {
        parts.push(format!("request_id: {rid}"));
    }
    parts.join("\n")
}

/// `tavily_map` 的结果文本。
pub fn format_map(resp: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(format!("站点: {}", s(resp, "base_url").unwrap_or("")));
    let urls = arr(resp, "results");
    if urls.is_empty() {
        parts.push("（未发现任何 URL）".into());
    } else {
        parts.push(format!("发现 {} 个 URL:", urls.len()));
        for (i, u) in urls.iter().enumerate() {
            parts.push(format!("{}. {}", i + 1, u.as_str().unwrap_or("")));
        }
    }
    if let Some(note) = credits_note(resp) {
        parts.push(format!("\n（{note}）"));
    }
    if let Some(rid) = s(resp, "request_id").filter(|r| !r.is_empty()) {
        parts.push(format!("request_id: {rid}"));
    }
    parts.join("\n")
}

/// 一个用量桶（`/usage` 响应里的 `key` / `account`）。
pub fn format_usage_bucket(b: Option<&Value>) -> String {
    let Some(b) = b else {
        return "（无数据）".into();
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(u) = b.get("usage").and_then(Value::as_f64) {
        let limit = match b.get("limit") {
            None | Some(Value::Null) => " / 不限".to_string(),
            Some(Value::Number(n)) => format!(" / 限额 {n}"),
            _ => String::new(),
        };
        parts.push(format!("已用 {u}{limit}"));
    }
    let mut breakdown: Vec<String> = Vec::new();
    for (key, label) in [
        ("search_usage", "search"),
        ("extract_usage", "extract"),
        ("crawl_usage", "crawl"),
        ("map_usage", "map"),
        ("research_usage", "research"),
    ] {
        if let Some(v) = b.get(key).and_then(Value::as_f64) {
            breakdown.push(format!("{label}={v}"));
        }
    }
    if !breakdown.is_empty() {
        parts.push(format!("分项({})", breakdown.join(" ")));
    }
    let joined = parts.join("；");
    if joined.is_empty() {
        "（无数据）".into()
    } else {
        joined
    }
}

/// `tavily_usage` 的一条密钥读数（成功带 `usage`、失败带 `error`）。
#[derive(Debug, Clone)]
pub struct UsageEntry {
    pub label: String,
    pub usage: Option<Value>,
    pub error: Option<String>,
}

/// `tavily_usage` 的结果文本。
pub fn format_usage(entries: &[UsageEntry]) -> String {
    let mut lines: Vec<String> = vec![format!("Tavily 用量（{} 个密钥）:", entries.len())];
    for e in entries {
        if let Some(err) = &e.error {
            lines.push(format!("• {}: 查询失败 — {err}", e.label));
            continue;
        }
        let usage = e.usage.as_ref();
        let acc = usage.and_then(|u| u.get("account"));
        let plan = acc
            .and_then(|a| s(a, "current_plan"))
            .filter(|p| !p.is_empty())
            .map(|p| format!("计划 {p}"))
            .unwrap_or_default();
        let plan_usage = acc
            .and_then(|a| {
                a.get("plan_usage")
                    .and_then(Value::as_f64)
                    .map(|u| (u, a.get("plan_limit").and_then(Value::as_f64)))
            })
            .map(|(u, limit)| match limit {
                Some(l) => format!("计划已用 {u}/{l}"),
                None => format!("计划已用 {u}"),
            })
            .unwrap_or_default();
        let paygo = acc
            .and_then(|a| {
                a.get("paygo_usage")
                    .and_then(Value::as_f64)
                    .map(|u| (u, a.get("paygo_limit").and_then(Value::as_f64)))
            })
            .map(|(u, limit)| match limit {
                Some(l) => format!("PayGo {u}/{l}"),
                None => format!("PayGo {u}"),
            })
            .unwrap_or_default();
        let acc_parts: Vec<String> = [plan, plan_usage, paygo]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        let key_bucket = format_usage_bucket(usage.and_then(|u| u.get("key")));
        let mut line = format!("• {}: 密钥 {}", e.label, key_bucket);
        if !acc_parts.is_empty() {
            line.push_str(&format!("；账号 {}", acc_parts.join("，")));
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// `tavily_research` 的结果文本（报告 / 待轮询 / 失败三种形态）。
pub fn format_research_report(task: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    let request_id = s(task, "request_id").unwrap_or("");
    let status = s(task, "status").unwrap_or("");
    let status_label = match status {
        "completed" => "已完成".to_string(),
        "failed" => "失败".to_string(),
        other => format!("进行中({other})"),
    };
    parts.push(format!("研究任务: {request_id} — {status_label}"));
    let model_text = s(task, "model")
        .filter(|m| !m.is_empty())
        .map(|m| format!("模型 {m}"))
        .unwrap_or_default();
    let note = credits_note(task).unwrap_or_default();
    let joined: Vec<String> = [model_text, note]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect();
    if !joined.is_empty() {
        parts.push(joined.join("，"));
    }
    if status == "completed" {
        if let Some(content) = task.get("content").filter(|c| !c.is_null()) {
            let text = match content {
                Value::String(s) => s.clone(),
                other => serde_json::to_string_pretty(other).unwrap_or_default(),
            };
            parts.push(format!("\n报告:\n{}", clip(&text, MAX_RESEARCH_CHARS)));
        }
        let sources = arr(task, "sources");
        if !sources.is_empty() {
            parts.push(format!("\n来源 ({}):", sources.len()));
            for (i, s_) in sources.iter().enumerate() {
                let title = s(s_, "title")
                    .filter(|t| !t.is_empty())
                    .unwrap_or("(无标题)");
                let url = s(s_, "url").unwrap_or("");
                parts.push(format!("{}. {title} — {url}", i + 1));
            }
        }
    } else if status == "failed" {
        let err = s(task, "error")
            .filter(|e| !e.is_empty())
            .unwrap_or("（未提供）");
        parts.push(format!("失败原因: {err}"));
    } else {
        parts.push(format!(
            "\n任务仍在运行。稍后调用 tavily_research(request_id: \"{request_id}\", max_wait_seconds: 120) 继续查询（不会重新计费/新建任务）。"
        ));
    }
    parts.join("\n")
}
