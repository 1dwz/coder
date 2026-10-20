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

use crate::agent;

use crate::state::SharedState;

use super::{bad_request, error_response, server_err, session_not_found, validate_input};

use axum::http::StatusCode;

/// 终态 run 的**唯一判据**：`retry_run` / `run_status` / SSE 侧 `is_terminal` / `undo_run`
/// 四处共用。此前四处各写一份字面量列表，新增一个终态名就要改四处，漏一处即静默分叉
/// （「能重试但不能撤销」这类不一致从代码上无从看出）。
fn is_terminal_status(status: &str) -> bool {
    matches!(status, "done" | "error" | "cancelled" | "interrupted")
}

#[derive(Deserialize)]
pub(super) struct InputReq {
    /// 补入消息正文
    pub(super) content: String,
    /// 可选图片（同 `/api/chat`）
    #[serde(default)]
    pub(super) images: Vec<crate::llm::ImagePart>,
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
        Err(e) if e.is::<crate::db::InputFull>() => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
pub(super) struct QueueReq {
    pub(super) content: String,
    #[serde(default)]
    pub(super) images: Vec<crate::llm::ImagePart>,
    /// 可选：运行模式（`plan` = 只读）。与 `POST /api/chat` 同口径，
    /// 排队行会把它带到出队时创建的 run —— 否则只读任务出队即升级为全能力。
    #[serde(default)]
    pub(super) mode: Option<String>,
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
    let session = match state.db.get_session(&id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    // 与 `POST /api/chat` 同口径：请求侧严格校验 → 会话级锁定 → 首次提交写锁。
    // 排队行携带的是**本轮真正生效**的模式（而非请求原值），否则「锁定为具名模式的会话」
    // 出队后会被排队行里的空 mode 还原成默认全能力。
    let requested =
        match crate::run_mode::RunMode::parse_requested(&session.cwd, req.mode.as_deref()) {
            Ok(m) => m,
            Err(e) => return error_response(StatusCode::BAD_REQUEST, e),
        };
    let locked = match state.db.session_mode_lock(&id) {
        Ok(Some((true, value))) => Some(value),
        Ok(Some((false, _))) => None,
        Ok(None) => None,
        Err(e) => return server_err(e),
    };
    let resolved = match crate::modes::resolve_with_lock(requested.as_db(), locked) {
        Ok(r) => r,
        Err(e) => return error_response(StatusCode::CONFLICT, e),
    };
    if let Some(value) = &resolved.lock_to {
        if let Err(e) = state.db.lock_session_mode(&id, value.as_deref()) {
            return server_err(e);
        }
    }
    match state.db.enqueue_run(
        &id,
        &req.content,
        images_json.as_deref(),
        resolved.effective.as_deref(),
    ) {
        Ok(q) => {
            // 会话空闲（无活跃任务）时立刻出队执行，避免「排在队列里却没人推动」
            agent::promote_queued_now(&state, &id);
            (StatusCode::ACCEPTED, Json(q)).into_response()
        }
        // 队列满：是**调用方**的问题（且可自行等一会儿重试），必须给出 429 + 可读原因，
        // 而不是落到 server_err 的 500「服务端内部错误」——那会误导用户以为服务坏了。
        Err(e) if e.is::<crate::db::QueueFull>() => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话待执行队列（顺序即执行顺序）。
pub(super) async fn list_queue(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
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
/// 只有 `content`：图片与运行模式（`plan` = 只读）**不接受**在编辑里改动 ——
/// 编辑顺带改模式就是「排队的只读任务在开始前被静默升级为全能力」的入口，
/// 想要别的模式请撤销后重新排队（见 [`update_queue`] 与 `QueuedRun::mode`）。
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
    /// 是否包含子代理子会话的任务（默认 false：它们不是用户提交的任务）。
    /// 与 `include_superseded` 同一宽松口径（`1`/`0`/`yes`/`no` 都认）：
    /// 只认 `true`/`false` 会把 `?include_subagents=1` 整条请求顶成 400。
    #[serde(default, deserialize_with = "super::de_bool_or_int")]
    pub(super) include_subagents: bool,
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
/// 每条 run 另附 `files_touched` / `undoable`（来自 `file_snapshots` 的一次批量统计）：
/// 面板据此回答「这几条历史任务里，哪些真的动过我的文件」。**只给统计不给撤销入口** ——
/// 撤销一条旧任务会把新任务之后的合法编辑一起覆盖掉，那是比不撤销更糟的默认能力。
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
    let runs = match state.db.list_runs(
        q.session_id.as_deref(),
        &statuses,
        !q.include_subagents,
        limit,
    ) {
        Ok(r) => r,
        Err(e) => return server_err(e),
    };
    // 一次批量统计给整页贴「改过 N 个文件」角标（不做逐条 run 各查一次的 N+1）。
    // 查失败一律 500，**不许**塌成「没有角标」：0 会被界面当成「这条任务没动过文件」
    // 这样的事实陈述，那正是「把故障伪装成健康」。
    let ids: Vec<String> = runs.iter().map(|r| r.id.clone()).collect();
    let counts = match state.db.file_change_counts(&ids) {
        Ok(m) => m,
        Err(e) => return server_err(e),
    };
    let dtos: Vec<serde_json::Value> = runs
        .iter()
        .map(|r| {
            let mut v = serde_json::to_value(r).unwrap_or(serde_json::Value::Null);
            // 未出现在 counts 里 = 该任务没有任何改动登记（写类工具之外的纯对话任务）。
            let (total, undoable) = counts.get(&r.id).copied().unwrap_or((0, false));
            if let Some(o) = v.as_object_mut() {
                o.insert("files_touched".into(), serde_json::json!(total));
                o.insert("undoable".into(), serde_json::json!(undoable));
            }
            v
        })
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
    let new_run = match state.db.create_run_if_idle(
        &old.session_id,
        &old.user_content,
        old.mode.as_deref(),
        old.images.as_deref(),
    ) {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({"error": e.to_string()})),
            )
                .into_response()
        }
    };
    agent::spawn_run(state.clone(), new_run.id.clone(), true);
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
            let seq = state.db.run_event_max_seq(&run_id).unwrap_or(0);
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
            let payload = stream_error_payload("查询任务失败");
            let stream = tokio_stream::once(Ok::<_, Infallible>(SseEvent::default().data(payload)));
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<(Option<i64>, String)>(128);
    tokio::spawn(async move {
        let mut last = since;
        let is_terminal = |state: &SharedState| -> bool {
            state
                .db
                .get_run(&run_id)
                .ok()
                .flatten()
                .is_some_and(|r| is_terminal_status(&r.status))
        };

        // ① DB 重放（起点之后全部历史，无容量问题）
        match state.db.list_run_events(&run_id, since) {
            Ok(events) => {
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
                // 该兜底错误事件没有真实 seq（id 传 None → 不写 SSE id 字段，保持原行为）
                let _ = tx.send((None, stream_error_payload("读取事件失败"))).await;
                return;
            }
        }
        if is_terminal(&state) {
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

        // ② 实时段：广播优先，异动回 DB 补齐
        loop {
            if let Some(mut br) = state.runs.subscribe(&run_id) {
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
            // 无活跃 entry（任务尚未开始 / 已结束）：轮询 DB 兜底
            if let Ok(events) = state.db.list_run_events(&run_id, last) {
                for e in events {
                    if tx.send((Some(e.id), e.payload)).await.is_err() {
                        return;
                    }
                    last = e.id;
                }
            }
            if is_terminal(&state) {
                // 与初始重放相同：任务可能在本轮轮询期间完成并清理事件，
                // 必须发送显式终态而不是空 EOF。
                let payload = terminal_event_payload(&state, &run_id, last);
                let _ = tx.send((None, payload)).await;
                return;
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
/// 压成同一个 `None`，于是两者都落到 `terminal_payload_json` 的默认分支、显示「任务已结束」。
/// 对用户而言这是**编造的事实**：真实成因是服务端读不到库，重连/重试可能就好了，
/// 而不是「任务确实结束了」。同文件里 `list_run_events` 失败会显式发「读取事件失败」，
/// 同一函数内两套口径必须统一。
pub(super) fn terminal_event_payload(state: &SharedState, run_id: &str, seq: i64) -> String {
    match state.db.get_run(run_id) {
        // 读到了：如实反映该 run 的终态（done / cancelled / interrupted / error）
        Ok(Some(run)) => terminal_payload_json(&run.status, run.error.as_deref(), seq).to_string(),
        // 查无此 run：仍是终态事件（否则 SSE 空 EOF 会导致前端反复重连），但文案如实说明
        Ok(None) => terminal_payload_json("error", Some("任务不存在"), seq).to_string(),
        // 读库失败：**服务端故障**，不是任务本身的结果，不得复述成「任务已结束」
        Err(e) => {
            tracing::error!(run = %run_id, "合成终态事件时读取任务失败: {e:#}");
            terminal_payload_json("error", Some("读取任务失败（服务端故障，可重试）"), seq)
                .to_string()
        }
    }
}

/// 终态事件的 JSON 构造（纯函数，供 SSE 合成与测试共用）。
///
/// `seq` 为 0 或负数时**不写** `seq` 字段：调用方以 `(None, payload)` 发送时
/// 本就不写 SSE 的 `id:`，避免 payload 里出现与 SSE id 不一致的 seq。
/// 构造「流的自终止错误事件」payload（run 不存在 / 查询失败 / 重放失败三处共用）。
///
/// **必须带 `terminal:true`**：这三条事件发出后服务端随即结束该 SSE 流，语义上就是终态。
/// 而前端 `subscribeRun` 的收尾判据是
/// `type === 'done' || type === 'cancelled' || terminal === true`
/// （见 `frontend/src/api.js`）——**单看 `type === 'error'` 不终止**。
/// 因此若不带 `terminal`，浏览器 EventSource 会把「服务端正常关闭」当作可重连断线，
/// 反复重订阅同一条不存在的 run，前端则持续显示「Agent 执行中」并保留停止按钮，
/// 直到 15 秒心跳兜底才恢复。这正是契约要求的字段（见 `routes/tests.rs` 的终态契约测试）。
///
/// `seq` 恒为 0 且调用方不写 SSE `id` 字段（这些事件没有真实事件行 id），保持旧行为。
pub(crate) fn stream_error_payload(message: &str) -> String {
    serde_json::json!({
        "seq": 0,
        "type": "error",
        "terminal": true,
        "status": "error",
        "message": message,
    })
    .to_string()
}

pub(crate) fn terminal_payload_json(
    status: &str,
    error: Option<&str>,
    seq: i64,
) -> serde_json::Value {
    let event_type = match status {
        "done" => "done",
        "cancelled" => "cancelled",
        // 中断在事件协议层用 `error` 承载（前端只认 done/cancelled/terminal），
        // 但正文必须说明「中断」而非笼统的「任务已结束」。
        _ => "error",
    };
    let message = match (status, error) {
        // done / cancelled 无需文案
        ("done", _) | ("cancelled", _) => String::new(),
        ("interrupted", Some(e)) if !e.trim().is_empty() => format!("任务已中断：{e}"),
        ("interrupted", _) => {
            "任务已中断（可能因进程重启或长时间无进展被回收）；可重新发送该消息继续".into()
        }
        (_, Some(e)) if !e.trim().is_empty() => e.to_string(),
        _ => "任务已结束".into(),
    };
    let mut v = serde_json::json!({
        "type": event_type,
        // 稳定的「摘要」标记：`type` 承载前端终态语义（done/error/cancelled）会变，
        // 而清理逻辑需要一条与 status 无关、恒定可识别的字段来区分「摘要」与「重型流式事件」。
        // 不用 `type` 做判据：它每终态不同，写在 SQL 里要枚举四种值，易漂移。
        "outcome": true,
        "terminal": true,
        // 补充结构化 status：前端据此把「中断」与「失败」区分展示，无需解析文案
        "status": status,
        "message": message,
    });
    if seq > 0 {
        v["seq"] = serde_json::Value::from(seq);
    }
    v
}

/// 取消任务（协作式：信号 → agent 在当前工具执行完成后、下轮边界停止）。幂等。
pub(super) async fn cancel_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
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
    pub(super) answers: Vec<crate::ask::AnswerReq>,
}

/// 提交对 `ask_user_question` 的回答（`POST /api/runs/:id/answer`）。
///
/// 这是**唤醒一个正在阻塞的工具调用**的唯一入口：`ask_user_question` 挂起在提问注册表
/// 上（见 `crate::ask`），本端点把载荷投给那个等待端；工具随即返回，回答以工具结果的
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
    let sub = crate::ask::Submission {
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
        Err(crate::ask::SubmitError::NotFound) => error_response(
            StatusCode::CONFLICT,
            "该提问已结束（可能已被回答、已超时，或服务重启过）；请刷新页面查看最新状态",
        ),
        Err(crate::ask::SubmitError::RunMismatch) => {
            error_response(StatusCode::CONFLICT, "该提问不属于这个任务")
        }
        Err(crate::ask::SubmitError::Rejected(msg)) => bad_request(msg),
    }
}

/// 会话最新任务 + 事件游标（前端挂载/切换会话时恢复订阅：活跃 run 从 since=0 重放重建视图）。
pub(super) async fn session_active_run(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.latest_run(&id) {
        Ok(Some(run)) => {
            let max_seq = state.db.run_event_max_seq(&run.id).unwrap_or(0);
            Json(serde_json::json!({ "run": run, "max_seq": max_seq })).into_response()
        }
        Ok(None) => Json(serde_json::json!({ "run": null, "max_seq": 0 })).into_response(),
        Err(e) => server_err(e),
    }
}

/// 本任务改过哪些文件（`GET /api/runs/:id/changes`）。
///
/// 为什么需要独立端点：`write_file` / `edit_file` 的参数与结果已在事件流与消息里，
/// 但「这个任务一共动了哪些文件、能不能撤销」要按**任务**聚合才看得懂——
/// 撤销按钮的可点性、以及「有几处改动撤销不回来」的提示都来自这里。
///
/// 返回 `{ run_id, changes: [...], undoable }`。`undoable=false` 表示没有任何可恢复项
/// （没改过文件，或全都因超限/失败没镜像成）——前端据此不显示按钮，而不是显示一个
/// 点了什么也不会发生的按钮。
pub(super) async fn run_changes(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    let changes = match state.db.list_file_snapshots(&run_id) {
        Ok(c) => c,
        Err(e) => return server_err(e),
    };
    changes_payload(run_id, changes).await
}

/// 会话里「最近一次动过文件、且已经结束」的任务的改动清单
/// （`GET /api/sessions/:id/last-changes`）。
///
/// 存在的理由：撤销入口原先只在**任务结束的那一刻**出现（前端 `handleRunEnd` 才去查
/// changes）。刷新、切走再回来就再也看不到，而那恰恰是最需要它的时刻——人往往是
/// 过了一阵才想起「刚才那次改动我不想要」。本端点让入口能跨刷新恢复。
///
/// 载荷与 `run_changes` **逐字同形**（含空清单时的 `run_id: null` / `undoable: false`），
/// 否则前端要维护两份判据，早晚分叉。
pub(super) async fn session_last_changes(
    State(state): State<SharedState>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    let run_id = match state.db.latest_snapshot_run_in_session(&session_id) {
        Ok(Some(id)) => id,
        Ok(None) => return changes_payload(String::new(), Vec::new()).await,
        Err(e) => return server_err(e),
    };
    let changes = match state.db.list_file_snapshots(&run_id) {
        Ok(c) => c,
        Err(e) => return server_err(e),
    };
    changes_payload(run_id, changes).await
}

/// `GET /changes` 的一行：登记行原样 + `will_change`。
///
/// 用 `flatten` 而不是 `serde_json::to_value` 再塞字段：后者要把序列化失败折叠成
/// `Value::Null`，等于让一行改动清单静默变成 `null` 交给前端。
#[derive(serde::Serialize)]
struct ChangeRow {
    #[serde(flatten)]
    snapshot: crate::db::FileSnapshot,
    will_change: Option<bool>,
}

/// 改动清单的统一载荷。`undoable` 只认「当初真的镜像成了」的两种 kind——
/// 全都没镜像成时应回答「不能撤」，而不是给前端一个按下去什么都没发生的按钮。
async fn changes_payload(run_id: String, changes: Vec<crate::db::FileSnapshot>) -> Response {
    let undoable = changes
        .iter()
        .any(|c| crate::snapshots::is_recoverable(&c.kind));
    // `will_change` 要碰磁盘（必要时逐字节比镜像与目标），而本端点在**每次打开会话**时
    // 都会被调用（撤销入口靠它恢复）。直接在 async 处理器里读会占住 tokio worker，
    // 单文件上限 8 MB × 每任务几十条就是几百毫秒的同步 IO —— 交给 spawn_blocking。
    let rows = tokio::task::spawn_blocking(move || {
        changes
            .into_iter()
            .map(|c| ChangeRow {
                will_change: crate::snapshots::will_change(&c),
                snapshot: c,
            })
            .collect::<Vec<_>>()
    })
    .await;
    let rows = match rows {
        // 比对任务没跑成（阻塞池 shut down / panic）：如实 500。
        // 塌成空清单会被前端读成「这条任务没动过文件」，那是把故障伪装成健康。
        Ok(v) => v,
        Err(e) => return server_err(anyhow::Error::from(e)),
    };
    Json(serde_json::json!({
        "run_id": if run_id.is_empty() { serde_json::Value::Null } else { serde_json::Value::from(run_id) },
        "changes": rows,
        "undoable": undoable,
    }))
    .into_response()
}

/// 撤销请求体：`paths` 省略或为 `null` = 撤销该任务的全部改动（旧行为，逐字不变）。
#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct UndoReq {
    #[serde(default)]
    paths: Option<Vec<String>>,
}

/// 撤销本任务的文件改动（`POST /api/runs/:id/undo`）。
///
/// 只对**终态**任务开放：任务还在跑时撤销，等于和正在写入的进程抢同一个文件，
/// 撤完它又写回去，结果不可预测（也与界面上「撤销=回到任务开始前的状态」这句话矛盾）。
///
/// 可选体 `{"paths": [...]}`：只撤销点选的那些文件，其余登记**留着**（之后还能再撤）。
/// 界面上「其中 N 个此后又被改过」这句话要能落地，靠的就是这个子集入口——
/// 否则用户只有「全撤（连带吃掉手工编辑）」和「不撤」两个选项。
/// 点选的路径必须是本任务登记过且当初镜像成功的；写错或点了未镜像的行一律 **400**，
/// 因为静默忽略会让人以为「已经撤了」。
///
/// 如实声明的范围（响应里逐条给出，不做整体成功/失败的含糊）：
/// - `restored` 原先存在的文件被恢复；`deleted` 任务新建的文件被删除；
/// - `untouched` 当初因超限/失败没镜像，撤销对它无效；
/// - `errored` 恢复动作本身失败（权限、目标被占用等）。
///
/// 撤销过的登记随即删除，因此重复点击是幂等的空操作（第二次报告 nothing）。
pub(super) async fn undo_run(
    State(state): State<SharedState>,
    AxumPath(run_id): AxumPath<String>,
    body: Option<Json<UndoReq>>,
) -> Response {
    let run = match state.db.get_run(&run_id) {
        Ok(Some(r)) => r,
        Ok(None) => return error_response(StatusCode::NOT_FOUND, "任务不存在"),
        Err(e) => return server_err(e),
    };
    if !is_terminal_status(&run.status) {
        return error_response(
            StatusCode::CONFLICT,
            format!("任务仍在执行中（{}），请先停止再撤销", run.status),
        );
    }
    let req = body.map(|Json(r)| r);
    let selected = match req.and_then(|r| r.paths) {
        None => None,
        Some(list) => {
            let rows = match state.db.list_file_snapshots(&run_id) {
                Ok(r) => r,
                Err(e) => return server_err(e),
            };
            let mut bad_unknown: Vec<String> = Vec::new();
            let mut bad_unmirrored: Vec<String> = Vec::new();
            for p in &list {
                match rows.iter().find(|s| &s.path == p) {
                    None => bad_unknown.push(p.clone()),
                    Some(s) if !crate::snapshots::is_recoverable(&s.kind) => {
                        bad_unmirrored.push(p.clone())
                    }
                    _ => {}
                }
            }
            if !bad_unknown.is_empty() {
                return bad_request(format!(
                    "这些文件不在本任务的改动登记里：{}",
                    bad_unknown.join(", ")
                ));
            }
            if !bad_unmirrored.is_empty() {
                return bad_request(format!(
                    "这些文件当初没镜像成功，撤销对它们无效：{}",
                    bad_unmirrored.join(", ")
                ));
            }
            if list.is_empty() {
                return bad_request(
                    "paths 为空数组时应当省略该字段而不是发空数组（空数组语义不明）",
                );
            }
            Some(list)
        }
    };
    let outcomes = match &selected {
        Some(paths) => crate::snapshots::undo_subset(&state.db, &run_id, Some(paths)),
        None => crate::snapshots::undo(&state.db, &run_id),
    };
    let touched = outcomes
        .iter()
        .any(|o| !matches!(o, crate::snapshots::UndoOutcome::Untouched { .. }));
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "run_id": run_id,
            "results": outcomes,
            // 回显本次作用范围：界面据此说明「撤了全部」还是「只撤了点选的这几个」，
            // 而不是让用户从条数里反推。
            "scope": if selected.is_some() { "selected" } else { "all" },
            // 全 untouched = 什么都没做（该任务的改动当初就没镜像成）
            "did_something": touched,
        })),
    )
        .into_response()
}
