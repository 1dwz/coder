//! 任务（run）生命周期端点：提交/排队/状态/事件流/取消/活跃查询，以及输入上限校验。
//!
//! 从 `routes.rs` 抽出：这是**任务模型的主链路**——`/api/chat` 创建 run，
//! `/api/runs/:id/events` 为唯一事件订阅口（先重放 DB 再实时），排队与取消在此收口。

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

use std::convert::Infallible;

use crate::engine::agent;

use crate::platform::state::SharedState;

use crate::contracts::event::{stream_error_payload, stream_retryable_error_payload, ChatEvent};

use super::{bad_request, error_response, server_err, session_not_found, validate_input};

use axum::http::StatusCode;

/// 终态 run 的**唯一判据**：`retry_run` / `run_status` / SSE 侧 `is_terminal`
/// 三处共用。此前各写一份字面量列表，新增一个终态名就要改三处，漏一处即静默分叉。
fn is_terminal_status(status: &str) -> bool {
    matches!(status, "done" | "error" | "cancelled" | "interrupted")
}

#[derive(Deserialize)]
pub(super) struct InputReq {
    /// 补入消息正文
    pub(super) content: String,
    /// 可选图片（同 `/api/chat`）
    #[serde(default)]
    pub(super) images: Vec<crate::model::llm::ImagePart>,
}

/// 运行中补入用户消息（**模拟用户输入**）：记录待插入的输入，在当前回合的**安全边界**并入上下文。
///
/// 语义：不在流式生成中途硬中断，而是在**当前一轮 LLM 请求完成后的边界**注入——
/// 与既有协作式取消同一节奏，代价是延迟一个 LLM 轮次，收益是注入点永远安全
/// （不会插进 assistant(tool_calls) 与其结果之间，破坏配对）。
///
/// 落位：消息在轮边界作为**普通追加**落库（按 id 排序），因此它位于插入时刻
/// 「上一轮全部输出之后、下一轮之前」的真实时间线位置，不会漂到会话顶部。
///
/// 返回 202 `{ input }`；run 不存在或已终态 → 409（调用方应改用 `POST /api/chat`）。
///
/// 多条待生效插入按提交顺序排队，并在轮边界按 FIFO 顺序注入；调用方应在网络
/// 重试时自行避免重复提交。
pub(super) async fn input_to_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
    Json(req): Json<InputReq>,
) -> Response {
    let images_json = match validate_input(&req.content, &req.images) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    // run 行必须存在（不存在 → 404）；是否还活跃由 request_input 判（无活跃 entry → 409）。
    match state.db.get_run(&run_id) {
        Ok(Some(_)) => {}
        Ok(None) => return error_response(StatusCode::NOT_FOUND, "任务不存在"),
        Err(e) => return server_err(e),
    }
    let run = state
        .runs
        .request_input(&run_id, &req.content, images_json.as_deref(), None);
    match run {
        Ok(Some(input)) => (StatusCode::ACCEPTED, Json(input)).into_response(),
        Ok(None) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "任务当前不在运行，无法插入消息；请改用普通消息提交"
            })),
        )
            .into_response(),
        Err(e) if e.is::<crate::platform::db::InputFull>() => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => server_err(e),
    }
}

/// 编辑并重发：从某条用户消息起截断历史，返回删掉的条数。
///
/// 语义是「把历史倒回到这一刻」。调用方随后用普通 `POST /api/chat` 提交改写后的正文，
/// 于是它成为**新的**最后一条用户消息——不需要单独的重发端点。
///
/// 拒绝的两种状态：
/// - 该会话有活跃 run → **409**（截断正在跑的任务会让内存上下文与库分叉）；
/// - 消息 id 不属于该会话 → **404**（不静默删除别人的历史）。
#[derive(Deserialize)]
pub(super) struct RewindReq {
    /// 要保留的边界：这条消息本身也会被删掉（它是要被改写的那一条）。
    pub(super) message_id: i64,
}

pub(super) async fn rewind_session(
    State(state): State<SharedState>,
    AxumPath(session_id): AxumPath<String>,
    Json(req): Json<RewindReq>,
) -> Response {
    match state.db.get_session(&session_id) {
        Ok(Some(_)) => {}
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    }
    // 有活跃 run 时拒绝：截断会让内存里的 messages 序列与库分叉，
    // 而那条 run 下一轮还会往已被删的上下文里追加。
    if state.runs.active_run_for_session(&session_id).is_some() {
        return error_response(
            StatusCode::CONFLICT,
            "该会话有正在执行的任务，无法回退；请先停止或等它结束",
        );
    }
    match state.db.truncate_from_message(&session_id, req.message_id) {
        Ok(n) => Json(serde_json::json!({ "deleted": n })).into_response(),
        Err(e) => {
            // 「不属于该会话」是客户端错误，不是服务端故障。判据是**错误类型**，
            // 不是文案（`crate::platform::db::MessageNotInSession` 的文档里写了踩过的坑）。
            if e.is::<crate::platform::db::MessageNotInSession>() {
                error_response(StatusCode::NOT_FOUND, format!("{e:#}"))
            } else {
                server_err(e)
            }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct QueueReq {
    pub(super) content: String,
    #[serde(default)]
    pub(super) images: Vec<crate::model::llm::ImagePart>,
}

/// 排队提交任务：当前任务完成后自动执行（FIFO）。
///
/// 与 `POST /api/chat` 的区别：`/api/chat` 在会话忙时返回 409，本接口则**入队等待**，
/// 用于「依次提交多个任务」（完成 A 后自动开始 B），无需前端轮询重试。
pub(super) async fn queue_run(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<QueueReq>,
) -> Response {
    let images_json = match validate_input(&req.content, &req.images) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let _session = match state.db.get_session(&id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    // 目标命令**不进队列**：队列条目只会被当作普通消息在将来开跑，`/goal …` 会被模型
    // 当成一句普通提示（目标根本没被设置）。直接指路到目标端点，而不是静默降级。
    if crate::engine::goal::parse_command(&req.content).is_some() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "目标命令不能排队：请直接发送（空闲时立即开始；忙碌时目标会在当前任务结束后自动推进）",
        );
    }
    match state
        .db
        .enqueue_run(&id, &req.content, images_json.as_deref())
    {
        Ok(q) => {
            // 会话空闲（无活跃任务）时立刻出队执行，避免「排在队列里却没人推动」
            agent::promote_queued_run(&state, &id);
            (StatusCode::ACCEPTED, Json(q)).into_response()
        }
        // 队列满：是**调用方**的问题（且可自行等一会儿重试），必须给出 429 + 可读原因，
        // 而不是落到 server_err 的 500「服务端内部错误」——那会误导用户以为服务坏了。
        Err(e) if e.is::<crate::platform::db::QueueFull>() => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
        // 入队自己的存在性自保豁到了（上面 `get_session` 与真正插入之间会话被删）：
        // 与同族端点同口径回 404，而不是 500。
        Err(e) if e.is::<crate::platform::db::SessionGone>() => {
            error_response(StatusCode::NOT_FOUND, e.to_string())
        }
        Err(e) => server_err(e),
    }
}

/// 会话待执行队列（顺序即执行顺序）。
///
/// 未知会话必须 404（2026-12 审查 P3）：`list_queued_runs` 对不存在的会话是不报错的
/// `Ok(vec![])`，于是同一个「这个会话还在不在」的事实在同族端点里给出两种答案
/// （`/messages`、`/todos`、`/git`、`/subagents` 全 404，而这里 200 空队列），
/// 调用方无从区分「队列真的空」与「会话已经没了」。
pub(super) async fn list_queue(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Some(resp) = super::respond::assert_session_exists(&state, &id)
        .err()
        .map(|boxed| *boxed)
    {
        return resp;
    }
    match state.db.list_queued_runs(&id) {
        Ok(items) => Json(serde_json::json!({ "queue": items })).into_response(),
        Err(e) => server_err(e),
    }
}

/// 撤销一条排队任务（用户取消尚未开始的任务）。
pub(super) async fn remove_queue(
    State(state): State<SharedState>,
    AxumPath((id, qid)): AxumPath<(String, i64)>,
) -> Response {
    match state.db.get_queued_run(qid) {
        Ok(Some(q)) if q.session_id == id => match state.db.remove_queued_run(qid) {
            Ok(_) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => server_err(e),
        },
        Ok(_) => error_response(StatusCode::NOT_FOUND, "排队任务不存在"),
        Err(e) => server_err(e),
    }
}

/// 编辑一条排队任务的请求体。
///
/// 只有 `content`：图片**不接受**在编辑里改动（用户已选定的附件不该被一次文字编辑丢掉）。
#[derive(Deserialize)]
pub(super) struct QueueEditReq {
    /// 修改后的正文
    pub(super) content: String,
}

/// 修改一条排队中的任务（尚未开始执行）。用户可以在它开始前改掉正文。
///
/// 与 `POST /api/sessions/:id/queue` 共用 `validate_input`：正文上限、空正文拒绝
/// 的口径必须与提交完全一致，否则会出现「排队时被拒、编辑时能写进去」的越限后门。
///
/// 条目不存在、不属于该会话、或**已被后端出队开始执行**（并发）时一律 404：
/// 后一种情形下它已经是一条 run，改它应走 `POST /api/runs/:id/input`，
/// 静默改到别处（或凭空造条目）都比报错更糟。
///
/// 返回 200 + **服务端落库后**的条目（不是回显请求体）：前端据此回填列表，
/// 避免界面显示一份与队列不一致的正文。
pub(super) async fn update_queue(
    State(state): State<SharedState>,
    AxumPath((id, qid)): AxumPath<(String, i64)>,
    Json(req): Json<QueueEditReq>,
) -> Response {
    if let Err(resp) = validate_input(&req.content, &[]) {
        return resp;
    }
    match state.db.get_queued_run(qid) {
        Ok(Some(q)) if q.session_id == id => match state.db.update_queued_run(qid, &req.content) {
            Ok(true) => match state.db.get_queued_run(qid) {
                Ok(Some(updated)) => (StatusCode::OK, Json(updated)).into_response(),
                // 写入成功到回读之间被出队/撤销（用户同时点了 ✕）：如实报 404。
                Ok(None) => error_response(StatusCode::NOT_FOUND, "排队任务已不存在"),
                Err(e) => server_err(e),
            },
            Ok(false) => error_response(StatusCode::NOT_FOUND, "排队任务已不存在"),
            Err(e) => server_err(e),
        },
        Ok(_) => error_response(StatusCode::NOT_FOUND, "排队任务不存在"),
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
pub(super) struct TaskListQuery {
    /// 限定会话（省略 = 全部会话）
    #[serde(default)]
    pub(super) session_id: Option<String>,
    /// 状态过滤（可重复 / 逗号分隔）：`pending,running,done,error,cancelled,interrupted`
    #[serde(default)]
    pub(super) status: Option<String>,
    /// 返回条数上限（默认 50，夹到 1..=200）
    #[serde(default)]
    pub(super) limit: Option<i64>,
}

/// 任务列表（任务管理面板的数据源）：按创建时间倒序，支持按会话与状态过滤。
///
/// 为何需要独立于会话列表：run 的读取入口原先只有「单条」与「会话最新一条」，
/// 于是 `interrupted` / 已取消 / 已失败的历史任务**写进去就查不到**，
/// 用户问「我之前那几个失败的任务呢」无法回答。本端点把它们变成可枚举的对象。
///
/// 附带各状态的**全局计数**（不受 limit 影响）：面板据此显示「有多少在跑/排队/失败」，
/// 而不会因为只取了最新 50 条而把计数也说成 50。
///
pub(super) async fn list_runs(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<TaskListQuery>,
) -> Response {
    // 逗号分隔 + 去空白 + 去空项：让 `?status=error,interrupted` 与重复参数同义。
    let statuses: Vec<String> = q
        .status
        .as_deref()
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let runs = match state
        .db
        .list_runs(q.session_id.as_deref(), &statuses, limit)
    {
        Ok(r) => r,
        Err(e) => return server_err(e),
    };
    let dtos: Vec<serde_json::Value> = runs
        .iter()
        .map(|r| serde_json::to_value(r).unwrap_or(serde_json::Value::Null))
        .collect();
    Json(serde_json::json!({
        "runs": dtos,
        "limit": limit,
        // 全局指标（不受过滤与 limit 影响），供面板概览与「有没有卡住的」判断。
        "stats": {
            "active": state.db.active_run_count(),
            "queued": state.db.queued_total().ok(),
            "active_entries": state.runs.active_count(),
        },
    }))
    .into_response()
}

/// 重试一个终态任务：**复制**其原始输入（正文 + 图片）创建一个新任务。
///
/// 为何是「新任务」而不是「重启旧任务」：`runs.user_content` 是用户原始输入的事实源，
/// 旧 run 的事件流/消息历史在终态后已被清理（`finish_run` 只留一条 outcome 摘要），
/// 重放旧 run 无法还原上下文。复制输入重新执行语义更简单，且天然复用
/// `create_run_if_idle` 的并发约束（会话忙时如实返回 409，不会插队成两个活跃 run）。
///
/// 仅允许对**终态** run 重试：对 pending/running 重试会造出两个并行任务。
/// 成功返回 202 `{ run }`（新 run），供前端直接订阅其事件流。
pub(super) async fn retry_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    let old = match state.db.get_run(&run_id) {
        Ok(Some(r)) => r,
        Ok(None) => return error_response(StatusCode::NOT_FOUND, "任务不存在"),
        Err(e) => return server_err(e),
    };
    if !is_terminal_status(&old.status) {
        return error_response(
            StatusCode::CONFLICT,
            format!(
                "任务仍在执行中（{}），无需重试；如需终止请先取消",
                old.status
            ),
        );
    }
    let new_run =
        match state
            .db
            .create_run_if_idle(&old.session_id, &old.user_content, old.images.as_deref())
        {
            Ok(r) => r,
            // 只有「会话忙 / 会话已没」是客户端错；其余（含 DB 故障）必须如实报 500——
            // 否则 DB 抖动时用户看到「会话已有任务在运行」，按提示等下去永远等不到。
            Err(e) if e.is::<crate::platform::db::SessionBusy>() => {
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({"error": e.to_string()})),
                )
                    .into_response()
            }
            Err(e) if e.is::<crate::platform::db::SessionGone>() => {
                return error_response(StatusCode::NOT_FOUND, e.to_string())
            }
            // 分组并发上限：与 `SessionBusy` 一样是客户端错，但处置不同（429 而非 409）。
            Err(e) if e.is::<crate::platform::db::ConcurrencyFull>() => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({"error": e.to_string()})),
                )
                    .into_response()
            }
            Err(e) => return server_err(e),
        };
    agent::spawn_run(state.clone(), new_run.id.clone());
    (StatusCode::ACCEPTED, Json(new_run)).into_response()
}

#[derive(Deserialize)]
pub(super) struct RunEventsQuery {
    /// 重放起点（事件 seq，不含）；EventSource 断线重连时自动带 Last-Event-ID 头
    #[serde(default)]
    pub(super) since: Option<i64>,
}

/// 任务轻量状态（**不建流**）：`{ id, status, phase, seq, terminal, outcome }`。
///
/// 为什么需要独立端点：SSE（`/events`）在浏览器把标签页切到后台时会**在客户端侧被静默
/// 节流甚至掐断**，而 EventSource 的自动重连同样受节流约束——回到前台时用户看到的就是
/// 「界面停在旧状态，按 F5 才恢复」。本端点是一条普通短请求，由前台的**心跳/前台恢复**
/// 探测主动调用，用来在「事件流已经不可信」时取得权威的 status 与事件游标 `seq`。
///
/// `seq` 与 `/api/runs/:id/events?since=<seq>` 的 `since` 同源（即 `run_events.id`），
/// 因此前端可以据此无缝重订阅，既不丢事件也不重复建流。
///
/// 不存在的 run 返回 200 + `terminal=true`：这是「终态」的如实表达（无从推进也无从恢复），
/// 前端据此直接收尾；返回 404 会让调用方多写一份错误分支。
pub(super) async fn run_status(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    match state.db.get_run(&run_id) {
        Ok(Some(run)) => {
            // **读不出来就必须报错**，不得压成 0（2026-12 审查 P3）：`seq` 是前端重订阅的
            // 游标起点，而 0 的含义是「这个 run 还没有任何事件」。压成 0 会让前端把已经
            // 发生过的事件**从头重放一遍**；更糟的是它把一次读库故障伪装成一份可信读数，
            // 调用方永远发现不了。同族口径见 `routes/tests.rs` 的「token 读数读失败不得压成零」。
            let seq = match state.db.run_event_max_seq(&run_id) {
                Ok(v) => v,
                Err(e) => return server_err(e),
            };
            // 终态判据与 SSE 侧 is_terminal 一致，避免两处漂移
            let terminal = is_terminal_status(&run.status);
            Json(serde_json::json!({
                "id": run.id,
                "status": run.status,
                "phase": run.phase,
                "seq": seq,
                "terminal": terminal,
                // 终态原因（如中断原因）：前端收尾时可如实展示，无需再拉别的接口
                "error": run.error,
            }))
            .into_response()
        }
        Ok(None) => Json(serde_json::json!({
            "id": run_id,
            "status": "error",
            "phase": null,
            "seq": 0,
            "terminal": true,
            "error": "任务不存在",
        }))
        .into_response(),
        Err(e) => server_err(e),
    }
}

/// 从重放窗口聚合成 [`ChatEvent::BlocksPersisted`] 快照的载荷（`since=0` 时先于重放发送）。
///
/// 只解析前缀命中的 `block_persisted` 帧：它们是**每行落库一条、体积很小**的声明，
/// 而 `block_done` 可能带着整段工具结果——不能为了做快照把每一帧都反序列化一遍。
/// serde 的内部标签（`tag = "type"`）恒定排在 JSON 最前，因此前缀筛查是可靠的；
/// 任何一条解析失败都**跳过而不中断**：快照只影响「少闪一下」，绝不值得让流失败。
///
/// 返回 `None` 表示这个窗口里没有已落库的块（新 run 的前几秒就是这种形态）。
fn persisted_snapshot_payload(events: &[crate::platform::db::RunEvent]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Persisted {
        message_id: i64,
        #[serde(default)]
        block_ids: Vec<String>,
    }
    let mut blocks = std::collections::BTreeMap::new();
    for e in events {
        if !e.payload.starts_with(r#"{"type":"block_persisted""#) {
            continue;
        }
        let Ok(p) = serde_json::from_str::<Persisted>(&e.payload) else {
            continue;
        };
        for id in p.block_ids {
            blocks.insert(id, p.message_id);
        }
    }
    if blocks.is_empty() {
        return None;
    }
    serde_json::to_string(&ChatEvent::BlocksPersisted { blocks }).ok()
}

/// 任务事件流（SSE）：① 重放 DB（id > since，无容量上限）→ ② 切实时广播（seq 去重）。
/// 广播丢帧（Lagged）回 DB 补齐；无活跃执行者时退化为 DB 轮询；任务终态后正常收尾。
/// 客户端断开只断订阅，任务不受影响。每条事件的 id = seq（Last-Event-ID 断点续传）。
pub(super) async fn run_events(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
    headers: HeaderMap,
    AxumQuery(q): AxumQuery<RunEventsQuery>,
) -> Response {
    let since_from_header = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok());
    let since = q.since.or(since_from_header).unwrap_or(0);

    // 不存在的 run_id：立即收尾（发一条 error 事件），不要进入下方轮询——
    // is_terminal 对不存在的 run 恒为 false（is_some_and(None)），否则 loop 会每 300ms
    // 轮询一次 DB 永不退出，单次请求即长期占用一个后台 task（可被反复请求放大）。
    match state.db.get_run(&run_id) {
        Ok(None) => {
            let payload = stream_error_payload("任务不存在");
            let stream = tokio_stream::once(Ok::<_, Infallible>(SseEvent::default().data(payload)));
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
        Ok(Some(_)) => {}
        Err(e) => {
            tracing::error!(run = %run_id, "查询任务失败: {e:#}");
            // 读库失败**不是** run 的终态：这条流可以重连。标 `retryable` 而不标
            // `terminal`，前端会走既有重连/慢速自愈；只有 `/status` 确认终态才收尾。
            let payload = stream_retryable_error_payload(
                "读取任务状态失败（服务端临时故障），客户端将自动重连",
            );
            let stream = tokio_stream::once(Ok::<_, Infallible>(SseEvent::default().data(payload)));
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<(Option<i64>, String)>(128);
    tokio::spawn(async move {
        let mut last = since;

        // ⓪ **先订阅，再重放**（2026-12 审查 P2）。
        //
        // 广播（`RunManager::subscribe` → `bcast.subscribe()`）只投递**订阅之后**的项，
        // 没有回放。旧顺序是「先重放、全部灌完再订阅」，于是两步之间产生的事件既不在
        // 那条快照里，也不在这个订阅者身上——而重放是带背压的（channel 128 + 客户端
        // 消费速度），一次 4000+ 条的重放能把窗口拉到秒级，恰好是 agent 最可能连续
        // 产事件的时刻。
        //
        // 漏掉的事件在**活跃期永远补不回来**：`poll_once` 只在 `recv` 返回 `Closed`
        // （run 结束）之后才被调用；而终态会把重型流式事件清成一条 outcome 摘要，
        // 连事后补发的源都没有。症状是「流式期错、F5 后对」，不报错、日志里只字不提。
        //
        // 重复帧无害：循环里的 `seq <= last` 去重本来就是为这个竞态写的；重放期间广播
        // 堆到容量上限时 `Lagged` 会回 DB 补齐（DB 是权威）。
        //
        // 这里只是**尽早**订阅一次，循环里仍保留「取不到就再取」——首次订阅可能太早
        // （run 还没被 manager 收进去），那时靠 `poll_once` 每 300ms 从库里补。
        let mut live = state.runs.subscribe(&run_id);

        // ① DB 重放（起点之后全部历史，无容量问题）
        match state.db.list_run_events(&run_id, since) {
            Ok(events) => {
                // ⓪ **订阅起点快照先于任何重放帧**（`since=0` 才需要）。
                //
                // 重放严格按事件日志顺序，而日志里 `block_start` 在前、`block_persisted`
                // 在后（后者要等落库）。逐帧渲染的客户端会把早已落库的历史工具块先画成
                // 「运行中」卡片，声明到达后再摘掉——F5 / 切回运行中会话时整屏闪一下
                // （2026-12-08 操作者报「一大堆等待的命令瞬间出现又瞬间消失」）。
                //
                // 快照没有 seq（`tx.send((None, ...))`）：它不是日志里的事实，只是对
                // 「此刻库里已有什么」的聚合陈述，不能推进客户端的重放游标。
                // `since>0` 的续传客户端已经持有此前累积的同一份映射，不必重发。
                if since == 0 {
                    if let Some(payload) = persisted_snapshot_payload(&events) {
                        if tx.send((None, payload)).await.is_err() {
                            return;
                        }
                    }
                }
                for e in events {
                    // 结构化 seq 直接来自 run_events.id，避免下游为取 id 再解析整条 payload
                    if tx.send((Some(e.id), e.payload)).await.is_err() {
                        return;
                    }
                    last = e.id;
                }
            }
            Err(e) => {
                tracing::error!(run = %run_id, "重放事件失败: {e:#}");
                // 读库失败可重连：不带 `terminal`，前端会重试而不是把 run 判死。
                send_retryable_error(&tx, "读取事件失败（服务端临时故障），客户端将自动重连").await;
                return;
            }
        }
        match sse_end_state(&state, &run_id) {
            SseEnd::Terminal => {
                // 终态 run 的事件已在 `finish_run` 中被清成**只剩一条 outcome 摘要**：
                // - 重放拿到了它 → 前端按既有终态契约（terminal=true）正常收尾，无需补发；
                // - `last == since`（即客户端起点已越过那条摘要，或库里没有）→ 必须显式补发，
                //   否则 SSE 以空 EOF 结束，浏览器 EventSource 会自动重连且前端永远收不到 onEnd。
                if last == since {
                    let payload = terminal_event_payload(&state, &run_id, last);
                    if tx.send((None, payload)).await.is_err() {
                        return;
                    }
                }
                return;
            }
            SseEnd::ReadFailed => {
                // 读库失败不是 run 的终态：发可重连错误，让前端按既有退避重连，
                // 而不是把「服务端暂时读不到」复述成「任务已结束/失败」。
                send_retryable_error(&tx, "读取任务状态失败（服务端临时故障），客户端将自动重连")
                    .await;
                return;
            }
            SseEnd::Active => {}
        }

        // ② 实时段：广播优先，异动回 DB 补齐
        loop {
            // 重放前没订阅上（run 当时还不在 manager 里）就再取一次；取到了就一直用它，
            // 不重新订阅——重新订阅会丢掉两次订阅之间的事件，那正是本节要消除的窗口。
            if live.is_none() {
                live = state.runs.subscribe(&run_id);
            }
            if let Some(br) = live.as_mut() {
                loop {
                    match br.recv().await {
                        Ok((seq, payload)) => {
                            if seq <= last {
                                continue; // 竞态窗口内已重放过的
                            }
                            if tx.send((Some(seq), payload)).await.is_err() {
                                return;
                            }
                            last = seq;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            // 广播溢出：回 DB 补齐遗漏（DB 是权威）
                            if let Ok(events) = state.db.list_run_events(&run_id, last) {
                                for e in events {
                                    if tx.send((Some(e.id), e.payload)).await.is_err() {
                                        return;
                                    }
                                    last = e.id;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break, // 任务 finish：正常收尾
                    }
                }
            }
            match poll_once(&state, &run_id, &tx, &mut last).await {
                Poll::Continue => {}
                Poll::Terminal => {
                    // 与初始重放相同：任务可能在本轮轮询期间完成并清理事件，
                    // 必须发送显式终态而不是空 EOF。
                    let payload = terminal_event_payload(&state, &run_id, last);
                    let _ = tx.send((None, payload)).await;
                    return;
                }
                Poll::ReadFailed => return,
                Poll::Closed => return,
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    });

    let stream = ReceiverStream::new(rx).map(|(seq, payload)| {
        // event id = seq：EventSource 断线自动带 Last-Event-ID 续传。
        // seq 直接取自上一步的结构化字段（run_events.id / 广播项），不再解析 payload。
        // 无 seq 的兜底事件（如重放失败的 error）不写 id，保持与旧行为一致。
        let mut ev = SseEvent::default().data(&payload);
        if let Some(seq) = seq {
            ev = ev.id(seq.to_string());
        }
        Ok::<_, Infallible>(ev)
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// SSE 轮询的三态判据（终态 / 仍活跃 / 读库失败）。
///
/// # 为何读库失败不能再压成「终态」
///
/// 旧实现是 `get_run(..).ok().flatten().is_some_and(is_terminal)`：读库失败与
/// 「查无此 run」与「还在跑」三者在它眼里都是 `false`，轮询循环会永不退出——所以
/// 后来改成「读失败也当终态收尾」。那个修法解决了空转，但**把服务端瞬时故障
/// 复述成了任务的终态**：前端收到 `terminal:true` 后按契约不再重连，界面永远停在
/// 「执行失败」，而后端 run 可能还在跑（2026-11-27 对账发现的假中断）。
///
/// 现在读失败单独一档 [`SseEnd::ReadFailed`]：发**可重连**错误（`retryable`，不带
/// `terminal`），前端走既有退避重连；只有 `/status` 确认终态才真正收尾。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SseEnd {
    /// run 已终态或查无此 run：收尾。
    Terminal,
    /// run 仍在跑：继续轮询。
    Active,
    /// 读库失败：发可重连错误并结束本条流（客户端会重连）。
    ReadFailed,
}

/// 实时段「无活跃 entry」时的单次轮询结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Poll {
    /// 仍在跑：继续轮询。
    Continue,
    /// 已终态：调用方补发终态帧并收尾。
    Terminal,
    /// 读库失败：已发可重连错误帧，调用方结束本条流。
    ReadFailed,
    /// 客户端已断开：调用方直接退出。
    Closed,
}

/// 轮询一步：补发 DB 里 `last` 之后的全部事件，再判定是否应当收尾。
///
/// **两步任何一步读库失败都必须立即结束本条流**（发可重连错误帧），不能落到下面的
/// 终态判定继续循环。理由是 DB 故障是瞬时的：补事件失败、紧接着判终态却成功读到
/// `Active`，旧实现就会带着一个没跟上的 `last` 每 300ms 全量重放一遍——客户端看到
/// 的 seq 全 `<= last`，一条都收不到，连接与后台 task 永久挂着（与「读失败当终态」
/// 之前修的无限占用同一种形态）。抽出本函数是为了让这条判据能被用例直接驱动。
pub(super) async fn poll_once(
    state: &SharedState,
    run_id: &str,
    tx: &tokio::sync::mpsc::Sender<(Option<i64>, String)>,
    last: &mut i64,
) -> Poll {
    match state.db.list_run_events(run_id, *last) {
        Ok(events) => {
            for e in events {
                if tx.send((Some(e.id), e.payload)).await.is_err() {
                    return Poll::Closed;
                }
                *last = e.id;
            }
        }
        Err(e) => {
            tracing::error!(run = %run_id, "SSE 轮询补事件时读库失败: {e:#}");
            send_retryable_error(tx, "读取事件失败（服务端临时故障），客户端将自动重连").await;
            return Poll::ReadFailed;
        }
    }
    match sse_end_state(state, run_id) {
        SseEnd::Active => Poll::Continue,
        SseEnd::Terminal => Poll::Terminal,
        SseEnd::ReadFailed => {
            send_retryable_error(tx, "读取任务状态失败（服务端临时故障），客户端将自动重连").await;
            Poll::ReadFailed
        }
    }
}

/// 往 SSE 流补一条**可重连**错误帧：不写 SSE `id`（没有真实 seq），标 `retryable` 不标
/// `terminal` —— 读库失败不是 run 的终态，前端应按既有退避重连而不是把任务判死。
///
/// 发送结果**故意忽略**：`Err` 只意味着客户端已经断开，而调用方紧接着就是要结束这条流，
/// 那正是目的（与 `tx.send(...).await.is_err() → return` 的那些正常路径不同）。
async fn send_retryable_error(
    tx: &tokio::sync::mpsc::Sender<(Option<i64>, String)>,
    message: &str,
) {
    let _ = tx
        .send((None, stream_retryable_error_payload(message)))
        .await;
}

pub(super) fn sse_end_state(state: &SharedState, run_id: &str) -> SseEnd {
    match state.db.get_run(run_id) {
        Ok(Some(r)) if is_terminal_status(&r.status) => SseEnd::Terminal,
        Ok(Some(_)) => SseEnd::Active,
        Ok(None) => SseEnd::Terminal, // 查无此 run：无从推进，按终态收尾（payload 会如实说明）
        Err(e) => {
            tracing::error!(run = %run_id, "SSE 轮询判定终态时读库失败，发可重连错误: {e:#}");
            SseEnd::ReadFailed
        }
    }
}

/// 为「终态但重型事件已被回收」的 run 合成一条终态事件（SSE 收尾用）。
///
/// 为什么需要合成：`db::finish_run` 在终态事务里**清掉该 run 的重型流式事件**
/// （它们与 `messages.tool_result` 重复存整份工具输出，占库体积主体），只留一条
/// `outcome` 摘要。任何在终态之后才连上来的客户端（刷新页面、切换会话、断线重连）
/// 要么拿到那条 `outcome`，要么（`since` 已越过它时）什么都拿不到——后者必须靠本函数兜底，
/// 否则 SSE 以空 EOF 结束，浏览器 EventSource 会反复重连而前端永远收不到 onEnd。
///
/// 关键：**如实反映终态原因**，不要把不同的终态压成同一条模糊文案。
/// - `done` / `cancelled`：前端已有各自的收尾语义，`message` 留空（保持既有行为）。
/// - `interrupted`：任务被中断（如进程重启后清理僵尸 run），必须与 `done` 区分——
///   否则用户看到的就是「对话突然停了，什么提示都没有」。这里透传 `runs.error`
///   里的真实原因；缺失时给出兜底说明。
/// - 其它（含 `error`）：同样透传 `runs.error`，而不是硬编码「任务已结束」——
///   后者会丢掉失败原因，使前端与用户都无从判断到底为什么失败。
///
/// **读库失败必须与「任务不存在」分开**（2026-10-21 修）：旧实现写的是
/// `get_run(run_id).ok().flatten()`，把 `Err`（服务端读库故障）与 `Ok(None)`（查无此 run）
/// 压成同一个 `None`，于是两者都落到 [`crate::contracts::event::terminal_payload`] 的默认分支、
/// 显示「任务已结束」。对用户而言这是**编造的事实**：真实成因是服务端读不到库，
/// 重连/重试可能就好了，而不是「任务确实结束了」。同文件里 `list_run_events` 失败会
/// 显式发「读取事件失败」，同一函数内两套口径必须统一。
///
/// 帧形状本身由 [`crate::contracts::event::terminal_payload`] 唯一构造（与落库摘要同源）。
pub(super) fn terminal_event_payload(state: &SharedState, run_id: &str, seq: i64) -> String {
    match state.db.get_run(run_id) {
        // 读到了：如实反映该 run 的终态（done / cancelled / interrupted / error）
        Ok(Some(run)) => {
            crate::contracts::event::terminal_payload(&run.status, run.error.as_deref(), seq)
                .to_string()
        }
        // 查无此 run：仍是终态事件（否则 SSE 空 EOF 会导致前端反复重连），但文案如实说明
        Ok(None) => {
            crate::contracts::event::terminal_payload("error", Some("任务不存在"), seq).to_string()
        }
        // 读库失败：**服务端故障**，不是任务本身的结果，不得复述成「任务已结束」
        Err(e) => {
            tracing::error!(run = %run_id, "合成终态事件时读取任务失败: {e:#}");
            crate::contracts::event::terminal_payload(
                "error",
                Some("读取任务失败（服务端故障，可重试）"),
                seq,
            )
            .to_string()
        }
    }
}

/// 取消任务（协作式：信号 → agent 在当前工具执行完成后、下轮边界停止）。幂等。
pub(super) async fn cancel_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    // 用户点停止 = 暂停目标（Qoder `cancelOngoingRequest`：`isGoalActive && pauseForInterrupt(...)`），
    // 提示 `Goal paused: <objective>. Use /goal resume to continue.`（原文）。
    //
    // `pauseForInterrupt` 只从 `active` 迁，重复点停止不会把 `paused` 改成别的；目标本已
    // 不在 `active`（或本 run 不在目标下）时它返回 false，这里什么都不发——与原文同一个守卫。
    let session_of_run = match state.db.get_run(&run_id) {
        Ok(run) => run.map(|r| r.session_id),
        Err(e) => {
            // 读不出来不等于没有 run：记下来，但仍继续投递取消信号（取消本身幂等）。
            tracing::warn!(run = %run_id, "取消时读取任务失败，跳过目标暂停判定: {e:#}");
            None
        }
    };
    if let Some(session_id) = session_of_run {
        let in_goal_mode = crate::engine::goal::state::goal_at_start(&state.goal, &session_id)
            .is_some_and(|g| g.active);
        if in_goal_mode {
            // **三条分支不得合并**（2026-12 审查 P3）：
            // - `Ok(Some)`：真的从 active 迁走了，发通知；
            // - `Ok(None)`：目标本已不在 active —— 与原文同一个守卫，什么都不发；
            // - `Err`：**暂停失败，目标仍是 active**。旧实现把这一档与 `Ok(None)` 一起吞掉，
            //   然后照回 204：用户以为停了，而 Stop hook 在本轮结束后判定 deny，把任务
            //   接着开下去。同函数上面读 run 失败都 `warn`，口径必须一致。
            match crate::engine::goal::manager::pause_for_interrupt(&state.db, &session_id) {
                Ok(Some(change)) => {
                    crate::engine::goal::stop::emit_state_changed(&change, false);
                    let objective = change
                        .goal
                        .as_ref()
                        .map(|g| g.objective.as_str())
                        .unwrap_or("unknown");
                    if let Some(sink) = state.runs.sink_for_session(&session_id) {
                        crate::engine::goal::emit_updated(&sink, change.goal.as_ref());
                    }
                    crate::engine::goal::engine::announce(
                        &state,
                        &session_id,
                        &format!(
                            "Goal paused: {objective}{}",
                            crate::engine::goal::engine::PAUSE_INTERRUPT_SUFFIX
                        ),
                    );
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(
                    session = %session_id,
                    "暂停目标失败，目标可能仍为 active（Stop hook 会把任务接着开下去）: {e:#}"
                ),
            }
        }
    }
    state.runs.request_cancel(&run_id);
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
pub(super) struct AnswerReq {
    /// 那次工具调用的 id（`tool_start` / 工具块事件里下发的 `call_id`）。
    pub(super) call_id: String,
    /// 用户主动放弃回答（卡片上的「取消」）。
    #[serde(default)]
    pub(super) cancelled: bool,
    /// 全局补充说明（可选，不针对某个问题）。
    #[serde(default)]
    pub(super) note: String,
    /// 逐题作答（允许只答一部分）。
    #[serde(default)]
    pub(super) answers: Vec<crate::engine::ask::AnswerReq>,
}

/// 提交对 `ask_user_question` 的回答（`POST /api/runs/:id/answer`）。
///
/// 这是**唤醒一个正在阻塞的工具调用**的唯一入口：`ask_user_question` 挂起在提问注册表
/// 上（见 `crate::engine::ask`），本端点把载荷投给那个等待端；工具随即返回，回答以工具结果的
/// 形式进入模型上下文。
///
/// 状态码：
/// - 202 已投递（等待端已被唤醒）；
/// - 400 载荷不合法（越界索引 / 未知选项 / 单选多投 / 超长）——**不投递**，因此不会
///   把一份对不上问题的答案塞给模型；
/// - 404 任务不存在；
/// - 409 该 `call_id` 没有挂起的提问（已回答、已超时、任务已取消，或进程重启过）。
///   调用方应刷新页面看最新状态，而不是重试同一请求。
pub(super) async fn answer_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
    Json(req): Json<AnswerReq>,
) -> Response {
    let call_id = req.call_id.trim();
    if call_id.is_empty() {
        return bad_request("call_id 不能为空（它是那次工具调用的 id）");
    }
    // 任务必须存在：与 /input、/cancel 同口径（写侧一律先确认对象存在）。少了这一步，
    // 打错任务 id 会被当成「提问已过期」而给出误导性的 409。
    match state.db.get_run(&run_id) {
        Ok(Some(_)) => {}
        Ok(None) => return error_response(StatusCode::NOT_FOUND, "任务不存在"),
        Err(e) => return server_err(e),
    }
    let sub = crate::engine::ask::Submission {
        cancelled: req.cancelled,
        note: req.note,
        answers: req.answers,
    };
    match state.tools.ask_registry().submit(call_id, &run_id, &sub) {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "ok": true })),
        )
            .into_response(),
        Err(crate::engine::ask::SubmitError::NotFound) => error_response(
            StatusCode::CONFLICT,
            "该提问已结束（可能已被回答、已超时，或服务重启过）；请刷新页面查看最新状态",
        ),
        Err(crate::engine::ask::SubmitError::RunMismatch) => {
            error_response(StatusCode::CONFLICT, "该提问不属于这个任务")
        }
        Err(crate::engine::ask::SubmitError::Rejected(msg)) => bad_request(msg),
    }
}

/// 会话最新任务 + 事件游标（前端挂载/切换会话时恢复订阅：活跃 run 从 since=0 重放重建视图）。
pub(super) async fn session_active_run(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    // 未知会话 404（2026-12 审查 P3）：`latest_run` 对不存在的会话也是 `Ok(None)`，
    // 于是它和「这个会话还没跑过任何任务」在响应里长得一模一样。前端当前从
    // `useSessions()` 的 `active_run` 字段读同一件事，不依赖本端点；把它对齐成与
    // `/messages` / `/todos` / `/git` / `/subagents` 同一口径，才不会让下一个照着它
    // 写新端点的人再长出一份「两个作者」。
    if let Some(resp) = super::respond::assert_session_exists(&state, &id)
        .err()
        .map(|boxed| *boxed)
    {
        return resp;
    }
    match state.db.latest_run(&id) {
        Ok(Some(run)) => {
            // 同 `run_status`：读失败不得压成 0——0 的含义是「还没有事件」，会骗前端从头重放。
            let max_seq = match state.db.run_event_max_seq(&run.id) {
                Ok(v) => v,
                Err(e) => return server_err(e),
            };
            Json(serde_json::json!({ "run": run, "max_seq": max_seq })).into_response()
        }
        Ok(None) => Json(serde_json::json!({ "run": null, "max_seq": 0 })).into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话工作区的 **git 读数**（`GET /api/sessions/:id/git`）。
///
/// 为什么按会话定位而不是按 cwd 传参：右栏只需要「当前会话的那个工作区」，
/// 而按 cwd 传参会让前端自己拼服务器路径（拼错不报错，只是永远显示「不是仓库」）。
///
/// 载荷由 [`crate::workspace::git::report`] 唯一构造（含 `ok:false` 的四种失败形态）。
/// 本函数只负责把会话解析成 cwd——两种「解析不出来」必须分开：
/// 会话不存在 → **404**（客户端拿的是失效 id）；DB 故障 → **500**。
pub(super) async fn session_git(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let cwd = match state.db.get_session(&id) {
        Ok(Some(s)) => s.cwd,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    Json(crate::workspace::git::report(&cwd).await).into_response()
}

/// 会话**当前待办清单**（`GET /api/sessions/:id/todos`）。
///
/// 三种结果形状必须分开（前端据此决定显示什么，而不是猜）：
/// - `{ok:true, todos:null}`：这个会话还没建过清单（**事实**，不是故障）；
/// - `{ok:true, todos:{…}}`：`payload` 就是 `todo::execute` 的 JSON 原文；
/// - 会话不存在 → 404；DB 故障 → 500。
///
/// `stale` 标记：清单由某次 run 写下，而那次 run 已经不是会话的活跃 run 时，
/// 右栏要能说「上次任务的清单」而不是假装它是当前的。判据与
/// `useActiveRunId` 同源（`runs.status ∈ pending/running`），只是这一侧读库。
pub(super) async fn session_todos(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let row = match state.db.session_todos(&id) {
        Ok(r) => r,
        Err(e) => return server_err(e),
    };
    // 会话本身必须存在：一个已删会话的残留行不该被当成「这个会话的清单」。
    if let Err(resp) = super::respond::assert_session_exists(&state, &id) {
        return *resp;
    }
    let Some(row) = row else {
        return Json(serde_json::json!({ "ok": true, "todos": serde_json::Value::Null }))
            .into_response();
    };
    // `payload` 是 `todo::execute` 的输出原文；解析失败如实报错（不猜、不塌成空清单）。
    let payload: serde_json::Value = match serde_json::from_str(&row.payload) {
        Ok(v) => v,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("待办清单内容损坏，无法解析：{e}"),
            )
        }
    };
    // 读失败不得冒充「没有这次 run」（2026-11-24）：本函数上方两处读（清单 / 会话）
    // 都已把 `Err` 分流到 `server_err`，只有这一处把读库故障塌进 `active:false`。
    // 后果是界面显示「这份清单是上一次任务留下的」，而真相可能是当前任务正按它推进——
    // 与 `.coder/memory/代码质量基线.md`「默认值不得冒充事实」直接冲突。
    let run_status = match state.db.get_run(&row.run_id) {
        Ok(Some(r)) => Some(r.status),
        // 那次 run 已被删（例如会话被截断）：那是「没有」，`active:false` 是正确读数。
        Ok(None) => None,
        Err(e) => return server_err(e),
    };
    let active = matches!(run_status.as_deref(), Some("pending") | Some("running"));
    Json(serde_json::json!({
        "ok": true,
        "todos": payload,
        "run_id": row.run_id,
        "updated_at": row.updated_at,
        // `active=true` = 写这份清单的那次任务还在跑；
        // `false` = 那是**上一次任务**留下的清单（界面要说清楚，否则用户会以为
        // 当前任务正按这份清单推进）。
        "active": active,
        // 那次 run 的行已经不在了（被回收 / 会话很老）：状态未知，不能当成 active，
        // 也不能当成「上次任务」——单独报出来，界面显示为「来源任务已不可查」。
        "run_exists": run_status.is_some(),
    }))
    .into_response()
}

/// 会话派出的子代理清单（`GET /api/sessions/:id/subagents`）。
///
/// 载荷**全部由服务端算**（[`crate::engine::subagent::list`]）：状态取 `runs.status`、标题取
/// `sessions.title`、结论取子会话最后一条 assistant 正文。前端只做投影——浏览器自己拼
/// 状态就会出现「界面说在跑、库里已经结束」的分叉，而两边都返回成功、都不报错
/// （`.coder/rules/服务器权威.md`）。
///
/// 失败分档与会话级读数同口径：会话不存在 → 404；DB 故障 → 500。
pub(super) async fn session_subagents(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(resp) = super::respond::assert_session_exists(&state, &id) {
        return *resp;
    }
    match crate::engine::subagent::list(&state, &id) {
        Ok(v) => Json(v).into_response(),
        Err(e) => server_err(e),
    }
}
