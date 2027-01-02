//! `routes` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被 650 行测试淹没）。

use super::runs::{
    poll_once, terminal_event_payload, AnswerReq, InputReq, Poll, QueueEditReq, QueueReq,
    RunEventsQuery,
};
use super::*;
use crate::contracts::event::{stream_error_payload, stream_retryable_error_payload};
use axum::body::to_bytes;
use axum::extract::FromRequestParts;
use axum::extract::Query;
use axum::http::HeaderMap;
use axum::http::Request;
use tower::ServiceExt as _;

mod bgtask;
mod schedules;
mod session_scope;

/// `GET uri` 并把响应体解析成 JSON，返回 `(状态码, JSON)`（三处端点用例共用）。
///
/// 两份 17~20 行的闭包副本**已经漂移**：一处对解析失败用裸 `unwrap()`，
/// 另一处给出响应体全文。同一类失败在两条用例里给出不同诊断，排查时只会更费劲
/// ——取信息更全的那份（并用既有的 `test_support::json_body`，它本来就是为这件事存在的）。
async fn get_json(app: axum::Router, uri: String) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    (status, crate::test_support::json_body(resp).await)
}

/// **回归护栏（前端卡「执行中」）**：`run 不存在`的自终止错误事件必须带
/// `terminal:true`，否则前端 `subscribeRun` 的终态判据
/// （`type==='done' || type==='cancelled' || terminal===true`）不成立：
/// EventSource 会把「服务端正常关闭」当作可重连断线而反复重订阅，
/// 输入框持续显示「Agent 执行中」并保留停止按钮，直到 15 秒心跳兜底。
///
/// 变异验证：去掉 `stream_error_payload` 里的 `"terminal": true` → 本用例失败。
#[test]
fn 流自终止错误事件带terminal标记() {
    let v: serde_json::Value = serde_json::from_str(&stream_error_payload("任务不存在")).unwrap();
    assert_eq!(v["type"], "error", "协议层仍是 error 类型: {v}");
    assert_eq!(
        v["terminal"], true,
        "必须带 terminal:true，否则前端不收尾、输入框永久显示执行中: {v}"
    );
    assert_eq!(v["status"], "error", "需给出结构化 status 供前端区分: {v}");
    assert_eq!(v["message"], "任务不存在", "必须透传可读原因: {v}");
    assert_eq!(v["seq"], 0, "无真实事件行 id 时 seq 为 0: {v}");
}

/// **回归护栏（假中断）**：DB 读失败是服务端瞬时故障，**不得**标 `terminal`。
///
/// 旧实现把「查询 run 失败 / 重放事件失败 / 轮询时读库失败」也标成 `terminal:true`，
/// 前端按契约收尾后不再重连，界面永远停在「执行失败」——而后端 run 可能还在跑。
/// 现在这类帧带 `retryable:true`、不带 `terminal`，前端保持 `status` 不变并重连。
///
/// 变异验证：把 `stream_retryable_error_payload` 改成带 `terminal:true` → 本用例失败。
#[test]
fn 服务端瞬时读失败事件可重连而不是终态() {
    let v: serde_json::Value =
        serde_json::from_str(&stream_retryable_error_payload("读取事件失败")).unwrap();
    assert_eq!(v["type"], "error", "协议层仍是 error 类型: {v}");
    assert_eq!(v["retryable"], true, "必须标记可重连: {v}");
    assert!(
        v.get("terminal").is_none(),
        "不得带 terminal，否则前端停止重连、把瞬时故障说成任务终态: {v}"
    );
    assert_eq!(v["status"], "error", "需给出结构化 status: {v}");
    assert_eq!(v["message"], "读取事件失败", "必须透传可读原因: {v}");
    assert_eq!(v["seq"], 0, "无真实事件行 id 时 seq 为 0: {v}");
}

/// 回归护栏：新建工作区目录名为 `YYYYMMDD-<六位随机字符>`，且**每次点击都不复用**。
///
/// 旧实现是 `~/.coder/workspace/<YYYY-MM-DD>/<HH-MM-SS>` 两级目录（同日聚合），
/// 更早还是单级 `%Y-%m-%d` 且同日复用 —— 二者都会让同一天的多会话挤进一个工作区。
/// 反向对照：把 `new_workspace` 的 stem 改回时间戳（或去掉随机后缀）→ 本用例红。
#[test]
fn 新建工作区目录名为日期加六位随机字符() {
    let base = std::env::temp_dir().join(format!("coder-ws-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let day = chrono::Local::now().format("%Y%m%d").to_string();
    assert_eq!(day.len(), 8, "日期段必须是紧凑 YYYYMMDD: {day}");

    let mut seen = std::collections::HashSet::new();
    for _ in 0..64 {
        let s = workspace_suffix();
        assert_eq!(s.len(), 6, "随机后缀必须 6 位: {s}");
        assert!(
            s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            "只允许 a-z0-9（Windows 目录名安全）: {s}"
        );
        // 目录名 = 日期段 + 短横线 + 随机段；同一秒内不得靠时间戳区分
        let dir = next_available_dir(&base, &format!("{day}-{s}"));
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        // 目录名就是「日期段-随机段」，不接受任何额外前缀/层级（单级目录）
        assert_eq!(name, format!("{day}-{s}"), "{name}");
        seen.insert(name);
    }
    assert!(
        seen.len() > 1,
        "64 次生成必须出现不同目录名（0 熵 = 每次都撞名）: {seen:?}"
    );

    let _ = std::fs::remove_dir_all(&base);
}

/// 回归护栏：同一天内重复「新建工作区」不得复用同一目录；同一取自同一名字时
/// 第二次必须追加序号得到独立目录。
#[test]
fn 新建工作区同秒撞名时追加序号() {
    let base = std::env::temp_dir().join(format!("coder-ws-avail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let stem = "20261010-abc123";
    let first = next_available_dir(&base, stem);
    std::fs::create_dir_all(&first).unwrap();
    assert!(first.ends_with(stem), "{}", first.display());
    let second = next_available_dir(&base, stem);
    assert!(
        second.ends_with("20261010-abc123-2"),
        "{}",
        second.display()
    );
    let _ = std::fs::remove_dir_all(&base);
}

/// 回归护栏：终态合成事件必须**如实区分** done / cancelled / interrupted / error。
///
/// 旧实现在两处重复硬编码 `_ => "error"` + `message: "任务已结束"`：
/// ① `interrupted` 被退化成普通 error，且真实 `runs.error` 被丢弃；
/// ② 前端拿不到任何区分依据，只会渲染成 [错误] 或干脆什么都不显 ——
/// 这正是「任务莫名中断、界面上没有任何提示」的直接成因。
#[tokio::test]
async fn 会话token汇总带上当前生效模型的上下文窗口() {
    use axum::body::Body;
    use tower::ServiceExt;

    let (state, dir) = crate::test_support::state("session-tokens-window");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

    // 两个窗口差 5 倍的模型（实测本机配置就是 200k~1000k）
    let models = serde_json::json!([
        { "name": "small", "base_url": "http://x/v1", "api_key": "k", "model": "small-m", "context_window": 200000 },
        { "name": "big",   "base_url": "http://x/v1", "api_key": "k", "model": "big-m",   "context_window": 1000000 },
    ]);
    db.set_setting("llm_models", &models.to_string()).unwrap();
    db.set_setting("llm_active", "small").unwrap();

    let get = |uri: String, st: crate::platform::state::SharedState| async move {
        let app = super::router().with_state(st);
        let req = axum::http::Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // ① 未给会话指定模型 → 取全局默认（small = 200000）
    let v = get(format!("/api/sessions/{sid}/tokens"), state.clone()).await;
    assert_eq!(
        v["context_window"], 200000,
        "无会话级模型时应回落全局默认模型的窗口: {v}"
    );

    // ② 给会话单独指定 big → 窗口必须跟着变（1000000）。
    //    这一条是本题的核心：若实现取全局默认而不按会话解析，
    //    占用率会差 5 倍，而界面看不出任何异常。
    crate::config::session_models::set(&db, &sid, "big").unwrap();
    let v = get(format!("/api/sessions/{sid}/tokens"), state.clone()).await;
    assert_eq!(
        v["context_window"], 1000000,
        "会话级模型决定窗口——取全局默认会让占用率差数倍而界面看不出来: {v}"
    );

    // ③ 不存在的会话必须 404，且**不得 500**（读库故障才是 500）。
    //    这一条曾经写成「也必须给出窗口、不得失败」——那是把「会话没了」与「这个会话
    //    还没用过 token」压成同一个 200 全零读数，底栏于是显示一个看起来正常的
    //    「0 / 400k」。同族 `messages` / `todos` / `goal` / `queue` / `active-run` 都是 404。
    let app = super::router().with_state(state.clone());
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/sessions/__nope__/tokens")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::NOT_FOUND,
        "未知会话的 token 读数必须 404（200 + 全零与「真的没用过」不可区分），且不得 500"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏（轮询段无限占用）**：实时段轮询时，补事件与判终态**任何一步**读库失败，
/// 都必须结束本条流，不能继续循环。
///
/// 缺陷形态：补事件失败（被 `if let Ok` 吞掉）→ 判终态时 DB 已恢复、读到 `Active`
/// → 每 300ms 用没跟上的 `last` 全量重放一遍，客户端按 `seq <= last` 全过滤掉，
/// 连接与后台 task 永久挂着。
///
/// 反向对照：把本文件 `poll_once` 的补事件 `Err` 分支改成「当作空结果继续」→ 本用例红
/// （返回 `Continue`，且没有发出可重连错误帧）。
#[tokio::test]
async fn 轮询补事件失败也必须以可重连错误收尾() {
    let (state, dir) = crate::test_support::state("sse-poll-list-fail");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "跑着", None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Option<i64>, String)>(16);
    let mut last = 0i64;

    // ① 健康库 + 活跃 run：继续轮询
    assert_eq!(
        poll_once(&state, &run.id, &tx, &mut last).await,
        Poll::Continue
    );

    // ② 只毒化事件读取（run 表仍可读）→ 必须收尾，而不是继续空转
    db.lock()
        .unwrap()
        .execute_batch("ALTER TABLE run_events RENAME TO run_events_off")
        .unwrap();
    assert_eq!(
        poll_once(&state, &run.id, &tx, &mut last).await,
        Poll::ReadFailed,
        "补事件读库失败必须结束本条流（否则每次都用旧 last 全量重放、空转）"
    );
    let (_, payload) = rx.try_recv().expect("必须发出可重连错误帧");
    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(v["retryable"], true, "必须是可重连错误: {v}");
    assert!(v.get("terminal").is_none(), "不得伪造终态: {v}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// **token 读数读失败时必须报错，不得把 `current_prompt_tokens` 压成 0。**
///
/// 为什么：前端拿它直接渲染「上下文占用 N / M」。0 的含义是「上下文是空的」，
/// 用户会据此判断「还能塞很多」——而真实情况是读不出来。同一响应里的另两个读数
/// 与同一响应里的 `message_token_totals` 读失败同一口径（`7x24服务器标准`：读不到 ≠ 0）。
///
/// **为什么是静态判据而不是行为用例**（实测踩过）：毒化连接锁后，同一个 match 里的
/// `message_token_totals` **先**失败，整个路由照样返回错误——行为用例于是**假绿**
/// （把 `.unwrap_or(0)` 改回去仍然通过）。要单独毒化第三个查询做不到（同一个连接）。
/// 所以钉源码形状：那个查询必须是 `?`/`Ok(...)` 形态参与 match，而不是就地 `.unwrap_or(0)`。
#[test]
fn token读数读失败不得压成零() {
    let src = include_str!("sessions.rs");
    let pos = src
        .find("let current_prompt =")
        .expect("找不到 `let current_prompt =`（改名后本判据失联）");
    let seg: String = src[pos..].chars().take(200).collect();
    assert!(
        !seg.contains("unwrap_or(0)"),
        "`current_prompt_tokens` 读失败被压成 0——前端会渲染成「上下文是空的」:\n{seg}"
    );
    // 它必须作为 match 的一个臂参与（与合计查询同等对待），而不是被就地降级。
    //
    // 两个读数仍在**同一个 match** 里，谁失败都报错。
    assert!(
        src.contains("(Ok(main), Ok(current_prompt))"),
        "两个读数必须同进 match，谁失败都报错"
    );
}

/// 事件游标 `seq` / `max_seq` 读失败不得压成 0（同 `token读数读失败不得压成零` 同口径）。
///
/// 0 的含义是「这个 run 还没有任何事件」；压成 0 会让前端把已经发生过的事件**从头重放**，
/// 而且把一次读库故障伪装成可信读数（调用方永远发现不了）。
///
/// 为何是静态判据：`run_status` / `session_active_run` 与 `get_run` 共用同一个连接锁，
/// 毒化锁后先失败的是 `get_run`，整个接口照样报错——行为用例会假绿。
///
/// 反向对照：把任一处改回 `run_event_max_seq(&…).unwrap_or(0)` → 本条红。
#[test]
fn 事件游标读失败不得压成零() {
    let src = concat!(include_str!("runs.rs"), "\n", include_str!("runs/sse.rs"));
    assert!(
        !src.contains("run_event_max_seq(&run_id).unwrap_or(0)"),
        "`run_status` 把事件游标读失败压成 0——前端会以为是「还没事件」并从头重放"
    );
    assert!(
        !src.contains("run_event_max_seq(&run.id).unwrap_or(0)"),
        "`session_active_run` 把事件游标读失败压成 0——同上"
    );
}

/// 文件对话框失败不得伪装成「用户取消」。
///
/// `spawn_blocking` 的 `JoinError`（阻塞任务 panic / 被取消）与 `pick_folder()` 返回 `None`
/// （用户真的点了取消）是两回事。旧实现 `.await.ok().flatten()` 把它们压成同一个 `null`，
/// 于是对话框线程 panic 时前端静默当成「用户取消」，永远发现不了（同文件另四处
/// `spawn_blocking` 对 `JoinError` 都单独报错）。
///
/// 反向对照：把 `pick_workspace` 改回 `.await.ok().flatten()` → 本条红。
#[test]
fn 文件夹对话框失败不得伪装成用户取消() {
    let src = include_str!("files.rs");
    let pos = src
        .find("rfd::FileDialog::new()")
        .expect("找不到 `rfd::FileDialog::new()`（改名后本判据失联）");
    let seg: String = src[pos..].chars().take(300).collect();
    assert!(
        !seg.contains(".ok()\n") && !seg.contains(".ok()\r\n"),
        "对话框任务失败被 `.ok()` 吞掉——会伪成「用户取消」且无任何日志:\n{seg}"
    );
}

#[tokio::test]
async fn 终态事件如实反映中断与失败原因() {
    let (state, dir) = crate::test_support::state("term-ev");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();

    // done：terminal，无文案（保持旧行为）
    let r1 = db.create_run(&sid, "t", None).unwrap();
    db.finish_run(&r1.id, "done", None).unwrap();
    let v = parse(&terminal_event_payload(&state, &r1.id, 7));
    assert_eq!(v["type"], "done");
    assert_eq!(v["terminal"], true);
    assert_eq!(v["status"], "done");
    assert_eq!(v["message"], "");
    assert_eq!(v["seq"], 7);

    // interrupted：type 仍为 error（事件协议不变）但 status/message 必须体现「中断」
    let r2 = db.create_run(&sid, "t2", None).unwrap();
    db.finish_run(&r2.id, "interrupted", Some("仅保留于子会话之外的中断"))
        .unwrap();
    let v2 = parse(&terminal_event_payload(&state, &r2.id, 0));
    assert_eq!(v2["type"], "error");
    assert_eq!(v2["status"], "interrupted", "前端靠 status 区分中断");
    assert!(
        v2["message"].as_str().unwrap().contains("中断"),
        "文案必须说明是中断: {v2}"
    );
    assert!(
        v2["message"]
            .as_str()
            .unwrap()
            .contains("仅保留于子会话之外的中断"),
        "必须透传真实原因，不得硬编码「任务已结束」: {v2}"
    );
    assert_ne!(v2["message"], "任务已结束", "不得用模糊文案覆盖真实原因");

    // interrupted 且原因为空：仍有可读兜底（而不是空文案）
    let r3 = db.create_run(&sid, "t3", None).unwrap();
    db.finish_run(&r3.id, "interrupted", None).unwrap();
    let v3 = parse(&terminal_event_payload(&state, &r3.id, 0));
    assert_eq!(v3["status"], "interrupted");
    assert!(
        !v3["message"].as_str().unwrap().is_empty(),
        "无原因时也要有可读说明"
    );

    // error：透传真实失败原因（旧实现丢弃它，只留「任务已结束」）
    let r4 = db.create_run(&sid, "t4", None).unwrap();
    db.finish_run(&r4.id, "error", Some("LLM 调用失话: 401"))
        .unwrap();
    let v4 = parse(&terminal_event_payload(&state, &r4.id, 0));
    assert_eq!(v4["type"], "error");
    assert_eq!(v4["status"], "error");
    assert!(
        v4["message"].as_str().unwrap().contains("401"),
        "必须带上真实失败原因: {v4}"
    );

    // cancelled：terminal，无文案
    let r5 = db.create_run(&sid, "t5", None).unwrap();
    db.finish_run(&r5.id, "cancelled", None).unwrap();
    let v5 = parse(&terminal_event_payload(&state, &r5.id, 0));
    assert_eq!(v5["type"], "cancelled");
    assert_eq!(v5["message"], "");

    let _ = std::fs::remove_dir_all(&dir);
}

/// **读 run 失败 / run 不存在，都不能被复述成「任务已结束」。**
///
/// 缺陷（2026-10-21 实测）：旧实现是 `state.db.get_run(run_id).ok().flatten()`，把
/// `Err`（服务端读库故障）与 `Ok(None)`（查无此 run）压成同一个 `None`，两者都落到
/// `terminal_payload_json` 的默认分支、显示「任务已结束」。对用户这是**编造的事实**：
/// 真实成因可能是服务端读不到库，重连/重试就好，而不是「任务确实结束了」。
///
/// 三条分支必须各自可辨：
/// - 读到 run → 如实反映其终态（由上面那条 `终态事件如实反映中断与失败原因` 覆盖）；
/// - 查无此 run → 说明「任务不存在」；
/// - 读库失败 → 说明读取失败（服务端故障），并且**记 error 日志**。
///
/// 故障注入：毒化 `Db` 的 `Mutex`。这是 `Db::lock` 里唯一可稳定制造的故障路径
/// （不需要真坏库）；注入后**凡是走 `lock()` 的调用都必 Err**，所以必须先做完
/// 一切正常路径的准备工作再注入。
#[test]
fn 终态事件不得把读库失败或查无此run复述成任务已结束() {
    let (state, dir) = crate::test_support::state("term-ev-dbfail");
    let db = state.db.clone();

    // ① 查无此 run（DB 正常）：必须说「任务不存在」，不得说「任务已结束」
    let v = serde_json::from_str::<serde_json::Value>(&terminal_event_payload(
        &state,
        "no-such-run-id",
        0,
    ))
    .unwrap();
    assert_eq!(v["terminal"], true, "仍必须是终态事件: {v}");
    let msg = v["message"].as_str().unwrap_or("");
    assert_eq!(msg, "任务不存在", "查无此 run 应如实说明: {v}");

    // ② 毒化连接锁 → 之后任何 lock() 都返回 Err
    let conn = db.conn.clone();
    let _ = std::thread::spawn(move || {
        let _g = conn.lock().unwrap();
        panic!("毒化数据库连接锁（测试注入，用于制造读库失败）");
    })
    .join();

    // 前置自检：故障注入真的生效了，否则下面的断言只能证明「一切正常」
    assert!(
        db.get_run("any").is_err(),
        "故障注入未生效：get_run 仍然成功，本条用例不成立"
    );

    // ③ 读库失败：文案必须指向「读取失败」，且不得是「任务已结束」
    let v2 =
        serde_json::from_str::<serde_json::Value>(&terminal_event_payload(&state, "any-run", 0))
            .unwrap();
    assert_eq!(v2["terminal"], true, "终态语义不变: {v2}");
    let msg2 = v2["message"].as_str().unwrap_or("");
    assert_ne!(msg2, "任务已结束", "读库失败不得复述成任务已结束: {v2}");
    assert!(
        msg2.contains("读取") && msg2.contains("失败"),
        "文案必须指向「读取失败」这个真实成因: {v2}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：SSE 三态判据必须把「读库失败」与「终态」分开。
///
/// 旧判据 `get_run(..).ok().flatten().is_some_and(is_terminal)` 把三种处境压成同一个
/// `false`，轮询循环永不退出；后来改成「读失败也当终态」解决了空转，却让前端把服务端
/// 瞬时故障当成任务终态、停止重连（假中断）。现在三态：
/// ① 还在跑 → `Active`（继续轮询）② 查无此 run → `Terminal` ③ 读不到库 → `ReadFailed`
/// （发可重连错误，结束本条流；客户端会退避重连）。
///
/// 反向对照：把 `sse_end_state` 的 `Err` 分支改回 `Terminal` → 第 ③ 条断言红。
#[tokio::test]
async fn 读库失败时SSE发可重连错误而不是伪造终态() {
    let (state, dir) = crate::test_support::state("sse-db-fail");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "跑着", None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();

    // ① 健康库 + 活跃 run：继续轮询
    assert_eq!(
        runs::sse_end_state(&state, &run.id),
        runs::SseEnd::Active,
        "活跃 run 不得被当成终态：那会让正在跑的任务 SSE 立即断开"
    );
    // ② 健康库 + 查无此 run：收尾（无从推进）
    assert_eq!(
        runs::sse_end_state(&state, "no-such-run"),
        runs::SseEnd::Terminal,
        "查无此 run 应收尾，否则同样空转"
    );

    // ③ 毒化连接锁 → 读库恒失败
    let conn = db.conn.clone();
    let _ = std::thread::spawn(move || {
        let _g = conn.lock().unwrap();
        panic!("毒化数据库连接锁（测试注入，用于制造读库失败）");
    })
    .join();
    assert!(db.get_run(&run.id).is_err(), "故障注入未生效：读库仍成功");
    assert_eq!(
        runs::sse_end_state(&state, &run.id),
        runs::SseEnd::ReadFailed,
        "读库失败必须发可重连错误，而不是伪造任务终态"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：`outcome` 摘要必须能作为**合法终态事件**被重放。
///
/// 这是 `db::finish_run` 不再整表删事件的前提：前端 `subscribeRun` 只认
/// `type==='done' | 'cancelled' | terminal===true`。若摘要写成 `type="outcome"`
/// 而不带 `terminal:true`，重放到它的客户端就会卡住不收尾（事件流不结束）。
#[tokio::test]
async fn 终态摘要可作为合法终态事件重放() {
    let (state, dir) = crate::test_support::state("term-replay");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "任务", None).unwrap();
    // 模拟执行中产生的重型事件 + 终态
    db.append_run_event(
        &run.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"hi"}}"#,
    )
    .unwrap();
    db.finish_run(&run.id, "interrupted", Some("进程重启回收"))
        .unwrap();

    // 从 since=0 订阅：必须收到那条摘要，且它本身就是一个终态事件
    let resp = runs::run_events(
        State(state.clone()),
        AxumPath(run.id.clone()),
        HeaderMap::new(),
        AxumQuery(RunEventsQuery { since: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let raw = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("\"terminal\":true"), "应重放终态事件: {text}");
    assert!(
        text.contains("\"status\":\"interrupted\""),
        "应如实带中断状态: {text}"
    );
    assert!(text.contains("中断"), "中断文案应透传: {text}");
    // 重型事件不得泄漏回来（它已被终态清理）
    assert!(
        !text.contains("\"text\":\"hi\""),
        "重型流式事件应在终态被清理，不得重放: {text}"
    );

    // since 已越过摘要（客户端已消费过）→ 仍必须补发终态，不得以空 EOF 结束
    let seq = db.run_event_max_seq(&run.id).unwrap();
    let resp2 = runs::run_events(
        State(state),
        AxumPath(run.id.clone()),
        HeaderMap::new(),
        AxumQuery(RunEventsQuery { since: Some(seq) }),
    )
    .await;
    let raw2 = to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let text2 = String::from_utf8_lossy(&raw2);
    assert!(
        text2.contains("\"terminal\":true"),
        "起点越过摘要时必须补发终态，否则前端永远收不到 onEnd: {text2}"
    );
    assert!(text2.contains("\"status\":\"interrupted\""));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 读一帧 SSE（活跃 run 的流不会自行结束，只能逐帧取，不能 `to_bytes` 到底）。
async fn read_sse_frame(body: &mut axum::body::Body) -> String {
    use http_body::Body as _;
    use std::pin::Pin;
    let frame = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        std::future::poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx)),
    )
    .await
    .expect("等待 SSE 帧超时（活跃 run 不应自行收尾）")
    .expect("SSE 流提前结束")
    .expect("SSE 帧错误");
    let data = frame.into_data().expect("应是 data 帧");
    String::from_utf8_lossy(&data).into_owned()
}

/// 订阅起点快照：`since=0` 的第一帧必须是 `blocks_persisted`，且**先于任何重放帧**。
///
/// 守的失败模式（2026-12-08 操作者报「瞬间渲染出一大堆等待的命令 又瞬间消失」）：
/// 重放按事件日志顺序先发 `block_start`、后发对应的 `block_persisted`，而前端逐帧
/// 归约、边收边渲染。于是**早已落库**的历史工具块会先以「运行中」卡片出现，等声明
/// 到达才被摘掉——运行中的会话切回 / F5 时整屏闪一下。快照必须排在所有重放帧之前，
/// 前端才能从第一帧起就把它们判为历史（内容由 `/messages` 的历史行承载）。
///
/// 反向对照：删掉 `if since == 0 { … persisted_snapshot_payload … }` 那段 / 把它移到
/// 重放循环之后 → 第一条断言红（首帧变成 `block_start`）。
#[tokio::test]
async fn 订阅起点快照先于任何重放帧() {
    let (state, dir) = crate::test_support::state("persisted-snapshot");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "进行中", None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();
    // 一条历史工具块 + 它的落库声明（重放顺序：块开启在前、声明在后）
    db.append_run_event(
        &run.id,
        r#"{"type":"block_start","block_id":"tool-1","block_type":"tool","status":"running","data":{}}"#,
    )
    .unwrap();
    db.append_run_event(
        &run.id,
        r#"{"type":"block_persisted","message_id":7,"block_ids":["tool-1"]}"#,
    )
    .unwrap();
    db.append_run_event(
        &run.id,
        r#"{"type":"block_start","block_id":"tool-2","block_type":"tool","status":"running","data":{}}"#,
    )
    .unwrap();

    let resp = runs::run_events(
        State(state.clone()),
        AxumPath(run.id.clone()),
        HeaderMap::new(),
        AxumQuery(RunEventsQuery { since: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body();
    let first = read_sse_frame(&mut body).await;
    assert!(
        first.contains("\"type\":\"blocks_persisted\"") && first.contains("\"tool-1\":7"),
        "首帧必须是订阅起点快照并带上已有映射: {first:?}"
    );
    assert!(
        !first.contains("block_start"),
        "快照必须排在所有重放帧之前，首帧不得是 block_start: {first:?}"
    );
    let second = read_sse_frame(&mut body).await;
    assert!(
        second.contains("\"type\":\"block_start\"") && second.contains("\"block_id\":\"tool-1\""),
        "快照之后才按日志顺序重放: {second:?}"
    );

    // since>0（断线续传）不发快照：客户端本就持有此前累积的同一份映射。
    let events = db.list_run_events(&run.id, 0).unwrap();
    let resp2 = runs::run_events(
        State(state),
        AxumPath(run.id.clone()),
        HeaderMap::new(),
        AxumQuery(RunEventsQuery {
            since: Some(events[1].id),
        }),
    )
    .await;
    let mut body2 = resp2.into_body();
    let resumed = read_sse_frame(&mut body2).await;
    assert!(
        !resumed.contains("blocks_persisted"),
        "续传不应重复下发起点快照: {resumed:?}"
    );
    assert!(
        resumed.contains("\"block_id\":\"tool-2\""),
        "续传应直接从游标之后重放: {resumed:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **迟到订阅必须补回订阅前产生的事件**：连接建立时 run 还不在 manager 里（`subscribe` 为
/// `None`），首次重放结束后 run 才被注册并产出事件——广播在订阅前发生，只落在 DB 里。
/// 没有订阅后的 DB 补齐，这条事件在活跃期永远补不回来（界面丢内容/不流式）。
///
/// 反向对照：删掉 `if live.is_some() { catch_up_from_db(..) }` → 本用例在 5s 帧超时处红。
#[tokio::test]
async fn 迟到订阅后补齐订阅前的事件() {
    let (state, dir) = crate::test_support::state("sse-late-sub");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "等待启动", None).unwrap();
    db.append_run_event(
        &run.id,
        r#"{"type":"block_delta","block_id":"a","data":{"text":"首帧"}}"#,
    )
    .unwrap();

    // 此刻 manager 里没有 entry：handler 的首帧重放能读到 a，但初始 subscribe 为 None。
    let resp = runs::run_events(
        State(state.clone()),
        AxumPath(run.id.clone()),
        HeaderMap::new(),
        AxumQuery(RunEventsQuery { since: None }),
    )
    .await;
    let mut body = resp.into_body();
    let first = read_sse_frame(&mut body).await;
    assert!(first.contains("\"text\":\"首帧\""), "先收到重放帧: {first}");

    // run 进入活跃（manager 里有 entry 了），只追加 DB 事件、不发广播：
    // 模拟「订阅之前」落库的事件。
    state
        .runs
        .ensure_active(&run.id, &sid)
        .expect("注册活跃 entry");
    db.append_run_event(
        &run.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"迟到"}}"#,
    )
    .unwrap();

    let next = read_sse_frame(&mut body).await;
    assert!(
        next.contains("\"text\":\"迟到\""),
        "迟到订阅后必须从 DB 补齐订阅前的事件: {next}"
    );
    state.runs.finish(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回退以 DB 活跃 run 为准**：刚落库但尚未注册内存 entry 的 pending run（以及重启恢复窗口）
/// 也必须拒绝回退——否则会截掉即将执行的 run 的上下文历史。
///
/// 反向对照：删掉 `session_has_active_run` 那道检查 → 返回 200 且消息被删，本用例红。
#[tokio::test]
async fn 回退拒绝数据库里有活跃run的会话() {
    let (state, dir) = crate::test_support::state("rewind-db-active");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let m = db
        .insert_message(&sid, crate::platform::db::NewMessage::user("第一句"))
        .unwrap();
    let run = db.create_run(&sid, "待启动", None).unwrap();

    let resp = super::runs::rewind_session(
        State(state.clone()),
        AxumPath(sid.clone()),
        Json(super::runs::RewindReq { message_id: m.id }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "DB 里有 pending/running run 时必须拒绝回退"
    );
    assert!(
        db.load_history(&sid).unwrap().iter().any(|x| x.id == m.id),
        "被拒绝的回退不得截断消息"
    );
    db.finish_run_or_log(&run.id, "cancelled", None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 角色清单：不存在的 session_id 必须 404（读库失败 500），不能 200 默认角色。
///
/// 反向对照：去掉 `get_session` 检查 → 返回 200，本用例红。
#[tokio::test]
async fn 角色清单传不存在会话回404() {
    let (state, dir) = crate::test_support::state("agents-missing-session");
    let resp = super::agents::list_agents(
        State(state),
        Query(super::agents::AgentsQuery {
            session_id: Some("no-such-session".into()),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `/api/commands` 与 `/api/skills` 同口径：`session_id` 反查 cwd，会话不存在 404。
///
/// 反向对照：把 `list_commands` 改回只读 `q.cwd` → 不存在会话返回 200，本用例红。
#[tokio::test]
async fn 命令清单传不存在会话回404() {
    let (state, dir) = crate::test_support::state("commands-missing-session");
    let resp = super::catalog::list_commands(
        State(state),
        Query(files::RulesQuery {
            cwd: String::new(),
            session_id: "no-such-session".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：会话仍在跑时，`GET /messages` 不得把进行中的工具调用写成中断占位。
///
/// 实测（2026-09-21）：进程一直活着，一个长工具尚未返回，刷新会话却看到
/// 「工具结果缺失：上次任务中断（进程重启/看门狗重启）」——那是 list_messages 无条件
/// backfill 的产物，不是真重启。
#[tokio::test]
async fn 活跃会话拉历史不把进行中工具写成中断() {
    let (state, dir) = crate::test_support::state("list-msg-active");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "进行中", None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();
    let calls =
        r#"[{"id":"call_live","type":"function","function":{"name":"list_dir","arguments":"{}"}}]"#;
    db.insert_message(
        &sid,
        crate::platform::db::NewMessage::assistant_calls(Some("派发"), calls),
    )
    .unwrap();

    let resp = list_messages(
        State(state.clone()),
        AxumPath(sid.clone()),
        AxumQuery(MessagesQuery {
            include_superseded: true,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let hist = db.load_history(&sid).unwrap();
    assert!(
        hist.iter().all(|m| m.role != "tool"),
        "活跃会话拉历史不得写中断占位: {:?}",
        hist.iter().map(|m| &m.role).collect::<Vec<_>>()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 呈现意图随消息下发（服务端权威）：展示器键由后端声明。
///
/// 为什么必须在**端点层**钉：投影算对了却没接进响应，前端拿到的仍是裸消息——
/// 纯函数单测全绿、界面照旧（本仓记过「算对了但没接线」的形态两回）。
/// 反向对照：把 `list_messages` 里的 `annotate` 换回裸 `m` → 本用例的 view 断言全红。
///
/// 2026-11：折叠（`folded`）与结论回声（`echo`）随 summary 一起删除——收尾前的正文
/// 是正文、与卡正文相同的行也是正文，后端不再声明任何「该藏起来」的意图。
#[tokio::test]
async fn 消息端点下发呈现意图() {
    let (state, dir) = crate::test_support::state("list-msg-render");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    db.insert_message(&sid, crate::platform::db::NewMessage::user("做个事"))
        .unwrap();
    db.insert_message(
        &sid,
        crate::platform::db::NewMessage::assistant("我这就去改"),
    )
    .unwrap();
    db.insert_message(
        &sid,
        crate::platform::db::NewMessage::tool_result(
            "c1",
            "finish_task",
            "{}",
            r#"{"ok":true,"finished":true,"v":4,"status":"done","blocks":[{"t":"md","v":"结论"}]}"#,
        ),
    )
    .unwrap();
    db.insert_message(&sid, crate::platform::db::NewMessage::assistant("结论"))
        .unwrap();
    // 模型幻觉出的工具名（`Read-File`）：展示器键必须已归一
    db.insert_message(
        &sid,
        crate::platform::db::NewMessage::tool_result(
            "c2",
            "Read-File",
            "{}",
            r#"{"ok":true,"output":"x"}"#,
        ),
    )
    .unwrap();

    let resp = list_messages(
        State(state.clone()),
        AxumPath(sid.clone()),
        AxumQuery(MessagesQuery {
            include_superseded: true,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    let msgs = v["messages"].as_array().expect("响应必须有 messages 数组");
    assert_eq!(msgs.len(), 5, "五条消息都要下发: {v}");

    assert_eq!(
        msgs[2]["render"]["view"], "finish_task",
        "工具行要有展示器键"
    );
    assert_eq!(
        msgs[4]["render"]["view"], "read_file",
        "幻觉名必须在服务端归一到展示器键"
    );
    assert!(
        msgs[0].get("render").is_none(),
        "没有呈现意图的行不带 render 键（否则每行都多一个空对象）"
    );
    for i in [1usize, 3] {
        let r = &msgs[i]["render"];
        assert!(
            r["folded"].is_null() && r["echo"].is_null(),
            "第 {i} 行不得再有折叠/回声声明：{r}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：include_superseded 接受 0/1/true/false（文档承诺 0/1，旧实现只认
/// true/false 会 400）；缺省为 true。
#[tokio::test]
async fn include_superseded_接受0和1() {
    let cases: [(&str, bool); 5] = [
        ("include_superseded=0", false),
        ("include_superseded=1", true),
        ("include_superseded=false", false),
        ("include_superseded=true", true),
        ("", true), // 缺省
    ];
    for (qs, want) in cases {
        let req = Request::builder().uri(format!("/?{qs}")).body(()).unwrap();
        let (mut parts, _) = req.into_parts();
        let q = <Query<MessagesQuery> as FromRequestParts<()>>::from_request_parts(&mut parts, &())
            .await
            .unwrap_or_else(|e| panic!("qs={qs:?} 应可解析: {e}"));
        assert_eq!(q.include_superseded, want, "qs={qs:?}");
    }
}

/// 回归护栏：`/api/runs/:id/status` 必须如实返回 status / seq / terminal。
///
/// 这个端点是「浏览器把标签页切到后台 → SSE 被掐断 → 回到前台界面卡住必须 F5」的
/// 修复基础：前台只在事件流不可信时调用它来取得权威状态与事件游标。三件事必须成立：
/// ① `seq` 与 `/events?since=` 同源（`runs::run_events.id`），否则重订阅会丢事件或重复；
/// ② 活跃 run 的 `terminal` 为 false（前端据此重建流而不是收尾）；
/// ③ 终态 run 的 `terminal` 为 true 且带 `error`（前端据此收尾并展示原因）。
#[tokio::test]
async fn 运行状态端点返回权威游标与终态标志() {
    let (state, dir) = crate::test_support::state("run-status");
    let db = state.db.clone();

    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let run = db.create_run_if_idle(&session.id, "hello", None).unwrap();

    // ① 活跃 run：terminal=false，seq 与 runs::run_events 的 max(id) 一致（未产生事件时为 0）
    let resp = runs::run_status(
        axum::extract::State(state.clone()),
        axum::extract::Path(run.id.clone()),
    )
    .await;
    let v: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(v["status"], "pending");
    assert_eq!(v["terminal"], false, "活跃 run 不得报终态");
    assert_eq!(v["seq"], 0);

    // 产生一条事件后再查：seq 必须跟随 runs::run_events.id
    let seq = db
        .append_run_event(
            &run.id,
            r#"{"type":"block_delta","block_id":"b","data":{"text":"a"}}"#,
        )
        .unwrap();
    let resp = runs::run_status(
        axum::extract::State(state.clone()),
        axum::extract::Path(run.id.clone()),
    )
    .await;
    let v: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(v["seq"], seq, "seq 必须与 /events?since= 同源");

    // ② 终态 run：terminal=true 且带真实原因
    db.finish_run(&run.id, "interrupted", Some("进程重启"))
        .unwrap();
    let resp = runs::run_status(
        axum::extract::State(state.clone()),
        axum::extract::Path(run.id.clone()),
    )
    .await;
    let v: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(v["status"], "interrupted");
    assert_eq!(v["terminal"], true);
    assert_eq!(
        v["error"], "进程重启",
        "终态原因必须如实透传，前端据此提示用户"
    );

    // ③ 不存在的 run：视为终态（无从推进也无从恢复），不得让调用方陷入等待
    let resp = runs::run_status(
        axum::extract::State(state.clone()),
        axum::extract::Path("no-such-run".to_string()),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let v: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(v["terminal"], true);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：局域网地址枚举必须排除虚拟/代理网卡（Clash fake-ip 保留段
/// 198.18.0.0/15、VMware/Hyper-V vEthernet 等），只保留真实物理网卡 IPv4。
#[test]
fn lan_urls_排除虚拟网卡地址() {
    let urls = lan_urls();
    // 物理网卡存在性无法在 CI 保证，但若本机有多网卡，绝不能出现虚拟段
    for u in &urls {
        let ip = u.trim_start_matches("http://").split(':').next().unwrap();
        assert!(!ip.starts_with("198.18."), "Clash fake-ip 不得入选: {u}");
        assert!(!ip.starts_with("198.19."), "Clash fake-ip 不得入选: {u}");
    }
}

/// 回归护栏：盘根判定。`D:\` 必须判为根（父为空串会回到自身）；其子目录 `D:\x`
/// 不是根；`/` 是根；相对路径既不是根、也不得返回空串父路径（否则前端会导航到 ""）。
#[test]
fn 盘根判定与相对路径() {
    use std::path::Path;
    // 盘根（Windows）
    assert!(is_drive_root(Path::new("D:\\")), "D:\\ 应判为盘根");
    // 盘根的子目录不是根
    assert!(!is_drive_root(Path::new("D:\\x")), "D:\\x 不是盘根");
    assert!(!is_drive_root(Path::new("D:\\x\\y")), "D:\\x\\y 不是盘根");
    // 相对路径：不是根（否则「↑ 上级」会被错误禁用）
    assert!(
        !is_drive_root(Path::new("target")),
        "相对路径不是盘根——此前会误判为根导致上级按钮失效"
    );
    // 相对路径的父路径必须是 None（不得是空串，避免前端导航到 ""）
    let p = Path::new("target");
    let parent: Option<String> = if p.parent().is_none() || is_drive_root(p) {
        None
    } else {
        p.parent()
            .map(|q| q.to_string_lossy().into_owned())
            .filter(|q| !q.is_empty())
    };
    assert_eq!(parent, None, "相对路径不应给出空串父路径");
}

/// 回归护栏：非法 `mode` 必须 **400 拒绝**，而不是静默按默认模式受理。
///
/// 为什么这条值得单列：旧实现读库宽松、请求严格；单系统后所有模式值都必须拒绝，
/// 客户端写错 `"readonly"` / `"Plan"`
/// 时会拿到一个**能改文件**的任务，而它以为要的是只读。降级方向必须是拒绝而不是放行。
///
/// 内部模式 `plan` 也归这条：它的能力由「工作区目录不存在」触发，不由客户端选。
///
/// 会话级锁定：**首个任务定格模式**，此后同一会话的轮次一律用它；
/// 带**不同**显式模式 → 409，带相同/省略 → 沿用锁定值。
///
/// 为什么单列：锁定错误不会报错，只会静默给出「用户以为切了、实际没切」的整轮行为。
/// 另外它同时钉住路由层对 `session_mode_lock` 返回值的映射（`locked=false` 必须是
/// 「未锁定」而不是「锁定为默认全能力」——写反时**首个**带模式的任务就会被 409 拒）。
///
/// 会话级锁定（模板：锁定为默认全能力）——首个任务**不带模式** ⇒ 锁定为默认，
/// 之后带具体模式必须被 409 拒（否则「锁了个寂寞」）。
///
/// 指令预览端点必须**同源地**写出模型事实：它直接调 `build_system_prompt*`，事实按
/// `kind` / `session_id` 解析——主对话取该会话生效的模型。
///
/// `/api/prompt` 必须报出**各段体积**，且各段之和等于 `system` 的字符数。
///
/// 守的失败模式：这条读数是「这一轮比上一轮贵了多少」的唯一依据。它若由「拿到 system
/// 字符串后再切标签」得来，模板一改两边就分叉，而读数字段照样是几个合理的数字——
/// 没有任何断言会红，人看到的是错的账。
///
/// 反向对照（已实测）：把 `prompt::render::render_with_sections` 的 `bounds` 从「段尾偏移」
/// 改成「段首偏移」，求和大半归零 → 本用例红并点出两个数字。
#[tokio::test]
async fn 指令预览报出各段体积且之和等于全文() {
    let (state, dir) = crate::test_support::state("prompt-sections");
    let cwd = dir.to_string_lossy().to_string();
    let app = super::router().with_state(state.clone());
    let qs = urlencoding(&cwd);

    let (status, v) = get_json(app, format!("/api/prompt?cwd={qs}")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let system = v["system"].as_str().unwrap_or_default();
    let sections = v["sections"]
        .as_array()
        .expect("响应里必须有 sections 数组——体积读数没有别的出口");
    assert!(!sections.is_empty(), "sections 不能是空数组");

    let names: Vec<&str> = sections.iter().filter_map(|s| s["name"].as_str()).collect();
    for want in ["base", "role", "rules", "memory", "capabilities", "env"] {
        assert!(
            names.contains(&want),
            "sections 缺 {want} 段（段名必须与 SYSTEM_PARTS 同源）：{names:?}"
        );
    }
    let sum: u64 = sections
        .iter()
        .map(|s| s["chars"].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(
        sum as usize,
        system.chars().count(),
        "各段之和 {sum} ≠ system 的字符数 {}（sections={sections:?}）",
        system.chars().count()
    );
    // `base` / `role` / `rules` / `env` 四段恒非空：它们读到 0 只能是「统计漏了这一段」。
    for name in ["base", "role", "rules", "env"] {
        let c = sections
            .iter()
            .find(|s| s["name"] == name)
            .and_then(|s| s["chars"].as_u64())
            .unwrap_or(0);
        assert!(
            c > 0,
            "{name} 段的字符数是 0——这一段恒非空，读 0 说明统计漏了它"
        );
    }
}

/// 为什么走真路由：`prompt_preview` 里少传一次事实，函数级用例全绿，而设置页的预览里就是没有
/// 那两行（本项目栽过「登记了却没有渲染分支」的同类跟头）。反向对照：把 `prompt_preview` 的
/// `model_identity.as_ref()` 换成 `None` → 本用例红。
#[tokio::test]
async fn 指令预览写明模型与图片能力() {
    let (state, dir) = crate::test_support::state("prompt-preview-identity");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let mk = |name: &str, id: &str, vision: bool| crate::config::settings::ModelCfg {
        name: name.into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: id.into(),
        vision,
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(
        &state.db,
        &[
            mk("看图模型", "vision-model", true),
            mk("纯文本模型", "text-model", false),
        ],
        "看图模型",
    )
    .unwrap();

    let app = super::router().with_state(state.clone());
    let qs = urlencoding(&cwd);
    let get = |uri: String| {
        let app = app.clone();
        async move { get_json(app, uri).await }
    };
    let system_of = |v: &serde_json::Value| v["system"].as_str().unwrap_or_default().to_string();

    // ① 默认模型能读图 → 预览里就该这么写
    let (status, v) = get(format!("/api/prompt?cwd={qs}&session_id={sid}")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let system = system_of(&v);
    assert!(
        system.contains("- 模型：看图模型（上游模型 ID：vision-model；"),
        "{system}"
    );
    assert!(system.contains("- 图片输入：支持"), "{system}");

    // ② 会话级换成不能读图的模型 → 预览跟着变（取的是会话生效值，不是全局默认）
    crate::config::session_models::set(&state.db, &sid, "纯文本模型").unwrap();
    let (_, v) = get(format!("/api/prompt?cwd={qs}&session_id={sid}")).await;
    let system = system_of(&v);
    assert!(
        system.contains("- 模型：纯文本模型（上游模型 ID：text-model；"),
        "{system}"
    );
    assert!(system.contains("- 图片输入：不支持"), "{system}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `GET /api/prompt` 必须如实报出「会话绑的模型没生效」。
///
/// 守的真缺陷（2026-11-21 审查）：本端点曾只取 `Resolution.model`，把
/// `Resolution.problems` 整份丢掉。于是用户给会话绑了一个已删除的模型时，预览显示
/// 「一切正常」（system 里写的是回落后的默认模型、没有任何提示），而设置页的同源视图
/// 明确打着「已不在模型列表中」——两处对同一件事给出相反答案，且谁都不报错。
///
/// 为什么必须走真路由：`problems` 在 `resolve_model` 里产生、在**本端点的 JSON 装配处**
/// 被丢弃，函数级用例（直接调 `resolve_model`）全绿也看不见这次丢弃。
///
/// 反向对照：把响应里的 `"model_problems": resolution.problems` 换成
/// `Vec::<String>::new()`（或删掉该字段）→ 本用例第一条断言立刻红。
#[tokio::test]
async fn 指令预览如实报出未生效的模型绑定() {
    let (state, dir) = crate::test_support::state("prompt-preview-problems");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let mk = |name: &str, id: &str| crate::config::settings::ModelCfg {
        name: name.into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: id.into(),
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(&state.db, &[mk("有效模型", "good-model")], "有效模型")
        .unwrap();

    let app = super::router().with_state(state.clone());
    let qs = urlencoding(&cwd);
    let get = |uri: String| {
        let app = app.clone();
        async move { get_json(app, uri).await }
    };
    let problems_of = |v: &serde_json::Value| -> Vec<String> {
        v["model_problems"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };

    // ① 会话绑了一个不存在的模型 → 必须如实报出来，且 system 里写的是真的会用的那个
    crate::config::session_models::set(&state.db, &sid, "早就删掉的模型").unwrap();
    let (status, v) = get(format!("/api/prompt?cwd={qs}&session_id={sid}")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(
        problems_of(&v).iter().any(|p| p.contains("早就删掉的模型")),
        "会话级绑定已失效必须出现在 model_problems 里: {v}"
    );
    assert!(
        v["system"]
            .as_str()
            .unwrap_or_default()
            .contains("有效模型"),
        "回落到默认模型后 system 必须写那个真的会用的模型: {v}"
    );
    assert_eq!(
        v["model_source"], "default",
        "回落来源要如实写（不是 session_override）: {v}"
    );

    // ② 绑定换成一个存在的模型 → problems 必须清空（判据不能是「有绑定就报」）
    crate::config::session_models::set(&state.db, &sid, "有效模型").unwrap();
    let (_, v) = get(format!("/api/prompt?cwd={qs}&session_id={sid}")).await;
    assert!(
        problems_of(&v).is_empty(),
        "绑定生效时 problems 必须为空: {v}"
    );
    assert_eq!(v["model_source"], "session_override", "{v}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 内部模式 `plan` 不接受客户端提交：400 且原因里列出真正可用的模式名。
///
/// 回归护栏：只读模式必须**穿过队列**活下来。
///
/// 反例（很容易写成）：出队时丢掉排队条目携带的字段 —— 用户以 `plan`
/// 排队的任务会在真正执行时静默升级为全能力，那是**扩大权限**且界面上看不出区别。
///
/// 无上限时一次请求即可撑大 DB 与上下文（局域网下同网段设备皆可发）；上限内正常受理。
#[tokio::test]
async fn 消息正文与图片有上限() {
    let (state, dir) = crate::test_support::state("chat-cap");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

    // ① 正文超限 → 413，且不创建 run
    let resp = chat(
        State(state.clone()),
        Json(ChatReq {
            session_id: sid.clone(),
            content: "x".repeat(MAX_CHAT_CONTENT_BYTES + 1),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert!(
        v["error"].as_str().unwrap().contains("过大"),
        "应说明过大: {v}"
    );

    // ② 图片总量超限 → 413
    let resp2 = chat(
        State(state.clone()),
        Json(ChatReq {
            session_id: sid.clone(),
            content: "看图".into(),
            images: vec![crate::model::llm::ImagePart {
                mime: "image/png".into(),
                data: "A".repeat(MAX_CHAT_IMAGE_BYTES + 1),
            }],
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let b2 = to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
    assert!(
        v2["error"].as_str().unwrap().contains("图片"),
        "应说明图片过大: {v2}"
    );

    // ③ 上限内 → 202 受理
    let resp3 = chat(
        State(state),
        Json(ChatReq {
            session_id: sid,
            content: "正常消息".into(),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::ACCEPTED, "上限内应受理");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：`/api/paste` 必须有大小上限——无上限时任何客户端都能反复把超大 body
/// 写进工作区（`.coder/tmp/` 无自动清理），撑爆磁盘；上限内正常落盘。
#[tokio::test]
async fn 粘贴落盘有大小上限() {
    let (state, dir) = crate::test_support::state("paste-cap");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();

    // 超上限 → 413，且不落盘
    let huge = "x".repeat(MAX_PASTE_BYTES + 1);
    let resp = save_paste(
        State(state.clone()),
        Json(PasteReq {
            session_id: session.id.clone(),
            content: huge,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        v["error"].as_str().unwrap().contains("过大"),
        "应说明过大: {v}"
    );
    let tmp = dir.join(".coder").join("tmp");
    assert!(
        !tmp.exists() || std::fs::read_dir(&tmp).unwrap().next().is_none(),
        "超限请求不得落盘"
    );

    // 上限内 → 200 且写盘
    let resp2 = save_paste(
        State(state),
        Json(PasteReq {
            session_id: session.id.clone(),
            content: "正常粘贴内容".into(),
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let v2: serde_json::Value = serde_json::from_slice(&body2).unwrap();
    let rel = v2["path"].as_str().unwrap();
    assert!(rel.starts_with(".coder/tmp/paste"), "应返回相对路径: {rel}");
    assert!(dir.join(rel).is_file(), "上限内应落盘");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：插件保存契约只认 snake_case 的 original_name / remove_vars；
/// 缺省时 original_name 为 None（新增），不会被误判为编辑。
#[test]
fn plugin_upsert_req_字段与缺省口径() {
    let edit: mcp_plugins::PluginUpsertReq = serde_json::from_value(serde_json::json!({
        "name": "github",
        "url": "http://127.0.0.1:1",
        "original_name": "gh",
        "remove_vars": ["token"],
    }))
    .expect("snake_case 应可解析");
    assert_eq!(edit.original_name.as_deref(), Some("gh"));
    assert_eq!(edit.remove_vars, vec!["token"]);

    let fresh: mcp_plugins::PluginUpsertReq = serde_json::from_value(serde_json::json!({
        "name": "github",
        "url": "http://127.0.0.1:1",
    }))
    .expect("缺省字段应可解析");
    assert_eq!(fresh.original_name, None);
    assert!(fresh.remove_vars.is_empty());
}

/// 回归护栏：运行中插入消息的**三个入口共用同一套上限**（避免新入口成为绕过限制的旁路）。
/// 同时验证：任务不在运行时返回 409（应改用普通提交），运行中返回 202。
#[tokio::test]
async fn 插入与排队入口共用输入上限并有运行态校验() {
    let (state, dir) = crate::test_support::state("input-route");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "任务", None).unwrap();

    // ① 任务未注册为活跃 → 409（不能留下无主输入）
    let resp = runs::input_to_run(
        State(state.clone()),
        AxumPath(run.id.clone()),
        Json(InputReq {
            content: "纠偏".into(),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert!(
        db.list_run_inputs(&run.id).unwrap().is_empty(),
        "被拒绝的插入不得入库"
    );

    // ② 超限正文 → 413（与 /api/chat 同一上限）
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
    let resp2 = runs::input_to_run(
        State(state.clone()),
        AxumPath(run.id.clone()),
        Json(InputReq {
            content: "x".repeat(MAX_CHAT_CONTENT_BYTES + 1),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        db.list_run_inputs(&run.id).unwrap().is_empty(),
        "超限不得入库"
    );

    // ③ 上限内 → 202 且落库
    let resp3 = runs::input_to_run(
        State(state.clone()),
        AxumPath(run.id.clone()),
        Json(InputReq {
            content: "改成读取配置".into(),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::ACCEPTED);
    assert_eq!(db.list_run_inputs(&run.id).unwrap().len(), 1);
    assert_eq!(sink.take_inputs().len(), 1);

    // ④ 排队入口：会话空闲时入队后**立即出队执行**（无活跃 run → 立刻创建新 run）
    state.runs.finish(&run.id);
    db.finish_run(&run.id, "done", None).unwrap();
    let resp4 = runs::queue_run(
        State(state.clone()),
        AxumPath(sid.clone()),
        Json(QueueReq {
            content: "任务B".into(),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(resp4.status(), StatusCode::ACCEPTED);
    // 空闲会话入队即执行：队列被清空，且存在一条新的 pending/running run
    assert!(
        db.list_queued_runs(&sid).unwrap().is_empty(),
        "空闲会话入队后应立即出队执行"
    );

    // ⑤ 撤销排队任务
    let q = db.enqueue_run(&sid, "任务C", None).unwrap();
    let resp5 = runs::remove_queue(State(state.clone()), AxumPath((sid.clone(), q.id))).await;
    assert_eq!(resp5.status(), StatusCode::NO_CONTENT);
    assert!(db.list_queued_runs(&sid).unwrap().is_empty());

    // ⑥ 队列查询端点
    let resp6 = runs::list_queue(State(state.clone()), AxumPath(sid.clone())).await;
    assert_eq!(resp6.status(), StatusCode::OK);
    let body = to_bytes(resp6.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["queue"].as_array().unwrap().len(), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归：运行中补入输入超上限必须 429（与队列满同口径），不得落到 500。
#[tokio::test]
async fn 补入输入超上限返回429() {
    let (state, dir) = crate::test_support::state("input-full-429");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "任务", None).unwrap();
    let _sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
    for i in 0..crate::platform::db::Db::MAX_INPUTS_PER_RUN {
        db.push_run_input(&run.id, &format!("纠偏{i}"), None, None)
            .unwrap()
            .expect("run 活跃时必须真的插入");
    }
    let resp = runs::input_to_run(
        State(state.clone()),
        AxumPath(run.id.clone()),
        Json(InputReq {
            content: "溢出".into(),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        db.list_run_inputs(&run.id).unwrap().len() as i64,
        crate::platform::db::Db::MAX_INPUTS_PER_RUN,
        "被拒的条目不得入库"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **压缩进行中发来的消息要等压缩结束再建 run**（不得把压缩打断）。
///
/// 守的失败模式（用户实测）：点了「压缩上下文」、压缩还在跑时发一条消息 →
/// `/api/chat` 立刻建 run → 压缩在落库前的活跃复检处发现「会话开始了新任务」→
/// 本次压缩被放弃（用户看到「本次压缩已放弃（历史未被改动）」）。
/// 修法：压缩在飞时会话挂在 `state.compacting` 闸门上，消息等它压完再发。
///
/// 反向对照：把 `chat` 里 `agent::wait_compaction_idle(...)` 那一段删掉 → 等待窗口里
/// 就会多出一条 run，`压缩期间不得建出 run` 红。
#[tokio::test]
async fn 压缩进行中发送消息要等压缩结束才建run() {
    let (state, dir) = crate::test_support::state("chat-wait-compact");
    let cwd = dir.to_string_lossy().into_owned();
    let sid = state.db.create_session(&cwd).unwrap().id;

    // 占住闸门 = 「一次手动压缩正在飞」（它什么时候放由 `drop(guard)` 决定）。
    let guard = state.compacting.try_enter(&sid).expect("进入压缩闸门");

    let st = state.clone();
    let s2 = sid.clone();
    let send = tokio::spawn(async move {
        chat(
            State(st),
            Json(ChatReq {
                session_id: s2,
                content: "压缩中发的消息".into(),
                images: Vec::new(),
            }),
        )
        .await
    });

    // 给请求足够时间跑到等待上（它若不等，立刻就会建出 run 并返回）。
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !send.is_finished(),
        "压缩还没结束请求就回了——消息没有等压缩"
    );
    assert!(
        !state.db.session_has_active_run(&sid).unwrap(),
        "压缩期间不得建出 run（建了会把压缩在落库前打断）"
    );

    drop(guard); // 压缩结束
    let resp = send.await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::ACCEPTED,
        "压缩结束后应正常建 run（202）"
    );
    // 响应体就是新建的那条 run：它真的属于这个会话、装着这条消息。
    // （不拿 `session_has_active_run` 作证：该 run 在这份无模型配置的测试状态里
    // 会立刻以 error 收场，活跃位变量不是稳定的读数。）
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["session_id"], sid.as_str(), "建出的 run 必须属于该会话");
    assert_eq!(
        v["user_content"], "压缩中发的消息",
        "建出的 run 必须就是压缩期间发的那条消息: {v}"
    );
    // 收尾：别让刚起来的那条 run 在删目录后还在写库。
    if let Some(rid) = state.runs.active_run_for_session(&sid) {
        state.runs.request_cancel(&rid);
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归：会话查询 **DB 故障** 必须 500，不得被 `.ok().flatten()` 塌成 404。
/// 否则运维会把「库坏了」当成「会话不存在」，外部 watchdog 也看不到。
#[tokio::test]
async fn 会话查询失败返回500而非404() {
    let (state, dir) = crate::test_support::state("session-err-500");
    {
        let conn = state.db.lock().unwrap();
        conn.execute_batch("DROP TABLE sessions;").unwrap();
    }
    let resp = chat(
        State(state.clone()),
        Json(ChatReq {
            session_id: "nope".into(),
            content: "hi".into(),
            images: Vec::new(),
        }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "DB 故障不得伪装成会话不存在"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归：任务查询 **DB 故障** 必须 500，不得塌成「不存在 → 200 + terminal」。
/// `/api/runs/:id/status` 对缺失 run 返回 200 是前端契约；但对查询失败必须 5xx。
#[tokio::test]
async fn 任务查询失败返回500而非终态200() {
    let (state, dir) = crate::test_support::state("run-err-500");
    {
        let conn = state.db.lock().unwrap();
        conn.execute_batch("DROP TABLE runs;").unwrap();
    }
    let resp = runs::run_status(State(state.clone()), AxumPath("no-such-run".to_string())).await;
    assert_eq!(
        resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "DB 故障不得伪装成任务不存在的终态 200"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归：`.coder/tmp` 的 paste 回收**不能只依赖现存会话的 cwd**。
///
/// 缺陷（2026-09-15 实测）：周期维护的 cwd 来源是 `list_sessions_with_runs`，
/// 一旦产生该 paste 文件的会话被删除（或换过工作目录），其 cwd 不再被枚举，
/// 该目录下的过期 paste 文件**永不被扫**→ 磁盘单调增长，违反 7x24 有界要求。
///
/// 本测试钉住事实：删除会话后 cwd 列表为空，故「按会话枚举」这一路径天然覆盖不到。
#[test]
fn paste回收不能只依赖现存会话的cwd() {
    let dir = std::env::temp_dir().join(format!("coder-paste-cwd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".coder").join("tmp")).unwrap();
    let cwd = dir.to_string_lossy().to_string();

    let db = crate::platform::db::Db::open(&dir).unwrap();
    let session = db.create_session(&cwd).unwrap();
    db.create_run_if_idle(&session.id, "任务", None).unwrap();

    // 该会话名下产生过一个 paste 落盘文件。
    let paste = dir.join(".coder").join("tmp").join("paste-regression.txt");
    std::fs::write(&paste, "pasted body").unwrap();
    assert!(paste.exists());

    let enumerated: Vec<String> = db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap()
        .into_iter()
        .map(|(s, _)| s.cwd)
        .collect();
    assert!(
        enumerated.contains(&cwd),
        "会话存在时其 cwd 应被枚举（这是当前回收路径的唯一来源）"
    );

    db.delete_session(&session.id).unwrap();
    let after: Vec<String> = db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap()
        .into_iter()
        .map(|(s, _)| s.cwd)
        .collect();
    assert!(
        !after.contains(&cwd),
        "会话删除后 cwd 不再被枚举 —— 故按会话枚举无法覆盖其残留 paste，需另设兜底扫描"
    );

    // 清理函数本身是对的：只要 cwd 被送到它面前，过期文件就会被删。
    let removed = cleanup_paste_dir(&cwd, std::time::Duration::from_secs(0));
    assert_eq!(removed, 1, "cwd 可达时过期 paste 应被回收");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归：维护任务的 cwd 收集必须**多源**（现存会话 + 置顶 + 当前工作区），
/// 单靠现存会话会漏掉「会话已删但工作区仍置顶」的残留 paste。
#[test]
fn 维护收集的cwd需多源以覆盖孤儿工作区() {
    let root = std::env::temp_dir().join(format!("coder-paste-multi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    // 会话仍存在的工作区
    let live = root.join("live");
    std::fs::create_dir_all(live.join(".coder").join("tmp")).unwrap();
    let live_cwd = live.to_string_lossy().to_string();

    // 会话已删除、但工作区仍被置顶的「孤儿」工作区
    let orphan = root.join("orphan");
    std::fs::create_dir_all(orphan.join(".coder").join("tmp")).unwrap();
    let orphan_cwd = orphan.to_string_lossy().to_string();
    std::fs::write(
        orphan.join(".coder").join("tmp").join("paste-x.txt"),
        "body",
    )
    .unwrap();

    let db = crate::platform::db::Db::open(&root).unwrap();
    let session = db.create_session(&live_cwd).unwrap();
    db.create_run_if_idle(&session.id, "任务", None).unwrap();
    crate::workspace::pins::save(&db, std::slice::from_ref(&orphan_cwd)).unwrap();

    // 多源收集（与 boot.rs::spawn_maintenance 同口径）
    let mut cwds: Vec<String> = db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap()
        .into_iter()
        .map(|(s, _)| s.cwd)
        .collect();
    cwds.extend(crate::workspace::pins::load(&db).expect("读置顶工作区"));
    cwds.sort();
    cwds.dedup();

    assert!(cwds.contains(&live_cwd), "现存会话的 cwd 应在收集结果中");
    assert!(
        cwds.contains(&orphan_cwd),
        "置顶的孤儿工作区也必须在收集结果中，否则其过期 paste 永不被回收"
    );

    // 用收集结果逐个清理：两个工作区的过期 paste 都应被回收。
    std::fs::write(live.join(".coder").join("tmp").join("paste-y.txt"), "body").unwrap();
    let mut removed = 0usize;
    for cwd in &cwds {
        removed += cleanup_paste_dir(cwd, std::time::Duration::from_secs(0));
    }
    assert_eq!(
        removed, 2,
        "多源收集后，live 与 orphan 两个工作区的过期 paste 都应被回收"
    );
    assert!(!orphan
        .join(".coder")
        .join("tmp")
        .join("paste-x.txt")
        .exists());

    let _ = std::fs::remove_dir_all(&root);
}

/// 右栏「待办」端点的三种形态：无清单（事实）/ 有清单（含 active 标记）/ 会话不存在。
///
/// 为什么走**真 HTTP 栈**而不是直接调 handler：这条端点的关键缺陷形态是「路由没注册」
/// 或「路径参数个数不符」——直接调 handler 会让那两种完全隐形（本仓已有先例：
/// handler 单测绿、线上 404）。
#[tokio::test]
async fn 会话待办端点三种形态都分开报() {
    let (state, dir) = crate::test_support::state("session-todos-endpoint");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    // 用 `super::router()` 而不是 `app::http_app`：后者挂着局域网鉴权门，而那道门要
    // `ConnectInfo<SocketAddr>`——oneshot 构造的请求没有它，会得到一句
    // `Missing request extension`（不是本用例要测的东西）。这里要验的是**路由注册**。
    let app = super::router().with_state(state.clone());

    // ① 还没建清单：ok:true + todos:null（**不是** error，也不是空数组）
    let (code, v) = get_json(app.clone(), format!("/api/sessions/{sid}/todos")).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["todos"].is_null(), "没有清单是事实，不是故障：{v}");

    // ② 有清单且那次 run 已经结束 → active:false（界面要说清「上次任务的清单」）
    let run = db.create_run(&sid, "t1", None).unwrap();
    let payload = crate::engine::todo::execute(&serde_json::json!({"todos":[
        {"id":"a","content":"第一步","status":"completed"},
        {"id":"b","content":"第二步","status":"in_progress"},
    ]}));
    db.save_session_todos(&sid, &run.id, &serde_json::to_string(&payload).unwrap())
        .unwrap();
    db.finish_run(&run.id, "done", None).unwrap();

    let (code, v) = get_json(app.clone(), format!("/api/sessions/{sid}/todos")).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["todos"]["total"], 2, "{v}");
    assert_eq!(v["todos"]["completed"], 1, "{v}");
    assert_eq!(v["run_id"], run.id, "{v}");
    assert_eq!(
        v["active"], false,
        "run 已终态：不得说成正在按这份清单推进：{v}"
    );
    assert_eq!(v["run_exists"], true, "{v}");

    // ③ 会话不存在 → 404（客户端拿的是失效 id，与「没有清单」必须分开）
    let (code, _) = get_json(app, "/api/sessions/nope/todos".to_string()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未知会话的**历史端点**必须 404（2026-12 审查 P3）。
///
/// 旧实现不管会话存不存在都回 200 `{messages:[],pending_inputs:[]}`：`session_has_active_run`
/// 是不报错的 COUNT、缺口回填扫不到就 `Ok(0)`，于是调用方无法区分「这个会话跑完了、
/// 没有消息」与「这个会话根本不存在」。同族 `todos` / `git` / `subagents` / `compact`
/// 全 404，本端点不得例外。
///
/// 反向对照：去掉 `list_messages` 开头的 `assert_session_exists` → 第二条断言红（200 而非 404）。
#[tokio::test]
async fn 未知会话的历史端点必须404() {
    let (state, dir) = crate::test_support::state("messages-404");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let app = super::router().with_state(state.clone());

    // ① 存在的会话（还没消息）→ 200 空历史（假阳性护栏：别把正常会话也判成 404）
    let (code, v) = get_json(app.clone(), format!("/api/sessions/{sid}/messages")).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(
        v["messages"].as_array().map(|a| a.len()),
        Some(0),
        "新会话的历史就是空的：{v}"
    );

    // ② 会话不存在 → 404
    let (code, v) = get_json(app, "/api/sessions/nope/messages".to_string()).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "未知会话不得回空历史: {v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 右栏「Git」端点：非仓库目录必须是 `ok:true, repo:false`（事实），
/// 且路由真的接通（走真 HTTP 栈）。
#[tokio::test]
async fn 会话git端点在非仓库目录上不是错误() {
    if !std::process::Command::new("git")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        eprintln!("跳过：本机没有 git");
        return;
    }
    let (state, dir) = crate::test_support::state("session-git-endpoint");
    // 临时目录不在任何 git 仓库里（cargo 的 temp 目录不是仓库；
    // 万一将来它真的落在某个仓库子目录里，本用例的语义就变成「有仓库」，
    // 于是断言会红——那正是需要人看一眼的信号，不做静默兼容）。
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    // 同 `会话待办端点三种形态都分开报`：用裸 `router()`，绕开需要 ConnectInfo 的鉴权门。
    let app = super::router().with_state(state.clone());

    let (code, v) = get_json(app.clone(), format!("/api/sessions/{sid}/git")).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "读不到≠没有仓库：非仓库是事实而非故障：{v}");
    assert_eq!(v["repo"], false, "{v}");
    assert!(v["root"].is_null(), "{v}");

    let (code, _) = get_json(app, "/api/sessions/nope/git".to_string()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 会话重命名端点判归属并回显归一化标题() {
    use axum::response::Response;

    async fn call(
        state: &crate::platform::state::SharedState,
        sid: &str,
        title: &str,
    ) -> (StatusCode, serde_json::Value) {
        let resp: Response = rename_session(
            State(state.clone()),
            AxumPath(sid.to_string()),
            Json(SessionRenameReq {
                title: title.into(),
            }),
        )
        .await;
        let code = resp.status();
        let body = serde_json::from_slice(&to_bytes(resp.into_body(), 64 * 1024).await.unwrap())
            .unwrap_or(serde_json::Value::Null);
        (code, body)
    }

    let (state, dir) = crate::test_support::state("rename-session");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

    // ① 不存在 → 404，且**不**因为标题合法就变成 200
    let (code, body) = call(&state, "no-such-session", "任意标题").await;
    assert_eq!(code, StatusCode::NOT_FOUND, "{body}");

    // ② 纯空白 → 400（DB 层的 bail 文案不该以 500 泄漏出去）
    let (code, _) = call(&state, &sid, "  \n\t  ").await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(
        db.get_session(&sid).unwrap().unwrap().title,
        dir.file_name().unwrap().to_string_lossy(),
        "被拒绝的请求不得改动标题"
    );

    // ③ 多行 + 首尾空白：入库与回显都是折叠后的单行
    let (code, body) = call(&state, &sid, "  修复登录\n  bug  \n").await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(
        body["title"], "修复登录 bug",
        "回显必须是归一化后的值: {body}"
    );
    assert_eq!(db.get_session(&sid).unwrap().unwrap().title, "修复登录 bug");

    // ④ 超长被截断，且回显与库内一致（不是「收到的那份」）
    let long = "一".repeat(200);
    let (code, body) = call(&state, &sid, &long).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(body["title"].as_str().unwrap().chars().count(), 60);
    assert_eq!(db.get_session(&sid).unwrap().unwrap().title, body["title"]);

    // ⑤ DB 故障 → 500，不得伪装成 404
    {
        let conn = state.db.lock().unwrap();
        conn.execute_batch("DROP TABLE sessions;").unwrap();
    }
    let resp: Response = rename_session(
        State(state.clone()),
        AxumPath(sid.to_string()),
        Json(SessionRenameReq {
            title: "标题".into(),
        }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "DB 故障不得伪装成会话不存在"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话列表必须能**多要**（`GET /api/sessions?limit=`）：写死的上限等于把第 N 条以后的
/// 会话从界面上永久拿掉——侧栏看不到，也没有按 id 直达的读端点。
///
/// 反向对照：把 `list_sessions` 里那句 `q.limit.unwrap_or(…)` 改回恒定用
/// `DEFAULT_SESSION_LIST_ROWS`（不读参数）→ 第二条断言红。
#[tokio::test]
async fn 会话列表可以按limit多要() {
    let (state, dir) = crate::test_support::state("sessions-limit");
    for i in 0..3 {
        let cwd = dir.join(format!("ws{i}")).to_string_lossy().to_string();
        state.db.create_session(&cwd).unwrap();
    }
    let one = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: Some(1) }),
    )
    .await;
    let one = crate::test_support::json_body(one).await;
    assert_eq!(one.as_array().unwrap().len(), 1, "limit=1 必须真的只给一条");

    let two = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: Some(2) }),
    )
    .await;
    let two = crate::test_support::json_body(two).await;
    assert_eq!(
        two.as_array().unwrap().len(),
        2,
        "limit=2 必须给两条（参数要真的生效）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 会话探针把存在不存在与库故障分成三种答案() {
    let (state, dir) = crate::test_support::state("session-probe");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;

    // 列表里有它 = 存在；列表里没有它 = 不存在；读库失败 = 500。
    //
    // 判据走列表而**不是**单会话端点：`GET /api/sessions/:id` 已删除（前端零调用点），
    // 「当前会话还在不在」这个问题由列表 DTO 回答——它与被删端点同形，且是前端
    // 本来就在轮询的那一份数据。
    let rows = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    let rows = crate::test_support::json_body(rows).await;
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == serde_json::json!(sid)),
        "新建的会话必须出现在列表里"
    );

    {
        let conn = state.db.lock().unwrap();
        conn.execute_batch("DROP TABLE sessions;").unwrap();
    }
    let resp = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "DB 故障不得伪装成「一个会话都没有」"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 列表 DTO 必须带 `model`（会话级模型），且与 `session_dto` 是同一份实现。
///
/// # 为何值得一条用例（实施时真的踩到）
///
/// 旧实现只有 `list_sessions` 带 `model`（它自己拼 json），而单会话端点走
/// `session_dto()`——那里没有这个字段。于是同一个会话在两个端点上读到两个值，
/// 两边都不报错。现在单会话端点已删除，判据改成「列表必须带、且与 `session_dto` 同源」。
///
/// 反向对照：把 `list_sessions` 里的 `"model": model,` 删掉 → 本用例红。
#[tokio::test]
async fn 列表dto必须带会话模型且与session_dto同源() {
    let (state, dir) = crate::test_support::state("session-dto-model");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;

    // 未指定时：字段必须**存在**（值为 null），而不是整个键消失。
    let resp = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    let rows = crate::test_support::json_body(resp).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == serde_json::json!(sid))
        .expect("列表里必须有这个会话")
        .clone();
    assert!(
        row.get("model").is_some(),
        "列表 DTO 必须带 model 字段（可以为 null，但不能整键缺失）: {row}"
    );
    assert!(row["model"].is_null());

    // 指定后：列表必须回显出这个名字。
    crate::config::session_models::set(&state.db, &sid, "GLM-5.3").unwrap();
    let resp = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    let rows = crate::test_support::json_body(resp).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == serde_json::json!(sid))
        .expect("列表里必须有这个会话")
        .clone();
    assert_eq!(row["model"], "GLM-5.3", "列表 DTO 必须回显会话级模型");

    // 与 `session_dto` 逐字段同源（同一个会话不能两个入口算出两个值）。
    let s = state.db.get_session(&sid).unwrap().expect("会话应存在");
    let dto = session_dto(
        &s,
        crate::workspace::workspaces::dir_exists(&s.cwd),
        Some("GLM-5.3"),
        None,
    );
    assert_eq!(
        row["model"], dto["model"],
        "列表与 `session_dto` 的 model 必须一致"
    );
    assert_eq!(row["cwd_exists"], dto["cwd_exists"]);
    assert_eq!(row["title"], dto["title"]);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话级思考等级：`POST /api/sessions/:id/thinking` 可设可清，且列表 DTO 回显。
///
/// 守的失败模式：前端弹窗点了思考强度、请求成功，但 DTO 不带这个字段 → 刷新后
/// chip 又变回旧等级（同一个会话两处形状不同，消费者只能猜）。
/// 非法等级必须 400：当成「未指定」会静默发错思考参数，而界面看起来已经设过了。
#[tokio::test]
async fn 会话思考等级可设可清且列表dto回显() {
    let (state, dir) = crate::test_support::state("session-thinking");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;

    // ① 非法等级 → 400
    let resp = set_session_thinking(
        State(state.clone()),
        axum::extract::Path(sid.clone()),
        axum::Json(SessionThinkingReq {
            level: "ultra".into(),
        }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "未知等级不得静默当未指定"
    );

    // ② 设合法等级（带空白）→ 200 + 归一后的标准名
    let resp = set_session_thinking(
        State(state.clone()),
        axum::extract::Path(sid.clone()),
        axum::Json(SessionThinkingReq {
            level: " High ".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = crate::test_support::json_body(resp).await;
    assert_eq!(v["level"], "high", "等级必须归一成标准写法: {v}");

    // ③ 列表 DTO 必须回显
    let resp = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    let rows = crate::test_support::json_body(resp).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == serde_json::json!(sid))
        .expect("列表里必须有这个会话")
        .clone();
    assert_eq!(
        row["thinking_level"], "high",
        "列表 DTO 必须回显会话思考等级"
    );

    // ④ 空串 = 清除；字段仍存在且为 null（不是整键缺失）
    let resp = set_session_thinking(
        State(state.clone()),
        axum::extract::Path(sid.clone()),
        axum::Json(SessionThinkingReq {
            level: String::new(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    let rows = crate::test_support::json_body(resp).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == serde_json::json!(sid))
        .unwrap();
    assert!(
        row.get("thinking_level").is_some(),
        "必须带 thinking_level 字段（可以为 null）: {row}"
    );
    assert!(row["thinking_level"].is_null(), "清除后应为 null: {row}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 内置角色的**显示名**只有一个来源（`roles::DEFAULT_NAME`），清单与正文两处必须一致。
///
/// # 为何值得一条用例
///
/// 曾经 `list_agents` 与 `agent_body` 各写一份字面量 `"Worker"`：改名时漏改一处，
/// 症状是「下拉里叫 Default、点开正文页却叫 Worker」——两个端各自都自洽，没有任何报错。
/// 本用例走**两个真实端点**比对，而不是断言常量等于某个字符串（后者改两处也照样绿）。
///
/// 反向对照：把 `builtin_roles()` 里 coder 那一行的 `name` 改回字面量 `"Coder"` → 本用例红（清单与正文页会分成两个名字）；
/// 只改 `agent_body` 那处同理。
#[tokio::test]
async fn 内置角色的显示名在清单与正文两处一致() {
    let (state, dir) = crate::test_support::state("agent-default-name");

    let resp = crate::api::routes::agents::list_agents(
        State(state.clone()),
        Query(crate::api::routes::agents::AgentsQuery::default()),
    )
    .await;
    let body = crate::test_support::json_body(resp).await;
    // 按 id 找，不按「第一个 builtin」找：内置角色池有两个（coder / general-purpose），
    // 清单按 id 排序，第一个是 `coder`，但按 id 找不依赖排序变化。
    let builtin = body["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == serde_json::json!(crate::prompt::roles::DEFAULT_ID))
        .expect("内置默认必须出现在清单里")
        .clone();
    assert_eq!(
        builtin["id"],
        serde_json::json!(crate::prompt::roles::DEFAULT_ID),
        "内置角色的 id 是 setting 里存的值，改名会让已存的绑定失效"
    );
    assert_eq!(
        builtin["name"],
        serde_json::json!(crate::prompt::roles::DEFAULT_NAME),
        "显示名必须取自 `roles::DEFAULT_NAME`"
    );

    let resp = crate::api::routes::agents::agent_body(
        State(state.clone()),
        axum::extract::Path(crate::prompt::roles::DEFAULT_ID.to_string()),
    )
    .await;
    let body = crate::test_support::json_body(resp).await;
    assert_eq!(
        body["name"], builtin["name"],
        "正文页与下拉清单的显示名必须一致，否则改名会漏掉一处而无人发现"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 角色端点的新 DTO 契约：`tools` / `tools_declared` / `team_tools`，
/// 旧 `groups` / `groups_declared` 不再下发；内置池只有 coder 与 general-purpose。
///
/// 反向对照：把 `row()` 里的 `tools_declared` 改回 `groups_declared` → 本用例红；
/// 把 `team_tools` 写死为 true → general-purpose 的断言红。
#[tokio::test]
async fn 角色端点下发tools与team_tools且旧字段不再出现() {
    let _pin = crate::test_support::pin_data_dir("agents-dto");
    let (state, dir) = crate::test_support::state("agents-dto");

    let resp = crate::api::routes::agents::list_agents(
        State(state.clone()),
        Query(crate::api::routes::agents::AgentsQuery::default()),
    )
    .await;
    let body = crate::test_support::json_body(resp).await;
    let agents = body["agents"].as_array().expect("agents 必须是数组");
    let builtin: Vec<&str> = agents
        .iter()
        .filter(|a| a["builtin"] == serde_json::json!(true))
        .map(|a| a["id"].as_str().expect("缺 id"))
        .collect();
    assert_eq!(
        builtin,
        vec![
            crate::prompt::roles::DEFAULT_ID,
            crate::prompt::roles::GENERAL_PURPOSE_ID
        ],
        "内置池 2 项，按 id 排序"
    );
    for a in agents {
        assert!(a.get("tools").is_some(), "行必须带 tools 字段: {a}");
        assert!(
            a.get("tools_declared").is_some(),
            "行必须带 tools_declared 字段: {a}"
        );
        assert!(
            a.get("team_tools").is_some(),
            "行必须带 team_tools 字段: {a}"
        );
        assert!(
            a.get("groups").is_none() && a.get("groups_declared").is_none(),
            "旧字段 groups / groups_declared 不再下发: {a}"
        );
    }
    let coder = agents
        .iter()
        .find(|a| a["id"] == serde_json::json!(crate::prompt::roles::DEFAULT_ID))
        .expect("缺 coder 行");
    assert_eq!(
        coder["tools"],
        serde_json::json!(["read", "edit", "command", "mcp", "ask"]),
        "coder 全部能力组"
    );
    assert_eq!(coder["tools_declared"], serde_json::json!(true));
    assert_eq!(
        coder["team_tools"],
        serde_json::json!(true),
        "coder 开启队友工具"
    );
    assert_eq!(
        coder["dispatchable"],
        serde_json::json!(false),
        "coder 不可派发"
    );
    assert_eq!(coder["entry"], serde_json::json!(true));

    let gp = agents
        .iter()
        .find(|a| a["id"] == serde_json::json!(crate::prompt::roles::GENERAL_PURPOSE_ID))
        .expect("缺 general-purpose 行");
    assert_eq!(
        gp["tools"],
        serde_json::json!(["read", "edit", "command", "mcp"]),
        "general-purpose 四个能力组（无 ask）"
    );
    assert_eq!(gp["tools_declared"], serde_json::json!(true));
    assert_eq!(gp["team_tools"], serde_json::json!(false));
    assert_eq!(gp["dispatchable"], serde_json::json!(true));
    assert_eq!(gp["entry"], serde_json::json!(false));
    assert_eq!(gp["selectable"], serde_json::json!(false));

    let resp = crate::api::routes::agents::agent_body(
        State(state.clone()),
        axum::extract::Path(crate::prompt::roles::GENERAL_PURPOSE_ID.to_string()),
    )
    .await;
    let body = crate::test_support::json_body(resp).await;
    assert_eq!(body["tools"], gp["tools"], "正文页与清单的 tools 一致");
    assert_eq!(body["tools_declared"], serde_json::json!(true));
    assert_eq!(body["team_tools"], serde_json::json!(false));
    assert!(
        body.get("groups").is_none() && body.get("groups_declared").is_none(),
        "正文页也不得再带 groups / groups_declared: {body}"
    );
    assert!(!body["body"].as_str().unwrap_or_default().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话列表必须把「挂起中的提问」标到 `active_run.pending_ask`。
///
/// 前端只订阅当前会话的 SSE；其余会话的提问卡不会到达。没有这个字段，
/// 「别的会话在等人作答」在界面上完全不可见，那个 run 会静默占着活跃位到超时。
/// 反向对照：把 `list_sessions` 里的 `b.pending_ask = pending_runs.contains(...)` 删掉，
/// 本用例红（字段恒 false）。
#[tokio::test]
async fn 列表把挂起提问标到_active_run_pending_ask() {
    let (state, dir) = crate::test_support::state("session-pending-ask");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = state.runs.create_with_images(&sid, "hi", None).unwrap();
    let questions = std::sync::Arc::new(vec![crate::engine::ask::AskQuestion {
        question: "选哪个？".into(),
        header: "选择".into(),
        options: vec![
            crate::engine::ask::AskOption {
                label: "A".into(),
                description: String::new(),
                preview: None,
            },
            crate::engine::ask::AskOption {
                label: "B".into(),
                description: String::new(),
                preview: None,
            },
        ],
        multi_select: false,
    }]);
    let waiter = state
        .tools
        .ask_registry()
        .begin("call-1", &run.id, questions)
        .unwrap();

    let resp = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    let rows = crate::test_support::json_body(resp).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == serde_json::json!(sid))
        .expect("列表里必须有这个会话");
    assert_eq!(
        row["active_run"]["pending_ask"],
        serde_json::json!(true),
        "有挂起提问时必须标 true: {row}"
    );
    assert_eq!(
        row["active_run"]["pending_ask_text"],
        serde_json::json!("选哪个？"),
        "通知要用第一个问题的正文: {row}"
    );

    // 回答/超时/取消后（守卫 drop）必须回到 false
    drop(waiter);
    let resp = list_sessions(
        State(state.clone()),
        Query(ListSessionsQuery { limit: None }),
    )
    .await;
    let rows = crate::test_support::json_body(resp).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == serde_json::json!(sid))
        .unwrap();
    assert_eq!(row["active_run"]["pending_ask"], serde_json::json!(false));
    assert!(
        row["active_run"].get("pending_ask_text").is_none(),
        "没有提问时不得残留问题正文: {row}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 未知的 `/api/*` 路径回 JSON 404 且带可读原因；非 API 路径仍回 SPA 页面。
#[tokio::test]
async fn 未知接口路径返回404而不是页面() {
    use axum::http::header::CONTENT_TYPE;

    let ct_of = |resp: &Response| -> String {
        resp.headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };

    for uri in [
        "/api",
        "/api/nope",
        "/api/runs/does-not-exist",
        "/api/sessions/abc/x/y",
    ] {
        let resp = assets(Uri::from_static(uri)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri} 应 404");
        assert!(
            ct_of(&resp).starts_with("application/json"),
            "{uri} 应回 JSON，实际 {}",
            ct_of(&resp)
        );
        let body = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            v["error"]
                .as_str()
                .is_some_and(|e| e.contains("接口不存在")),
            "{uri} 的 404 应带可读原因：{v}"
        );
    }

    // 非 API 路径的 SPA 回退不得受影响（刷新 /sessions/xxx 这类前端路由靠它）
    for uri in ["/", "/sessions/abc", "/some/spa/route"] {
        let resp = assets(Uri::from_static(uri)).await;
        assert_eq!(resp.status(), StatusCode::OK, "{uri} 应回前端页面");
        assert!(
            ct_of(&resp).starts_with("text/html"),
            "{uri} 实际 {}",
            ct_of(&resp)
        );
    }
}

/// 回归护栏：`/api/rules` 接受 **任一** 工作目录来源（`cwd` 或 `session_id`）。
///
/// 缺陷形状：`RulesQuery` 两个字段都是必填 `String`，序列化层在进 handler 之前就把单源请求
/// 判成 400。而前端恰恰是单源的（`getRules(cwd)`），于是工具弹窗的「项目规则」栏**恒为空**，
/// `.catch()` 又把错误吞掉——用户只看到 0 条、没有任何报错（线上 7610 实测如此）。
/// `resolve_query_cwd` 的双源分支与「会话不存在 404」也因此全是死码。
///
/// 必须走真实 HTTP 抽取器：早先版本直接在 Rust 里构造 `RulesQuery` 字面量，绕过了 serde，
/// 摘掉 `#[serde(default)]` 后测试照样绿——那是假测试。
#[tokio::test]
async fn 规则端点接受单源查询参数() {
    let (state, dir) = crate::test_support::state("rules-agents-single-source");
    let project = dir.join("proj");
    std::fs::create_dir_all(project.join(".coder/rules")).unwrap();
    std::fs::write(
        project.join("AGENTS.md"),
        "# 工作区约定
只读优先
",
    )
    .unwrap();
    std::fs::write(project.join(".coder/rules/x.md"), "规则正文").unwrap();
    let cwd = project.to_string_lossy().into_owned();
    let app = super::router().with_state(state.clone());
    let qs = urlencoding(&cwd);

    let get = |uri: String| {
        let app = app.clone();
        async move { get_json(app, uri).await }
    };
    let names = |v: &serde_json::Value, key: &str| -> Vec<String> {
        v[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };

    // ① 只带 cwd（前端 getRules 的真实形态）
    let (status, v) = get(format!("/api/rules?cwd={qs}")).await;
    assert_eq!(status, StatusCode::OK, "只带 cwd 不得再被判 400");
    assert_eq!(v["cwd"], cwd.as_str());
    assert!(
        names(&v, "rules").contains(&"AGENTS.md".to_string()),
        "AGENTS.md 必须在规则清单里: {v}"
    );

    // ③ 两个都带：cwd 优先（与 resolve_query_cwd 的文档口径一致）
    let other = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let (_status, v) = get(format!(
        "/api/rules?cwd={}&session_id={}",
        qs,
        urlencoding(&other.id)
    ))
    .await;
    assert_eq!(v["cwd"], cwd.as_str(), "显式 cwd 必须压过 session_id");

    // ④ 两者皆空 → 400（这条判据此前不可能被执行到）
    let (status, _) = get("/api/rules".to_string()).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "两个来源都不给时必须报错，而不是悄悄用进程 cwd"
    );

    // ⑤ 会话不存在 → 404，而不是 400/500（前端要能区分「会话没了」）
    let (status, _) = get("/api/rules?session_id=no-such-session".to_string()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：`/api/skills` 必须按 `cwd` 列出**工作区级**技能，并回显生效的层。
///
/// 旧实现不接查询参数（`State` 单一参数），只扫全局目录——工作区里那份技能
/// 在界面上完全不存在，而 `/` 候选与设置页的「技能」一节都靠这个端点。
///
/// 三条断言各守一件事：
/// ① 只带 `cwd` 不得 400（旧 `RulesQuery` 双字段必填的同类缺陷）；
/// ② 工作区那一层的条目与 `layer` 必须出现（否则前端只能说「有 1 个技能」，说不出它在哪）；
/// ③ 两源都不给时仍返回 200（全局那一层照样存在）——设置页没打开会话也要能查。
#[tokio::test]
async fn 技能端点按cwd列出工作区层() {
    let (state, dir) = crate::test_support::state("skills-route");
    let ws = dir.join("ws");
    let sdir = ws.join(".coder/skills/proj-only");
    std::fs::create_dir_all(&sdir).unwrap();
    std::fs::write(
        sdir.join("SKILL.md"),
        "---\nname: proj-only\ndescription: 项目技能\n---\n正文",
    )
    .unwrap();
    // 全局层钉到一个不存在的目录：列出来的那条只可能来自工作区。
    let empty_global = dir.join("no-such-skills");
    state
        .db
        .set_setting("skills_dir", &empty_global.to_string_lossy())
        .unwrap();
    let cwd = ws.to_string_lossy().into_owned();
    let app = super::router().with_state(state.clone());

    let (status, v) = get_json(
        app.clone(),
        format!("/api/skills?cwd={}", urlencoding(&cwd)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "只带 cwd 不得被判 400: {v}");
    let rows = v["skills"].as_array().cloned().unwrap_or_default();
    let names: Vec<&str> = rows.iter().filter_map(|r| r["name"].as_str()).collect();
    assert_eq!(names, vec!["proj-only"], "工作区技能必须被列出: {v}");
    assert_eq!(
        rows[0]["layer"], "workspace",
        "必须如实报出它来自哪一层（同名覆盖后仍要能看出谁生效）: {v}"
    );
    // 两层目录清单：顺序即优先级，且 `exists` 是真实探测
    let dirs = v["dirs"].as_array().cloned().unwrap_or_default();
    let layers: Vec<&str> = dirs.iter().filter_map(|d| d["layer"].as_str()).collect();
    assert_eq!(layers, vec!["workspace", "global"], "{v}");
    let exists: Vec<bool> = dirs.iter().filter_map(|d| d["exists"].as_bool()).collect();
    assert_eq!(
        exists,
        vec![true, false],
        "`exists` 必须是真探测（只有 .coder/skills 存在）: {v}"
    );

    // 两源都不给：不报错，只剩全局那一层
    let (status, v) = get_json(app, "/api/skills".to_string()).await;
    assert_eq!(status, StatusCode::OK, "没有工作区也必须能查全局层: {v}");
    assert_eq!(
        v["dirs"].as_array().map(|a| a.len()),
        Some(1),
        "无 cwd 时只有全局那一层: {v}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：待执行条目可在开始前被**编辑**（手机端队列条上的 ✎）。
///
/// 三条不变量：
/// ① 回显必须来自服务端落库的那一份（不是把请求体原样吐回来）；
/// ② 只改正文 —— `mode`（只读）必须活下来，否则「编辑」就成了静默扩权的入口；
/// ③ 归属与时效都要判：别的会话的条目 404，已被出队的条目 404（且不凭空造条目）。
#[tokio::test]
async fn 编辑排队任务只改正文且校验归属() {
    let (state, dir) = crate::test_support::state("queue-edit-route");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let other = db
        .create_session(&dir.join("other").to_string_lossy())
        .unwrap()
        .id;
    let q = db.enqueue_run(&sid, "原正文", None).unwrap();

    // ① 正常编辑：200 + 回显服务端落库的那一份；mode 原样保留
    let resp = runs::update_queue(
        State(state.clone()),
        AxumPath((sid.clone(), q.id)),
        Json(QueueEditReq {
            content: "改后的正文".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = crate::test_support::json_body(resp).await;
    assert_eq!(v["content"], "改后的正文", "回显应来自服务端: {v}");
    let stored = db.get_queued_run(q.id).unwrap().unwrap();
    assert_eq!(stored.content, "改后的正文");

    // ② 空正文 → 400（与提交同口径），且库内一个字都没动
    let resp2 = runs::update_queue(
        State(state.clone()),
        AxumPath((sid.clone(), q.id)),
        Json(QueueEditReq {
            content: "   ".into(),
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        db.get_queued_run(q.id).unwrap().unwrap().content,
        "改后的正文"
    );

    // ③ 别的会话的条目 → 404（不得跨会话改别人的待执行任务）
    let resp3 = runs::update_queue(
        State(state.clone()),
        AxumPath((other, q.id)),
        Json(QueueEditReq {
            content: "越权".into(),
        }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        db.get_queued_run(q.id).unwrap().unwrap().content,
        "改后的正文"
    );

    // ④ 已被出队（等价于不存在）→ 404，且不凭空造出条目
    db.remove_queued_run(q.id).unwrap();
    let resp4 = runs::update_queue(
        State(state.clone()),
        AxumPath((sid.clone(), q.id)),
        Json(QueueEditReq {
            content: "来晚了".into(),
        }),
    )
    .await;
    assert_eq!(resp4.status(), StatusCode::NOT_FOUND);
    assert!(db.list_queued_runs(&sid).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 查询参数值转义（测试里手搓，避免为一个断言引入 crate）。
fn urlencoding(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 模型用途视图（`GET /api/settings` 的 `model_purposes` / `model_references`）
//
// 这三条钉住的是「界面看到的生效模型必须与执行期用到的模型同源」：
// 解析链只有一处实现（`settings::resolve_model`），端点只做投影。
// 端点若自己再推一遍，就会与执行期实际使用的模型分叉——那是本功能最坏的失效形态。
// ---------------------------------------------------------------------------

/// 用途视图反映解析链，且每一项都带 `bound` / `effective` / `source`。
#[tokio::test]
async fn 设置视图带出各用途的生效模型与来源() {
    let (state, dir) = crate::test_support::state("settings-purposes");
    crate::config::settings::save_models(
        &state.db,
        &[
            settings_model("默认", "http://d"),
            settings_model("便宜", "http://c"),
        ],
        "默认",
    )
    .unwrap();

    let body = crate::test_support::json_body(get_settings(State(state.clone())).await).await;

    // 默认模型（主对话）
    let chat = body["model_purposes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "chat")
        .unwrap();
    assert_eq!(chat["bound"], "默认");
    assert_eq!(chat["effective"], "默认");
    assert_eq!(chat["source"], "default");
    assert_eq!(
        body["model_purposes"].as_array().unwrap().len(),
        3,
        "三条用途：主对话 + 会话标题 + 指令优化"
    );
    let kinds: Vec<&str> = body["model_purposes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["kind"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(kinds, vec!["chat", "title", "polish"], "用途视图恰为三条");

    // 引用表：删除提示据此生成（少一项就会出现「删了才发现某用途指向它」）
    assert_eq!(body["model_references"]["默认"][0], "默认模型");

    // 用途视图里有「会话标题」这一行：它的绑定为空时**跟随默认模型**（链的第二层），
    // 而不是报成「无可用模型」——这两件事在界面上完全同形，用户会去排查一个不存在的故障。
    let title = body["model_purposes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "title")
        .expect("用途视图必须含会话标题这一行（否则设置页里没有它的绑定入口）");
    assert_eq!(title["bound"], "", "未绑定时 binding 为空 = 跟随默认模型");
    assert_eq!(title["configured"], false);
    assert_eq!(title["effective"], "默认", "未绑定时生效值就是默认模型");
    assert_eq!(title["source"], "default", "来源必须如实说是「默认模型」");

    // 思考可选项与降级状态由后端下发（前端不硬编码等级表/格式表）
    assert_eq!(body["thinking"]["levels"][0], "off");
    assert_eq!(body["thinking"]["levels"][6], "max");
    assert_eq!(body["thinking"]["formats"][0], "auto");
    assert_eq!(body["thinking"]["effort_modes"][0], "auto");
    assert!(body["thinking"]["degraded"].is_array());

    std::fs::remove_dir_all(&dir).ok();
}

/// 场景：前端「修改模型」只发 `llm_models`（不带 `llm_active`）——用户只改了一个模型的
/// 上下文窗口，`put_settings` 却无条件 `or_else(|| models.first())` 把默认模型换成了
/// 列表首项。后果不是界面小错位：**后续所有回合都跑在另一个上游上**，额度烧在不该烧的
/// 账号上，而界面上的「默认」徒标也跟着换了；用户只能看到「额度莫名其妙没了」。
///
/// 判据三条（缺一不可）：
/// ① 不传 `llm_active` 且原值仍在列表里 → **保留原值**；
/// ② 显式传 `llm_active` → 用它（切默认仍可用）；
/// ③ 原值已不在列表里（改名/删除）→ 才回落首个（否则默认指向不存在的名字）。
///
/// 反向对照（已实测）：把 `active` 算回 `req.llm_active.or_else(|| models.first())`
/// → ① 立即变红（默认模型变成了 A）。
#[tokio::test]
async fn 改模型不得静默重置默认模型() {
    let (state, dir) = crate::test_support::state("settings-llm-active-keep");
    let put_models =
        |models: Vec<crate::config::settings::ModelCfg>, active: Option<&str>| SettingsPut {
            thinking_level: None,
            skills_dir: None,
            llm_models: Some(models),
            llm_active: active.map(str::to_string),
            lan_enabled: None,
            lan_auth_enabled: None,
            ask_timeout_secs: None,
            goal_enabled: None,
            goal_token_budget: None,
            goal_max_turns: None,
            goal_max_active_minutes: None,
            goal_model_proposed: None,
            llm_title_model: None,
            llm_polish_model: None,
            model_sync_interval_secs: None,
            model_sync_ignored: None,
            model_sync_removed: None,
            tavily_api_keys: None,
        };

    // 初始：两个模型，默认第二个（刻意不是列表首项）
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(
            vec![
                settings_model("A", "http://a"),
                settings_model("B", "http://b"),
            ],
            Some("B"),
        )),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::config::settings::default_model_name(&state.db), "B");

    // ① 只改模型内容（不带 llm_active）→ 默认必须仍是 B
    let mut changed = settings_model("B", "http://b");
    changed.context_window = 123_456;
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(
            vec![settings_model("A", "http://a"), changed],
            None,
        )),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::config::settings::default_model_name(&state.db),
        "B",
        "改一个模型的字段不得把默认模型换成列表首项（真事故：额度烧在另一个上游上）"
    );
    assert_eq!(
        crate::config::settings::model_by_name(&state.db, "B")
            .unwrap()
            .context_window,
        123_456,
        "改的那个字段本身当然要落库"
    );

    // ② 显式切默认 → 必须生效（修缺陷不能把「切默认」一起堵死）
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(
            vec![
                settings_model("A", "http://a"),
                settings_model("B", "http://b"),
            ],
            Some("A"),
        )),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::config::settings::default_model_name(&state.db), "A");

    // ③ 默认模型被删 → 才回落首个（不能指着不存在的名字）
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(vec![settings_model("B", "http://b")], None)),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::config::settings::default_model_name(&state.db),
        "B",
        "原默认模型已不在列表里时必须回落首个，否则默认指向一个不存在的名字"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// 清空模型库 ≠「以后也别同步回来」。
///
/// 缺陷是 2026-12 在真机上实测踩到的（部署后手点 API）：清空 `llm_models` 后 49 条全被
/// 差集记成「已忽略」，再同步 `added=0`——看上去像同步坏了，用户只能靠面板里那个
/// 「全部恢复」才能自救，而那时他已经忘了自己是怎么把库清空的。
///
/// **顺带确认的边界**：清空后把模型补回来时，默认模型必须有值（`active` 计算已包含
/// 「库里为空 → 回落首个」这条）；这里一并钉死，免得以后又把那条规则改掉。
///
/// 反向对照（已实测）：恢复 `tombstone_deleted` 的无条件调用 → 第二条断言红（left: 2, right: 0）。
#[tokio::test]
async fn 清空模型库不得把全部条目记成已忽略() {
    let (state, dir) = crate::test_support::state("settings-clear-models");
    let put_models =
        |models: Vec<crate::config::settings::ModelCfg>, active: Option<&str>| SettingsPut {
            thinking_level: None,
            skills_dir: None,
            llm_models: Some(models),
            llm_active: active.map(str::to_string),
            lan_enabled: None,
            lan_auth_enabled: None,
            ask_timeout_secs: None,
            goal_enabled: None,
            goal_token_budget: None,
            goal_max_turns: None,
            goal_max_active_minutes: None,
            goal_model_proposed: None,
            llm_title_model: None,
            llm_polish_model: None,
            model_sync_interval_secs: None,
            model_sync_ignored: None,
            model_sync_removed: None,
            tavily_api_keys: None,
        };
    // 两条自动发现条目（来源标记 = 差集会计账的那一类）
    let mut auto_a = settings_model("A", "http://gw/v1");
    auto_a.source = crate::config::settings::discovery::SOURCE_LOCAL_GATEWAY.into();
    let mut auto_b = settings_model("B", "http://gw/v1");
    auto_b.source = crate::config::settings::discovery::SOURCE_LOCAL_GATEWAY.into();
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(vec![auto_a.clone(), auto_b.clone()], Some("A"))),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);

    // ① 清空模型库：不得把这两条记成「已忽略」
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(Vec::new(), None)),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::config::settings::load_models(&state.db).len(), 0);
    assert_eq!(
        crate::config::settings::discovery::load_ignored(&state.db)
            .unwrap()
            .len(),
        0,
        "清空的语义是「不要这些模型」，不是「以后也别同步回来」"
    );

    // ② 把模型补回来 → 默认模型必须是列表里真实存在的名字（不能是空串）
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(vec![auto_a.clone(), auto_b.clone()], None)),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::config::settings::load_models(&state.db).len(), 2);
    assert_eq!(
        crate::config::settings::default_model_name(&state.db),
        "A",
        "默认模型是空串而列表非空时必须补一个，否则所有用途静默回落到 mock"
    );

    // ③ 只改一项（“全部恢复”按钮就是这么发的：只有 model_sync_ignored）——**不传 llm_active**
    // 就不得把它写空。这是 `llm_models` 与 `llm_active` 分支之间那条边：只要路由把“没传”读成
    // “传了空串”，只改一项的补丁就会把默认模型抹掉（本仓真实踩到过）。
    let res = put_settings(
        State(state.clone()),
        axum::Json(SettingsPut {
            thinking_level: None,
            skills_dir: None,
            llm_models: None,
            llm_active: None,
            lan_enabled: None,
            lan_auth_enabled: None,
            ask_timeout_secs: None,
            goal_enabled: None,
            goal_token_budget: None,
            goal_max_turns: None,
            goal_max_active_minutes: None,
            goal_model_proposed: None,
            llm_title_model: None,
            llm_polish_model: None,
            model_sync_interval_secs: None,
            model_sync_ignored: Some(Vec::new()),
            model_sync_removed: None,
            tavily_api_keys: None,
        }),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::config::settings::default_model_name(&state.db),
        "A",
        "只改一项的补丁不得把默认模型写空"
    );

    // ④ 改**显示名**（功能面板之外最常见的编辑）：不得把旧名字记成「已删除」。
    // 前端改名只发 `llm_models`、不带 `model_sync_removed`，差集看到的是「旧行消失、新行出现」。
    let mut renamed = auto_a.clone();
    renamed.name = "A 改名后".into();
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(vec![renamed.clone(), auto_b.clone()], None)),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::config::settings::discovery::load_ignored(&state.db)
            .unwrap()
            .len(),
        0,
        "改名不是删除：记了忽略，用户以后想再要这个 id 就会被同步无声跳过"
    );

    // ⑤ 真删（模型根本不在新列表里）照常记账
    let res = put_settings(
        State(state.clone()),
        axum::Json(put_models(vec![renamed], None)),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::config::settings::discovery::load_ignored(&state.db)
            .unwrap()
            .len(),
        1,
        "真删的条目必须被记住，否则周期同步会把它加回来"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// **读库失败不得被压成成功**：`POST /api/models/discover-local` 在 `apply_discovery` 成功之后
/// 还要读一次默认模型（`active`）。旧写法 `.unwrap_or_default()` 把这次读失败压成空串，
/// 响应仍是 200 且 `ok:true`、`active` 为空串，把库故障伪装成「没有生效模型」。
///
/// 造故障的手段与 `kv.rs` / `health::tests` 同形（只用生产读路径，无测试后门）：毒化整把
/// 连接锁会先让 `apply_discovery` 失败，测不到本处；这里改为把 `settings` 表换成视图，
/// 只让 `key='llm_active'` 的读取报错（`json_extract` 对非法 JSON 报 `malformed JSON`），
/// 其余键照常可读——于是 `apply_discovery`（发现集为空、无改动故不写库也不读 `llm_active`）
/// 成功，故障恰好落在随后那一次 active 读取上。
///
/// 反向对照（已实测）：恢复 `.unwrap_or_default()` → 本用例在状态码断言处红（200 ≠ 500）。
#[tokio::test]
async fn 本地模型发现读默认模型失败必须报500而不是空active() {
    let (state, dir) = crate::test_support::state("settings-discover-active-read-fail");

    // 桩网关：`data: []` → 发现集为空，`apply_discovery` 无改动（不写库、不读 llm_active）。
    let app = Router::new().route(
        "/v1/models",
        get(|| async { axum::Json(serde_json::json!({ "data": [] })) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    state.db.set_setting("llm_active", "A").unwrap();

    let req = || LocalDiscoveryReq {
        base_url: format!("http://{addr}/v1"),
        api_key: "k".into(),
    };

    // 前置：健康的库上同一请求必须成功并如实回 active（否则下面 500 可能因别的原因成立）。
    let ok_resp = discover_local_models(State(state.clone()), axum::Json(req())).await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_body = crate::test_support::json_body(ok_resp).await;
    assert_eq!(ok_body["ok"], true);
    assert_eq!(
        ok_body["active"], "A",
        "正常路径必须原样回在读库里的默认模型"
    );

    // 故障注入：只有 key='llm_active' 的读取会失败，其余键仍正常。
    {
        let conn = state.db.lock().unwrap();
        conn.execute_batch(concat!(
            "ALTER TABLE settings RENAME TO settings_real; ",
            "CREATE VIEW settings AS ",
            "SELECT key, CASE WHEN key = 'llm_active' ",
            "THEN json_extract(key, '$.x') ",
            "ELSE value END AS value ",
            "FROM settings_real;",
        ))
        .unwrap();
    }
    assert!(
        state.db.get_setting("llm_active").is_err(),
        "前置自检：故障注入未生效"
    );
    assert!(
        state.db.get_setting("llm_models").is_ok(),
        "前置自检：只能让目标键读失败，其它键必须照常可读"
    );

    let resp = discover_local_models(State(state.clone()), axum::Json(req())).await;
    assert_eq!(
        resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "读默认模型失败是服务端故障，不得返回成功"
    );
    let body = crate::test_support::json_body(resp).await;
    assert!(
        body.get("ok").is_none(),
        "失败时不得带 ok:true（把读失败说成发现成功）: {body}"
    );
    assert!(
        body.get("active").is_none(),
        "读失败不得被压成空 active（那等于宣称「没有生效模型」）: {body}"
    );
    let msg = body["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains("错误编号 err-"),
        "500 必须带可检索的错误编号: {body}"
    );
    assert!(
        !msg.contains("malformed") && !msg.contains("JSON"),
        "内部库措辞不得回显给客户端: {body}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

///
/// 为什么必须有这一条：设置项曾出现过「只在读侧存在」的形态
/// 而 `SettingsPut` 里没有同名字段，于是 PUT 上去被 serde 静默丢掉
/// 且返回 204。用户改了、刷新又变回去，而日志/响应/界面都没有任何异常。
/// 那时的测试也全绿：只测了「读缺省值」与「乱写回落默认」，没测「写进去能不能读出来」。
///
/// 反向对照：把 `SettingsPut` 的 `ask_timeout_secs` 字段改名（或删掉）→
/// 本用例在 `assert_eq!(body["ask_timeout_secs"], 42)` 处红。
#[tokio::test]
async fn 提问超时可写可读且两侧钳制同口径() {
    let (state, dir) = crate::test_support::state("settings-ask-timeout");
    let put = |n: Option<u64>| SettingsPut {
        thinking_level: None,
        skills_dir: None,
        llm_models: None,
        llm_active: None,
        lan_enabled: None,
        lan_auth_enabled: None,
        ask_timeout_secs: n,
        goal_enabled: None,
        goal_token_budget: None,
        goal_max_turns: None,
        goal_max_active_minutes: None,
        goal_model_proposed: None,
        llm_title_model: None,
        llm_polish_model: None,
        model_sync_interval_secs: None,
        model_sync_ignored: None,
        model_sync_removed: None,
        tavily_api_keys: None,
    };
    let body_of = |state: &crate::platform::state::SharedState| get_settings(State(state.clone()));

    // 缺省：GET 必须如实回显生效值（= 普通对话缺省时限），而不是 0。
    let body = crate::test_support::json_body(body_of(&state).await).await;
    assert_eq!(
        body["ask_timeout_secs"],
        crate::engine::ask::ANSWER_TIMEOUT_SECS,
        "GET 必须回显生效值，否则界面只能建一个看着像 0 的输入框"
    );

    // 写入 → 读回（**这一条就是那个静默丢字的缺口**）
    let res = put_settings(State(state.clone()), axum::Json(put(Some(42)))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::engine::ask::setting_ask_timeout(&state.db), 42);
    let body = crate::test_support::json_body(body_of(&state).await).await;
    assert_eq!(body["ask_timeout_secs"], 42, "写进去必须能读回来");

    // 钳制：低于下限抬到下限（读侧同口径）
    put_settings(State(state.clone()), axum::Json(put(Some(1)))).await;
    assert_eq!(
        crate::engine::ask::setting_ask_timeout(&state.db),
        crate::engine::ask::ASK_TIMEOUT_MIN_SECS
    );

    // 钳制：超上限收到硬顶
    put_settings(
        State(state.clone()),
        axum::Json(put(Some(crate::engine::ask::ASK_TIMEOUT_MAX_SECS + 50))),
    )
    .await;
    assert_eq!(
        crate::engine::ask::setting_ask_timeout(&state.db),
        crate::engine::ask::ASK_TIMEOUT_MAX_SECS
    );

    // 省略该字段 = 不动它（前端各分区局部保存互不干扰）
    put_settings(State(state.clone()), axum::Json(put(Some(60)))).await;
    put_settings(State(state.clone()), axum::Json(put(None))).await;
    assert_eq!(
        crate::engine::ask::setting_ask_timeout(&state.db),
        60,
        "省略字段必须是「不动」，否则另一个分区的一次保存会把它重置"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// `llm_title_model`（会话标题模型）：**能写也能读**，且**不影响**默认模型。
///
/// 为什么必须有一条「写进去能不能读出来」：这个项目已经踩过一次「只在读侧存在」的
/// 形态——写侧没有同名字段，PUT 被 serde 静默丢掉并返回 204，用户改了刷新又变回去，
/// 而日志/响应/界面都没任何异常。
///
/// 第二条判据同样重要：它是一条**辅助用途**的绑定，不得在写时被「改成默认模型」
/// 那类推导顺手重算（2026-10-29 那次默认模型被静默重置的事故同形）。
///
/// 反向对照（已实测）：把 `put_settings` 里写这个键的那一段删掉 → 第一条红（读到空串）。
#[tokio::test]
async fn 标题模型可写可读且不影响默认模型() {
    let (state, dir) = crate::test_support::state("settings-title-model");
    let put =
        |title: Option<&str>, models: Option<Vec<crate::config::settings::ModelCfg>>| SettingsPut {
            thinking_level: None,
            skills_dir: None,
            llm_models: models,
            llm_active: None,
            lan_enabled: None,
            lan_auth_enabled: None,
            ask_timeout_secs: None,
            goal_enabled: None,
            goal_token_budget: None,
            goal_max_turns: None,
            goal_max_active_minutes: None,
            goal_model_proposed: None,
            llm_title_model: title.map(str::to_string),
            llm_polish_model: None,
            model_sync_interval_secs: None,
            model_sync_ignored: None,
            model_sync_removed: None,
            tavily_api_keys: None,
        };

    // 先写入两个模型，默认是 A
    let res = put_settings(
        State(state.clone()),
        axum::Json(put(
            None,
            Some(vec![
                settings_model("A", "http://a"),
                settings_model("便宜", "http://c"),
            ]),
        )),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::config::settings::default_model_name(&state.db), "A");

    // ① 写绑定 → GET 如实回显
    let res = put_settings(State(state.clone()), axum::Json(put(Some("便宜"), None))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    let body = crate::test_support::json_body(get_settings(State(state.clone())).await).await;
    assert_eq!(body["llm_title_model"], "便宜", "写进去必须能读出来");
    assert_eq!(
        body["model_purposes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == "title")
            .unwrap()["effective"],
        "便宜",
        "用途视图必须反映绑定（否则界面说 A、实际用 B）"
    );
    assert_eq!(
        crate::config::settings::default_model_name(&state.db),
        "A",
        "改标题模型不得连带改默认模型"
    );

    // ② 空串 = 清除绑定、回到跟随默认（不是 400，也不是保留旧值）
    let res = put_settings(State(state.clone()), axum::Json(put(Some(""), None))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::config::settings::title_model_name(&state.db), "");
    assert_eq!(
        crate::config::settings::title_model(&state.db)
            .unwrap()
            .name,
        "A",
        "清除绑定后应回到默认模型"
    );

    // ③ 省略该字段 = 不动它（各分区局部保存互不干扰）
    put_settings(State(state.clone()), axum::Json(put(Some("便宜"), None))).await;
    put_settings(State(state.clone()), axum::Json(put(None, None))).await;
    assert_eq!(
        crate::config::settings::title_model_name(&state.db),
        "便宜",
        "省略字段必须是「不动」，否则别的分区保存一次就会把它重置"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// 重新生成标题的端点：**不要求会话仍是默认标题**，原文取第一条 user 正文。
///
/// 三条判据（每一条都对应一个具体的错误实现）：
/// ① 已手改过的标题也能被重新生成（否则用户只好手打，而这就是他想让模型做的事）；
/// ② 原文**固定取第一条** user 正文（取「最后一条」会让同一会话反复生成出不同题材的标题）；
/// ③ 没有正文时回 **400 + 可执行文案**，且**不发上游请求**（否则模型对着 system 编一个，
///    正是「会话标题生成器」那个线上缺陷）。
///
/// 反向对照（已实测）：把 `regenerate_for_session` 里的 `first_user_content` 换成
/// 「取最后一条」→ ② 变红；把它改回「先过 `is_default_title`」→ ① 变红。
#[tokio::test]
async fn 重新生成标题用第一条user正文且不受默认标题闸门限制() {
    use axum::extract::State as AxumState;
    use axum::routing::post;
    use axum::Router;

    let (state, dir) = crate::test_support::state("title-regenerate");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    // 用户已经手改过标题：自动生成的闸门（`is_default_title`）会拒绝，重新生成不该拒绝。
    state.db.rename_session(&sid, "用户手改的标题").unwrap();

    use crate::platform::db::NewMessage;
    let m1 = state
        .db
        .insert_message(&sid, NewMessage::user("把登录页面的跳转修一下"))
        .unwrap();
    state
        .db
        .insert_message(&sid, NewMessage::user("顺便看看侧栏的排序"))
        .unwrap();
    let _ = m1;

    // 桩网关记录收到的 user 正文，回一个固定标题
    #[derive(Clone)]
    struct St {
        seen: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    }
    async fn handler(
        AxumState(st): AxumState<St>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        st.seen.lock().unwrap().push(body);
        axum::Json(serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": "修复登录跳转"},
                "finish_reason": "stop"
            }]
        }))
    }
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St { seen: seen.clone() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 标题用途单独绑一个模型：证明端点走的是 `Purpose::Title` 那条链，而不是主对话的。
    let cfg = crate::config::settings::ModelCfg {
        name: "标题模型".into(),
        base_url: format!("http://{addr}/v1"),
        api_key: "k".into(),
        model: "title-m".into(),
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(&state.db, &[cfg], "标题模型").unwrap();
    state
        .db
        .set_setting(crate::config::settings::TITLE_MODEL_KEY, "标题模型")
        .unwrap();

    let resp = regenerate_title(State(state.clone()), AxumPath(sid.clone())).await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = crate::test_support::json_body(resp).await;
    assert_eq!(body["title"], "修复登录跳转", "必须如实返回入库的那个值");
    assert_eq!(
        state.db.get_session(&sid).unwrap().unwrap().title,
        "修复登录跳转",
        "用户手改过的标题也必须能被重新生成覆盖（这就是这个功能的意义）"
    );

    // ② 原文是**第一条** user 正文。
    //    取一份副本再释放锁：下面还要 `.await`，而 `MutexGuard` 跨 `await` 持着会被
    //    clippy 拦（`await_holding_lock`），也确实可能在 await 期间卡住别的读者。
    let (sent_len, text) = {
        let sent = seen.lock().unwrap();
        assert_eq!(sent.len(), 1, "一次生成只发一个请求");
        let user = sent[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "user")
            .expect("请求里必须有 user 消息");
        (
            sent.len(),
            user["content"].as_str().unwrap_or("").to_string(),
        )
    };
    assert_eq!(sent_len, 1);
    assert!(
        text.contains("登录页面的跳转"),
        "重新生成固定用第一条 user 正文（否则同一会话每次得到不同题材的标题）: {text}"
    );
    assert!(!text.contains("侧栏的排序"), "不得用最后一条消息: {text}");

    // ③ 没有正文的会话：400 + 可执行文案，且**不发上游请求**
    let sid2 = state.db.create_session(&cwd).unwrap().id;
    let before = seen.lock().unwrap().len();
    let resp = regenerate_title(State(state.clone()), AxumPath(sid2.clone())).await;
    assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(
        seen.lock().unwrap().len(),
        before,
        "没有正文时不得发上游请求（发了就会拿到模型自己编的名字）"
    );

    // 会话不存在 → 404（不是 400：客户端据此走「会话已删」分支）
    let resp = regenerate_title(State(state.clone()), AxumPath("__nope__".to_string())).await;
    assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);

    std::fs::remove_dir_all(&dir).ok();
}

/// `PUT /api/settings` 必须拒收**未知字段**（422），不得静默丢弃。
///
/// 为什么：设置项曾出现过被这样吃掉一次——前端 PUT 了，serde 认不得，
/// 直接丢，仍然回 204。用户看到的是「改了、刷新又回去」，而三处日志都是空的。
/// 拒收把它变成一个必现的 422。
///
/// 反向对照：去掉 `#[serde(deny_unknown_fields)]` → 本用例在 422 那一行红（得到 204）。
#[tokio::test]
async fn 设置写入拒收未知字段而不是静默丢弃() {
    // 直接走 serde：handler 的参数类型就是它，反序列化点与真实请求同一个。
    let bad =
        serde_json::from_value::<SettingsPut>(serde_json::json!({ "ask_timeout_secs_typo": 3 }));
    assert!(
        bad.is_err(),
        "未知字段必须反序列化失败（否则前端写错字段名永远是静默无效）"
    );

    // 已知字段仍然接受
    let good = serde_json::from_value::<SettingsPut>(serde_json::json!({ "ask_timeout_secs": 42 }));
    assert!(good.is_ok(), "认识的字段不得被拒：{:?}", good.err());

    // 省略全部字段是合法请求（PUT 是合并语义）
    let empty = serde_json::from_value::<SettingsPut>(serde_json::json!({}));
    assert!(empty.is_ok(), "空对象必须合法（合并语义）");
}

/// 测试用最小模型配置（字段多了以后不再逐处重复字面量）。
fn settings_model(name: &str, base: &str) -> crate::config::settings::ModelCfg {
    crate::config::settings::ModelCfg {
        name: name.into(),
        base_url: base.into(),
        model: format!("{name}-id"),
        ..crate::config::settings::ModelCfg::default()
    }
}

// ------------------------------------------------------------------
// ask_user_question：回答端点（唤醒阻塞中的工具调用）
// ------------------------------------------------------------------

/// 挂起一次真实的提问（与 `ask::execute` 走**同一条**注册路径），返回等待端供断言。
fn pending_ask(state: &SharedState, call_id: &str, run_id: &str) -> crate::engine::ask::AskWaiter {
    let questions = crate::engine::ask::parse_questions(&serde_json::json!({
        "questions": [{
            "question": "用哪种鉴权？",
            "header": "鉴权",
            "options": [
                {"label": "Cookie", "description": "浏览器自动携带"},
                {"label": "Bearer", "description": "需要显式带上头"},
            ],
        }]
    }))
    .expect("夹具的问题必须合法");
    state
        .tools
        .ask_registry()
        .begin(call_id, run_id, std::sync::Arc::new(questions))
        .expect("登记挂起提问")
}

/// 回答端点必须真的**唤醒**挂起的工具调用，并把载荷原样投递过去。
///
/// 这是「模型提问 → 用户作答」这条链路的唯一交付口：端点若只回 200 却不投递，
/// 表现就是用户点了提交、卡片转圈、run 一直到超时才继续（最难排查的一种「没用」）。
#[tokio::test]
async fn 回答端点把答案投递给挂起的提问() {
    let (state, dir) = crate::test_support::state("answer-ok");
    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let run = state
        .db
        .create_run(&session.id, "帮我定鉴权", None)
        .unwrap();
    let mut waiter = pending_ask(&state, "call_ask", &run.id);
    assert_eq!(state.tools.ask_registry().stats().pending, 1);

    let resp = runs::answer_run(
        axum::extract::State(state.clone()),
        axum::extract::Path(run.id.clone()),
        axum::Json(AnswerReq {
            call_id: "call_ask".into(),
            cancelled: false,
            note: "顺手更新文档".into(),
            answers: vec![crate::engine::ask::AnswerReq {
                question_index: 0,
                selected: vec!["Bearer".into()],
                custom: String::new(),
            }],
        }),
    )
    .await;
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::ACCEPTED,
        "投递成功应为 202"
    );
    let got = waiter.rx.try_recv().expect("等待端必须被唤醒");
    assert_eq!(got.note, "顺手更新文档");
    assert_eq!(got.answers[0].selected, vec!["Bearer".to_string()]);
    assert_eq!(
        state.tools.ask_registry().stats().pending,
        0,
        "投递后条目必须被摘掉（否则守卫之外的路径会残留）"
    );
    assert_eq!(state.tools.ask_registry().stats().answered_total, 1);
    std::fs::remove_dir_all(&dir).ok();
}

/// 各条拒绝路径的状态码与「不得误摘条目」的保证。
///
/// 重点在最后一条：校验失败**必须发生在摘除之前**。否则用户提交一份过期载荷（选项已被
/// 新一轮修改）会把那条挂起的提问一并毁掉——用户再点一次正确的提交也送不到了。
#[tokio::test]
async fn 回答端点拒绝非法载荷但不毁掉挂起的提问() {
    let (state, dir) = crate::test_support::state("answer-reject");
    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let run = state
        .db
        .create_run(&session.id, "帮我定鉴权", None)
        .unwrap();
    let mut waiter = pending_ask(&state, "call_ask", &run.id);

    let post = |state: SharedState, run_id: String, req: AnswerReq| async move {
        runs::answer_run(
            axum::extract::State(state),
            axum::extract::Path(run_id),
            axum::Json(req),
        )
        .await
    };
    let answer = |selected: Vec<String>| crate::engine::ask::AnswerReq {
        question_index: 0,
        selected,
        custom: String::new(),
    };

    // ① 任务不存在 → 404（不得把打错的任务 id 说成「提问已过期」）
    let resp = post(
        state.clone(),
        "no-such-run".into(),
        AnswerReq {
            call_id: "call_ask".into(),
            cancelled: false,
            note: String::new(),
            answers: vec![],
        },
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);

    // ② 空 call_id → 400
    let resp = post(
        state.clone(),
        run.id.clone(),
        AnswerReq {
            call_id: "   ".into(),
            cancelled: false,
            note: String::new(),
            answers: vec![],
        },
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);

    // ③ 没有该 call_id 的挂起提问 → 409（前端应刷新，而不是重试）
    let resp = post(
        state.clone(),
        run.id.clone(),
        AnswerReq {
            call_id: "call-other".into(),
            cancelled: false,
            note: String::new(),
            answers: vec![],
        },
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);

    // ④ 提问属于别的任务 → 409（用**另一个会话**的任务，避免被 idx_runs_one_active 挡住）
    let session2 = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let other = state
        .db
        .create_run(&session2.id, "另一个任务", None)
        .unwrap();
    let resp = post(
        state.clone(),
        other.id.clone(),
        AnswerReq {
            call_id: "call_ask".into(),
            cancelled: false,
            note: String::new(),
            answers: vec![],
        },
    )
    .await;
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::CONFLICT,
        "别的任务的提问不得被本任务回答"
    );
    assert_eq!(
        state.tools.ask_registry().stats().pending,
        1,
        "归属不匹配不得摘掉挂起的提问"
    );

    // ⑤ 载荷非法（选了不存在的选项）→ 400，且**条目仍在**
    let resp = post(
        state.clone(),
        run.id.clone(),
        AnswerReq {
            call_id: "call_ask".into(),
            cancelled: false,
            note: String::new(),
            answers: vec![answer(vec!["不存在的选项".into()])],
        },
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(
        state.tools.ask_registry().stats().pending,
        1,
        "校验失败不得摘掉挂起的提问（否则用户改对后再提交也送不到）"
    );
    assert!(waiter.rx.try_recv().is_err(), "非法载荷不得被投递");

    // ⑥ 改对之后同一个 call_id 仍能投递
    let resp = post(
        state.clone(),
        run.id.clone(),
        AnswerReq {
            call_id: "call_ask".into(),
            cancelled: false,
            note: String::new(),
            answers: vec![answer(vec!["Cookie".into()])],
        },
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
    let got = waiter.rx.try_recv().expect("修正后必须能送达");
    assert_eq!(got.answers[0].selected, vec!["Cookie".to_string()]);
    assert_eq!(state.tools.ask_registry().stats().pending, 0);
    std::fs::remove_dir_all(&dir).ok();
}

/// 「取消作答」也是一条合法载荷：投递到，且模型侧会看到拒绝说明（见 `ask::render_answer`）。
#[tokio::test]
async fn 回答端点接受取消作答() {
    let (state, dir) = crate::test_support::state("answer-cancel");
    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let run = state
        .db
        .create_run(&session.id, "帮我定鉴权", None)
        .unwrap();
    let questions = crate::engine::ask::parse_questions(&serde_json::json!({
        "questions": [{
            "question": "用哪种鉴权？",
            "header": "鉴权",
            "options": [
                {"label": "Cookie", "description": "自动携带"},
                {"label": "Bearer", "description": "显式带头"},
            ],
        }]
    }))
    .unwrap();
    let mut waiter = state
        .tools
        .ask_registry()
        .begin("call_ask", &run.id, std::sync::Arc::new(questions))
        .unwrap();
    let resp = runs::answer_run(
        axum::extract::State(state.clone()),
        axum::extract::Path(run.id.clone()),
        axum::Json(AnswerReq {
            call_id: "call_ask".into(),
            cancelled: true,
            note: "先别动这块".into(),
            answers: vec![],
        }),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
    let got = waiter.rx.try_recv().expect("取消作答同样必须送达");
    assert!(got.cancelled);
    std::fs::remove_dir_all(&dir).ok();
}

// ─── 手动压缩上下文端点（路由层）─────────────────────────────────────────
//
// 为什么在 `agent::tests` 已有 9 条的情况下还要补这几条：那 9 条直接调
// `manual_compact` / `manual_compact_preview`，**证明不了路由存在**。
// 本项目栽过一模一样的跟头（登记了分区但没有渲染分支）：
// 函数写对了、`.route(...)` 少写一行、或方法挂错（GET 挂了执行、POST 挂了预览），
// 单元级用例全部照绿，而前端点按钮得到 404。
// 这里走真 `router()` + oneshot，断言的是「按 HTTP 语义发一次请求，回来的是什么」。

/// 真路由 + oneshot：只用来验证注册与方法分派，不碰 agent 内部。
async fn call_compact(
    method: &str,
    uri: String,
    state: &crate::platform::state::SharedState,
) -> (axum::http::StatusCode, serde_json::Value) {
    let app = super::router().with_state(state.clone());
    let req = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "{method} 响应体不是 JSON: {e}（{}）",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, json)
}

/// 会话 id 里有 `/` 时必须能命中路由。
///
/// 前端两处都写了 `encodeURIComponent(id)`（`api.js`），那是**契约的一半**；
/// 另一半是后端确实按路径段解码。
/// 所以这里把同一形态在新端点上再钉一次：不转义就是 404，而 404 在界面上
/// 长得和「会话不存在」一模一样，没人会怀疑是转义问题。
#[tokio::test]
async fn 压缩端点已注册且同一路径按方法分派() {
    let (state, dir) = crate::test_support::state("compact-route");
    let cwd = dir.to_string_lossy().into_owned();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let qs = urlencoding(&sid);

    // ① GET = 预览：只读，必须 200 且给出前端按钮提示要用的全部字段
    let (status, v) = call_compact("GET", format!("/api/sessions/{qs}/compact"), &state).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "GET 预览必须命中路由（404 = .route 少写或方法挂错）"
    );
    for key in [
        "est_tokens",
        "context_window",
        "auto_threshold_reached",
        "message_count",
        "active_run",
    ] {
        assert!(
            v.get(key).is_some(),
            "预览响应缺 {key}（前端提示会显示 undefined）: {v}"
        );
    }

    // ② POST = 执行：空会话压不动，但必须是**业务层的 false**而不是「没有这个接口」
    let (status, v) = call_compact("POST", format!("/api/sessions/{qs}/compact"), &state).await;
    assert_eq!(status, StatusCode::OK, "压不动不是 HTTP 错误");
    assert_eq!(
        v["compacted"].as_bool(),
        Some(false),
        "空会话必须如实返回未压缩: {v}"
    );
    assert!(
        v["reason"].as_str().unwrap_or("").contains("还没有"),
        "执行响应也必须带原因（前端直接显示这句）: {v}"
    );

    // ③ 方法没挂错：GET 不写库、POST 才写。压一次之后 GET 的 message_count 要跟着变。
    //    （空会话压不动，所以这里改判「GET 反复调用不改变库」这条更硬的性质）
    let before = state.db.list_messages(&sid).unwrap().len();
    for _ in 0..3 {
        let (s, _) = call_compact("GET", format!("/api/sessions/{qs}/compact"), &state).await;
        assert_eq!(s, StatusCode::OK);
    }
    assert_eq!(
        state.db.list_messages(&sid).unwrap().len(),
        before,
        "GET 预览必须是只读的（重复调用不产生任何行）"
    );

    // ④ 会话不存在 → 404，而不是 400/500
    let (status, v) =
        call_compact("GET", "/api/sessions/no-such/compact".to_string(), &state).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "打错的会话 id 要说 404: {v}");
    let (status, _) =
        call_compact("POST", "/api/sessions/no-such/compact".to_string(), &state).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 有任务在跑时，端点必须把「等任务结束」这句人话原样送到响应里。
///
/// 这条专门守 `not_found_or_server` 的设计：**不能**图省事用 `server_err`（500）。
/// 一旦归成 500，前端 `api()` 拿到的 `body.error` 会是通用文案，
/// 用户看到的就只有「服务器错误」，而他真正需要知道的「是有任务在跑、等一下」被抹掉。
#[tokio::test]
async fn 端点把拒绝原因原文送出而不是折成服务器错误() {
    let (state, dir) = crate::test_support::state("compact-409");
    let cwd = dir.to_string_lossy().into_owned();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let qs = urlencoding(&sid);
    state.db.create_run(&sid, "在跑的任务", None).unwrap();

    let (status, v) = call_compact("POST", format!("/api/sessions/{qs}/compact"), &state).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "拒绝是客户端可修正的，不是 500: {v}"
    );
    let msg = v["error"].as_str().unwrap_or("");
    assert!(msg.contains("任务正在执行"), "拒绝理由必须原样可见: {msg}");

    // 预览不拒绝活跃任务（它只读），但仍要把 active_run 报出来供前端禁用按钮
    let (status, p) = call_compact("GET", format!("/api/sessions/{qs}/compact"), &state).await;
    assert_eq!(status, StatusCode::OK, "有任务在跑时预览仍要可用: {p}");
    assert_eq!(p["active_run"].as_bool(), Some(true));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 状态码分档：404 / 504 / 400 三档都必须是**实现自己**算出来的。
///
/// 为什么直接调 `compact_error_status` 而不经 HTTP 往返：这条判据的真实输入是
/// 「某种失败被怎么归因」，构造一个真的上游超时要等满时限（生产 120s），
/// 而 `call_compact` 打的是真 router、传不了短时限。分档逻辑抽成了唯一实现
/// （`not_found_or_server` 也用它），所以这里断言的就是线上走的那一条。
///
/// 反向对照（2026-11-22 实测）：把 `"本次压缩超时"` 那一支删掉 → 本用例精确点名
/// 「超时必须 504」并打印得到 `400 Bad Request`。
#[tokio::test]
async fn 压缩失败的状态码按谁能修正分三档() {
    use super::settings::compact_error_status;

    // ① 会话打错了 → 404（与「服务端出错」是两回事）
    let e = anyhow::anyhow!("会话不存在");
    assert_eq!(compact_error_status(&e), StatusCode::NOT_FOUND);

    // ② 上游慢 → 504。前端 `describeError` 靠这一档说「模型太慢，可重试或换模型」，
    //    落进 400 就会说成「改改输入再试」——而这个请求的输入（会话 id）根本没问题。
    for msg in [
        "本次压缩超时（已等 120.0s，上限 120s）：上游模型响应过慢，会话历史未被改动",
        "本次压缩超时：本地准备（读历史与装配工具）已用 121.0s，上限 120s；会话历史未被改动",
    ] {
        let e = anyhow::anyhow!("{msg}");
        assert_eq!(
            compact_error_status(&e),
            StatusCode::GATEWAY_TIMEOUT,
            "上游超时必须 504 而不是 400: {msg}"
        );
    }

    // ③ 其余（有任务在跑 / 未配置模型 / 摘要失败）→ 400 带原文。
    //    这一档**不能**升成 5xx：那些原因都是用户可处置的，抹成「服务器错误」
    //    等于把「等任务结束再压」这句话删掉。
    let e = anyhow::anyhow!("该会话有任务正在执行，等它结束（或先取消）再压缩上下文");
    assert_eq!(compact_error_status(&e), StatusCode::BAD_REQUEST);
    let e = anyhow::anyhow!("未配置可用的模型，无法生成摘要");
    assert_eq!(compact_error_status(&e), StatusCode::BAD_REQUEST);
}

/// `GET /api/file`：结论卡 `files` 的 `path:line` 点开的那一眼。
///
/// 三条都要在：① 只给**窗口**且行号是**绝对行号**（数组下标会让用户对着错位的行号看代码）；
/// ② 只许工作区内（`..` 逃逸 400）；③ 不存在/不存在会话如实报错（空正文冒充「文件是空的」
/// 比报错更糟——用户会以为文件真的没内容）。
#[tokio::test]
async fn 文件预览端点只给窗口且不出工作区() {
    let (state, dir) = crate::test_support::state("file-preview-endpoint");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let body: String = (1..=200).map(|i| format!("line{i}\n")).collect();
    std::fs::write(dir.join("a.txt"), body).unwrap();
    let app = super::router().with_state(state.clone());

    // 目标第 120 行：窗口从 80 起（前 40 行），第 120 行必须在里面。
    let (code, v) = get_json(
        app.clone(),
        format!("/api/file?session_id={sid}&path=a.txt&line=120"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["first"], 80, "窗口起点必须是绝对行号: {v}");
    let lines = v["lines"].as_array().unwrap_or_else(|| panic!("{v}"));
    assert_eq!(lines[0]["n"], 80, "行号是原文绝对行号，不是数组下标: {v}");
    assert!(
        lines.iter().any(|l| l["n"] == 120 && l["t"] == "line120"),
        "目标行必须在窗口里且正文原样: {v}"
    );
    assert!(
        lines.len() < 200,
        "只给窗口，不是整文件: {} 行",
        lines.len()
    );

    // `..` 逃逸：400（这是「只读工作区内」的唯一防线）
    let (code, v) = get_json(
        app.clone(),
        format!("/api/file?session_id={sid}&path=../x.txt"),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");

    // 不存在：400，而不是 ok:true + 空内容
    let (code, v) = get_json(
        app.clone(),
        format!("/api/file?session_id={sid}&path=nope.txt"),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");

    // 会话不存在：404（客户端拿的是失效 id）
    let (code, _v) = get_json(app, "/api/file?session_id=s_missing&path=a.txt".to_string()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（2026-11-17）**：粘贴落盘必须走原子写，且不留下临时文件。
///
/// 反例：`save_paste` 用裸 `std::fs::write` —— 进程在写入中途被看门狗强杀时
/// 留下**半截文件**，而那份内容正是用户指望按路径读回来的粘贴原文（最多 5 MiB）。
/// 其余落盘点早已收敛到 `crate::platform::text::write_atomic*`，这里曾是最后一个漏网者
/// （见 `.coder/memory/清理与级联的三处静默陷阱.md` §3）。
///
/// 本用例能观测的两面（半截文件需要进程中断才能复现，单测里造假崩溃无意义，
/// 与 `edit_file` 那条同口径）：
/// ① 内容完整写出来 —— 原子写没有把内容弄丢或截断；
/// ② 目录里**没有残留的 `.tmp`** —— `rename` 成功路径不泄漏中间产物。
///
/// 另有一条**静态**判据（`生产路径不得有裸文件写`）盯住「别处又冒出一个裸写」。
#[tokio::test]
async fn 粘贴落盘走原子写且不留临时文件() {
    let (state, dir) = crate::test_support::state("paste-atomic");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();

    // 含多字节字符与换行：截断/编码处理若有偏差，内容就不再逐字节相等
    let content = "第一行中文\n第二行 emoji 🙂\n第三行".to_string();
    let resp = save_paste(
        State(state),
        Json(PasteReq {
            session_id: session.id.clone(),
            content: content.clone(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let rel = v["path"].as_str().unwrap().to_string();

    let written = std::fs::read_to_string(dir.join(&rel)).expect("粘贴内容必须落盘");
    assert_eq!(written, content, "落盘内容必须与提交的逐字节一致");

    // ① 目录里不得有 `.tmp` 残留（rename 成功后中间产物应已消失）
    let tmp_dir = dir.join(".coder").join("tmp");
    let leftovers: Vec<String> = std::fs::read_dir(&tmp_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "原子写的临时文件不得残留（rename 失败时才该清理，成功路径更不该有）: {leftovers:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（2026-11-17）**：同一进程内连续两次粘贴必须得到**不同**的路径。
///
/// 反例：文件名只由纳秒时间戳决定，而 `duration_since(UNIX_EPOCH)` 失败时
/// `.unwrap_or(0)` 让每一次都写成 `paste0.txt` —— 后一次静默覆盖前一次，
/// 而用户拿到的路径看起来完全正常（他会以为两条粘贴都在）。
/// 系统时钟早于 1970 是真实场景（虚拟机快照回滚、手工改时间）。
///
/// 判据是「两条路径必须不同 且 两份内容都在」——只看路径不同不足以证明没覆盖。
/// 反向对照：去掉 `-{seq:04}` 段 → 本用例在时钟正常时仍可能绿（时间戳不同），
/// 所以这里**同时**断言序号段存在（静态可判），两者一起才守得住。
#[tokio::test]
async fn 连续两次粘贴得到不同文件且内容都在() {
    let (state, dir) = crate::test_support::state("paste-unique");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();

    let mut paths = Vec::new();
    for i in 0..2 {
        let resp = save_paste(
            State(state.clone()),
            Json(PasteReq {
                session_id: session.id.clone(),
                content: format!("第 {i} 次粘贴"),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        paths.push(v["path"].as_str().unwrap().to_string());
    }
    assert_ne!(
        paths[0], paths[1],
        "两次粘贴不得落到同一个文件（否则后一次静默覆盖）"
    );
    // 两份内容都必须真的在
    assert_eq!(
        std::fs::read_to_string(dir.join(&paths[0])).unwrap(),
        "第 0 次粘贴"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(&paths[1])).unwrap(),
        "第 1 次粘贴"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（2026-11-17）**：`ts = 0`（系统时钟早于 1970）时两次粘贴仍须不同。
///
/// 这条**必须**在纯函数上判：端到端用例里系统时钟正常，纳秒时间戳本来就不同，
/// 把序号去掉反向对照照样绿（实测踩到过）。而 `unwrap_or(0)` 正好只在时钟异常时
/// 才产生 `ts = 0`——那正是缺陷发生的场景，也是最难在测试里重建的场景。
///
/// 反向对照：把 `paste_file_name` 改回 `format!("paste{ts}.txt")` → 本用例红。
#[test]
fn 粘贴文件名在时间戳为零时仍按序号区分() {
    let a = crate::api::routes::files::paste_file_name(0, 1);
    let b = crate::api::routes::files::paste_file_name(0, 2);
    assert_ne!(
        a, b,
        "ts=0 时两次粘贴不得得到同一个文件名（后一次会静默覆盖）: {a}"
    );
    assert!(
        a.starts_with("paste"),
        "仍须以 paste 开头（tempfiles 的清理规则按它匹配）: {a}"
    );
    assert!(a.ends_with(".txt"), "仍须是 .txt: {a}");
    // 正常时钟下也成立（同一纳秒的并发粘贴）
    let c = crate::api::routes::files::paste_file_name(1_700_000_000_000_000_000, 7);
    let d = crate::api::routes::files::paste_file_name(1_700_000_000_000_000_000, 8);
    assert_ne!(c, d, "同一纳秒的两次粘贴也必须不同");
}

/// `SettingsPut` 的**每个字段**都必须在 `put_settings` 里被读到。
///
/// 为什么需要（2026-11-24）：这个结构体是 `#[serde(default)]` 的宽松形态——多写的键
/// 静默忽略、少写的键取默认值。于是「加了字段但忘了写处理」的失效方式是**完全静默**的：
/// 前端保存成功（HTTP 204）、字段被 serde 收下、然后没有任何代码读它，那条设置
/// 从头到尾没生效。用户看到的是「我改了那个开关，保存也成功了，但它就是不动」。
///
/// 判据取源码事实：解析 `struct SettingsPut { … }` 的字段名，逐个在 `fn put_settings`
/// 的函数体里找 `req.<字段>`。**不做类型推导**——只要它被读到过就算接了（具体的
/// 写入语义由各端点自己的用例守）。
///
/// 反向对照：给 `SettingsPut` 加一个 `probe_only: Option<u8>` 但不在 `put_settings`
/// 里读它 → 本用例红并点名 `probe_only`。
#[test]
fn 设置写入的每个字段都被处理() {
    let src = include_str!("settings.rs");

    let at = src
        .find("struct SettingsPut {")
        .expect("settings.rs 里找不到 `struct SettingsPut {`——改名后判据已失联");
    let open = at + "struct SettingsPut ".len();
    let mut depth = 0;
    let mut close = open;
    for (i, ch) in src[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(close > open, "SettingsPut 结构体没有闭合");

    // 只认「<name>:」形态的行。结构体首行 `{` 与注释行都不满足该形态。
    let fields: Vec<&str> = src[open + 1..close]
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let m = l.strip_prefix("pub(in crate::api::routes) ").unwrap_or(l);
            let m = m.strip_prefix("pub ").unwrap_or(m);
            let name = m.split(':').next()?.trim();
            (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
                .then_some(name)
        })
        .collect();
    assert!(
        fields.len() >= 5,
        "只解析到 {} 个字段（<5）——结构体写法变了: {fields:?}",
        fields.len()
    );

    let fn_at = src
        .find("async fn put_settings")
        .expect("settings.rs 里找不到 `fn put_settings`——改名后判据已失联");
    let fn_body = &src[fn_at..];

    let missing: Vec<&&str> = fields
        .iter()
        .filter(|f| !fn_body.contains(&format!("req.{f}")))
        .collect();

    assert!(
        missing.is_empty(),
        "这些 SettingsPut 字段在 put_settings 里从未被读到——前端保存会返回成功，\
         但那条设置从不生效（完全静默）：{missing:?}"
    );
}

/// 目标预算设置（`PUT /api/settings` → `GET /api/settings`）：与运行时的归一口径同源，
/// 负数按「无上限」落库，`GET` 回显归一后读数（0 = 无上限）与提案开关线值。
///
/// 反向对照：把 `put_settings` 里的 `goal_max_turns` 写入删掉 → `display_budgets` 的轮次
/// 断言红；把 `goal_token_budget` 写入的负数归一去掉 → 无上限断言红。
#[tokio::test]
async fn 目标设置写入并回显归一值() {
    let (state, dir) = crate::test_support::state("settings-goal");
    let put =
        |token: Option<i64>, turns: Option<i64>, minutes: Option<i64>, proposed: Option<&str>| {
            SettingsPut {
                thinking_level: None,
                skills_dir: None,
                llm_models: None,
                llm_active: None,
                lan_enabled: None,
                lan_auth_enabled: None,
                ask_timeout_secs: None,
                goal_enabled: None,
                goal_token_budget: token,
                goal_max_turns: turns,
                goal_max_active_minutes: minutes,
                goal_model_proposed: proposed.map(str::to_string),
                llm_title_model: None,
                llm_polish_model: None,
                model_sync_interval_secs: None,
                model_sync_ignored: None,
                model_sync_removed: None,
                tavily_api_keys: None,
            }
        };
    let res = put_settings(
        State(state.clone()),
        axum::Json(put(Some(12_345), Some(7), Some(30), Some("disabled"))),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::engine::goal::settings::display_budgets(&state.db),
        (12_345, 7, 30),
        "三档预算必须与写入值逐项一致"
    );
    assert!(
        !crate::engine::goal::settings::model_proposed_allowed(&state.db),
        "disabled 必须让 propose_goal 被禁用"
    );

    // 负数按无上限落库；GET 回显归一后读数（0 = 无上限）与提案线值
    let res = put_settings(
        State(state.clone()),
        axum::Json(put(Some(-1), Some(-1), Some(-5), Some("alwaysAsk"))),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    let body = crate::test_support::json_body(get_settings(State(state.clone())).await).await;
    assert_eq!(body["goal_token_budget"], 0);
    assert_eq!(body["goal_max_turns"], 0);
    assert_eq!(body["goal_max_active_minutes"], 0);
    assert_eq!(body["goal_model_proposed"], "alwaysAsk");
    assert_eq!(body["goal_enabled"], true, "总开关缺省开");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `PUT /api/settings` 的 `tavily_api_keys`：清洗后落 `settings` 表、**立即重建进程级密钥池**，
/// 且 `GET /api/settings` 回显的是库里那份。
///
/// 守的失败模式：字段只写库不重建池（界面显示已保存、模型侧还是旧密钥）；
/// 或清空后缓存/池里还残留旧密钥。
///
/// 反向对照：把 `put_settings` 里 `set_settings_keys` 那一句删掉 →「缓存即刻生效」断言红。
#[tokio::test]
async fn tavily密钥写入设置表并立即重建池() {
    // 池重建会读数据目录的密钥目录——钉到空临时目录，避开本机真实密钥（也不发网络）。
    let dir = crate::test_support::fresh_temp_dir("settings-tavily-keys");
    let pin = crate::test_support::pin_data_dir_at(&dir);
    let (state, sdir) = crate::test_support::state("settings-tavily-keys-db");

    let put = |keys: Option<Vec<&str>>| SettingsPut {
        thinking_level: None,
        skills_dir: None,
        llm_models: None,
        llm_active: None,
        lan_enabled: None,
        lan_auth_enabled: None,
        ask_timeout_secs: None,
        goal_enabled: None,
        goal_token_budget: None,
        goal_max_turns: None,
        goal_max_active_minutes: None,
        goal_model_proposed: None,
        llm_title_model: None,
        llm_polish_model: None,
        model_sync_interval_secs: None,
        model_sync_ignored: None,
        model_sync_removed: None,
        tavily_api_keys: keys.map(|v| v.into_iter().map(str::to_string).collect()),
    };

    let res = put_settings(
        State(state.clone()),
        axum::Json(put(Some(vec!["  tvly-a  ", "tvly-b", "tvly-a", "", "  "]))),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);

    // 落库的是清洗过的列表（去空白 / 丢空串 / 去重）
    let raw = state
        .db
        .get_setting(crate::tools::tavily::SETTING_TAVILY_API_KEYS)
        .unwrap()
        .unwrap_or_default();
    assert_eq!(raw, r#"["tvly-a","tvly-b"]"#);
    // 缓存立即生效（下一次 tavily 工具调用就用新密钥）
    assert_eq!(
        crate::tools::tavily::settings_keys(),
        vec!["tvly-a".to_string(), "tvly-b".to_string()]
    );

    // GET 回显同一份
    let body = crate::test_support::json_body(get_settings(State(state.clone())).await).await;
    assert_eq!(
        body["tavily_api_keys"],
        serde_json::json!(["tvly-a", "tvly-b"])
    );

    // 空数组 = 清掉设置层（库里存 `[]`、缓存清空；回退环境变量/目录由池自己决定）
    let res = put_settings(State(state.clone()), axum::Json(put(Some(vec![])))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        state
            .db
            .get_setting(crate::tools::tavily::SETTING_TAVILY_API_KEYS)
            .unwrap()
            .as_deref(),
        Some("[]")
    );
    assert!(crate::tools::tavily::settings_keys().is_empty());

    // 还原进程级全局：空缓存 + 重建池（数据目录仍钉在空临时目录 → 池为空，不触发网络）
    crate::tools::tavily::seed_settings_keys(Vec::new());
    crate::tools::tavily::reload_pool();
    drop(pin);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&sdir);
}

/// 目标命令端点（`/api/sessions/:id/goal`）的响应体：快照 + 历史卡片 + 回执文案。
///
/// 守：GET 空会话回 `goal: null`；POST 命令回 `{snapshot, cards, notice}`；无目标 pause 报
/// 400（不是压成成功）；DELETE 幂等且 cards 末尾是 cleared 卡片。
///
/// 反向对照：把 `run_goal_command` 末尾的 `bind_host` 删掉不影响本用例（本用例不带活跃目标）；
/// 把 `clear_goal` 的幂等分支（无目标也 200）改成 404 → 最后一条断言红。
#[tokio::test]
async fn 目标命令端点返回快照卡片与回执() {
    use super::goal::{clear_goal, get_goal, goal_command, GoalCommandReq};
    use axum::extract::Path as AxumPath;

    let (state, dir) = crate::test_support::state("goal-cmd-endpoint");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;

    // 空会话：`/goal`（status）→ `No Goal is set.`；无目标 pause → 400
    let resp = goal_command(
        State(state.clone()),
        AxumPath(sid.clone()),
        axum::Json(GoalCommandReq {
            command: "/goal".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = crate::test_support::json_body(resp).await;
    assert!(body["snapshot"]["goal"].is_null(), "无目标必须是 null 快照");
    assert_eq!(body["notice"], "No Goal is set.");
    let resp = goal_command(
        State(state.clone()),
        AxumPath(sid.clone()),
        axum::Json(GoalCommandReq {
            command: "/goal pause".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);

    // 直接经运行时建目标（不绑宿主：测试里不让它真起一轮续跑）→ GET 能读到快照与卡片。
    crate::engine::goal::service(&state)
        .dispatch(
            &state,
            &sid,
            crate::engine::goal::GoalControlRequest::Create {
                objective: "目标正文".into(),
            },
            false,
        )
        .unwrap();
    let body =
        crate::test_support::json_body(get_goal(State(state.clone()), AxumPath(sid.clone())).await)
            .await;
    assert_eq!(body["snapshot"]["goal"]["objective"], "目标正文");
    assert_eq!(body["snapshot"]["goal"]["status"], "active");
    assert_eq!(body["cards"][0]["kind"], "set");
    assert_eq!(body["cards"][0]["condition"], "目标正文");

    // POST `/goal pause` → 快照 paused、回执带原因、多一张 paused 卡片
    let resp = goal_command(
        State(state.clone()),
        AxumPath(sid.clone()),
        axum::Json(GoalCommandReq {
            command: "/goal pause".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = crate::test_support::json_body(resp).await;
    assert_eq!(body["snapshot"]["goal"]["status"], "paused");
    assert!(
        body["notice"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Goal paused: 目标正文"),
        "回执要点名状态与目标: {body}"
    );
    assert_eq!(body["cards"].as_array().map(|a| a.len()), Some(2));

    // DELETE 幂等：第一次 earlier cleared 卡片，第二次仍 200 且 goal null
    let resp = clear_goal(State(state.clone()), AxumPath(sid.clone())).await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = crate::test_support::json_body(resp).await;
    assert!(body["snapshot"]["goal"].is_null());
    assert_eq!(
        body["cards"]
            .as_array()
            .and_then(|a| a.last())
            .map(|c| c["kind"].clone()),
        Some(serde_json::json!("cleared"))
    );
    let resp = clear_goal(State(state.clone()), AxumPath(sid.clone())).await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话 DTO 必须带出**派发者**（`parent_session_id`），否则前端无法把子代理会话从侧栏
/// 与「运行」清单里区分出来——症状是用户看到一个自己没建过的会话（2026-12 实测：
/// 列表与单会话两处 DTO 各手写一份 `json!`，子代理那次两处都漏了这个字段）。
///
/// 反向对照：删掉 `session_dto` 里的 `parent_session_id` → 本用例红。
#[test]
fn 会话dto带出派发者以便前端过滤子代理会话() {
    let s = crate::platform::db::Session {
        id: "s1".into(),
        cwd: "C:/w".into(),
        title: "t".into(),
        created_at: "2026-01-01T00:00:00+08:00".into(),
        updated_at: "2026-01-01T00:00:00+08:00".into(),
        parent_session_id: Some("parent-1".into()),
    };
    let dto = super::sessions::session_dto(&s, true, None, None);
    assert_eq!(dto["parent_session_id"], "parent-1");
    // 顶层会话：字段必须**存在且为 null**，不是缺席——缺席让前端分不清「旧后端」与
    // 「这是个顶层会话」，而两种情况该有的处理正相反。
    let top = crate::platform::db::Session {
        parent_session_id: None,
        ..s
    };
    let dto2 = super::sessions::session_dto(&top, true, None, None);
    assert_eq!(dto2["parent_session_id"], serde_json::Value::Null);
}

/// **库故障不得被说成「你的请求不合法」，且内部措辞不得回显到界面**。
///
/// 失败模式（2026-12 复核）：压缩 / 标题 / 指令优化三个端点的错误分流都是「文案白名单
/// → 4xx，其余一律 4xx（或 502）」。而读库失败的文案（`database is locked` /
/// `数据库连接锁已中毒`）一条也匹配不上白名单，于是：状态码被说成 400（前端
/// `describeError` 对 400 的语义是「改改输入再试」，而改任何输入都不会好）、原文被回显
/// （绕过 `server_err` 刻意做的「详情只进日志」）、以及**服务端零日志**（兜底分支不写日志）。
///
/// 反向对照：把 `manual_compaction` 里 `get_session(...).map_err(ServerFault::wrap)` 的
/// `.map_err(..)` 去掉，本用例第一条断言红（状态码回落成 400）。
#[tokio::test]
async fn 库故障不得被说成请求不合法也不能回显内部措辞() {
    use super::polish::polish_error_status;
    use super::sessions::title_error_status;
    use super::settings::{compact_error_status, not_found_or_server};

    let fault = || {
        crate::api::respond::ServerFault::wrap(anyhow::anyhow!(
            "database is locked: unable to open database file (路径 /x/data.db)"
        ))
    };

    // ① 三个分流点都必须把库故障当「服务端自己坏了」——
    //    不是「你压的不对」也不能是「网关出错」。
    assert_eq!(
        compact_error_status(&fault()),
        StatusCode::INTERNAL_SERVER_ERROR,
        "读库失败不是「你的请求写错了」"
    );
    assert_eq!(
        title_error_status(&fault()),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        polish_error_status(&fault()),
        StatusCode::INTERNAL_SERVER_ERROR,
        "上游 502 与库故障是两回事：前者用户可自行处理（换模型/稍后），后者只能看日志"
    );

    // ② 响应体：不回显内部措辞，但必须带可检索的错误编号（否则用户只能描述「刚才报错了」）。
    let resp = not_found_or_server(fault());
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        !text.contains("database is locked"),
        "库内部措辞不得回显给客户端: {text}"
    );
    assert!(!text.contains("data.db"), "库路径不得回显给客户端: {text}");
    assert!(
        text.contains("错误编号 err-"),
        "500 必须带可检索的错误编号: {text}"
    );

    // ③ 白名单不能被这次改动打坏：可修正的原因仍要带原文回 4xx/504。
    assert_eq!(
        compact_error_status(&anyhow::anyhow!("会话不存在")),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        compact_error_status(&anyhow::anyhow!(
            "该会话有任务正在执行，等它结束（或先取消）再压缩上下文"
        )),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        title_error_status(&anyhow::anyhow!(
            "这个会话还没有可概括的文字（首轮只有图片或为空），无法生成标题"
        )),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        polish_error_status(&anyhow::anyhow!("指令为空")),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        polish_error_status(&anyhow::anyhow!("上游调用失败（耗时 12s）：429 限流")),
        StatusCode::BAD_GATEWAY,
        "真正的上游失败仍走 502：原文对用户有用（限流 / 余额 / 401 各要不同处理）"
    );
}

/// **读库失败必须在产生点就标成「服务端故障」**，否则三个分流点只能靠文案猜，
/// 而库故障的文案（`no such table` / `database is locked`）永远匹配不上业务白名单。
///
/// 这里造的是**真实故障**（把表改名，后续查询返回 `no such table`），不是构造一个
/// `ServerFault` 充数——后者只验证了分流函数，验不了「产生点真的标了」。
///
/// 反向对照：把 `title.rs` 里 `get_session(...).map_err(ServerFault::wrap)` 的
/// `.map_err(..)` 去掉，本用例红（错误上抛了，但没被标记）。
#[tokio::test]
async fn 读库失败必须在产生点标成服务端故障() {
    let (state, dir) = crate::test_support::state("title-db-fault");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    {
        let conn = state.db.lock().expect("取库连接");
        conn.execute_batch("ALTER TABLE sessions RENAME TO sessions_moved")
            .expect("造故障：把表改名");
    }
    let e = crate::model::title::regenerate_for_session(&state, &sid)
        .await
        .expect_err("读库失败必须上抛，不得静默当成「没有可概括的文字」");
    assert!(
        crate::api::respond::is_server_fault(&e),
        "读库失败必须被标成服务端故障（否则路由层会把它当 400 并回显内部措辞）：{e:#}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **「这个名字不存在」不得被报成「服务端内部错误」，也不得被压成成功**。
///
/// 失败模式（2026-12 复核）：`mcp_stop` / `mcp_set_enabled` / `plugin_stop` /
/// `plugin_set_enabled` 把「未找到」送进了 `server_err`——界面上是「服务端内部错误（错误
/// 编号 err-…）」，日志里多一条 error 级**假故障**；而 `mcp_reconnect` / `plugin_reconnect`
/// 无条件回 `{ok:true}`，于是「重连一个已被删掉的条目」是一次静默空转（刷新后状态字不变）。
/// 同一个文件里的 `plugin_remove` 早就是 404，同族端点两种口径。
///
/// 反向对照：把 `plugin_stop` 里的 `not_found_named(..)` 改回
/// `server_err(anyhow::anyhow!(..))`，本用例红（状态码 500 且体里带「服务端内部错误」）。
#[tokio::test]
async fn mcp与插件名字不存在回404而不是服务端错误() {
    use super::files::RulesQuery;
    use super::mcp_plugins::{
        mcp_reconnect, mcp_set_enabled, mcp_stop, plugin_reconnect, plugin_set_enabled,
        plugin_stop, McpEnabledReq, PluginEnabledReq,
    };
    use axum::extract::{Path as AxumPath, Query as AxumQuery};

    let (state, dir) = crate::test_support::state("mcp-plugin-404");
    let cwd = dir.to_string_lossy().to_string();
    let q = || RulesQuery {
        cwd: cwd.clone(),
        session_id: String::new(),
    };
    let name = "nope-not-configured".to_string();

    let cases: Vec<(&str, Response)> = vec![
        (
            "mcp_stop",
            mcp_stop(State(state.clone()), AxumQuery(q()), AxumPath(name.clone())).await,
        ),
        (
            "mcp_set_enabled",
            mcp_set_enabled(
                State(state.clone()),
                AxumQuery(q()),
                AxumPath(name.clone()),
                Json(McpEnabledReq { enabled: true }),
            )
            .await,
        ),
        (
            "mcp_reconnect",
            mcp_reconnect(State(state.clone()), AxumQuery(q()), AxumPath(name.clone())).await,
        ),
        (
            "plugin_stop",
            plugin_stop(State(state.clone()), AxumPath(name.clone())).await,
        ),
        (
            "plugin_set_enabled",
            plugin_set_enabled(
                State(state.clone()),
                AxumPath(name.clone()),
                Json(PluginEnabledReq { enabled: true }),
            )
            .await,
        ),
        (
            "plugin_reconnect",
            plugin_reconnect(State(state.clone()), AxumPath(name.clone())).await,
        ),
    ];

    for (label, resp) in cases {
        let status = resp.status();
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        // 404 与 200 都不是想要的：名字不存在必须**可被用户处置**（刷新/改名字），
        // 而且不能谎报成功。
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{label}: 名字不存在必须是 404（旧实现是 500 或假成功）: {text}"
        );
        assert!(
            !text.contains("服务端内部错误"),
            "{label}: 不得把「没这个名字」说成服务端故障: {text}"
        );
        assert!(
            text.contains("未找到"),
            "{label}: 文案必须说清是「未找到」: {text}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 插件保存的「写不进去」必须报 500，不能压成 400。
///
/// `upsert_with_remove_vars` 的 `Err` 里有两种**不是用户能改的**：`未找到插件`
/// （客户端状态过时 → 404）与 `写回 plugins.json 失败`（磁盘满 / 文件被杀软占用 → 500）。
/// 全压成 400 的后果：用户被告诉「你填的东西不对」，于是反复改 url / 名字重试；而 500
/// 通道才会记一条 `error!` 日志，压成 400 时服务端零日志、故障不可观测
/// （2026-12 审查 P2；本仓已有一次「写盘失败被当成用户输入错误」的同类事故）。
///
/// 为何是结构断言：造一次真实写盘失败要走 `set_readonly` + 重启插件经理，而判据其实
/// 只是「三种 Err 前缀各走各的状态码」——那件事在源码里读得出来。
///
/// 反向对照：把 `plugin_upsert` 的 match 改回单个 `Err(e) => bad_request(e)` → 本条红。
#[test]
fn 插件保存的写盘失败必须报500而不是400() {
    let src = include_str!("mcp_plugins.rs");
    assert!(
        src.contains("starts_with(\"写回\")"),
        "写回失败必须单独走 500（挤进 400 会让用户去改根本没错的字段）"
    );
    assert!(
        src.contains("starts_with(\"未找到\")"),
        "名字不存在必须走 404（客户端状态过时，不是服务端故障）"
    );
}

/// SSE 必须先订阅再重放（2026-12 审查 P2）。
///
/// 守的失败模式：广播（`RunManager::subscribe`）只投递**订阅之后**的项、没有回放。
/// 旧顺序是「先把 `list_run_events` 的全部历史灌进 channel，灌完才订阅」——而重放是
/// 带背压的（channel 128 + 客户端消费速度），一次 4000+ 条的重放能把「查完 → 订阅上」
/// 的窗口拉到秒级，恰好是 agent 最可能连续产事件的时刻。
///
/// 窗口内产生的事件既不在那条快照里、也不在订阅者身上，而它**在活跃期永远补不回来**：
/// `poll_once` 只在 `recv` 返回 `Closed`（run 结束）之后才被调用，终态又把重型流式事件
/// 清成一条 outcome 摘要——连事后补发的源都没有。症状是「流式期错、F5 后对」，
/// 不报错、不 500、日志里只字不提。
///
/// 反向对照：把 `let mut live = state.runs.subscribe(&run_id)` 移回到重放之后 →
/// 第 1 条断言红；把循环里的 `if live.is_none()` 重取改成每轮无条件订阅 →
/// 第 2 条断言红（判据串用 `concat!` 拼，源码里不留完整字面量，避免自指假绿）。
#[test]
fn sse要先订阅再重放() {
    let src = concat!(include_str!("runs.rs"), "\n", include_str!("runs/sse.rs"));
    let sub_at = src
        .find(concat!("let mut live = state.runs.", "subscribe(&run_id)"))
        .expect("找不到「重放前先订阅」那一行（改名后本判据失联）");
    let replay_at = src
        .find(concat!("state.db.list_run_events(", "&run_id, since)"))
        .expect("找不到首次重放那一行（改名后本判据失联）");
    assert!(
        sub_at < replay_at,
        "订阅必须早于重放：重放带背压，窗口内的事件在活跃期永远补不回来"
    );
    // 订阅只许发生两处：重放前那一次 + 循环里「当时还不在 manager 里」的那次重取。
    // 每轮无条件重新订阅等于每 300ms 造一个新的窗口。
    let count = src
        .matches(concat!("state.runs.", "subscribe(&run_id)"))
        .count();
    assert!(
        count <= 2,
        "订阅次数 {count} 过多：每轮重新订阅会丢掉两次订阅之间的事件"
    );
}

/// 局域网地址探测必须进阻塞线程池（2026-12 审查 P3）。
///
/// 守的失败模式：`lan_urls()` 起 `netstat -rn` 子进程并枚举网卡，本机实测 104~110 ms。
/// `std::process::Command::output()` 是**同步**的——跑在 async handler 里就是一个 tokio
/// worker 线程被占住去等子进程结束并读完管道。它偏偏是用户会反复打开的设置页
/// （`GET /api/settings`）上的开销。同文件的 `collect_files` / `save_paste` /
/// `pick_workspace` / `preview_file` 都进了 `spawn_blocking`，只有这里漏网。
///
/// 判据串用 `concat!` 分段拼：完整字面量会出现在本断言自己身上，`include_str!` 把它
/// 算进去就成了自指假绿（2026-12 实测踩过一次）。
///
/// 反向对照：把 `spawn_blocking(lan_urls)` 改回直接 `lan_urls()` → 本用例红。
#[test]
fn 局域网探测必须进阻塞线程池() {
    let src = include_str!("settings.rs");
    assert!(
        src.contains(concat!("tokio::task::spawn_blocking(", "lan_urls)")),
        "netstat 是同步子进程，必须离开 async worker 线程"
    );
}

/// `PUT /api/settings` 的 `lan_auth_enabled` 必须真的落到 settings 表并改变鉴权门判据。
///
/// 守的失败模式：字段被 serde 收下但没写库 → 前端保存成功、界面显示关闭，gate 却仍按
/// 缺省要求口令，局域网请求继续 401（完全静默）。
/// 反向对照：删掉 `put_settings` 里 `req.lan_auth_enabled` 的写入段 → 第一条落库断言红。
#[tokio::test]
async fn 局域网鉴权开关经设置接口显式关闭并落库() {
    let (state, dir) = crate::test_support::state("settings-lan-auth-toggle");
    // 缺省：要求口令
    assert!(crate::security::auth::auth_required(&state.db).unwrap());

    let put = |enabled: Option<bool>| SettingsPut {
        thinking_level: None,
        skills_dir: None,
        llm_models: None,
        llm_active: None,
        llm_title_model: None,
        llm_polish_model: None,
        model_sync_interval_secs: None,
        model_sync_ignored: None,
        model_sync_removed: None,
        lan_enabled: None,
        lan_auth_enabled: enabled,
        ask_timeout_secs: None,
        goal_enabled: None,
        goal_token_budget: None,
        goal_max_turns: None,
        goal_max_active_minutes: None,
        goal_model_proposed: None,
        tavily_api_keys: None,
    };
    let res = put_settings(State(state.clone()), axum::Json(put(Some(false)))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        state.db.get_setting("lan_auth_enabled").unwrap().as_deref(),
        Some("0")
    );
    assert!(!crate::security::auth::auth_required(&state.db).unwrap());

    let res = put_settings(State(state.clone()), axum::Json(put(Some(true)))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert!(crate::security::auth::auth_required(&state.db).unwrap());

    std::fs::remove_dir_all(&dir).ok();
}
