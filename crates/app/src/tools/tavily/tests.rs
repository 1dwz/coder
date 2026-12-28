//! Tavily 内置工具的单元测试：密钥池、错误解析、格式化、参数校验与有界性。
//!
//! **全部离线**：不发任何真实网络请求（`KeyPool::execute` / `health_check` 用闭包注入）。
//! 唯一触碰进程级状态的是 `run分发` 那条：它先把 `CODER_DATA_DIR` 钉到空临时目录，
//! 保证懒加载的密钥池里没有真实密钥、也不会起后台健康检查。

use super::*;
use crate::tools::tavily::api::{
    extract_error_message, is_retryable_status, parse_retry_after, TavilyError,
};
use crate::tools::tavily::format::{
    clip, flatten, format_crawl, format_extract, format_map, format_research_report, format_search,
    format_usage, format_usage_bucket, UsageEntry, MAX_CRAWL_PAGE_CHARS, MAX_SEARCH_RAW_CHARS,
};
use crate::tools::tavily::pool::{
    cooldown_ms, normalize_key_line, scan_keys_dir, split_keys, KeyPool, KeyStatus,
};

fn ctx() -> ToolContext {
    ToolContext::new(".", false)
}

fn err(status: u16, retryable: bool, retry_after_ms: Option<u64>) -> TavilyError {
    TavilyError {
        message: format!("status {status}"),
        status,
        retryable,
        retry_after_ms,
    }
}

// ---------------------------------------------------------------------------
// 密钥加载与清洗
// ---------------------------------------------------------------------------

#[test]
fn 密钥清洗与拆分() {
    assert_eq!(
        normalize_key_line("  tvly-abc  ").as_deref(),
        Some("tvly-abc")
    );
    assert_eq!(
        normalize_key_line("\"tvly-quoted\"").as_deref(),
        Some("tvly-quoted")
    );
    assert_eq!(normalize_key_line("'tvly-sq'").as_deref(), Some("tvly-sq"));
    assert_eq!(normalize_key_line("# 注释"), None);
    assert_eq!(normalize_key_line("   "), None);
    assert_eq!(normalize_key_line("\"\""), None);

    assert_eq!(
        split_keys("k1, k2; k3\n# skip\n\n\"k4\"\n"),
        vec![
            "k1".to_string(),
            "k2".to_string(),
            "k3".to_string(),
            "k4".to_string()
        ]
    );
}

#[test]
fn 目录扫描_每个txt每行一个密钥_文件名为标签() {
    let dir = crate::test_support::fresh_temp_dir("tavily-scan");
    std::fs::write(dir.join("alice.txt"), "key-a1\n# 注释\n\"key-a2\"\n").unwrap();
    std::fs::write(dir.join("bob.txt"), "key-b1;key-b2\n").unwrap();
    // 非 .txt 文件不读（避免把备注/JSON 当成密钥）
    std::fs::write(dir.join("notes.md"), "key-not-a-txt").unwrap();

    let got = scan_keys_dir(&dir);
    assert_eq!(
        got,
        vec![
            ("key-a1".to_string(), "alice".to_string()),
            ("key-a2".to_string(), "alice".to_string()),
            ("key-b1".to_string(), "bob".to_string()),
            ("key-b2".to_string(), "bob".to_string()),
        ]
    );
    // 目录不存在 = 未配置（不是错误、不 panic）
    assert!(scan_keys_dir(&dir.join("missing")).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 加载优先级_环境变量压过目录_空环境变量回退目录() {
    let dir = crate::test_support::fresh_temp_dir("tavily-sources");
    std::fs::write(dir.join("alice.txt"), "file-key\n").unwrap();

    let from_env = KeyPool::from_sources(Some("env1, env2"), &dir);
    assert_eq!(from_env.len(), 2);
    let snap = from_env.snapshot();
    assert_eq!(
        (snap[0].key.as_str(), snap[0].label.as_str()),
        ("env1", "env-1")
    );
    assert_eq!(
        (snap[1].key.as_str(), snap[1].label.as_str()),
        ("env2", "env-2")
    );
    assert!(
        snap.iter().all(|k| k.key != "file-key"),
        "显式环境变量列表命中后不再扫目录"
    );

    let from_dir = KeyPool::from_sources(None, &dir);
    assert_eq!(from_dir.len(), 1);
    assert_eq!(from_dir.snapshot()[0].label, "alice");

    // 空白环境变量等于没配 → 回退目录
    let blank_env = KeyPool::from_sources(Some("  \n "), &dir);
    assert_eq!(blank_env.len(), 1);

    assert!(KeyPool::from_sources(None, &dir.join("missing")).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 重复密钥只留首个() {
    let pool = KeyPool::from_entries(vec![
        ("k1".into(), "first".into()),
        ("k1".into(), "second".into()),
        ("k2".into(), "third".into()),
    ]);
    assert_eq!(pool.len(), 2);
    assert_eq!(pool.snapshot()[0].label, "first");
    assert_eq!(pool.label_of("k2").as_deref(), Some("third"));
    assert_eq!(pool.label_of("nope"), None);
}

// ---------------------------------------------------------------------------
// 密钥池：轮询 / 故障转移 / 冷却
// ---------------------------------------------------------------------------

#[tokio::test]
async fn 轮询调度均匀分配() {
    let pool = KeyPool::from_entries(vec![
        ("k1".into(), "one".into()),
        ("k2".into(), "two".into()),
    ]);
    let mut seen = Vec::new();
    for _ in 0..4 {
        let r = pool
            .execute(|key: &str| {
                let key = key.to_string();
                async move { Ok::<String, TavilyError>(key) }
            })
            .await
            .unwrap();
        seen.push(r.data);
    }
    assert_eq!(seen, vec!["k1", "k2", "k1", "k2"]);
    let snap = pool.snapshot();
    assert_eq!(snap[0].requests, 2);
    assert_eq!(snap[1].requests, 2);
    assert_eq!(snap[0].status, KeyStatus::Ok);
    assert!(snap[0].last_used.is_some());
}

#[tokio::test]
async fn 可重试错误换下一个密钥并冷却() {
    let pool = KeyPool::from_entries(vec![
        ("k1".into(), "one".into()),
        ("k2".into(), "two".into()),
    ]);
    let calls = std::sync::Mutex::new(Vec::new());
    let r = pool
        .execute(|key: &str| {
            let key = key.to_string();
            calls.lock().unwrap().push(key.clone());
            async move {
                if key == "k1" {
                    Err(err(429, true, None))
                } else {
                    Ok(key)
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(r.data, "k2", "第一个密钥 429 后应换第二个");
    assert_eq!(r.key, "k2");
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["k1".to_string(), "k2".to_string()]
    );
    let snap = pool.snapshot();
    assert_eq!(snap[0].status, KeyStatus::Cooldown);
    assert_eq!(snap[0].errors, 1);
    assert_eq!(snap[0].requests, 1);
    assert!(snap[0].disabled_until.is_some());
    assert!(snap[0].last_error.as_deref().unwrap().contains("429"));
    assert_eq!(snap[1].status, KeyStatus::Ok);
    assert_eq!(snap[1].errors, 0);
    assert_eq!(snap[1].requests, 1);
    assert_eq!(snap[1].last_error, None);
}

#[tokio::test]
async fn 参数类错误不换密钥() {
    let pool = KeyPool::from_entries(vec![
        ("k1".into(), "one".into()),
        ("k2".into(), "two".into()),
    ]);
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let e = pool
        .execute(|_key: &str| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err::<(), TavilyError>(err(400, false, None)) }
        })
        .await
        .err()
        .expect("不可重试错误必须直接失败");
    assert!(e.contains("尝试 1 个密钥"), "{e}");
    assert!(e.contains("[one] status 400 (HTTP 400)"), "{e}");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "不可重试错误不得换密钥");
    let snap = pool.snapshot();
    assert_eq!(snap[1].requests, 0, "第二个密钥不该被使用");
}

#[tokio::test]
async fn 全部密钥冷却时报最快恢复时间() {
    let pool = KeyPool::from_entries(vec![
        ("k1".into(), "one".into()),
        ("k2".into(), "two".into()),
    ]);
    let e1 = pool
        .execute(|_key: &str| async { Err::<(), TavilyError>(err(429, true, None)) })
        .await
        .err()
        .unwrap();
    assert!(e1.contains("尝试 2 个密钥"), "{e1}");
    assert!(e1.contains("[one]") && e1.contains("[two]"), "{e1}");

    let e2 = pool
        .execute(|_key: &str| async { Err::<(), TavilyError>(err(429, true, None)) })
        .await
        .err()
        .unwrap();
    assert!(e2.contains("当前没有可用密钥"), "{e2}");
    assert!(e2.contains("s 后恢复"), "{e2}");

    // 冷却过期后可再次被调度：把 disabled_until 拨到过去（只动测试自己造的池）
    pool.expire_cooldowns_for_test();
    let r = pool
        .execute(|key: &str| {
            let key = key.to_string();
            async move { Ok::<String, TavilyError>(key) }
        })
        .await
        .unwrap();
    assert_eq!(r.data, "k1", "冷却到期后从头恢复可用");
    assert_eq!(pool.snapshot()[0].status, KeyStatus::Ok);
}

#[tokio::test]
async fn 空密钥池给出可执行提示() {
    let pool = KeyPool::empty();
    let e = pool
        .execute(|_key: &str| async { Ok::<(), TavilyError>(()) })
        .await
        .err()
        .unwrap();
    assert!(e.contains("未加载任何 Tavily 密钥"), "{e}");
}

#[test]
fn 冷却时长口径() {
    assert_eq!(cooldown_ms(1, &err(429, true, None)), 60_000);
    assert_eq!(cooldown_ms(2, &err(429, true, None)), 120_000);
    assert_eq!(cooldown_ms(3, &err(429, true, None)), 240_000);
    assert_eq!(cooldown_ms(4, &err(429, true, None)), 480_000);
    assert_eq!(cooldown_ms(9, &err(429, true, None)), 480_000, "封顶 480s");
    assert_eq!(cooldown_ms(1, &err(401, true, None)), 600_000);
    for code in [432, 433, 434] {
        assert_eq!(cooldown_ms(1, &err(code, true, None)), 300_000, "{code}");
    }
    assert_eq!(cooldown_ms(1, &err(500, true, None)), 30_000);
    assert_eq!(cooldown_ms(2, &err(503, true, None)), 60_000);
    assert_eq!(cooldown_ms(3, &err(0, true, None)), 120_000);
    assert_eq!(cooldown_ms(4, &err(0, true, None)), 240_000);
    assert_eq!(cooldown_ms(5, &err(0, true, None)), 240_000, "封顶 240s");
    assert_eq!(cooldown_ms(1, &err(400, false, None)), 30_000);
    // Retry-After 优先（1s 下限 / 10min 上限）；0 不算「听服务的」
    assert_eq!(cooldown_ms(1, &err(429, true, Some(5_000))), 5_000);
    assert_eq!(cooldown_ms(1, &err(429, true, Some(100))), 1_000);
    assert_eq!(cooldown_ms(1, &err(429, true, Some(999_999))), 600_000);
    assert_eq!(cooldown_ms(1, &err(429, true, Some(0))), 60_000);
}

#[tokio::test]
async fn 健康检查按usage结果标记密钥() {
    let pool = KeyPool::from_entries(vec![
        ("k1".into(), "one".into()),
        ("k2".into(), "two".into()),
    ]);
    let (ok, failed) = pool
        .health_check(|key: &str| {
            let key = key.to_string();
            async move {
                if key == "k1" {
                    Ok(serde_json::json!({"key": {"usage": 1}}))
                } else {
                    Err(err(401, true, None))
                }
            }
        })
        .await;
    assert_eq!((ok, failed), (1, 1));
    let snap = pool.snapshot();
    assert_eq!(snap[0].status, KeyStatus::Ok);
    assert_eq!(snap[1].status, KeyStatus::Error);
    assert_eq!(snap[1].errors, 1);
}

#[test]
fn 密钥池状态文本() {
    assert_eq!(
        KeyPool::empty().status_lines(),
        vec!["⚠ 没有加载任何 Tavily 密钥".to_string()]
    );
    let pool = KeyPool::from_entries(vec![
        ("k1".into(), "alice".into()),
        ("k2".into(), "bob".into()),
    ]);
    let lines = pool.status_lines();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], "Tavily 密钥池: 2 个");
    assert_eq!(lines[1], "• alice [? 未检测] 请求 0 / 错误 0");
    assert_eq!(lines[2], "• bob [? 未检测] 请求 0 / 错误 0");
    // 状态文本里绝不出现密钥原文
    assert!(lines.iter().all(|l| !l.contains("k1") && !l.contains("k2")));
}

// ---------------------------------------------------------------------------
// 错误体解析 / Retry-After
// ---------------------------------------------------------------------------

#[test]
fn 错误体逐层解开() {
    assert_eq!(
        extract_error_message(400, r#"{"detail":"bad query"}"#),
        "bad query"
    );
    assert_eq!(
        extract_error_message(
            422,
            r#"{"detail":[{"loc":["body","query"],"msg":"field required"},{"msg":"second"}]}"#
        ),
        "field required; second"
    );
    assert_eq!(
        extract_error_message(432, r#"{"detail":{"error":"plan limit reached"}}"#),
        "plan limit reached"
    );
    assert_eq!(
        extract_error_message(433, r#"{"detail":{"message":"paygo exhausted"}}"#),
        "paygo exhausted"
    );
    // detail 是个没有 error/message 的对象 → 紧凑 JSON（不出现 [object Object]）
    let s = extract_error_message(500, r#"{"detail":{"code":7,"hint":"x"}}"#);
    assert!(s.contains("\"code\":7"), "{s}");
    assert!(!s.contains("[object Object]"));
    assert_eq!(
        extract_error_message(401, r#"{"error":"Unauthorized"}"#),
        "Unauthorized"
    );
    assert_eq!(
        extract_error_message(404, r#"{"message":"Not Found"}"#),
        "Not Found"
    );
    // 非 JSON：原文（截断到 400 字符）
    let raw = "x".repeat(500);
    assert_eq!(extract_error_message(500, &raw).chars().count(), 400);
    assert_eq!(extract_error_message(500, ""), "HTTP 500");
}

#[test]
fn 可重试状态码表() {
    for code in [401, 429, 432, 433, 434, 500, 502, 503] {
        assert!(is_retryable_status(code), "{code} 应可重试");
    }
    for code in [400, 403, 404, 422] {
        assert!(!is_retryable_status(code), "{code} 不该重试");
    }
}

#[test]
fn RetryAfter秒数与日期() {
    assert_eq!(parse_retry_after("30"), Some(30_000));
    assert_eq!(parse_retry_after(" 1.5 "), Some(1_500));
    assert_eq!(parse_retry_after("0"), None);
    assert_eq!(parse_retry_after("-5"), None);
    assert_eq!(parse_retry_after("nonsense"), None);
    assert_eq!(parse_retry_after(""), None);
    // HTTP-date：未来时间 → 正毫秒；过去时间 → Some(0)
    let future = chrono::Utc::now() + chrono::Duration::seconds(30);
    let s = future.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    let ms = parse_retry_after(&s).unwrap_or_else(|| panic!("HTTP 日期应可解析: {s}"));
    assert!((20_000..=31_000).contains(&ms), "{ms}");
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"),
        Some(0),
        "过去的日期 → 0（调用方按 >0 判「听服务的」）"
    );
}

// ---------------------------------------------------------------------------
// 格式化
// ---------------------------------------------------------------------------

#[test]
fn flatten与clip() {
    assert_eq!(flatten("a\n\t b   c"), "a b c");
    assert_eq!(clip("short", 10), "short");
    let c = clip(&"x".repeat(25), 10);
    assert!(c.starts_with("xxxxxxxxxx"), "{c}");
    assert!(c.contains("已截断 15 字符"), "{c}");
}

#[test]
fn 格式化_搜索() {
    let v = serde_json::json!({
        "query": "rust 2026",
        "answer": "Rust 1.90\nis out",
        "results": [{
            "title": "Rust Blog",
            "url": "https://blog.rust-lang.org",
            "content": "The   Rust   team",
            "score": 0.92,
            "published_date": "2026-12-01",
            "id": "abc",
            "raw_content": "y".repeat(MAX_SEARCH_RAW_CHARS + 10),
            "images": [{"url": "https://img/1.png", "description": "a  pic"}]
        }],
        "images": [{"url": "https://img/top.png"}],
        "response_time": 1.26,
        "usage": {"credits": 2},
        "request_id": "req-1"
    });
    let out = format_search(&v);
    assert!(out.contains("查询: rust 2026"), "{out}");
    assert!(
        out.contains("答案: Rust 1.90 is out"),
        "答 案 折 叠 空 白: {out}"
    );
    assert!(out.contains("结果 (1 条):"), "{out}");
    assert!(
        out.contains("1. [0.92] Rust Blog（2026-12-01） [id=abc]"),
        "{out}"
    );
    assert!(out.contains("   https://blog.rust-lang.org"), "{out}");
    assert!(out.contains("   The Rust team"), "{out}");
    assert!(out.contains("原文: "), "{out}");
    assert!(
        out.contains("已截断 10 字符"),
        "raw_content 应被截断并声明: {out}"
    );
    assert!(out.contains("图片(1): https://img/1.png (a pic)"), "{out}");
    assert!(out.contains("相关图片 (1): https://img/top.png"), "{out}");
    assert!(out.contains("（用时 1.3s，消耗 2 credits）"), "{out}");
    assert!(out.contains("request_id: req-1"), "{out}");

    let empty = format_search(&serde_json::json!({"query": "q", "results": []}));
    assert!(empty.contains("（无结果）"), "{empty}");
    assert!(!empty.contains("答案"), "{empty}");
    assert!(!empty.contains("request_id"), "{empty}");
}

#[test]
fn 格式化_提取() {
    let v = serde_json::json!({
        "results": [{
            "url": "https://a",
            "raw_content": "hello   world",
            "published_date": "2026-01-02",
            "favicon": "https://a/f.ico",
            "images": ["i1", "i2"]
        }],
        "failed_results": [{"url": "https://b", "error": "timeout"}],
        "usage": {"credits": 1},
        "request_id": "r1"
    });
    let out = format_extract(&v);
    assert!(out.contains("提取成功 1 个 URL:"), "{out}");
    assert!(out.contains("\n■ https://a"), "{out}");
    assert!(
        out.contains("  发布: 2026-01-02；favicon: https://a/f.ico"),
        "{out}"
    );
    assert!(out.contains("  图片: 2 张"), "{out}");
    assert!(out.contains("hello world"), "{out}");
    assert!(out.contains("\n失败 1 个:"), "{out}");
    assert!(out.contains("• https://b: timeout"), "{out}");
    assert!(out.contains("\n（消耗 1 credits）"), "{out}");
    assert!(out.contains("request_id: r1"), "{out}");

    let none = format_extract(&serde_json::json!({"results": []}));
    assert!(none.contains("（无结果）"), "{none}");
    let empty_content = format_extract(&serde_json::json!({"results": [{"url": "https://c"}]}));
    assert!(
        empty_content.contains("（未提取到内容）"),
        "{empty_content}"
    );
}

#[test]
fn 格式化_爬取与地图() {
    let crawl = format_crawl(&serde_json::json!({
        "base_url": "https://x",
        "results": [{"url": "https://x/a", "favicon": "https://x/f.ico", "raw_content": "z".repeat(MAX_CRAWL_PAGE_CHARS + 5)}],
        "usage": {"credits": 3},
        "request_id": "c1"
    }));
    assert!(crawl.contains("爬取入口: https://x"), "{crawl}");
    assert!(crawl.contains("共 1 页:"), "{crawl}");
    assert!(crawl.contains("\n■ [1] https://x/a"), "{crawl}");
    assert!(crawl.contains("  favicon: https://x/f.ico"), "{crawl}");
    assert!(
        crawl.contains("已截断 5 字符"),
        "单页应截断到 6000: {crawl}"
    );
    assert!(crawl.contains("（消耗 3 credits）"), "{crawl}");
    assert!(crawl.contains("request_id: c1"), "{crawl}");
    assert!(
        format_crawl(&serde_json::json!({"base_url": "https://x", "results": []}))
            .contains("（未爬到任何页面）")
    );

    let map = format_map(&serde_json::json!({
        "base_url": "https://y",
        "results": ["https://y/a", "https://y/b"],
        "request_id": "m1"
    }));
    assert!(map.contains("站点: https://y"), "{map}");
    assert!(map.contains("发现 2 个 URL:"), "{map}");
    assert!(map.contains("1. https://y/a"), "{map}");
    assert!(map.contains("2. https://y/b"), "{map}");
    assert!(
        format_map(&serde_json::json!({"base_url": "https://y", "results": []}))
            .contains("（未发现任何 URL）")
    );
}

#[test]
fn 格式化_用量() {
    assert_eq!(format_usage_bucket(None), "（无数据）");
    assert_eq!(
        format_usage_bucket(Some(&serde_json::json!({"usage": 3, "limit": null}))),
        "已用 3 / 不限"
    );

    let usage = serde_json::json!({
        "key": {"usage": 12, "limit": 1000, "search_usage": 5, "extract_usage": 2,
                "crawl_usage": 1, "map_usage": 0, "research_usage": 4},
        "account": {"current_plan": "Researcher", "plan_usage": 12, "plan_limit": 1000, "paygo_usage": 3}
    });
    let entries = vec![
        UsageEntry {
            label: "a".into(),
            usage: Some(usage),
            error: None,
        },
        UsageEntry {
            label: "b".into(),
            usage: None,
            error: Some("401 未授权".into()),
        },
    ];
    let out = format_usage(&entries);
    assert!(out.contains("Tavily 用量（2 个密钥）:"), "{out}");
    assert!(
        out.contains("• a: 密钥 已用 12 / 限额 1000；分项(search=5 extract=2 crawl=1 map=0 research=4)；账号 计划 Researcher，计划已用 12/1000，PayGo 3"),
        "{out}"
    );
    assert!(out.contains("• b: 查询失败 — 401 未授权"), "{out}");
}

#[test]
fn 格式化_研究报告() {
    let completed = serde_json::json!({
        "request_id": "req-1",
        "status": "completed",
        "model": "pro",
        "response_time": 12.34,
        "usage": {"credits": 15},
        "content": "findings",
        "sources": [{"title": "T", "url": "https://s"}]
    });
    let out = format_research_report(&completed);
    assert!(out.contains("研究任务: req-1 — 已完成"), "{out}");
    assert!(
        out.contains("模型 pro，用时 12.3s，消耗 15 credits"),
        "{out}"
    );
    assert!(out.contains("\n报告:\nfindings"), "{out}");
    assert!(out.contains("\n来源 (1):"), "{out}");
    assert!(out.contains("1. T — https://s"), "{out}");

    let structured = serde_json::json!({
        "request_id": "req-2", "status": "completed",
        "content": {"summary": "ok"}
    });
    assert!(
        format_research_report(&structured).contains("\"summary\": \"ok\""),
        "对象 content 按 pretty JSON 输出"
    );

    let failed = serde_json::json!({"request_id": "req-3", "status": "failed", "error": "boom"});
    assert!(format_research_report(&failed).contains("失败原因: boom"));
    let failed_no_reason = serde_json::json!({"request_id": "req-4", "status": "failed"});
    assert!(format_research_report(&failed_no_reason).contains("失败原因: （未提供）"));

    let pending = serde_json::json!({"request_id": "req-5", "status": "pending"});
    let out = format_research_report(&pending);
    assert!(out.contains("研究任务: req-5 — 进行中(pending)"), "{out}");
    assert!(
        out.contains(
            "任务仍在运行。稍后调用 tavily_research(request_id: \"req-5\", max_wait_seconds: 120) 继续查询（不会重新计费/新建任务）。"
        ),
        "{out}"
    );
}

// ---------------------------------------------------------------------------
// 参数校验（先进校验、后进密钥池：校验失败不碰网络）
// ---------------------------------------------------------------------------

#[tokio::test]
async fn 必填参数缺失在进密钥池之前报错() {
    let c = ctx();

    let r = search(&serde_json::json!({}), &c).await;
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("query 必填"));

    let r = search(&serde_json::json!({"query": "   "}), &c).await;
    assert!(!r.ok, "空白 query 也算缺失");

    for bad in [
        serde_json::json!({}),
        serde_json::json!({"urls": []}),
        serde_json::json!({"urls": [""]}),
        serde_json::json!({"urls": 42}),
    ] {
        let r = extract(&bad, &c).await;
        assert!(!r.ok, "{bad}");
        assert!(r.error.unwrap().contains("urls 必填"), "{bad}");
    }

    let r = crawl(&serde_json::json!({}), &c).await;
    assert!(!r.ok && r.error.unwrap().contains("url 必填"));
    let r = map(&serde_json::json!({"url": "  "}), &c).await;
    assert!(!r.ok && r.error.unwrap().contains("url 必填"));

    let r = research(&serde_json::json!({}), &c).await;
    assert!(!r.ok);
    assert!(r
        .error
        .unwrap()
        .contains("需要提供 input 创建研究任务，或提供 request_id 查询已有任务"));
}

/// 参数白名单：schema 之外的多余键不转发给 Tavily API（例如模型幻觉出的 `_coder`）。
#[test]
fn 参数白名单过滤多余键() {
    let args = serde_json::json!({
        "query": "q", "_coder": {"vars": {}}, "unknown_extra": 1, "topic": "news", "null_field": null
    });
    let body = pick(&args, &["query", "topic", "search_depth", "null_field"]);
    assert!(body.contains_key("query"));
    assert!(body.contains_key("topic"));
    assert!(!body.contains_key("_coder"));
    assert!(!body.contains_key("unknown_extra"));
    assert!(!body.contains_key("search_depth"));
    assert!(
        !body.contains_key("null_field"),
        "null 视同未给（走默认值）"
    );
}

// ---------------------------------------------------------------------------
// 工具定义
// ---------------------------------------------------------------------------

#[test]
fn 工具定义_八个名字_必填项写清() {
    let defs = defs();
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, TOOL_NAMES.to_vec());
    assert_eq!(defs.len(), 8);

    for d in &defs {
        assert!(!d.description.trim().is_empty(), "{} 缺描述", d.name);
        assert!(!d.description.contains('\r'), "{} 描述含 CR", d.name);
        assert_eq!(
            d.parameters["type"], "object",
            "{} 参数根必须是 object",
            d.name
        );
        assert!(
            d.parameters.get("properties").is_some(),
            "{} 缺 properties",
            d.name
        );
        assert!(
            d.parameters.get("additionalProperties").is_none(),
            "{} 参数根不写 additionalProperties（开放对象）",
            d.name
        );
    }
    let by = |n: &str| defs.iter().find(|d| d.name == n).unwrap();
    assert_eq!(
        by("tavily_search").parameters["required"],
        serde_json::json!(["query"])
    );
    assert_eq!(
        by("tavily_extract").parameters["required"],
        serde_json::json!(["urls"])
    );
    assert_eq!(
        by("tavily_crawl").parameters["required"],
        serde_json::json!(["url"])
    );
    assert_eq!(
        by("tavily_map").parameters["required"],
        serde_json::json!(["url"])
    );
    // research 的必填是「input 或 request_id 二选一」：schema 不写 required，但描述必须说清
    assert!(by("tavily_research").parameters.get("required").is_none());
    assert!(by("tavily_research").description.contains("至少给一个"));
    // 无参工具
    for n in ["tavily_usage", "tavily_keys_status"] {
        assert_eq!(by(n).parameters["properties"], serde_json::json!({}), "{n}");
    }
}

#[test]
fn 八个工具都接进内置工具表() {
    let names = crate::tools::BuiltinTools::builtin_tool_names();
    for n in TOOL_NAMES {
        assert!(names.iter().any(|x| x == n), "内置工具表缺少 {n}");
    }
    // 名字归一化（模型会写连字符 / 驼峰变体）
    for n in TOOL_NAMES {
        let hyphen = n.replace('_', "-");
        assert_eq!(
            crate::engine::agent::normalize_fs_tool_name(&hyphen),
            *n,
            "{hyphen} 应归一成 {n}"
        );
    }
}

// ---------------------------------------------------------------------------
// 取消 / 有界性 / 分发
// ---------------------------------------------------------------------------

#[tokio::test]
async fn 取消信号让在飞的请求立刻返回() {
    // 已取消（标志先置位）→ 立即返回
    let (tx, rx) = tokio::sync::watch::channel(false);
    tx.send(true).unwrap();
    let already = ToolContext::new(".", false).with_cancel(rx);
    let r: Result<(), String> = with_cancel(&already, async {
        std::future::pending::<Result<(), TavilyError>>().await
    })
    .await;
    assert_eq!(r.unwrap_err(), "操作已取消");

    // 在飞期间被取消（挂起 future + 20ms 后置位）→ 立刻返回，不等 future 完成
    let (tx, rx) = tokio::sync::watch::channel(false);
    let c = ToolContext::new(".", false).with_cancel(rx);
    let h = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx.send(true);
    });
    let r: Result<(), String> = with_cancel(&c, async {
        std::future::pending::<Result<(), TavilyError>>().await
    })
    .await;
    h.await.unwrap();
    assert_eq!(r.unwrap_err(), "操作已取消");
}

#[tokio::test]
async fn 取消睡眠可被打断() {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let c = ToolContext::new(".", false).with_cancel(rx);
    let h = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx.send(true);
    });
    let started = Instant::now();
    let cancelled = sleep_or_cancelled(Duration::from_secs(60), &c).await;
    h.await.unwrap();
    assert!(cancelled, "取消后应返回 true");
    assert!(started.elapsed() < Duration::from_secs(5), "不得真等满 60s");
}

#[test]
fn research密钥映射有界() {
    let mut rk = ResearchKeys::default();
    for i in 0..(MAX_RESEARCH_KEYS + 5) {
        rk.set(&format!("id-{i}"), "k");
    }
    assert_eq!(rk.map.len(), MAX_RESEARCH_KEYS, "超过上限必须淘汰");
    assert!(rk.get("id-0").is_none(), "最早的那批被挤掉");
    assert_eq!(rk.get("id-4"), None);
    assert_eq!(
        rk.get(&format!("id-{}", MAX_RESEARCH_KEYS + 4)).as_deref(),
        Some("k")
    );
    // 同一个 id 重复写入不增长
    let before = rk.map.len();
    rk.set("id-5", "k2");
    assert_eq!(rk.map.len(), before);
    assert_eq!(rk.get("id-5").as_deref(), Some("k2"));
}

#[tokio::test]
async fn run分发_空密钥池的keys_status给出可读提示() {
    // 本用例把进程级数据目录钉到空临时目录后再首次触发进程级密钥池
    // （保证它读不到本机真实密钥，也不会起后台健康检查打网络）。
    let dir = crate::test_support::fresh_temp_dir("tavily-run-empty");
    let pin = crate::test_support::pin_data_dir_at(&dir);
    let c = ctx();

    let r = run("tavily_keys_status", &serde_json::json!({}), &c).await;
    assert!(r.ok, "keys_status 不应失败: {:?}", r.error);
    let out = r.output.unwrap_or_default();
    assert!(
        out.contains("没有加载任何 Tavily 密钥") || out.contains("Tavily 密钥池"),
        "{out}"
    );

    let r = run("tavily_not_a_tool", &serde_json::json!({}), &c).await;
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("未知工具"));

    drop(pin);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 设置层密钥（`settings` 表 `tavily_api_keys`）与池重建
// ---------------------------------------------------------------------------

#[test]
fn 设置层密钥清洗口径() {
    let got = clean_keys(&[
        "  tvly-a  ".into(),
        "tvly-b".into(),
        "tvly-a".into(),
        "".into(),
        "   ".into(),
        "# 注释".into(),
        "\"tvly-q\"".into(),
    ]);
    assert_eq!(got, vec!["tvly-a", "tvly-b", "tvly-q"]);
}

#[test]
fn 设置层密钥优先于环境变量与目录() {
    let pool = KeyPool::load_with(&[
        "set-key-1".to_string(),
        "set-key-2".to_string(),
        "set-key-1".to_string(),
    ]);
    assert_eq!(pool.len(), 2, "去重后剩 2 条");
    let snap = pool.snapshot();
    assert_eq!(snap[0].label, "settings-1");
    assert_eq!(snap[1].label, "settings-2");
    assert_eq!(snap[0].key, "set-key-1");
    // 标签文本里不得出现密钥原文
    let text = pool.status_lines().join("\n");
    assert!(!text.contains("set-key-1"), "{text}");
}

#[test]
fn 设置层缓存与池重建() {
    // 先钉一个空数据目录：池重建时读密钥目录不会碰本机真实密钥。
    let dir = crate::test_support::fresh_temp_dir("tavily-settings-reload");
    let pin = crate::test_support::pin_data_dir_at(&dir);

    set_settings_keys(vec!["reload-key".into()]);
    assert_eq!(settings_keys(), vec!["reload-key".to_string()]);
    let p = pool();
    assert_eq!(p.len(), 1, "reload_pool 后池里应用了新密钥");
    assert_eq!(p.snapshot()[0].label, "settings-1");

    // 清掉设置层 → 重建后池为空（环境变量/目录在这台测试机上不假定有值；
    // 此处只要求不 panic 且设置层不残留）。
    set_settings_keys(vec![]);
    assert!(settings_keys().is_empty());
    let p2 = pool();
    assert!(
        p2.snapshot()
            .iter()
            .all(|k| !k.label.starts_with("settings-")),
        "清空后不得再有设置层密钥"
    );

    drop(pin);
    let _ = std::fs::remove_dir_all(&dir);
}
