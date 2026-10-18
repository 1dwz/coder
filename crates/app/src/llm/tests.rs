//! `llm` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

// ---------------------------------------------------------------------------
// 思考参数（等级 → 请求体字段）
//
// 本组用例守护两件事：
// ① 界面上的等级真的变成了**对应上游认的那个字段**——字段名发错不会报错，
//    只会被静默忽略（用户以为设了，上游根本没看见）；
// ② 未配置思考时请求体与历史版本逐字节一致（新增字段不该把存量用户的请求体改一遍，
//    KV cache 前缀与网关白名单都依赖它的稳定）。
// ---------------------------------------------------------------------------

/// 测试用的最小 cfg（思考计划由参数给定）。
fn thinking_cfg(plan: crate::thinking::Plan) -> LlmConfig {
    LlmConfig {
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: "k".into(),
        model: "m".into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        thinking: plan,
        session_id: String::new(),
    }
}

/// 由「等级 + 格式」算计划，走生产同一条 [`crate::thinking::plan`]。
fn plan_of(level: &str, format: &str) -> crate::thinking::Plan {
    crate::thinking::plan(level, "", format, "auto", "http://127.0.0.1:1/v1", "m")
}

fn one_message() -> Vec<ChatMessage> {
    vec![ChatMessage {
        role: "user".into(),
        content: Some("hi".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }]
}

/// 跟随上游（未指定等级）：**任何格式**都一个思考键都不写。
/// 这是「未配置思考的请求体与历史版本逐字节一致」的机械保证。
#[test]
fn 跟随上游时不写任何思考键() {
    let m = one_message();
    for f in crate::thinking::Format::ALL {
        let plan = plan_of("", f.as_str());
        assert!(plan.is_follow());
        let req = build_request(&thinking_cfg(plan), &m, &[], false);
        assert_eq!(
            req.as_object().unwrap().len(),
            2,
            "{} 格式下 Follow 只能有 model + messages: {req}",
            f.as_str()
        );
    }
}

/// 开启：每个格式写**它自己那个字段**（分支取自 pi `openai-completions.ts::buildParams`）。
#[test]
fn 各格式按自己的字段名写等级() {
    let m = one_message();
    let body = |f: &str| build_request(&thinking_cfg(plan_of("high", f)), &m, &[], false);

    // OpenAI 原生：只有顶层 reasoning_effort，不写 thinking
    let req = body("openai");
    assert_eq!(req["reasoning_effort"], "high");
    assert!(req.get("thinking").is_none(), "{req}");

    // DeepSeek 兼容层：thinking.type 开关 + reasoning_effort（**不带** budget_tokens）
    let req = body("deepseek");
    assert_eq!(req["thinking"]["type"], "enabled");
    assert!(req["thinking"].get("budget_tokens").is_none(), "{req}");
    assert_eq!(req["reasoning_effort"], "high");

    // z.ai / 智谱 GLM
    let req = body("zai");
    assert_eq!(req["thinking"]["type"], "enabled");
    assert_eq!(req["thinking"]["clear_thinking"], false);
    assert_eq!(req["reasoning_effort"], "high");

    // OpenRouter：嵌套 reasoning.effort（不得同时发顶层）
    let req = body("openrouter");
    assert_eq!(req["reasoning"]["effort"], "high");
    assert!(req.get("reasoning_effort").is_none(), "{req}");

    // Together：reasoning.enabled + reasoning_effort
    let req = body("together");
    assert_eq!(req["reasoning"]["enabled"], true);
    assert_eq!(req["reasoning_effort"], "high");

    // Qwen / DashScope：顶层 enable_thinking
    let req = body("qwen");
    assert_eq!(req["enable_thinking"], true);
    assert_eq!(req["reasoning_effort"], "high");

    // 顶层字符串形态
    let req = body("string-thinking");
    assert_eq!(req["thinking"], "high");

    // 本地模板（vLLM / llama.cpp）
    let req = body("chat-template");
    assert_eq!(req["chat_template_kwargs"]["enable_thinking"], true);
    assert_eq!(req["chat_template_kwargs"]["preserve_thinking"], true);
}

/// `effort_mode = "off"` 时不发 `reasoning_effort`，但格式自身的结构仍要发
/// —— 少发一个上游不认的字段，而不是少发整个思考配置。
#[test]
fn 不发effort时仍保留格式结构() {
    let m = one_message();
    let plan = crate::thinking::plan("high", "", "deepseek", "off", "", "deepseek-chat");
    let req = build_request(&thinking_cfg(plan), &m, &[], false);
    assert_eq!(req["thinking"]["type"], "enabled");
    assert!(req.get("reasoning_effort").is_none(), "{req}");
}

/// 关闭思考：**必须发关闭形态**，否则等于「跟随上游默认」，开关看起来毫无反应。
#[test]
fn 关闭思考发各自格式的关闭形态() {
    let m = one_message();
    let body = |f: &str| build_request(&thinking_cfg(plan_of("off", f)), &m, &[], false);

    assert_eq!(body("deepseek")["thinking"]["type"], "disabled");
    assert_eq!(body("zai")["thinking"]["type"], "disabled");
    assert_eq!(body("openrouter")["reasoning"]["effort"], "none");
    assert_eq!(body("together")["reasoning"]["enabled"], false);
    assert_eq!(body("qwen")["enable_thinking"], false);
    assert_eq!(
        body("chat-template")["chat_template_kwargs"]["enable_thinking"],
        false
    );

    // OpenAI 原生与顶层字符串格式：**没有**公认的关闭值，只有用户显式写了 `off=值` 才发。
    // 凭空发 `reasoning_effort: "off"` 对多数上游是非法值，反而会把请求打挂。
    let req = body("openai");
    assert!(req.get("reasoning_effort").is_none(), "{req}");
    assert!(req.get("thinking").is_none(), "{req}");
    let req = body("string-thinking");
    assert!(req.get("thinking").is_none(), "{req}");

    // 显式写了关闭值就必须发出去
    let plan = crate::thinking::plan("off", "off=none", "openai", "auto", "", "m");
    let req = build_request(&thinking_cfg(plan), &m, &[], false);
    assert_eq!(req["reasoning_effort"], "none");
    let plan = crate::thinking::plan("off", "off=none", "string-thinking", "auto", "", "m");
    let req = build_request(&thinking_cfg(plan), &m, &[], false);
    assert_eq!(req["thinking"], "none");
}

/// **一个预算字段都不发**。`budget_tokens` / `thinking_budget` 那一套是旧玩法，
/// 现代上游只用等级；发一个被静默忽略的字段只会让人以为它生效了。
///
/// 这里逐个格式断言，是因为「不发」很容易被顺手加回来（比如为了兼容某个老网关），
/// 而没有任何上游会用报错提醒你多发了字段。
#[test]
fn 不发任何思考预算字段() {
    let m = one_message();
    let budget_keys = [
        "thinking_budget",
        "thinking_token_budget",
        "thinking_budget_tokens",
        "budget_tokens",
    ];
    for f in crate::thinking::Format::ALL {
        for level in ["low", "medium", "high", "max"] {
            let req = build_request(&thinking_cfg(plan_of(level, f.as_str())), &m, &[], true);
            let text = req.to_string();
            for key in budget_keys {
                assert!(
                    !text.contains(key),
                    "{} 格式 level={level} 不得写入预算字段 {key}: {req}",
                    f.as_str()
                );
            }
        }
    }
}

/// 流式/非流式共用同一个组装入口：降级用的 `build_request_with` 必须真的把
/// 思考字段去掉，否则「去掉参数重试」会重发一个同样被拒的请求体。
#[test]
fn 降级请求体真的去掉了思考字段() {
    let m = one_message();
    let cfg = thinking_cfg(plan_of("high", "deepseek"));
    let full = build_request(&cfg, &m, &[], true);
    assert!(full["thinking"].is_object(), "{full}");
    let degraded = build_request_with(&cfg, &m, &[], true, &crate::thinking::Plan::follow());
    assert!(degraded.get("thinking").is_none(), "{degraded}");
    assert!(degraded.get("reasoning_effort").is_none(), "{degraded}");
    // 其它字段不受降级影响（stream 仍在）
    assert_eq!(degraded["stream"], true);
    assert_eq!(degraded["model"], "m");
}

/// `reasoning` 与 `reasoning_content` 是两个同义字段名，必须都解析出 Reasoning 事件。
/// 只认一个时，用另一个返回思考的上游会被静默丢弃，用户看到「思考配置没反应」。
#[test]
fn 两个思考字段名都能解析出reasoning事件() {
    for field in ["reasoning_content", "reasoning"] {
        let raw = format!(r#"{{"choices":[{{"delta":{{"{field}":"想一下"}}}}]}}"#);
        let chunk: StreamChunk = serde_json::from_str(&raw).unwrap();
        let events = chunk_to_events(chunk);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::Reasoning { text } if text == "想一下")),
            "{field} 必须产出 Reasoning 事件: {events:?}"
        );
    }
}

/// 上游拒绝思考参数（400）时必须**去掉参数重试一次**，并最终成功；
/// 且被拒一次就记住，后续请求不再先白撞一次 4xx。
///
/// 为什么必须有这条：思考参数是本功能新增的字段，异构网关对未知字段直接 400 是常见行为。
/// 少了降级，用户看到的会是「以前能用、一开思考就全挂」——而思考本是一个可选优化。
///
/// 同时钉三个边界：① 只降级一次（否则会与上游形成重试风暴）；
/// ② 被拒后不再重复「先带参数」的那一次请求；
/// ③ 不带思考参数时不做任何额外请求（`Follow` 路径与历史行为逐字一致）。
#[tokio::test]
async fn 上游拒绝思考参数时降级重试且只降一次() {
    use axum::extract::State as AxumState;
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::Router;
    use std::sync::{Arc, Mutex};

    /// 每次请求的 body 是否含思考字段（按到达顺序累积）。
    #[derive(Clone)]
    struct Seen(Arc<Mutex<Vec<bool>>>);

    async fn handler(
        AxumState(seen): AxumState<Seen>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::response::Response {
        let has_thinking = body.get("thinking").is_some() || body.get("reasoning_effort").is_some();
        seen.0.lock().unwrap().push(has_thinking);
        if has_thinking {
            // 模拟「不认识这个字段」的网关
            return (
                axum::http::StatusCode::BAD_REQUEST,
                "unknown field: thinking",
            )
                .into_response();
        }
        axum::Json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        }))
        .into_response()
    }

    let seen = Seen(Arc::new(Mutex::new(Vec::new())));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = build_client();
    // 降级记忆是进程级静态量：本用例断言它的行为，因此先清干净
    // （否则会与其它用例、以及本用例内部的前后步骤互相干扰）。
    super::THINKING_REJECTED.lock().unwrap().clear();
    let mut cfg = thinking_cfg(plan_of("high", "deepseek"));
    cfg.base_url = format!("http://{addr}/v1");

    // ① 带思考参数 → 被拒 → 降级 → 成功
    let reply = chat_full(&client, &cfg, &one_message(), &[])
        .await
        .expect("降级后应当成功（而不是把第一次的 400 直接返回）");
    assert_eq!(reply.message.content.as_deref(), Some("ok"));
    let calls = seen.0.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![true, false],
        "应先带参数被拒、再去掉参数重试，且只降级一次: {calls:?}"
    );
    assert!(
        super::thinking_rejected_models().contains(&"m".to_string()),
        "被拒后必须记住，供界面如实展示"
    );

    // ② 已被拒绝过的模型：不再先白撞一次 4xx，直接按「不带思考参数」发
    seen.0.lock().unwrap().clear();
    chat_full(&client, &cfg, &one_message(), &[])
        .await
        .expect("已记忆降级的模型应直接成功");
    assert_eq!(
        seen.0.lock().unwrap().clone(),
        vec![false],
        "降级记忆必须避免每个请求都先撞一次 400"
    );

    // ③ 用户改了模型配置 → 记忆清掉，重新给一次机会
    super::forget_thinking_rejection("m");
    assert!(!super::thinking_rejected("m"));

    // ④ 不带思考参数（Follow）→ 只发一次，不做任何额外请求
    seen.0.lock().unwrap().clear();
    let mut follow = cfg.clone();
    follow.thinking = crate::thinking::Plan::follow();
    chat_full(&client, &follow, &one_message(), &[])
        .await
        .expect("Follow 应当直接成功");
    assert_eq!(
        seen.0.lock().unwrap().len(),
        1,
        "没有思考参数时不得多发一次请求"
    );

    // ⑤ 降级后仍失败 → 返回第二次的错误，且仍只发两次（不得反复降级）
    super::THINKING_REJECTED.lock().unwrap().clear();
    let seen2 = Seen(Arc::new(Mutex::new(Vec::new())));
    let app2 = Router::new()
        .route(
            "/v1/chat/completions",
            post(
                |AxumState(seen): AxumState<Seen>,
                 axum::Json(body): axum::Json<serde_json::Value>| async move {
                    let has_thinking =
                        body.get("thinking").is_some() || body.get("reasoning_effort").is_some();
                    seen.0.lock().unwrap().push(has_thinking);
                    (
                        axum::http::StatusCode::BAD_REQUEST,
                        if has_thinking {
                            "first-400"
                        } else {
                            "second-400"
                        },
                    )
                        .into_response()
                },
            ),
        )
        .with_state(seen2.clone());
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });
    cfg.base_url = format!("http://{addr2}/v1");
    // 换个模型名：上一步的降级记忆按模型名生效，不换名字就会跳过「先带参数」那一次。
    cfg.model = "m2".into();
    let err = chat_full(&client, &cfg, &one_message(), &[])
        .await
        .expect_err("两次都失败时必须报错");
    let text = err.to_string();
    assert!(
        text.contains("second-400"),
        "应返回第二次（去掉思考参数后）的真实错误，而不是拿第一次的 400 顶替: {text}"
    );
    assert_eq!(
        seen2.0.lock().unwrap().clone(),
        vec![true, false],
        "只降级一次：总共两次请求"
    );
}

/// 脱敏：错误正文片段中的 Authorization / API key / token 键值对必须被替换，
/// 非敏感内容保持原样。片段会落库并注入后续每轮 LLM 请求，不得带密钥入库。
#[test]
fn 错误片段脱敏凭据() {
    let out = redact_secrets("Unauthorized. Authorization: Bearer sk-abc123DEF456\nPlease retry");
    assert!(
        !out.contains("sk-abc123DEF456"),
        "Bearer 值必须被脱敏: {out}"
    );
    assert!(out.contains("[REDACTED]"), "应替换为占位符: {out}");
    assert!(out.contains("Please retry"), "非敏感正文保持原样: {out}");

    let out2 = redact_secrets("bad key sk-live-9z8y7x and normal words");
    assert!(!out2.contains("9z8y7x"), "sk- 前缀密钥必须被脱敏: {out2}");

    let out3 = redact_secrets(r#"{"token": "ghp_16charsXXXXXXXX", "ok":1}"#);
    assert!(
        !out3.contains("ghp_16charsXXXXXXXX"),
        "token 键值对必须被脱敏: {out3}"
    );
    // 未命中敏感模式的普通文本原样保留
    let plain = "普通错误正文，无凭据";
    assert_eq!(redact_secrets(plain), plain);
}

/// 折叠一组流事件，返回累积消息（测试辅助）。
fn fold_events(events: Vec<StreamEvent>) -> (ChatMessage, Option<TokenUsage>, Option<String>) {
    let mut message = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let mut usage = None;
    let mut finish_reason = None;
    for ev in events {
        fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev);
    }
    (message, usage, finish_reason)
}

#[test]
fn 折叠还原完整消息与用量() {
    let events = vec![
        StreamEvent::Delta {
            text: "让我".into(),
        },
        StreamEvent::Reasoning {
            text: "思考中".into(),
        },
        StreamEvent::ToolCallDelta {
            index: 0,
            id: Some("call_1".into()),
            name: Some("read_file".into()),
            arguments_delta: r#"{"path":""#.into(),
        },
        StreamEvent::ToolCallDelta {
            index: 0,
            id: None,
            name: None,
            arguments_delta: r#"a.rs"}"#.into(),
        },
        StreamEvent::FinishReason {
            reason: "tool_calls".into(),
        },
        StreamEvent::Usage(TokenUsage {
            prompt_tokens: 100,
            completion_tokens: 20,
            total_tokens: 120,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: None,
        }),
        StreamEvent::Done,
    ];
    let (msg, usage, finish_reason) = fold_events(events);
    // reasoning 不进正文
    assert_eq!(msg.content.as_deref(), Some("让我"));
    let calls = msg.tool_calls.unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_1");
    assert_eq!(calls[0].function.name, "read_file");
    assert_eq!(calls[0].function.arguments, r#"{"path":"a.rs"}"#);
    assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(usage.unwrap().total_tokens, 120);
}

/// 回归：后续分片里 id/name 为空串（网关常见）时，不得覆盖首片还原的真实值。
#[test]
fn 空字符串分片不覆盖已累积的工具名与id() {
    let events = vec![
        StreamEvent::ToolCallDelta {
            index: 0,
            id: Some("call_abc".into()),
            name: Some("list_dir".into()),
            arguments_delta: r#"{"#.into(),
        },
        StreamEvent::ToolCallDelta {
            index: 0,
            id: Some("".into()),
            name: Some("".into()),
            arguments_delta: r#""path": ""}"#.into(),
        },
        StreamEvent::FinishReason {
            reason: "tool_calls".into(),
        },
        StreamEvent::Done,
    ];
    let (msg, _usage, finish_reason) = fold_events(events);
    let calls = msg.tool_calls.unwrap();
    assert_eq!(calls[0].id, "call_abc");
    assert_eq!(calls[0].function.name, "list_dir");
    assert_eq!(calls[0].function.arguments, r#"{"path": ""}"#);
    assert_eq!(finish_reason.as_deref(), Some("tool_calls"));
}

#[test]
fn 流式chunk解析_content与reasoning与tool_delta() {
    let raw = r#"{"choices":[{"delta":{"content":"正文","reasoning_content":"思考"},"finish_reason":""},
        {"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"bash","arguments":"{}"}}]}}],
        "usage":{"prompt_tokens":5,"completion_tokens":7,"total_tokens":12,"prompt_tokens_details":{"cached_tokens":3}}}"#;
    let chunk: StreamChunk = serde_json::from_str(raw).unwrap();
    let events = chunk_to_events(chunk);
    assert!(events.contains(&StreamEvent::Delta {
        text: "正文".into()
    }));
    assert!(events.contains(&StreamEvent::Reasoning {
        text: "思考".into()
    }));
    assert!(events
        .iter()
        .any(|e| matches!(e, StreamEvent::ToolCallDelta { name: Some(n), .. } if n == "bash")));
    let usage = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::Usage(u) => Some(*u),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.cache_read_tokens, 3);
}

#[test]
fn 非流式响应解析() {
    let body = r#"{"choices":[{"message":{"content":"你好","tool_calls":[
        {"id":"c1","type":"function","function":{"name":"bash","arguments":"{}"}}]},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}}"#;
    let reply = parse_reply(body).unwrap();
    assert_eq!(reply.message.content.as_deref(), Some("你好"));
    let calls = reply.message.tool_calls.unwrap();
    assert_eq!(calls[0].function.name, "bash");
    assert_eq!(reply.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(reply.usage.unwrap().total_tokens, 12);
}

#[test]
fn usage缺total时自动补全() {
    let u: TokenUsage = UsageRaw {
        prompt_tokens: Some(7),
        completion_tokens: Some(3),
        ..Default::default()
    }
    .into();
    assert_eq!(u.total_tokens, 10);
    assert_eq!(u.prompt_tokens_billed(), 7);
}

#[test]
fn usage缓存字段解析() {
    let u: TokenUsage = UsageRaw {
        prompt_tokens: Some(100),
        completion_tokens: Some(5),
        prompt_tokens_details: Some(PromptDetails {
            cached_tokens: Some(80),
            cache_write_tokens: None,
            reasoning_tokens: None,
        }),
        ..Default::default()
    }
    .into();
    assert_eq!(u.cache_read_tokens, 80);
    assert_eq!(u.prompt_tokens_billed(), 20);
}

/// 回归护栏：reasoning 模型的思考 token 用量（深度求索式
/// `completion_tokens_details.reasoning_tokens`，或顶层 `reasoning_tokens`）
/// 必须被解析保留，不得丢弃；缺失时保持 None 且序列化省略。
#[test]
fn usage保留reasoning_tokens() {
    // 顶层字段优先
    let top: TokenUsage = UsageRaw {
        prompt_tokens: Some(100),
        completion_tokens: Some(50),
        reasoning_tokens: Some(30),
        ..Default::default()
    }
    .into();
    assert_eq!(top.reasoning_tokens, Some(30), "顶层 reasoning_tokens 丢失");

    // completion_tokens_details.reasoning_tokens 兜底
    let nested: TokenUsage = UsageRaw {
        prompt_tokens: Some(100),
        completion_tokens: Some(50),
        completion_tokens_details: Some(PromptDetails {
            cached_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: Some(18),
        }),
        ..Default::default()
    }
    .into();
    assert_eq!(
        nested.reasoning_tokens,
        Some(18),
        "completion_tokens_details.reasoning_tokens 丢失"
    );

    // 顶层优先于嵌套
    let both: TokenUsage = UsageRaw {
        reasoning_tokens: Some(30),
        completion_tokens_details: Some(PromptDetails {
            cached_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: Some(18),
        }),
        ..Default::default()
    }
    .into();
    assert_eq!(both.reasoning_tokens, Some(30));

    // 缺失 → None，且序列化不携带该字段（无 reasoning 路径与旧 payload 逐字节一致）
    let none: TokenUsage = UsageRaw {
        ..Default::default()
    }
    .into();
    assert_eq!(none.reasoning_tokens, None);
    let json = serde_json::to_string(&none).unwrap();
    assert!(
        !json.contains("reasoning_tokens"),
        "无 reasoning 时不应序列化该字段: {json}"
    );
    let present = serde_json::to_string(&top).unwrap();
    assert!(
        present.contains("reasoning_tokens"),
        "有 reasoning 时应序列化该字段: {present}"
    );
}

#[test]
fn 错误可重试性分类() {
    assert!(LlmError::Network("x".into()).is_retryable());
    assert!(LlmError::Timeout("x".into()).is_retryable());
    assert!(LlmError::RateLimit {
        retry_after: None,
        detail: "x".into()
    }
    .is_retryable());
    assert!(LlmError::Server {
        retry_after: None,
        detail: "x".into()
    }
    .is_retryable());
    assert!(
        LlmError::Incomplete("x".into()).is_retryable(),
        "流式响应不完整必须可重试（旧实现把断流当正常结束，一字都不重试）"
    );
    assert!(!LlmError::Overflow("x".into()).is_retryable());
    assert!(!LlmError::Auth("x".into()).is_retryable());
    assert!(!LlmError::Parse("x".into()).is_retryable());
    assert!(!LlmError::Upstream("x".into()).is_retryable());
}

/// `Retry-After` 解析：秒数 / HTTP-date / 非法值。
#[test]
fn retry_after解析() {
    assert_eq!(parse_retry_after("60", 0), Some(60));
    assert_eq!(parse_retry_after(" 120 ", 0), Some(120));
    // HTTP-date：未来时间 → 距 now 的秒数
    let now = 1_700_000_000u64;
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT", now),
        Some(0),
        "过去的日期应取 0"
    );
    // 非法 → None
    assert_eq!(parse_retry_after("abc", 0), None);
    assert_eq!(parse_retry_after("", 0), None);
    assert_eq!(parse_retry_after("-5", 0), None);
    // 未来日期：计算差值（近似断言 >0）
    let future = chrono::DateTime::parse_from_rfc2822("Wed, 21 Oct 2026 07:28:00 GMT").unwrap();
    let future_secs = future.timestamp() as u64;
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT", now),
        Some(future_secs.saturating_sub(now))
    );
}

/// 重试等待 = max(阶梯档位, Retry-After)，再受单次上限封顶。
///
/// 为什么是 max 而不是「有 Retry-After 就照它」：上游建议的等待是**下界**
/// （它只说“至少等这么久”）；阶梯在早期几档比它更保守，两者取大才两头都不吃亏。
#[test]
fn retry_delay_阶梯与RetryAfter取大并封顶() {
    // 无 Retry-After → 就是阶梯档位本身（不准有抖动：档位要能逐档断言）
    assert_eq!(
        retry_delay(0, None),
        Duration::from_secs(3),
        "第 1 档固定 3s"
    );
    assert_eq!(retry_delay(1, None), Duration::from_secs(5));
    assert_eq!(retry_delay(2, None), Duration::from_secs(10));
    assert_eq!(retry_delay(3, None), Duration::from_secs(60));
    assert_eq!(retry_delay(4, None), Duration::from_secs(120));
    assert_eq!(retry_delay(5, None), Duration::from_secs(300));

    // Retry-After 大于阶梯 → 用上游建议
    assert_eq!(
        retry_delay(0, Some(60)),
        Duration::from_secs(60),
        "60s Retry-After 应覆盖 3s 档位"
    );
    // Retry-After 小于阶梯 → 用阶梯（上游的下界不构成缩短理由）
    assert_eq!(
        retry_delay(4, Some(5)),
        Duration::from_secs(120),
        "5s Retry-After 不应把 120s 档位缩短"
    );
    // 上游要求超出上限 → 封顶在 300s（否则「停止」最长要等满上游给的任意时长）
    assert_eq!(
        retry_delay(0, Some(3600)),
        Duration::from_secs(300),
        "超过单次上限的 Retry-After 必须封顶到 300s"
    );
}

/// 阶梯表本身就是「重试次数」的唯一来源：表长 6 = 6 次重试 / 最多 7 次请求。
///
/// 这条守着两个容易漂的方向：①有人只改表不改次数（多出来的档位永远用不到，
/// 或次数多于档位导致下标越界）；②有人把上限 300 从表里拿掉、另起一个常量。
#[test]
fn 阶梯表长度与重试次数同源() {
    assert_eq!(MAX_RETRIES as usize, RETRY_DELAYS_SECS.len());
    assert_eq!(RETRY_DELAYS_SECS, [3, 5, 10, 60, 120, 300]);
    assert_eq!(
        *RETRY_DELAYS_SECS.last().unwrap(),
        MAX_RETRY_WAIT_SECS,
        "最后一档必须等于单次等待上限（两者描述的是同一个事实）"
    );
    assert!(
        RETRY_DELAYS_SECS.windows(2).all(|w| w[0] < w[1]),
        "阶梯必须严格递增: {RETRY_DELAYS_SECS:?}"
    );
    // 越界档位回落最后一档，不得 panic（生产路径靠 `attempts_done < MAX_RETRIES` 挡住，
    // 但这条兜底要在，否则改错调用点就是一个下标 panic）。
    assert_eq!(retry_step_secs(MAX_RETRIES), MAX_RETRY_WAIT_SECS);
    assert_eq!(retry_step_secs(u32::MAX), MAX_RETRY_WAIT_SECS);
}

#[test]
fn http错误分类() {
    assert!(matches!(
        classify_http_error(429, "", Some(60)),
        LlmError::RateLimit {
            retry_after: Some(60),
            ..
        }
    ));
    assert!(matches!(
        classify_http_error(429, "", None),
        LlmError::RateLimit {
            retry_after: None,
            ..
        }
    ));
    assert!(matches!(
        classify_http_error(401, "", None),
        LlmError::Auth(_)
    ));
    // 5xx 也要保留上游建议的等待时长（旧实现只看状态码，把这个头丢掉了）
    assert!(matches!(
        classify_http_error(503, "", Some(90)),
        LlmError::Server {
            retry_after: Some(90),
            ..
        }
    ));
    assert!(matches!(
        classify_http_error(503, "", None),
        LlmError::Server {
            retry_after: None,
            ..
        }
    ));
    assert!(matches!(
        classify_http_error(400, "This model's maximum context length is 8192", None),
        LlmError::Overflow(_)
    ));
    assert!(matches!(
        classify_http_error(400, "invalid parameter", None),
        LlmError::Upstream(_)
    ));
}

#[test]
fn 溢出识别() {
    assert!(is_context_overflow("maximum context length"));
    assert!(is_context_overflow("too many tokens"));
    assert!(!is_context_overflow("invalid parameter"));
}

/// 限流头家族的取值口径：`Retry-After`、`x-ratelimit-reset-after`（相对秒）、
/// `x-ratelimit-reset`（epoch 秒），三者取**最早到期**。
///
/// 为何不是只认标准头：实测中转站普遍只发 `x-ratelimit-*`，只认 `Retry-After` 时
/// 它们给的建议全部丢失，表现是「上游说等 60s，我们 3s 就撞回去」。
///
/// 为何取最早而不是最大：三个头是同一限流窗口的不同口径，取最大等于把窗口当两倍长。
#[test]
fn 限流头家族取最早到期() {
    use reqwest::header::{HeaderMap, HeaderValue};
    // 用 fn 而不是闭包：`HeaderMap::insert` 要求头名是 `&'static str`，
    // 闭包参数的生命周期不会传播到内部（E0521）；换成无捕获函数即可。
    fn build(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }
    let now = 1_700_000_000u64;

    // 标准头：秒数
    assert_eq!(
        retry_after_from_headers_at(&build(&[("retry-after", "60")]), now),
        Some(60)
    );
    // 标准头：HTTP-date（距 now 的秒数）
    assert_eq!(
        retry_after_from_headers_at(
            &build(&[("retry-after", "Tue, 14 Nov 2023 22:13:40 GMT")]),
            now
        ),
        Some(20),
        "HTTP-date 形式必须换算成相对秒数"
    );
    // 相对秒数：带小数时向上取整（提前一秒回去就会再撞一次）
    assert_eq!(
        retry_after_from_headers_at(&build(&[("x-ratelimit-reset-after", "12.2")]), now),
        Some(13)
    );
    // epoch 秒：换算成剩余秒数；已过期则为 0（不是 None：它确实说了“现在就可以试”）
    assert_eq!(
        retry_after_from_headers_at(&build(&[("x-ratelimit-reset", "1700000090")]), now),
        Some(90)
    );
    assert_eq!(
        retry_after_from_headers_at(&build(&[("x-ratelimit-reset", "1700000000")]), now),
        Some(0)
    );
    // 多个头共存：取最早到期
    assert_eq!(
        retry_after_from_headers_at(
            &build(&[
                ("retry-after", "120"),
                ("x-ratelimit-reset-after", "60"),
                ("x-ratelimit-reset", "1700000010"),
            ]),
            now
        ),
        Some(10),
        "三个头都在时必须取最早到期（epoch 那一个）"
    );
    // 一个都没有 / 非法值 → None（不猜）
    assert_eq!(retry_after_from_headers_at(&build(&[]), now), None);
    assert_eq!(
        retry_after_from_headers_at(&build(&[("retry-after", "abc")]), now),
        None
    );
}

/// `Server` 携带的 `retry_after` 必须经同一个出口 `LlmError::retry_after()` 吐出来，
/// 否则 5xx 即使存下了头部值也没人用。
#[test]
fn 可重试错误的上游等待建议只有一个出口() {
    let server = LlmError::Server {
        retry_after: Some(45),
        detail: "503".into(),
    };
    assert_eq!(server.retry_after(), Some(45), "5xx 的建议时长必须可见");
    assert_eq!(server.kind(), "server");
    let rate = LlmError::RateLimit {
        retry_after: Some(20),
        detail: "429".into(),
    };
    assert_eq!(rate.retry_after(), Some(20));
    assert_eq!(rate.kind(), "rate_limit");
    // 不可重试类不该凭空给出建议（否则调用方会为一个注定失败的请求等待）
    assert_eq!(LlmError::Auth("401".into()).retry_after(), None);
    assert_eq!(LlmError::Network("x".into()).retry_after(), None);
}

#[test]
fn 消息转换各角色() {
    // system
    let v = message_to_json(&ChatMessage {
        role: "system".into(),
        content: Some("你是助手".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    })
    .unwrap();
    assert_eq!(v["role"], "system");
    assert_eq!(v["content"], "你是助手");

    // user 纯文本
    let v = message_to_json(&ChatMessage {
        role: "user".into(),
        content: Some("hi".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    })
    .unwrap();
    assert_eq!(v["content"], "hi");

    // assistant with tool_calls
    let v = message_to_json(&ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: Some(vec![ToolCall {
            id: "call_1".into(),
            r#type: "function".into(),
            function: ToolCallFunction {
                name: "read_file".into(),
                arguments: r#"{"path":"a.rs"}"#.into(),
            },
        }]),
        tool_call_id: None,
        images: Vec::new(),
    })
    .unwrap();
    assert_eq!(v["tool_calls"][0]["function"]["name"], "read_file");

    // tool 有 id
    let v = message_to_json(&ChatMessage {
        role: "tool".into(),
        content: Some("ok".into()),
        tool_calls: None,
        tool_call_id: Some("call_1".into()),
        images: Vec::new(),
    })
    .unwrap();
    assert_eq!(v["tool_call_id"], "call_1");

    // tool 无 id → None
    let v = message_to_json(&ChatMessage {
        role: "tool".into(),
        content: Some("ok".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    });
    assert!(v.is_none());
}

/// 多模态：带图 user 消息 → content 数组（text 块 + image_url 块，data URL）。
#[test]
fn 带图user转多模态数组() {
    let v = message_to_json(&ChatMessage {
        role: "user".into(),
        content: Some("看这个".into()),
        tool_calls: None,
        tool_call_id: None,
        images: vec![ImagePart {
            mime: "image/png".into(),
            data: "aGVsbG8=".into(),
        }],
    })
    .unwrap();
    let parts = v["content"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["text"], "看这个");
    assert_eq!(
        parts[1]["image_url"]["url"],
        "data:image/png;base64,aGVsbG8="
    );
}

#[test]
fn 请求构造流式与工具() {
    let cfg = LlmConfig {
        base_url: "http://127.0.0.1:3099/v1/".into(),
        api_key: "root".into(),
        model: "deepseek-v4-flash".into(),
        context_window: 300_000,
        max_tokens: 128_000,
        vision: false,
        session_id: String::new(),
        thinking: crate::thinking::Plan::follow(),
    };
    assert_eq!(endpoint(&cfg), "http://127.0.0.1:3099/v1/chat/completions");
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: Some("hi".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let tools = vec![ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({"name": "bash", "parameters": {"type": "object"}}),
    }];
    let req = build_request(&cfg, &messages, &tools, true);
    assert_eq!(req["model"], "deepseek-v4-flash");
    assert_eq!(req["stream"], true);
    assert_eq!(req["stream_options"]["include_usage"], true);
    assert_eq!(req["max_tokens"], 128_000);
    assert_eq!(req["tools"][0]["function"]["name"], "bash");
    // 非流式：无 stream 键
    let req2 = build_request(&cfg, &messages, &tools, false);
    assert!(req2.get("stream").is_none());
}

#[test]
fn sse事件边界切分() {
    let buf = b"data: {\"a\":1}\n\ndata: {\"b\":2}\n\n";
    let pos = find_event_boundary(buf, 0).unwrap();
    assert_eq!(&buf[..pos], b"data: {\"a\":1}\n\n");
    // CRLF
    let buf = b"data: x\r\n\r\n";
    assert_eq!(find_event_boundary(buf, 0), Some(11));
}

/// 无法解析的 data 行必须上报（不再静默吞掉）。
///
/// 上游/代理在 HTTP 200 下返回非 SSE 正文（HTML 错误页、纯文本）时，旧实现会一路忽略，
/// 最终 agent 收到空回复并以 done 收尾、用户毫无线索。现在首次失败即作为流错误上报。
#[tokio::test]
async fn 非JSON的data行上报为流错误() {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
    let mut unparsed = 0u32;
    // 已出现过 SSE 结构 → 半截 JSON 属于「传断了」（Incomplete，可补救），
    // 不是「上游换了个协议」（Upstream，重试无意义）。
    let mut progress = StreamProgress {
        saw_any_sse: true,
        ..StreamProgress::default()
    };

    // HTML 错误页（HTTP 200 但正文非 SSE）
    let raw = b"data: <html><body>502 Bad Gateway</body></html>\n\n";
    let keep = emit_sse_event(&tx, raw, &mut unparsed, &mut progress).await;
    assert_eq!(unparsed, 1, "应计入未解析次数");
    match rx.recv().await {
        Some(Err(LlmError::Incomplete(msg))) => {
            assert!(msg.contains("无法解析"), "应说明无法解析: {msg}");
            assert!(msg.contains("502 Bad Gateway"), "应带片段便于定位: {msg}");
        }
        other => panic!("首次解析失败应上报可重试的流错误，实际: {other:?}"),
    }
    // 首次解析失败即停流（返回 Stop）：流内容已不可信，继续读只会浪费时间
    assert_eq!(keep, EmitOutcome::Stop, "首次上报后应停止读取");

    // 心跳/注释（无 data 行）不应计入
    let mut unparsed2 = 0u32;
    let mut progress2 = StreamProgress::default();
    let (tx2, _rx2) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
    let keep2 = emit_sse_event(&tx2, b": keep-alive\n\n", &mut unparsed2, &mut progress2).await;
    assert_eq!(unparsed2, 0, "无 data 行的注释不应计入未解析");
    assert_eq!(keep2, EmitOutcome::Continue);
    assert!(!progress2.saw_any_sse, "注释行不构成「这是 SSE」的证据");
}

/// 合法的 chunk 与 [DONE] 行为不变（回归）。
#[tokio::test]
async fn 合法data行与DONE行为不变() {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
    let mut unparsed = 0u32;
    let mut progress = StreamProgress::default();
    let chunk = br#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":""}]}"#;
    let mut raw = chunk.to_vec();
    raw.extend_from_slice(b"\n\n");
    let keep = emit_sse_event(&tx, &raw, &mut unparsed, &mut progress).await;
    assert_eq!(keep, EmitOutcome::Continue);
    assert_eq!(unparsed, 0, "合法 chunk 不应计入未解析");
    assert!(
        !progress.finished(),
        "finish_reason 为空串不算结束信号（网关的非结束 chunk 常带空串）"
    );
    assert!(progress.saw_any_sse, "合法 data 行构成「这是 SSE」的证据");
    match rx.recv().await {
        Some(Ok(StreamEvent::Delta { text })) => assert_eq!(text, "hi"),
        other => panic!("应解析出 Delta，实际: {other:?}"),
    }
    // 带 finish_reason 的 chunk → progress 记下「上游说完了」
    let mut progress2 = StreamProgress::default();
    let mut unparsed2 = 0u32;
    let (tx2, _rx2) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
    let raw2 = b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
    emit_sse_event(&tx2, raw2, &mut unparsed2, &mut progress2).await;
    assert!(progress2.finished(), "finish_reason 就是结束信号");
    // [DONE] → Done 事件且 Stop（停流）
    let mut unparsed3 = 0u32;
    let mut progress3 = StreamProgress::default();
    let (tx3, mut rx3) = tokio::sync::mpsc::channel::<Result<StreamEvent, LlmError>>(8);
    let keep3 = emit_sse_event(&tx3, b"data: [DONE]\n\n", &mut unparsed3, &mut progress3).await;
    assert_eq!(keep3, EmitOutcome::Stop, "[DONE] 应停止读取");
    assert!(progress3.finished(), "[DONE] 就是结束信号");
    assert!(matches!(rx3.recv().await, Some(Ok(StreamEvent::Done))));
}

/// 增量扫描（`from`）必须与「每次从 0 重扫」得到完全相同的边界序列，
/// 且对任意 chunk 切分点都成立（模拟 SSE 网络分片）。
#[test]
fn sse增量扫描_等价于全量重扫() {
    let full = b"data: {\"a\":1}\n\ndata: {\"b\":2}\r\n\r\ndata: {\"c\":3}\n\n";
    // 参考实现：每次从头找
    let reference = |buf: &[u8], start: usize| -> Option<usize> {
        let mut i = start;
        while i + 1 < buf.len() {
            if buf[i] == b'\n' && buf[i + 1] == b'\n' {
                return Some(i + 2);
            }
            if i + 3 < buf.len() && &buf[i..i + 4] == b"\r\n\r\n" {
                return Some(i + 4);
            }
            i += 1;
        }
        None
    };
    // 模拟 reader：任意切分点喂入，增量扫描后应逐条切出相同事件
    for split in 1..full.len() {
        let mut buf: Vec<u8> = Vec::new();
        let mut scanned = 0usize;
        let mut events: Vec<Vec<u8>> = Vec::new();
        for chunk in [&full[..split], &full[split..]] {
            buf.extend_from_slice(chunk);
            while let Some(pos) = find_event_boundary(&buf, scanned) {
                events.push(buf.drain(..pos).collect());
                scanned = 0;
            }
            scanned = buf.len().saturating_sub(3);
        }
        // 参考：把整段一次性切分
        let mut ref_events: Vec<Vec<u8>> = Vec::new();
        let mut rest: &[u8] = full;
        while let Some(pos) = reference(rest, 0) {
            ref_events.push(rest[..pos].to_vec());
            rest = &rest[pos..];
        }
        assert_eq!(
            events, ref_events,
            "split={split} 增量扫描结果应与全量重扫一致"
        );
    }
}

/// 端到端验证（需本地网关 127.0.0.1:3099 在线）：deepseek-v4-pro 应在流式响应中
/// 逐块返回 Reasoning 事件（reasoning_content），验证 llm 层正确解析思考通道。
/// 运行：cargo test -p app -- --ignored reasoning
#[tokio::test]
#[ignore = "需要本地网关 + deepseek-v4-pro，手动运行"]
async fn 端到端_真实网关reasoning事件() {
    let cfg = gateway_cfg("deepseek-v4-pro");
    let client = build_client();
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: Some("先仔细思考再回答：9.11 和 9.9 哪个大？".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let mut rx = chat_stream(&client, &cfg, &messages, &[]).await.unwrap();
    let (mut n_reason, mut n_content) = (0, 0);
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(StreamEvent::Reasoning { .. }) => n_reason += 1,
            Ok(StreamEvent::Delta { .. }) => n_content += 1,
            Ok(_) => {}
            Err(e) => panic!("{e}"),
        }
    }
    eprintln!("Reasoning 事件数={n_reason}，正文 Delta 事件数={n_content}");
    assert!(
        n_reason > 0,
        "deepseek-v4-pro 应产生 reasoning_content（Reasoning 事件）"
    );
}

/// 手动运行的端到端测试共用的网关配置（地址与回退模型名固定）。
///
/// 两个 `#[ignore]` 端到端用例逐字重复了这份配置；集中一处后改地址/模型只需改一次。
fn gateway_cfg(model: &str) -> LlmConfig {
    LlmConfig {
        base_url: "http://127.0.0.1:3099/v1".into(),
        api_key: "root".into(),
        model: model.into(),
        context_window: 300_000,
        max_tokens: 0,
        vision: false,
        session_id: String::new(),
        thinking: crate::thinking::Plan::follow(),
    }
}

/// 端到端验证（需本地网关 127.0.0.1:3099 在线）：非流式 + 流式正文两条路径。
/// 运行：cargo test -p app -- --ignored 端到端_真实网关
#[tokio::test]
#[ignore = "需要本地网关 127.0.0.1:3099 在线，手动运行"]
async fn 端到端_真实网关非流式与流式正文() {
    let cfg = gateway_cfg("deepseek-v4.1-flash");
    let client = build_client();
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: Some("只回答两个字：你好".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    // 非流式
    let reply = chat_full(&client, &cfg, &messages, &[]).await.unwrap();
    eprintln!(
        "非流式 content={:?} usage={:?}",
        reply.message.content, reply.usage
    );
    assert!(reply
        .message
        .content
        .as_deref()
        .map(|c| !c.is_empty())
        .unwrap_or(false));
    // 流式正文
    let mut rx = chat_stream(&client, &cfg, &messages, &[]).await.unwrap();
    let mut msg = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let (mut u, mut fr) = (None, None);
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(ev) => fold_stream_into(&mut msg, &mut u, &mut fr, &ev),
            Err(e) => panic!("{e}"),
        }
    }
    eprintln!(
        "流式 content={:?} finish={:?} usage={:?}",
        msg.content, fr, u
    );
    assert!(msg
        .content
        .as_deref()
        .map(|c| !c.is_empty())
        .unwrap_or(false));
}

/// 端到端验证（需本地网关 127.0.0.1:3099 在线）：
/// 真发一次流式工具调用，验证 SSE 解析与折叠全链路。
/// 运行：cargo test -p app -- --ignored 流式端到端
#[tokio::test]
#[ignore = "需要本地网关 127.0.0.1:3099 在线，手动运行"]
async fn 流式端到端_真实网关工具调用() {
    let cfg = gateway_cfg("deepseek-v4.1-flash");
    let client = build_client();
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: Some("用 get_weather 查一下北京天气，直接调用工具，不要多余的话。".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let tools = vec![ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": "get_weather",
            "description": "查询城市天气",
            "parameters": {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]},
        }),
    }];
    let mut rx = chat_stream(&client, &cfg, &messages, &tools).await.unwrap();
    let mut message = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let (mut usage, mut finish_reason) = (None, None);
    let mut count = 0;
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(ev) => {
                count += 1;
                eprintln!("[{count}] {ev:?}");
                fold_stream_into(&mut message, &mut usage, &mut finish_reason, &ev);
            }
            Err(e) => panic!("流错误: {e}"),
        }
    }
    assert!(count > 0, "未收到任何流事件");
    if let Some(calls) = message.tool_calls.as_ref() {
        for c in calls {
            assert!(!c.function.name.is_empty(), "工具名丢失: {c:?}");
        }
    }
    eprintln!(
        "折叠结果: content={:?} finish={:?} usage={:?}",
        message.content, finish_reason, usage
    );
}

/// 会话粘性请求头：真实 HTTP mock 网关，断言 coder **确实**发了 `X-Session-Id`。
///
/// 上游中转（octopus 等）按该头做会话 → 渠道粘性；不发时只能按内容指纹推导会话，
/// 内容前缀一变（裁剪历史 / 换模型 / 改 system）就换会话 → 换渠道 → 上游前缀缓存整段落空。
/// 因此这条不是「加了个头」的装饰性断言：它守护的是「缓存不因内容漂移而失效」。
#[tokio::test]
async fn 会话id请求头随流式与非流式请求发出() {
    use axum::extract::State as AxumState;
    use axum::http::HeaderMap;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::Router;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Seen {
        /// 每次请求收到的 `x-session-id`（缺失记空串），按到达顺序累积
        sessions: Arc<Mutex<Vec<String>>>,
        /// 是否收到 Authorization（bearer_auth 未被覆盖的旁证）
        authed: Arc<Mutex<Vec<bool>>>,
    }

    async fn handler(
        AxumState(seen): AxumState<Seen>,
        headers: HeaderMap,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> Response {
        seen.sessions.lock().unwrap().push(
            headers
                .get("x-session-id")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string(),
        );
        seen.authed
            .lock()
            .unwrap()
            .push(headers.contains_key("authorization"));
        if body
            .get("stream")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            // 极简 SSE：一条正文增量 + finish_reason 首包收尾
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                sse,
            )
                .into_response()
        } else {
            axum::Json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
            }))
            .into_response()
        }
    }

    let seen = Seen {
        sessions: Arc::new(Mutex::new(Vec::new())),
        authed: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = build_client();
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: Some("hi".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let base = |session: &str| LlmConfig {
        base_url: format!("http://{addr}/v1"),
        api_key: "root".into(),
        model: "m".into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        session_id: session.into(),
        thinking: crate::thinking::Plan::follow(),
    };

    // ① 流式：带 session → 必须发出
    let cfg = base("sess-stream-1");
    let mut rx = chat_stream(&client, &cfg, &messages, &[])
        .await
        .expect("建立流式请求");
    while let Some(ev) = rx.recv().await {
        if ev.is_err() {
            panic!("mock SSE 不应产生错误事件: {ev:?}");
        }
    }
    // ② 非流式：带 session → 必须发出
    chat_full(&client, &cfg, &messages, &[])
        .await
        .expect("非流式请求");
    // ③ 空 session（标题调用）→ 不得发出（保持与旧请求逐字节一致）
    let cfg_empty = base("");
    chat_full(&client, &cfg_empty, &messages, &[])
        .await
        .expect("空 session 非流式请求");

    server.abort();
    let got = seen.sessions.lock().unwrap().clone();
    assert_eq!(got.len(), 3, "mock 应收到 3 次请求: {got:?}");
    assert_eq!(got[0], "sess-stream-1", "流式请求必须带 X-Session-Id");
    assert_eq!(got[1], "sess-stream-1", "非流式请求必须带 X-Session-Id");
    assert_eq!(got[2], "", "空 session 不得发 X-Session-Id");
    assert!(
        seen.authed.lock().unwrap().iter().all(|b| *b),
        "三条请求都必须保留 Authorization（bearer_auth 不能被覆盖掉）"
    );
}

/// 终态错误的「要不要恢复、怎么恢复」分档。
///
/// 核心是 `Auth` 必须落在 `GiveUp`：曾经 `agent::try_recover` 对**任何**错误都
/// 「强制压缩 → 失败则硬裁剪（会落库，把历史标记 superseded）→ 再重试」。
/// 于是 API key 填错一次，就会在报错之前永久改掉这个会话的活动上下文，
/// 而重试得到的还是同一个 401 —— 代价付了，收益为零。
#[test]
fn 错误恢复分档_只有溢出值得压缩_认证类直接放弃() {
    assert_eq!(LlmError::Overflow("x".into()).recovery(), Recovery::Compact);
    // 瞬时故障：原样重试一次有意义，但**不该**动上下文
    for e in [
        LlmError::Network("x".into()),
        LlmError::Timeout("x".into()),
        LlmError::Server {
            retry_after: None,
            detail: "x".into(),
        },
        LlmError::RateLimit {
            retry_after: None,
            detail: "x".into(),
        },
    ] {
        assert_eq!(e.recovery(), Recovery::RetryAsIs, "{e}");
    }
    // 压缩与重试都改变不了结果
    for e in [
        LlmError::Auth("401".into()),
        LlmError::Parse("bad json".into()),
        LlmError::Upstream("invalid_request_error".into()),
    ] {
        assert_eq!(e.recovery(), Recovery::GiveUp, "{e}");
    }
}

/// 分档必须与 `is_retryable` 保持一致：两处的集合若各自漂移，就会出现
/// 「既不可自动重试、又要求原样重试一次」这种自相矛盾的中间态。
#[test]
fn 恢复分档与可重试集合不冲突() {
    let all = [
        LlmError::Network("x".into()),
        LlmError::Timeout("x".into()),
        LlmError::RateLimit {
            retry_after: None,
            detail: "x".into(),
        },
        LlmError::Server {
            retry_after: None,
            detail: "x".into(),
        },
        LlmError::Auth("x".into()),
        LlmError::Overflow("x".into()),
        LlmError::Parse("x".into()),
        LlmError::Upstream("x".into()),
    ];
    for e in all {
        let expect = match e.recovery() {
            Recovery::RetryAsIs => true,
            // Overflow 由上层压缩后再试，不在「自动重试」集合里；GiveUp 一律不重试
            Recovery::Compact | Recovery::GiveUp => false,
        };
        assert_eq!(e.is_retryable(), expect, "{e}：两个判据对不上");
    }
}

/// 上游在 **HTTP 200 之下**内嵌返回的服务器端故障，必须与 5xx 同档（可重试），
/// 且流式与非流式共用一份判据。
///
/// 真实触发过：本地网关把一次上游抖动包成 `{"error":{"type":"api_error",…}}` 回 200，
/// 而 `Upstream` 不在可重试集合里 → 任务直接判死，一次退避重试都没有。
#[test]
fn 内嵌上游故障按瞬时故障处理且两条路径同判据() {
    for (label, data) in [
        (
            "type=api_error",
            r#"{"error":{"type":"api_error","message":"上游抖动"}}"#,
        ),
        (
            "code=overloaded_error",
            r#"{"error":{"code":"overloaded_error","message":"busy"}}"#,
        ),
        ("裸字符串形式", r#"{"error":"api_error"}"#),
        (
            "message 里就是 code",
            r#"{"error":{"message":"api_error"}}"#,
        ),
    ] {
        let e = extract_stream_error(data).unwrap_or_else(|| panic!("{label} 应识别为内嵌错误"));
        assert!(e.is_retryable(), "{label} 应可重试：{e}");
        assert_eq!(e.recovery(), Recovery::RetryAsIs, "{label} 应原样重试");
        assert!(
            !e.to_string().contains("5xx"),
            "{label} 并非 HTTP 5xx，文案不得谎称：{e}"
        );
    }
    // 非流式路径必须给出同样的结论
    let same = parse_reply(r#"{"error":{"type":"api_error","message":"上游抖动"}}"#).unwrap_err();
    assert!(same.is_retryable());
    assert_eq!(same.recovery(), Recovery::RetryAsIs);
}

/// 「什么都没拿到」不得被解析成一条空消息：有 `error` 就如实上报，
/// 既无 error 又无 choices 属于上游违约 → 按瞬时故障重试，而不是静默成功。
#[test]
fn 空响应不再被当成空回复() {
    for body in [
        r#"{"choices":[]}"#,
        r#"{"id":"chatcmpl-1","object":"chat.completion"}"#,
    ] {
        let e = parse_reply(body).unwrap_err();
        assert!(e.is_retryable(), "上游违约应可重试：{e}");
    }
    // error 优先于「没有 choices」：报上游给的原因，而不是我们自己猜的违约
    let e = parse_reply(r#"{"choices":[],"error":{"type":"api_error","message":"队列已满"}}"#)
        .unwrap_err();
    assert!(e.to_string().contains("队列已满"), "应转述上游原因：{e}");
    // 健康路径不得被一起打死
    let ok = parse_reply(
        r#"{"choices":[{"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}]}"#,
    )
    .unwrap();
    assert_eq!(ok.message.content.as_deref(), Some("hi"));
}

/// 判据不能放宽成「内嵌错误一律重试」：请求本身不合法与未知类型，重试只会原地再撞一次。
#[test]
fn 内嵌错误不可重试的那一侧仍然守住() {
    let bad =
        extract_stream_error(r#"{"error":{"type":"invalid_request_error","message":"字段错了"}}"#)
            .unwrap();
    assert!(!bad.is_retryable());
    assert_eq!(bad.recovery(), Recovery::GiveUp);

    let billing =
        extract_stream_error(r#"{"error":{"type":"billing_error","message":"额度用尽"}}"#).unwrap();
    assert!(!billing.is_retryable(), "未知类型不得被顺手重试：{billing}");

    // 溢出优先于内嵌 code：部分网关把溢出也报成 api_error，判成 Server 只会原地重试，
    // 判成 Overflow 上层才会去压缩上下文。
    let of = extract_stream_error(
        r#"{"error":{"type":"api_error","message":"maximum context length is 8192 tokens"}}"#,
    )
    .unwrap();
    assert_eq!(of.recovery(), Recovery::Compact);
}

/// 内嵌错误的片段也要脱敏：它会经 `to_string()` 落库并注入后续每轮 LLM 请求，
/// 而网关的错误正文常常原样回显请求头。
#[test]
fn 内嵌错误片段脱敏凭据() {
    let e = extract_stream_error(
        r#"{"error":{"type":"api_error","message":"上游抖动 Authorization: Bearer sk-proj-abcdef123456"}}"#,
    )
    .unwrap();
    let s = e.to_string();
    assert!(!s.contains("abcdef123456"), "密钥片段不得进入错误文本：{s}");
    assert!(s.contains("[REDACTED]"), "应替换为占位符：{s}");
    // 脱敏不得顺手把判据一起抹掉：仍然是可重试的瞬时故障
    assert!(e.is_retryable(), "脱敏后判据应不变：{s}");
}

/// 端到端复现真实事故：上游抖动被网关包成 **HTTP 200 + 内嵌 `api_error`** 时，
/// 真的 `chat_with_retry` 必须退避重试把任务救回来；而「请求本身不合法」不得重试。
///
/// 为什么单测不够：分类函数的断言只证明「我们怎么归类」，这条证明的是
/// 「一次真实抖动之后，回答照样回来了，而且只多花了一次请求」。
/// 2026-09-25 本地网关就是这么回过两次的，当时 run 直接 error，一次重试都没有。
#[tokio::test]
async fn 内嵌api_error在真实重试循环里被救回() {
    use axum::extract::State as AxumState;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone)]
    struct Gate {
        hits: Arc<AtomicUsize>,
        /// 前 N 次请求返回「200 + 内嵌 api_error」
        fail_times: usize,
        /// true 则恒定返回 invalid_request_error
        bad_request: bool,
    }

    async fn handler(AxumState(g): AxumState<Gate>) -> Response {
        let n = g.hits.fetch_add(1, Ordering::SeqCst) + 1;
        if g.bad_request {
            return axum::Json(serde_json::json!({
                "error": {"type": "invalid_request_error", "message": "字段错了"}
            }))
            .into_response();
        }
        if n <= g.fail_times {
            // 关键：状态码是 200 —— 只看状态码一切正常，故障藏在正文里
            return axum::Json(serde_json::json!({
                "error": {"type": "api_error", "message": "api_error"}
            }))
            .into_response();
        }
        axum::Json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "recovered"},
                         "finish_reason": "stop"}]
        }))
        .into_response()
    }

    async fn serve(
        fail_times: usize,
        bad_request: bool,
    ) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/v1/chat/completions",
            post(handler).with_state(Gate {
                hits: hits.clone(),
                fail_times,
                bad_request,
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, hits)
    }

    let msgs = vec![ChatMessage {
        role: "user".into(),
        content: Some("hi".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let cfg_for = |addr: std::net::SocketAddr| LlmConfig {
        base_url: format!("http://{addr}/v1"),
        api_key: "root".into(),
        model: "m-e2e-record".into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        session_id: "s".into(),
        thinking: crate::thinking::Plan::follow(),
    };
    let client = build_client();
    // 读数落在进程级 static 上：拿锁，避免与其他用例互相盖掉
    let _rec_lock = llm_record_lock().await;
    // 重试等待换成立即返回：本用例关心的是「重试了几次、救没救回来」，
    // 而「等多久」已由 `retry_delay_阶梯与RetryAfter取大并封顶` 逐档钉住。
    // 不换的话这一条要在第一档真等 3s。
    noop_retry_wait();

    // ① 抖一次就好：第二次请求拿到正文，任务不该失败
    let (addr, hits) = serve(1, false).await;
    let reply = chat_with_retry(&client, &cfg_for(addr), &msgs, &[])
        .await
        .expect("内嵌 api_error 是瞬时故障，重试后必须成功");
    assert_eq!(reply.message.content.as_deref(), Some("recovered"));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "应当只多花一次请求，而不是重试到上限"
    );
    let rec = last_llm_call().expect("调用结束后必须有「最近一次调用」读数");
    assert_eq!(rec.model, "m-e2e-record", "读数应来自本用例");
    assert_eq!(rec.mode, "chat", "非流式调用应记成 chat");
    assert!(rec.ok && rec.error.is_none(), "成功不该带错误：{rec:?}");
    assert_eq!(rec.attempts, 2, "抖一次应记录 2 次请求，而不是只记最后一次");

    // ② 请求本身不合法：一次就如实报错，重试只会原地再撞同一个 400
    let (addr2, hits2) = serve(0, true).await;
    let err = chat_with_retry(&client, &cfg_for(addr2), &msgs, &[])
        .await
        .expect_err("invalid_request_error 不得被当成瞬时故障");
    assert!(!err.is_retryable(), "判据应仍是不可重试：{err}");
    assert_eq!(hits2.load(Ordering::SeqCst), 1, "不该为重试再发一次请求");
    let rec2 = last_llm_call().expect("失败同样要留下读数");
    assert!(!rec2.ok, "最终失败不得被记成成功");
    assert_eq!(rec2.attempts, 1, "不可重试的错误只发了一次请求");
    assert!(
        rec2.error
            .as_deref()
            .is_some_and(|e| e.contains("内嵌请求错误")),
        "失败原因必须留在读数里，否则这一行等于空的：{rec2:?}"
    );
}

/// 真重试循环里：上游给的建议时长真的被用上了，且重试次数严格等于阶梯表长。
///
/// 为什么必须有一条「真循环」用例：`retry_delay` 的纯函数断言只能证明“算得对”，
/// 证明不了“调用处用了它”——旧实现恰好是「只在 429 时把头部值存进错误对象，
/// 5xx 直接丢掉」，那类缺陷在纯函数层完全看不出来。
///
/// 反向对照：把 `classify_http_error` 的 5xx 分支改回 `retry_after: None`（旧行为），
/// 或者把重试循环的 `e.retry_after()` 换成 `None`，本用例两个断言都会红。
#[tokio::test]
async fn 真重试循环按上游建议等待且次数有界() {
    use axum::extract::State as AxumState;
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// 每次都失败（用于验“最终失败”与次数上限）；带指定的限流头。
    #[derive(Clone)]
    struct Gate {
        hits: Arc<AtomicUsize>,
        status: u16,
        /// （头名, 头值）；空 = 不发任何限流头
        headers: Vec<(&'static str, &'static str)>,
        /// true = 永远失败；false = 第二次起成功
        always_fail: bool,
    }

    async fn handler(AxumState(g): AxumState<Gate>) -> Response {
        let n = g.hits.fetch_add(1, Ordering::SeqCst) + 1;
        if !g.always_fail && n > 1 {
            return axum::Json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": "ok"},
                             "finish_reason": "stop"}]
            }))
            .into_response();
        }
        let code = StatusCode::from_u16(g.status).unwrap();
        let mut resp = (code, "upstream busy").into_response();
        for (k, v) in &g.headers {
            if let Ok(val) = axum::http::HeaderValue::from_str(v) {
                resp.headers_mut().insert(
                    axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    val,
                );
            }
        }
        resp
    }

    async fn serve(g: Gate) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
        let hits = g.hits.clone();
        let app = Router::new().route("/v1/chat/completions", post(handler).with_state(g));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, hits)
    }

    let gate = |status: u16, headers: Vec<(&'static str, &'static str)>, always_fail: bool| Gate {
        hits: Arc::new(AtomicUsize::new(0)),
        status,
        headers,
        always_fail,
    };
    let msgs = vec![ChatMessage {
        role: "user".into(),
        content: Some("hi".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let cfg_for = |addr: std::net::SocketAddr| LlmConfig {
        base_url: format!("http://{addr}/v1"),
        api_key: "root".into(),
        model: "m-retry-wait".into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        session_id: "s".into(),
        thinking: crate::thinking::Plan::follow(),
    };
    let client = build_client();
    noop_retry_wait();
    take_recorded_retry_waits(); // 清掉本线程可能残留的记录

    // ① 503 + Retry-After: 45 → 等到 45s（远大于 3s 首档），第二次成功
    let (addr, _hits) = serve(gate(503, vec![("retry-after", "45")], false)).await;
    let reply = chat_with_retry(&client, &cfg_for(addr), &msgs, &[])
        .await
        .expect("5xx 是可重试的瞬时故障，第二次必须成功");
    assert_eq!(reply.message.content.as_deref(), Some("ok"));
    assert_eq!(
        take_recorded_retry_waits(),
        vec![45],
        "5xx 带来的 Retry-After 必须被真重试循环使用（旧实现把它丢掉了，只会等 3s）"
    );

    // ② 429 + 只有 x-ratelimit-reset-after → 也要用上（标准头缺失时的补充来源）
    let (addr, _hits) = serve(gate(429, vec![("x-ratelimit-reset-after", "20")], false)).await;
    take_recorded_retry_waits();
    chat_with_retry(&client, &cfg_for(addr), &msgs, &[])
        .await
        .expect("429 后第二次必须成功");
    assert_eq!(
        take_recorded_retry_waits(),
        vec![20],
        "x-ratelimit-reset-after 是上游建议的补充来源，必须生效"
    );

    // ③ 一直失败：请求次数 = 1 首次 + 阶梯表长，等待序列 = 阶梯本身
    let (addr, hits) = serve(gate(429, Vec::new(), true)).await;
    take_recorded_retry_waits();
    let err = chat_with_retry(&client, &cfg_for(addr), &msgs, &[])
        .await
        .expect_err("一直 429 最终必须报错");
    assert!(err.is_retryable(), "报告的是限流错误本身：{err}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        MAX_RETRIES as usize + 1,
        "最多 1 + 阶梯表长 次请求"
    );
    assert_eq!(
        take_recorded_retry_waits(),
        RETRY_DELAYS_SECS.to_vec(),
        "等待序列必须逐档等于阶梯（无抖动、无指数翻倍）"
    );
    assert_eq!(
        last_llm_call().map(|r| r.attempts),
        Some(MAX_RETRIES + 1),
        "读数必须体现真实的请求数"
    );
}

/// 「最近一次调用」读数的字段口径：`mode` 能区分流式建立与整次调用，
/// 错误文本入库前必须脱敏并截断（它会出现在健康页与日志里）。
#[tokio::test]
async fn 最近一次调用读数分模式且脱敏截断() {
    let _rec_lock = llm_record_lock().await;
    let long = "上".repeat(LAST_ERROR_MAX_CHARS + 120);
    let e = LlmError::Upstream(format!("{long} Authorization: Bearer sk-proj-leak77"));
    record_llm_call(CallMode::StreamSetup, "m-stream", false, 4, Some(&e));
    let rec = last_llm_call().expect("应有读数");
    assert_eq!(
        rec.mode, "stream_setup",
        "流式只覆盖建立阶段，必须能与非流式整次调用区分"
    );
    assert_eq!(rec.attempts, 4);
    let stored = rec.error.expect("失败必须留下原因");
    assert!(!stored.contains("leak77"), "凭据不得进入读数：{stored}");
    assert!(
        stored.chars().count() <= LAST_ERROR_MAX_CHARS,
        "读数应被截断到上限内，实际 {}",
        stored.chars().count()
    );

    record_llm_call(CallMode::Chat, "m-ok", true, 1, None);
    let ok = last_llm_call().expect("应有读数");
    assert!(ok.ok && ok.error.is_none() && ok.attempts == 1);
    assert_eq!(ok.mode, "chat");
}

// ---------------------------------------------------------------------------
// 200 + 非 JSON 正文的兼容（用户报的第 1 类故障）
// ---------------------------------------------------------------------------

/// 纯文本正文：HTTP 200 但既不是 JSON 也不是 SSE 时，**当正文用**。
///
/// 旧行为是 `LlmError::Parse` → `recovery() = GiveUp` → 任务立刻判死，
/// 而正文其实是一段可用的模型回答（异构网关直通不守协议的后端就会这样）。
#[test]
fn 非JSON纯文本当作正文() {
    let reply = parse_reply("你好，这是纯文本回复。").expect("纯文本应被接纳为正文");
    assert_eq!(
        reply.message.content.as_deref(),
        Some("你好，这是纯文本回复。")
    );
    assert!(reply.finish_reason.is_none(), "没有协议层结束原因");
    assert!(reply.usage.is_none());

    // 前后空白要去掉（网关常带换行包一层）
    let reply = parse_reply("\n\n  ok  \n").unwrap();
    assert_eq!(reply.message.content.as_deref(), Some("ok"));
}

/// 网关/代理错误页（短文本 + 特征措辞）**不**当正文：按瞬时故障报，让退避重试接手。
///
/// 这条是「不能一律当正文」的那一侧：真把 HTML 错误页塞进上下文，
/// 模型会把它当成用户输入来回答，故障被伪装成一次成功的对话。
#[test]
fn 网关错误页按瞬时故障报且可重试() {
    for body in [
        "<html><body>502 Bad Gateway</body></html>",
        "upstream connect error or disconnect/reset before headers",
        "Service Unavailable: no healthy upstream",
    ] {
        let e = parse_reply(body).unwrap_err();
        assert!(e.is_retryable(), "错误页必须可重试：{e}");
        assert_eq!(e.recovery(), Recovery::RetryAsIs, "{body}");
        assert!(
            !body.is_empty() && e.to_string().contains("不是 JSON"),
            "应说明「不是 JSON」便于排障：{e}"
        );
    }
    // 长文本即使含特征词也当正文（长度上限把误判面收窄）
    let long = format!(
        "{} cloudflare {}",
        "正常正文".repeat(80),
        "正常正文".repeat(20)
    );
    let reply = parse_reply(&long).expect("超长正文不得被误判成错误页");
    assert!(reply
        .message
        .content
        .as_deref()
        .is_some_and(|c| c.contains("cloudflare")));
}

/// SSE 正文（网关无视 `stream:false` 直接回整轮 SSE）：折叠出回复，而不是报解析失败。
#[test]
fn 非流式路径收到SSE正文时折叠出回复() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"第一段\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"第二段\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let reply = parse_reply(body).expect("SSE 正文应被折叠");
    assert_eq!(reply.message.content.as_deref(), Some("第一段第二段"));
    assert_eq!(reply.finish_reason.as_deref(), Some("stop"));

    // 带工具的 SSE 正文（同一折叠路径）
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",",
        "\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n"
    );
    let reply = parse_reply(body).unwrap();
    let calls = reply.message.tool_calls.expect("工具调用应被还原");
    assert_eq!(calls[0].function.name, "read_file");

    // 是 SSE 但一条 data 行都解析不出 → 可重试的上游故障（不得当纯文本正文用：
    // 半截 JSON 当正文会送进上下文，比报错坏得多）
    let e = parse_reply("data: {\"choices\":[{\"delta\":{\"content\"").unwrap_err();
    assert!(e.is_retryable(), "{e}");
}

/// 信封形状（`{"data":{choices…}}` / `{"result":…}`）：拆一层后仍能取到正文。
#[test]
fn 信封形状的JSON仍能解析出正文() {
    let body = r#"{"data":{"choices":[{"message":{"role":"assistant","content":"包了一层"},"finish_reason":"stop"}]}}"#;
    let reply = parse_reply(body).expect("信封形状应被拆开解析");
    assert_eq!(reply.message.content.as_deref(), Some("包了一层"));
    assert_eq!(reply.finish_reason.as_deref(), Some("stop"));

    let body =
        r#"{"result":{"choices":[{"message":{"content":"result 信封"},"finish_reason":"stop"}]}}"#;
    let reply = parse_reply(body).unwrap();
    assert_eq!(reply.message.content.as_deref(), Some("result 信封"));
}

/// `choices[].text`（旧版 text-completions 形状）也要取到正文：
/// 只看 `message.content` 时，这种网关会返回「空回复」。
#[test]
fn 旧版text形状取出正文() {
    let body = r#"{"choices":[{"text":"旧形状正文","finish_reason":"stop"}]}"#;
    let reply = parse_reply(body).unwrap();
    assert_eq!(reply.message.content.as_deref(), Some("旧形状正文"));
    assert_eq!(reply.finish_reason.as_deref(), Some("stop"));
}

/// 200 + 空体：按瞬时故障（可重试），不得当成「模型回了空消息」。
#[test]
fn 空响应体按瞬时故障() {
    for body in ["", "   ", "\n"] {
        let e = parse_reply(body).unwrap_err();
        assert!(e.is_retryable(), "空体应可重试：{e}");
    }
}

/// 二进制/乱码不得当正文（可打印率下限）。
#[test]
fn 乱码不当正文() {
    let mut junk = String::new();
    for _ in 0..20 {
        junk.push('\u{1}');
        junk.push('\u{2}');
    }
    let e = parse_reply(&junk).unwrap_err();
    assert!(
        matches!(e, LlmError::Parse(_)),
        "乱码应报 Parse（重试也没用）：{e}"
    );
}

/// 非流式调用：200 + 纯文本 → 真 `chat_with_retry` 直接拿到正文（一次请求，不重试）。
#[tokio::test]
async fn 真实重试循环里纯文本直接当正文() {
    use axum::routing::post;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let h = h2.clone();
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                // 关键：200 + text/plain（不是 JSON）
                (
                    [(axum::http::header::CONTENT_TYPE, "text/plain")],
                    "纯文本答案",
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = LlmConfig {
        base_url: format!("http://{addr}/v1"),
        api_key: "k".into(),
        model: "m-text".into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        session_id: String::new(),
        thinking: crate::thinking::Plan::follow(),
    };
    let reply = chat_with_retry(&build_client(), &cfg, &one_message(), &[])
        .await
        .expect("200 + 纯文本必须被接纳，而不是判 Parse 失败");
    assert_eq!(reply.message.content.as_deref(), Some("纯文本答案"));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "不该为重试再打一次（本来就是成功）"
    );
}

// ---------------------------------------------------------------------------
// 流式不完整（用户报的第 2 类故障）
// ---------------------------------------------------------------------------

/// 起一个只回**同一段 SSE 正文**的假上游，返回其 base_url 与请求计数。
/// 用正文而非 `Response`（后者持有 `Body`，不可 Clone，装不进闭包状态）。
async fn stub_upstream(body: &str) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    let text = body.to_string();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let h = h2.clone();
            let t = text.clone();
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], t).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), hits)
}

fn stream_cfg(base_url: String) -> LlmConfig {
    LlmConfig {
        base_url,
        api_key: "k".into(),
        model: "m-stream".into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        session_id: String::new(),
        thinking: crate::thinking::Plan::follow(),
    }
}

/// **断流必须报错**：SSE 有正文但既无 `finish_reason` 也无 `[DONE]` 就断开时，
/// 通道里必须是 `Incomplete` 而不是一个假的 `Done`。
///
/// 这是「输出一半就没有了」被当成功交付的根源：旧实现无条件补 `Done`。
#[tokio::test]
async fn 流式无结束信号时上报不完整() {
    // 注意：没有 finish_reason，也没有 [DONE]
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"前半句\"}}]}\n\n";
    let (base, hits) = stub_upstream(body).await;
    let mut rx = chat_stream(&build_client(), &stream_cfg(base), &one_message(), &[])
        .await
        .expect("建立应当成功（HTTP 200）");

    let mut deltas = String::new();
    let mut err = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(StreamEvent::Delta { text }) => deltas.push_str(&text),
            Ok(StreamEvent::Done) => panic!("断流不得补 Done（那会把半截正文当模型说完了）"),
            Ok(_) => {}
            Err(e) => {
                err = Some(e);
                break;
            }
        }
    }
    assert_eq!(deltas, "前半句", "半截正文仍要先送达（由上层决定续写）");
    let e = err.expect("无结束信号必须上报错误");
    assert!(
        matches!(e, LlmError::Incomplete(_)),
        "应报 Incomplete（可重试且走续写），实际 {e}"
    );
    assert!(e.is_retryable(), "{e}");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// 正常结束（带 `finish_reason`）不得被误判成断流——否则每次请求都白重试一轮。
#[tokio::test]
async fn 有结束信号时不报不完整() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"完整回答\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    );
    let (base, _hits) = stub_upstream(body).await;
    let mut rx = chat_stream(&build_client(), &stream_cfg(base), &one_message(), &[])
        .await
        .unwrap();
    let mut saw_done = false;
    let mut err = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(StreamEvent::Done) => saw_done = true,
            Err(e) => err = Some(e),
            _ => {}
        }
    }
    assert!(err.is_none(), "有 finish_reason 就是正常结束：{err:?}");
    assert!(saw_done, "正常结束必须补 Done");
}

/// `[DONE]` 单独出现（无 finish_reason）也算正常结束——很多网关只发这个。
#[tokio::test]
async fn 仅DONE也算正常结束() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"内容\"}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let (base, _hits) = stub_upstream(body).await;
    let mut rx = chat_stream(&build_client(), &stream_cfg(base), &one_message(), &[])
        .await
        .unwrap();
    let mut err = None;
    let mut saw_done = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(StreamEvent::Done) => saw_done = true,
            Err(e) => err = Some(e),
            _ => {}
        }
    }
    assert!(err.is_none(), "只有 [DONE] 也是正常结束：{err:?}");
    assert!(saw_done);
}

/// 流式请求收到**完整 JSON**（网关无视 `stream:true`）：当作完整答案拆成事件，
/// 而不是「SSE 里没有 data 行」被静默丢掉（用户看到任务莫名结束、没有正文）。
#[tokio::test]
async fn 流式收到完整JSON时按事件下发() {
    use axum::extract::State as AxumState;
    use axum::routing::post;
    use axum::Router;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Cfg(Arc<Mutex<Vec<bool>>>); // 每次请求的 body 是否带 stream:true

    async fn handler(
        AxumState(c): AxumState<Cfg>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::response::Response {
        use axum::response::IntoResponse as _;
        c.0.lock().unwrap().push(
            body.get("stream")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        );
        // 关键：无论请求怎么要，都回一个完整的非流式 JSON
        axum::Json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "非流式答案"},
                         "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7}
        }))
        .into_response()
    }

    let seen = Cfg(Arc::new(Mutex::new(Vec::new())));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut rx = chat_stream(
        &build_client(),
        &stream_cfg(format!("http://{addr}/v1")),
        &one_message(),
        &[],
    )
    .await
    .expect("建立成功");
    let mut message = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let (mut usage, mut finish) = (None, None);
    while let Some(ev) = rx.recv().await {
        let ev = ev.expect("兼容路径不得产生错误事件");
        fold_stream_into(&mut message, &mut usage, &mut finish, &ev);
    }
    assert_eq!(
        message.content.as_deref(),
        Some("非流式答案"),
        "完整 JSON 的正文必须送达（旧实现：静默丢掉 → 任务成功但正文为空）"
    );
    assert_eq!(finish.as_deref(), Some("stop"), "finish_reason 也要送达");
    assert_eq!(usage.map(|u| u.total_tokens), Some(7), "usage 也要送达");
    assert!(
        seen.0.lock().unwrap().iter().all(|b| *b),
        "请求侧仍必须发 stream:true（兼容不能靠改请求）"
    );
}

/// 流式请求收到纯文本：按正文拆成事件下发（与上面同一条兼容阶梯）。
#[tokio::test]
async fn 流式收到纯文本时按正文下发() {
    let (base, _hits) = stub_upstream("纯文本的流式响应").await;
    let mut rx = chat_stream(&build_client(), &stream_cfg(base), &one_message(), &[])
        .await
        .unwrap();
    let mut message = ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let (mut usage, mut finish) = (None, None);
    while let Some(ev) = rx.recv().await {
        let ev = ev.expect("纯文本不得产生错误事件");
        fold_stream_into(&mut message, &mut usage, &mut finish, &ev);
    }
    assert_eq!(message.content.as_deref(), Some("纯文本的流式响应"));
}

/// 流式请求收到**网关错误页**：必须报可重试错误，不得把 HTML 当正文喂给模型。
#[tokio::test]
async fn 流式收到错误页时上报可重试错误() {
    let (base, _hits) =
        stub_upstream("<html><head><title>502 Bad Gateway</title></head></html>").await;
    let mut rx = chat_stream(&build_client(), &stream_cfg(base), &one_message(), &[])
        .await
        .unwrap();
    let mut content = String::new();
    let mut err = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            Ok(StreamEvent::Delta { text }) => content.push_str(&text),
            Err(e) => {
                err = Some(e);
                break;
            }
            _ => {}
        }
    }
    assert!(content.is_empty(), "错误页不得作为正文送达：{content:?}");
    let e = err.expect("应上报错误");
    assert!(e.is_retryable(), "错误页应可重试：{e}");
}

/// `data_line_at`：只在**行首**命中，且对任意切分点都成立。
#[test]
fn data行判定只看行首() {
    // 行首
    assert!(data_line_at(b"data: {}\n\n", 0));
    assert!(data_line_at(b": hi\n\ndata: {}\n\n", 0));
    // 非行首（JSON 正文里的子串）不算
    assert!(!data_line_at(br#"{"note":"data: not sse"}"#, 0));
    assert!(!data_line_at(b"xdata: y", 0));
    // 首个 `data:` 前无换行、但它就是文件开头
    assert!(data_line_at(b"data:", 0));
    // 增量扫描：任意切分点都必须能判出来（含被切断的 `\ndata:`）。
    //
    // 必须按**真实调用契约**模拟：`buf` 是同一段累积缓冲（`extend_from_slice`），
    // `from` = 上次扫描结束时的 buf.len()。把每块当成独立缓冲去扫是另一个契约
    // （“每次给新缓冲”）——那样回退窗口根本无从谈起。
    let full = b": keep-alive\n\ndata: {\"a\":1}\n\n";
    for split in 0..=full.len() {
        let mut buf: Vec<u8> = Vec::new();
        let mut scanned = 0usize;
        let mut found = false;
        for chunk in [&full[..split], &full[split..]] {
            buf.extend_from_slice(chunk);
            if data_line_at(&buf, scanned) {
                found = true;
            }
            scanned = buf.len();
        }
        assert!(found, "split={split} 未能判出 SSE");
    }
    // 反向对照：没有 data 行的正文判不出来
    let json = b"{\"choices\":[{\"message\":{\"content\":\"hi\"}}]}";
    assert!(!data_line_at(json, 0));
}
