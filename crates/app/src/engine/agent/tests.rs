//! `agent` 模块的单元测试：**共享夹具 + 子模块声明**。
//!
//! 2026-12 按关心点切成 `tests/` 下的六个分片（用例本体在那里），原 5763 行单文件
//! 超过「单文件 > 40 用例或 > 100 行/用例就切」的阈值。**只搬位置，断言一行未改**。
//!
//! 共享夹具住这里而不是各分片：造 state / 造 SSE 应答 / 把上游指到 stub 的那几个函数
//! 被两片以上同时用，分片各存一份就会各自漂移（而症状是「同一份夹具在两个用例里不同」）。
//! 分片靠 `use super::*` 取到它们。

use super::*;
// 以前靠 `use super::*` 从 `mod.rs` 的私有导入里间接拿到它；`mod.rs` 现在改用
// `db::resolve_message_kind`（回落判据收为唯一实现），不再直接引这个常量，
// 所以测试自己显式导入（不靠上一级的导入养本层的名字）。
use crate::platform::db::INPUT_MESSAGE_KIND;

mod active_todo;
mod block_id;
mod carry;
mod goal_wiring;
mod incomplete;
mod microcompact;
mod reasoning;
mod run_end;
mod stall;
mod unit;

/// 造一个指向独立临时库的 `SharedState`（agent 测试共用，避免逐处复制同一段装配）。
///
/// 返回 `(state, 数据目录)`：调用方负责在用完后删除该目录。
fn test_state(tag: &str) -> (SharedState, std::path::PathBuf) {
    crate::test_support::state(tag)
}

fn asst(content: Option<&str>, calls: Vec<(&str, &str)>) -> ChatMessage {
    ChatMessage {
        role: "assistant".into(),
        content: content.map(String::from),
        tool_calls: Some(
            calls
                .into_iter()
                .map(|(id, name)| crate::model::llm::ToolCall {
                    id: id.into(),
                    r#type: "function".into(),
                    function: crate::model::llm::ToolCallFunction {
                        name: name.into(),
                        arguments: "{}".into(),
                    },
                })
                .collect(),
        ),
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }
}

fn tool_resp(id: &str) -> ChatMessage {
    ChatMessage {
        role: "tool".into(),
        content: Some("ok".into()),
        tool_calls: None,
        tool_call_id: Some(id.into()),
        images: Vec::new(),
        reasoning: None,
    }
}

/// 假上游的 `LlmConfig`：默认一条「本地 mock、无鉴权、极小窗口」的配置。
///
/// 为什么有它：本文件里同一份 8 字段字面量出现过 3 次，各处的**唯一**差别是
/// `context_window`（用例按需要把窗口调到「溢出会真的丢历史」的档位）。
/// 逐处铺开时，加一个字段要同时改 3 处，而漏改的那处不会编译失败——
/// 它会静默用上旧默认值（`LlmConfig` 的字段大多可 `Default` 语义地取值）。
fn mock_cfg(session_id: &str, context_window: u64) -> LlmConfig {
    LlmConfig {
        base_url: String::new(),
        api_key: String::new(),
        model: "mock".into(),
        context_window,
        max_tokens: 0,
        vision: false,
        session_id: session_id.into(),
        thinking: crate::model::thinking::Plan::follow(),
    }
}

/// 一条纯文本消息（本文件里原先是一份逐字相同的 `mk` 闭包，抄了 3 份）。
fn mk_msg(role: &str, content: &str) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }
}

/// 假上游脚本：模型先调一次 `ask_user_question`，拿到回答后用 `finish_text` 收尾。
///
/// 两个用例只在这句收尾正文上不同（其余 14 行逐字相同），因此把脚本抽到这里。
fn ask_script(finish_text: &str) -> Vec<String> {
    vec![
        sse_tool_call_id(
            "call_ask",
            "ask_user_question",
            serde_json::json!({
                "questions": [{
                    "question": "用哪种鉴权？",
                    "header": "鉴权",
                    "options": [
                        {"label": "Cookie", "description": "浏览器自动携带"},
                        {"label": "Bearer", "description": "需要显式带上头"}
                    ]
                }]
            }),
        ),
        sse_finish_task(None, finish_text),
    ]
}

fn user_msg(s: &str) -> ChatMessage {
    ChatMessage {
        role: "user".into(),
        content: Some(s.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }
}

/// 校验：每条 tool 消息都有前置声明；每个 assistant 的 tool_calls 都不缺结果（有占位也算）。
fn assert_paired(messages: &[ChatMessage]) {
    let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
    for m in messages {
        match m.role.as_str() {
            "assistant" => {
                if let Some(cs) = &m.tool_calls {
                    for c in cs {
                        declared.insert(c.id.clone());
                    }
                }
            }
            "tool" => {
                let id = m.tool_call_id.as_deref().expect("tool 消息必须有 call_id");
                assert!(
                    declared.contains(id),
                    "tool 消息 {id} 在位置无前置 assistant 声明"
                );
            }
            _ => {
                // user/其他角色不重置 declared：占位工具结果允许跨消息（但正常历史不会跨 assistant）
            }
        }
    }
}

/// 一条正文应答（`finish_reason=stop`，无工具调用）。
fn sse_text(text: &str) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}]
    })])
}

/// 一条「调用 finish_task」的应答（`v` = 第一块正文）。
fn sse_finish_task(body: Option<&str>, v: &str) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{
            "delta": {"content": body, "tool_calls": [{
                "index": 0,
                "id": "call_finish",
                "type": "function",
                "function": {
                    "name": "finish_task",
                    "arguments": serde_json::json!({"status": "done", "blocks": [{"t": "text", "v": v}]}).to_string()
                }
            }]},
            "finish_reason": "tool_calls"
        }]
    })])
}

fn sse_body(chunks: &[serde_json::Value]) -> String {
    let mut out = String::new();
    for c in chunks {
        out.push_str("data: ");
        out.push_str(&c.to_string());
        out.push_str("\n\n");
    }
    out.push_str("data: [DONE]\n\n");
    out
}

#[derive(Clone)]
struct StubShared {
    script: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    requests: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    /// 可选闸门：`Some` 时每个请求先取一个许可再应答，把「请求在飞、尚未返回」
    /// 做成**确定性窗口**（测试要在这段窗口里投递补入输入，靠 sleep 猜时间不可靠）。
    gate: Option<std::sync::Arc<tokio::sync::Semaphore>>,
    /// `true` 时按 DeepSeek 思考模式的真实规则校验历史：带 `tool_calls` 却没有
    /// 非空 `reasoning_content` 的 assistant 消息 → 整份请求 400。
    ///
    /// 默认 `false`：其余用例关心的是任务流程，不该被这条上游规则绊住。
    strict_reasoning: bool,
}

use axum::response::IntoResponse as _;

async fn stub_reply(
    axum::extract::State(st): axum::extract::State<StubShared>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> axum::response::Response {
    st.requests.lock().unwrap().push(body.clone());
    if st.strict_reasoning {
        if let Some(bad) = deepseek_rejects(&body) {
            return (axum::http::StatusCode::BAD_REQUEST, bad).into_response();
        }
    }
    // **必须把许可持有到函数返回**。
    //
    // 写成 `let _ = gate.acquire().await;` 是错的：临时值在**语句末**就被 drop，
    // 于是请求根本不挂、闸门完全不生效——测试看似有「确定性窗口」，实际靠抢时序。
    // 症状：单跑绿、全量红（并发压力下投递落到了窗口之外）。
    let _permit = if let Some(gate) = &st.gate {
        Some(gate.acquire().await)
    } else {
        None
    };
    let sse = st
        .script
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| sse_text("脚本已耗尽，不该再有请求"));
    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        sse,
    )
        .into_response()
}

/// 按 DeepSeek 思考模式的真实规则检查请求历史：带 `tool_calls` 的 assistant 消息
/// **必须带 `reasoning_content` 这个键**。
///
/// 判据是「键在不在」而不是「内容非空」——2026-11-06 对真上游（网关 → DeepSeek 兼容
/// 渠道）逐种形状实测：
/// - 键缺失 → 400；
/// - `""` → 200；
/// - `" "`（manifold 的占位写法）→ 200；
/// - 真实思考文本 → 200。
///
/// 按「非空」判会把这个假上游做得比真上游更严，于是本地注入的上下文工具对
/// （`workspace_files`，本来就没有思考）会误红——那正是「假上游规则与线上不一致」
/// 这类假绿的来源。
fn deepseek_rejects(body: &serde_json::Value) -> Option<String> {
    let msgs = body.get("messages")?.as_array()?;
    for m in msgs {
        if m.get("role").and_then(|r| r.as_str()) != Some("assistant") {
            continue;
        }
        let has_calls = m
            .get("tool_calls")
            .and_then(|c| c.as_array())
            .is_some_and(|a| !a.is_empty());
        if !has_calls {
            continue;
        }
        if m.get("reasoning_content")
            .and_then(|r| r.as_str())
            .is_none()
        {
            return Some(
                serde_json::json!({"error": {"message": "The `reasoning_content` in the thinking mode must be passed back to the API.", "type": "invalid_request_error"}})
                    .to_string(),
            );
        }
    }
    None
}

/// 假 LLM 服务：按脚本依次返回 SSE 应答，并记录收到的每个请求体。
struct StubLlm {
    shared: StubShared,
    addr: std::net::SocketAddr,
    server: tokio::task::JoinHandle<()>,
}

impl StubLlm {
    fn requests(&self) -> Vec<serde_json::Value> {
        self.shared.requests.lock().unwrap().clone()
    }

    /// 第 `n` 次请求（0 起）里指定 role 的全部正文，拼接成一个字符串。
    fn contents_of(&self, n: usize, role: &str) -> String {
        let reqs = self.requests();
        let Some(msgs) = reqs[n].get("messages").and_then(|v| v.as_array()) else {
            return String::new();
        };
        msgs.iter()
            .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some(role))
            .filter_map(|m| m.get("content").and_then(|c| c.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

async fn stub_llm(script: Vec<String>) -> StubLlm {
    stub_llm_gated(script, None, false).await
}

/// 同 [`stub_llm`]，但假上游按 **DeepSeek 思考模式的真实规则**校验历史：
/// 带 `tool_calls` 却没有非空 `reasoning_content` 的 assistant 消息 → 400。
///
/// 用真实规则而不是「断言请求里有某个字段」：这条用例要证明的是**任务能跑完**，
/// 而不是某个实现细节。断言字段形状的用例在 `llm::tests` 里已经覆盖。
async fn stub_llm_strict_reasoning(script: Vec<String>) -> StubLlm {
    stub_llm_gated(script, None, true).await
}

/// 同 [`stub_llm`]，但可选装一道闸门：装了之后每个请求会**挂住**，直到测试
/// `add_permits(1)` 放行。用于把「请求在飞」做成可观测、可操作的确定性窗口。
async fn stub_llm_gated(
    script: Vec<String>,
    gate: Option<std::sync::Arc<tokio::sync::Semaphore>>,
    strict_reasoning: bool,
) -> StubLlm {
    let shared = StubShared {
        script: std::sync::Arc::new(std::sync::Mutex::new(script.into())),
        requests: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        gate,
        strict_reasoning,
    };
    let app = axum::Router::new()
        .route("/v1/chat/completions", axum::routing::post(stub_reply))
        .with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    StubLlm {
        shared,
        addr,
        server,
    }
}

/// 把会话模型指向假 LLM：`context_window=0` ⇒ 不触发压缩，脚本条数 = 请求条数。
fn point_at_stub(state: &SharedState, stub: &StubLlm) {
    point_at_stub_vision(state, stub, false);
}

/// 同上，但可指定模型是否支持图片输入。
///
/// `vision=false` 时 `read_file` 读图会直接报错、根本不会产生工具图片，
/// 所以图片保留上限那组端到端断言必须走 `vision=true`。
fn point_at_stub_vision(state: &SharedState, stub: &StubLlm, vision: bool) {
    crate::config::settings::save_models(
        &state.db,
        &[crate::config::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "stub-model".into(),
            context_window: 0,
            max_tokens: 0,
            vision,
            ..crate::config::settings::ModelCfg::default()
        }],
        "stub",
    )
    .unwrap();
}

/// 同 [`point_at_stub_vision`]，但上游模型名声明成 **DeepSeek 系**。
///
/// 思考回传的判据按上游宿主/模型名认 DeepSeek（见 `thinking::replays_reasoning`），
/// 而 `stub-model` 这个假名字不会被认出来——用它才走得到回传分支。
fn point_at_stub_deepseek(state: &SharedState, stub: &StubLlm) {
    crate::config::settings::save_models(
        &state.db,
        &[crate::config::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "deepseek-v4.1-flash".into(),
            context_window: 0,
            max_tokens: 0,
            vision: false,
            ..crate::config::settings::ModelCfg::default()
        }],
        "stub",
    )
    .unwrap();
}

/// 建会话 + 一条 pending run，返回 `(session_id, run_id)`。
///
/// 标题改成非默认：否则首轮会后台派生一个**标题生成** LLM 请求，与本用例的脚本
/// 抢同一个 stub 队列（且时序不固定），使「请求条数」不可断言。
fn session_with_run(state: &SharedState, dir: &std::path::Path, task: &str) -> (String, String) {
    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    state.db.rename_session(&session.id, "e2e 会话").unwrap();
    let run = state.db.create_run(&session.id, task, None).unwrap();
    (session.id, run.id)
}

/// 构造一条带 `call_id` 的工具调用 SSE 帧。
///
/// 连续多轮都要调工具时必须给不同 id：上游按 id 配对调用与结果，
/// 五轮都用同一个 `call_x` 会让 DB 里出现重复 `tool_call_id`，
/// 自愈逻辑（`heal_orphan_tool_calls`）随之错配。
fn sse_tool_call_id(id: &str, name: &str, args: serde_json::Value) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{
            "delta": {"tool_calls": [{
                "index": 0,
                "id": id,
                "type": "function",
                "function": {"name": name, "arguments": args.to_string()}
            }]},
            "finish_reason": "tool_calls"
        }]
    })])
}

/// 一条「同一轮并行调用多个工具」的应答（单个 delta 里带全部 `tool_calls`，各有 index）。
///
/// 并行批次是本次 400 事故的触发条件：只有一个调用时，图片消息恰好落在块尾、看不出问题。
fn sse_tool_batch(calls: &[(&str, &str, serde_json::Value)]) -> String {
    let tool_calls: Vec<serde_json::Value> = calls
        .iter()
        .enumerate()
        .map(|(i, (id, name, args))| {
            serde_json::json!({
                "index": i,
                "id": id,
                "type": "function",
                "function": {"name": name, "arguments": args.to_string()}
            })
        })
        .collect();
    sse_body(&[serde_json::json!({
        "choices": [{
            "delta": {"tool_calls": tool_calls},
            "finish_reason": "tool_calls"
        }]
    })])
}

/// 某次请求里下发给模型的工具名清单。
fn tool_names_of(req: &serde_json::Value) -> Vec<String> {
    req.get("tools")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    t.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|n| n.as_str())
                        .map(String::from)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 工作区只读回退：写类工具**既不下发也不可执行**，且模型被告知的边界与真实集合一致。
///
/// 两条保证都必须钉住，各测一条都会漏掉另一半：
/// - 只测「不下发」→ 模型幻觉出同名调用时是否被挡无人验证（那才是真正的执行路径）；
/// - 只测「执行期拒绝」→ 工具照样出现在请求里，模型会去试并白烧轮次。
///
/// 反向对照：同一个用例里工作区存在时必须**能下发**写类工具（下方第二个 case），
/// 否则「少了就是对的」可能只是因为本测试环境本来就没有它，而不是闸门生效。
///
/// 端到端护栏：工作区目录在任务进行中被删掉后，**下一轮立即收紧**且不需要重启。
///
/// 单系统之后没有模式可选：工作区存在时工具面恒为全量（目录消失后由 `Pipeline` 收紧）。
/// 保留这个空函数只是为了让既有用例的调用点不必逐个改签名。
fn enable_all_tools(_dir: &std::path::Path) {}

/// 取终态 `outcome` 摘要事件（`finish_run` 清掉重型事件后唯一留存的那条）。
fn outcome_event(state: &SharedState, run_id: &str) -> serde_json::Value {
    state
        .db
        .list_run_events(run_id, 0)
        .unwrap()
        .iter()
        .find_map(|e| {
            let v: serde_json::Value = serde_json::from_str(&e.payload).ok()?;
            (v.get("outcome").is_some()).then_some(v)
        })
        .unwrap_or_else(|| panic!("终态 run 必须留下一条 outcome 摘要"))
}

fn old_identity() -> crate::config::settings::ModelIdentity {
    crate::config::settings::ModelIdentity {
        name: "旧模型".into(),
        upstream: "old-id".into(),
        vision: false,
    }
}

fn new_identity() -> crate::config::settings::ModelIdentity {
    crate::config::settings::ModelIdentity {
        name: "新模型".into(),
        upstream: "new-id".into(),
        vision: true,
    }
}

///
/// 只看请求体，不看库：内存 `messages` 是否真的跟着收敛，唯一的可观测证据就是
/// stub 记录下来的这份 JSON。
fn count_image_parts(req: &serde_json::Value) -> usize {
    req.get("messages")
        .and_then(|m| m.as_array())
        .map(|msgs| {
            msgs.iter()
                .filter_map(|m| m.get("content").and_then(|c| c.as_array()))
                .flatten()
                .filter(|part| part.get("type").and_then(|t| t.as_str()) == Some("image_url"))
                .count()
        })
        .unwrap_or(0)
}

/// 带 `finish_reason` 的正常收尾（用于收尾）。
fn sse_done(text: &str) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}]
    })])
}

/// **断流（无 `finish_reason` / `[DONE]`）** 的 SSE：正文只发一半就结束连接。
fn sse_broken(text: &str) -> String {
    let mut out = String::new();
    out.push_str("data: ");
    out.push_str(&serde_json::json!({"choices":[{"delta":{"content":text}}]}).to_string());
    out.push_str("\n\n");
    // 故意不补 finish_reason，也不补 [DONE]
    out
}

/// **输出被 max_tokens 截断**（`finish_reason=length`）的 SSE：带半截正文、无工具调用。
///
/// 与 [`sse_broken`] 的区别是**原因不同、模型该做的事也不同**（见 `TRUNCATION_HINT`
/// 的文档）：截断是本地 `max_tokens` 设小了，断流是链路被掐断。两者在 `run_loop` 里
/// 走同一档续写配额，因此这条专门用来验证「那一档不被 `reasoning_only` 蚕食」。
fn sse_truncated(text: &str) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "length"}]
    })])
}

/// 只发思考、不补正文与结束信号的 SSE（「输出只有思考内容」）。
fn sse_reasoning_only(reasoning: &str) -> String {
    let mut out = String::new();
    out.push_str("data: ");
    out.push_str(
        &serde_json::json!({"choices":[{"delta":{"reasoning_content":reasoning}}]}).to_string(),
    );
    out.push_str("\n\n");
    out.push_str("data: ");
    out.push_str(&serde_json::json!({"choices":[{"delta":{},"finish_reason":"stop"}]}).to_string());
    out.push_str("\n\n");
    out
}

/// 手动压缩用的模型配置：指向 stub，但 `context_window` 由调用方指定。
///
/// 为什么不复用现成的 `point_at_stub`：它把窗口写死为 0（= 永不自动触发），而这里要
/// 验证 `preview` 的 `auto_threshold_reached` 真/假两种取值，必须能把窗口调大调小。
/// 两处共用一份就会有一处测不到。
fn point_at_stub_window(state: &SharedState, stub: &StubLlm, window: u64) {
    crate::config::settings::save_models(
        &state.db,
        &[crate::config::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "stub-model".into(),
            context_window: window,
            max_tokens: 0,
            vision: false,
            ..crate::config::settings::ModelCfg::default()
        }],
        "stub",
    )
    .unwrap();
}

/// 造一个会话并塞进 `rounds` 轮对话，每条正文 `chars` 字符。返回会话 id 与消息行 id。
fn session_with_long_history(
    state: &SharedState,
    cwd: &str,
    rounds: usize,
    chars: usize,
) -> (String, Vec<i64>) {
    let session = state.db.create_session(cwd).unwrap();
    state.db.rename_session(&session.id, "手动压缩").unwrap();
    let pad: String = "内".repeat(chars);
    let pad2: String = "答".repeat(chars);
    let mut ids = Vec::new();
    for i in 0..rounds {
        let body = format!("第{i}轮用户提问：{pad}");
        ids.push(
            state
                .db
                .insert_message(&session.id, crate::platform::db::NewMessage::user(&body))
                .unwrap()
                .id,
        );
        let reply = format!("第{i}轮助手回答：{pad2}");
        ids.push(
            state
                .db
                .insert_message(
                    &session.id,
                    crate::platform::db::NewMessage {
                        role: "assistant",
                        content: Some(&reply),
                        ..crate::platform::db::NewMessage::default()
                    },
                )
                .unwrap()
                .id,
        );
    }
    (session.id, ids)
}

/// 压得动的标准装配：12 轮 × 4000 字，摘要脚本给一条极小的应答。
async fn compactable_session(
    tag: &str,
) -> (SharedState, std::path::PathBuf, StubLlm, String, Vec<i64>) {
    let (state, dir) = test_state(tag);
    let cwd = dir.to_string_lossy().into_owned();
    let stub = stub_llm(vec![sse_text("已折叠早期对话：目标是修前端。")]).await;
    point_at_stub_window(&state, &stub, 100_000);
    let (sid, ids) = session_with_long_history(&state, &cwd, 12, 4000);
    (state, dir, stub, sid, ids)
}

/// 一条「有工具调用 + 正文，但被 max_tokens 截断」的 SSE 应答。
///
/// 形状取自真实故障：模型一边写正文一边发工具调用，输出撞上 `max_tokens`，
/// `finish_reason=length` 且 `arguments` 是半截 JSON。宿主的处置是**丢弃该调用**
/// （参数不可信），但**保留已吐出的正文**——那段正文进了 `carry`。
fn sse_truncated_tool_call(text: &str) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{
            "delta": {
                "content": text,
                "tool_calls": [{
                    "index": 0,
                    "id": "call_cut",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": "{\"path\":" }
                }]
            },
            "finish_reason": "length"
        }]
    })])
}

/// 一条「先给思考、再调工具」的 SSE 应答（`finish_reason=tool_calls`）。
///
/// 与 [`sse_tool_call_id`] 的区别是它**同时**吐出 `reasoning_content`——
/// 线上那一轮就是这么来的（实测 3616 字思考 + 2 个调用）。
fn sse_tool_call_with_reasoning(
    id: &str,
    name: &str,
    args: serde_json::Value,
    thought: &str,
) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{
            "delta": {
                "reasoning_content": thought,
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]
            },
            "finish_reason": "tool_calls"
        }]
    })])
}
