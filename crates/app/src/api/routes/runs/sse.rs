//! 任务事件流（SSE）：先订阅再重放、快照帧、可重连错误与终态收尾（从 `runs.rs` 切出）。
//!
//! 为什么单独一个文件：本文件回答「一条事件流怎么走」——DB 重放 → 实时广播 → 终态补发，
//! 每一步的语句顺序本身就是判据（订阅必须早于重放、读失败不得复述成终态）；
//! 而 `runs.rs` 的主体是任务的提交 / 排队 / 取消 / 读数这些**短请求**端点。
//!
//! 搬出来**语义一行未改**：段序、判据、文案全部照搬（只把 `pub(super)` 换成同层级的
//! `pub(in crate::api::routes)`，好让父模块把名字转出去）。

use super::{is_terminal_status, RunEventsQuery};
use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use std::convert::Infallible;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

use crate::contracts::event::{stream_error_payload, stream_retryable_error_payload, ChatEvent};
use crate::platform::state::SharedState;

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
pub(in crate::api::routes) async fn run_events(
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
                if live.is_some() {
                    // **迟到订阅必须立刻按 last 回 DB 补齐一次**：广播只投递订阅之后的项，
                    // 首次重放结束到这一刻之间产生的事件既不在重放里、也不在广播里；
                    // 订阅已建立后再补，后续新事件都会进广播（重复帧由 seq<=last 去重）。
                    if !catch_up_from_db(&state, &run_id, &tx, &mut last).await {
                        return;
                    }
                }
            }
            if let Some(br) = live.as_mut() {
                loop {
                    let recv = tokio::select! {
                        biased;
                        // 客户端断开（刷新/关页）后必须退出后台 task，否则静默等待中的
                        // run 会让它一直挂在这里（以及 live=None 时每 300ms 轮询 DB）。
                        _ = tx.closed() => return,
                        r = br.recv() => r,
                    };
                    match recv {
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
                            if !catch_up_from_db(&state, &run_id, &tx, &mut last).await {
                                return;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break, // 任务 finish：正常收尾
                    }
                }
            }
            let before_poll = last;
            match poll_once(&state, &run_id, &tx, &mut last).await {
                Poll::Continue => {}
                Poll::Terminal => {
                    // 与初始重放相同：任务可能在本轮轮询期间完成并清理事件，
                    // 必须发送显式终态而不是空 EOF。
                    // 但如果本轮 poll_once 已经补出了终态 outcome 摘要（last 前进过），
                    // 再合成一条就是重复终态帧 + 前端重复 refetch。
                    if last == before_poll {
                        let payload = terminal_event_payload(&state, &run_id, last);
                        let _ = tx.send((None, payload)).await;
                    }
                    return;
                }
                Poll::ReadFailed => return,
                Poll::Closed => return,
            }
            tokio::select! {
                biased;
                _ = tx.closed() => return,
                _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
            }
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
pub(in crate::api::routes) enum SseEnd {
    /// run 已终态或查无此 run：收尾。
    Terminal,
    /// run 仍在跑：继续轮询。
    Active,
    /// 读库失败：发可重连错误并结束本条流（客户端会重连）。
    ReadFailed,
}

/// 实时段「无活跃 entry」时的单次轮询结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::api::routes) enum Poll {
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
/// 从 DB 补齐 `last` 之后的事件并推进游标；成功返回 `true`，读库失败/客户端断开返回 `false`。
///
/// 两处调用：广播 `Lagged`，以及**迟到订阅**（首次重放时 run 尚未在 manager 里，之后
/// 才订阅上：广播只投递订阅后的项，订阅前产生的必须在订阅后立刻从 DB 补一次）。
async fn catch_up_from_db(
    state: &SharedState,
    run_id: &str,
    tx: &tokio::sync::mpsc::Sender<(Option<i64>, String)>,
    last: &mut i64,
) -> bool {
    match state.db.list_run_events(run_id, *last) {
        Ok(events) => {
            for e in events {
                if tx.send((Some(e.id), e.payload)).await.is_err() {
                    return false;
                }
                *last = e.id;
            }
            true
        }
        Err(e) => {
            tracing::error!(run = %run_id, "SSE 补事件时读库失败: {e:#}");
            send_retryable_error(tx, "读取事件失败（服务端临时故障），客户端将自动重连").await;
            false
        }
    }
}

/// **两步任何一步读库失败都必须立即结束本条流**（发可重连错误帧），不能落到下面的
/// 终态判定继续循环。理由是 DB 故障是瞬时的：补事件失败、紧接着判终态却成功读到
/// `Active`，旧实现就会带着一个没跟上的 `last` 每 300ms 全量重放一遍——客户端看到
/// 的 seq 全 `<= last`，一条都收不到，连接与后台 task 永久挂着（与「读失败当终态」
/// 之前修的无限占用同一种形态）。抽出本函数是为了让这条判据能被用例直接驱动。
pub(in crate::api::routes) async fn poll_once(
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

pub(in crate::api::routes) fn sse_end_state(state: &SharedState, run_id: &str) -> SseEnd {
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
pub(in crate::api::routes) fn terminal_event_payload(
    state: &SharedState,
    run_id: &str,
    seq: i64,
) -> String {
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
