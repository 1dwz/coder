//! `routes` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被 650 行测试淹没）。

use super::runs::{
    stream_error_payload, terminal_event_payload, AnswerReq, InputReq, QueueEditReq, QueueReq,
    RunEventsQuery, TaskListQuery,
};
use super::*;
use axum::body::to_bytes;
use axum::extract::FromRequestParts;
use axum::extract::Query;
use axum::http::HeaderMap;
use axum::http::Request;
use tower::ServiceExt as _;

mod bgtask;

/// 向 `/api/chat` 提交一句话，返回原始响应（两个「模式锁定」用例共用）。
///
/// 两处原先各抄一份 11 行的 `let post = |mode| chat(...)` 闭包，**逐字相同**。
/// 抽出的理由不是省行数：请求体字段集合是 `/api/chat` 的契约，两份副本里只改一处时
/// 另一处会悄悄退回旧形状——而请求体多/少一个可选字段不会有任何编译或运行时提示。
async fn chat_post(state: &SharedState, sid: &str, mode: Option<&str>) -> axum::response::Response {
    chat(
        State(state.clone()),
        Json(ChatReq {
            session_id: sid.to_string(),
            content: "x".into(),
            images: Vec::new(),
            mode: mode.map(str::to_string),
        }),
    )
    .await
}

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

/// **回归护栏（前端卡「执行中」）**：SSE 流自终止的三条错误事件必须带
/// `terminal:true`，否则前端 `subscribeRun` 的终态判据
/// （`type==='done' || type==='cancelled' || terminal===true`）不成立：
/// EventSource 会把「服务端正常关闭」当作可重连断线而反复重订阅，
/// 输入框持续显示「Agent 执行中」并保留停止按钮，直到 15 秒心跳兜底。
///
/// 三条来源：run 不存在、查询 run 失败、重放事件失败，均由 `stream_error_payload`
/// 统一构造。变异验证：去掉该函数里的 `"terminal": true` → 本用例失败。
#[test]
fn 流自终止错误事件带terminal标记() {
    let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
    for msg in ["任务不存在", "查询任务失败", "读取事件失败"] {
        let v = parse(&stream_error_payload(msg));
        assert_eq!(v["type"], "error", "协议层仍是 error 类型: {v}");
        assert_eq!(
            v["terminal"], true,
            "必须带 terminal:true，否则前端不收尾、输入框永久显示执行中: {v}"
        );
        assert_eq!(v["status"], "error", "需给出结构化 status 供前端区分: {v}");
        assert_eq!(v["message"], msg, "必须透传可读原因: {v}");
        assert_eq!(v["seq"], 0, "无真实事件行 id 时 seq 为 0: {v}");
    }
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
async fn 终态事件如实反映中断与失败原因() {
    let (state, dir) = crate::test_support::state("term-ev");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();

    // done：terminal，无文案（保持旧行为）
    let r1 = db.create_run(&sid, "t", None, None).unwrap();
    db.finish_run(&r1.id, "done", None).unwrap();
    let v = parse(&terminal_event_payload(&state, &r1.id, 7));
    assert_eq!(v["type"], "done");
    assert_eq!(v["terminal"], true);
    assert_eq!(v["status"], "done");
    assert_eq!(v["message"], "");
    assert_eq!(v["seq"], 7);

    // interrupted：type 仍为 error（事件协议不变）但 status/message 必须体现「中断」
    let r2 = db.create_run(&sid, "t2", None, None).unwrap();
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
    let r3 = db.create_run(&sid, "t3", None, None).unwrap();
    db.finish_run(&r3.id, "interrupted", None).unwrap();
    let v3 = parse(&terminal_event_payload(&state, &r3.id, 0));
    assert_eq!(v3["status"], "interrupted");
    assert!(
        !v3["message"].as_str().unwrap().is_empty(),
        "无原因时也要有可读说明"
    );

    // error：透传真实失败原因（旧实现丢弃它，只留「任务已结束」）
    let r4 = db.create_run(&sid, "t4", None, None).unwrap();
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
    let r5 = db.create_run(&sid, "t5", None, None).unwrap();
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
    let conn = db.0.clone();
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

/// 回归护栏：终态 run 的 `outcome` 摘要必须能作为**合法终态事件**被重放。
///
/// 这是 `db::finish_run` 不再整表删事件的前提：前端 `subscribeRun` 只认
/// `type==='done' | 'cancelled' | terminal===true`。若摘要写成 `type="outcome"`
/// 而不带 `terminal:true`，重放到它的客户端就会卡住不收尾（事件流不结束）。
#[tokio::test]
async fn 终态摘要可作为合法终态事件重放() {
    let (state, dir) = crate::test_support::state("term-replay");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "任务", None, None).unwrap();
    // 模拟执行中产生的重型事件 + 终态
    db.append_run_event(&run.id, r#"{"type":"delta","text":"hi"}"#)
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

/// 回归护栏：会话仍在跑时，`GET /messages` 不得把进行中的工具调用写成中断占位。
///
/// 实测（2026-09-21）：进程一直活着，`spawn_subagent` 尚未返回，刷新会话却看到
/// 「工具结果缺失：上次任务中断（进程重启/看门狗重启）」——那是 list_messages 无条件
/// backfill 的产物，不是真重启。
#[tokio::test]
async fn 活跃会话拉历史不把进行中工具写成中断() {
    let (state, dir) = crate::test_support::state("list-msg-active");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "进行中", None, None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();
    let calls = r#"[{"id":"call_live","type":"function","function":{"name":"spawn_subagent","arguments":"{}"}}]"#;
    db.insert_message(
        &sid,
        crate::db::NewMessage::assistant_calls(Some("派发"), calls),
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

/// 回归护栏：`/api/runs` 的 `include_subagents` 与 `include_superseded` 同一宽松口径。
///
/// 实测踩点：`?include_subagents=1` 曾整条请求 400
/// （`Failed to deserialize query string: provided string was not true or false`），
/// 而同一套路由里 `include_superseded` 早已放宽——两个同名参数行为不同比严格更难预测。
#[tokio::test]
async fn include_subagents_也接受0和1() {
    let cases: [(&str, bool); 6] = [
        ("include_subagents=0", false),
        ("include_subagents=1", true),
        ("include_subagents=false", false),
        ("include_subagents=true", true),
        ("include_subagents=yes", true),
        ("", false), // 缺省：默认只看用户提交的任务
    ];
    for (qs, want) in cases {
        let req = Request::builder().uri(format!("/?{qs}")).body(()).unwrap();
        let (mut parts, _) = req.into_parts();
        let q = <Query<TaskListQuery> as FromRequestParts<()>>::from_request_parts(&mut parts, &())
            .await
            .unwrap_or_else(|e| panic!("qs={qs:?} 应可解析: {e}"));
        assert_eq!(q.include_subagents, want, "qs={qs:?}");
    }
    // 非法值仍必须报错（宽松不等于来者不拒：拼错的 `ture` 静默当 false 会给出错列表）
    for bad in ["include_subagents=ture", "include_subagents=2"] {
        let req = Request::builder().uri(format!("/?{bad}")).body(()).unwrap();
        let (mut parts, _) = req.into_parts();
        assert!(
            <Query<TaskListQuery> as FromRequestParts<()>>::from_request_parts(&mut parts, &())
                .await
                .is_err(),
            "{bad} 应被拒绝"
        );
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
    let run = db
        .create_run_if_idle(&session.id, "hello", None, None)
        .unwrap();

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
        .append_run_event(&run.id, r#"{"type":"delta","text":"a"}"#)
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
/// 为什么这条值得单列：`RunMode::parse_stored`（读库用）刻意宽松——未知值按默认，免得老库
/// 残留让任务半残。若请求路径复用同一宽松口径，客户端写错 `"readonly"` / `"Plan"`
/// 时会拿到一个**能改文件**的任务，而它以为要的是只读。降级方向必须是拒绝而不是放行。
///
/// 内部模式 `plan` 也归这条：它的能力由「工作区目录不存在」触发，不由客户端选。
#[tokio::test]
async fn 非法运行模式被拒而不是降级() {
    let (state, dir) = crate::test_support::state("chat-mode");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

    for bad in ["PLAN", "Plan", "readonly", "read-only", "任意值", "plan"] {
        let resp = chat(
            State(state.clone()),
            Json(ChatReq {
                session_id: sid.clone(),
                content: "查一下".into(),
                images: Vec::new(),
                mode: Some(bad.into()),
            }),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "非法 mode={bad:?} 应 400，实际 {:?}",
            resp.status()
        );
        let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert!(
            v["error"].as_str().unwrap().contains("mode"),
            "错误文案必须点明是 mode 的问题: {v}"
        );
    }
    assert!(
        db.list_runs(Some(&sid), &[], true, 100).unwrap().is_empty(),
        "被拒的请求一条 run 都不该创建"
    );

    // 合法值照常受理，且模式真的随 run 返回（重启恢复据库里这列续跑同一模式）
    let resp = chat(
        State(state.clone()),
        Json(ChatReq {
            session_id: sid.clone(),
            content: "极简改个错别字".into(),
            images: Vec::new(),
            mode: Some("minimal".into()),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["mode"], "minimal", "模式必须随 run 落库并回显: {v}");
    let stored = db.get_run(v["id"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(stored.mode.as_deref(), Some("minimal"));

    // 省略 mode = 默认全能力，存 NULL（不写没有信息量的 "default"）。
    // 用**另一个会话**：上一请求的 run 还在活跃位，同会话再提交会撞 409。
    let sid2 = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let resp2 = chat(
        State(state),
        Json(ChatReq {
            session_id: sid2,
            content: "正常干活".into(),
            images: Vec::new(),
            mode: None,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::ACCEPTED);
    let b2 = to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
    assert!(
        v2.get("mode").is_none(),
        "默认模式不得往响应/库里写字面量: {v2}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话级锁定：**首个任务定格模式**，此后同一会话的轮次一律用它；
/// 带**不同**显式模式 → 409，带相同/省略 → 沿用锁定值。
///
/// 为什么单列：锁定错误不会报错，只会静默给出「用户以为切了、实际没切」的整轮行为。
/// 另外它同时钉住路由层对 `session_mode_lock` 返回值的映射（`locked=false` 必须是
/// 「未锁定」而不是「锁定为默认全能力」——写反时**首个**带模式的任务就会被 409 拒）。
#[tokio::test]
async fn 会话模式首个任务定格后续轮次沿用() {
    let (state, dir) = crate::test_support::state("chat-mode-lock");
    let db = state.db.clone();
    // 两个**都合法**的具名模式：`minimal` 是内置，`other` 是本工作区自定义模式。
    // 「不同模式」必须用一个真实存在的模式名——否则请求会先被 `parse_requested` 以
    // 400（未知模式）拒掉，测不到 409 这条锁定冲突路径。
    let mdir = dir.join(".coder/modes").join("other");
    std::fs::create_dir_all(&mdir).unwrap();
    std::fs::write(
        mdir.join(crate::modes::MODE_FILE),
        "---\ndescription: 另一个模式\n---\n正文\n",
    )
    .unwrap();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

    // ① 首个任务带模式 → 受理，且模式落库并被会话锁定。
    let resp = chat_post(&state, &sid, Some("minimal")).await;
    assert_eq!(
        resp.status(),
        StatusCode::ACCEPTED,
        "首个带模式的任务必须受理"
    );
    let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let run_id = v["id"].as_str().unwrap().to_string();
    let (locked, value) = db.session_mode_lock(&sid).unwrap().unwrap();
    assert!(locked, "首个任务后会话必须已锁定");
    assert_eq!(value.as_deref(), Some("minimal"));

    // 让 run 终态化（否则同会话再提交会撞 `idx_runs_one_active` 的 409），
    // 但**不动会话锁定值**——锁定与会话绑定，不随任务结束而释放。
    db.finish_run_or_log(&run_id, "done", None);

    // ② 同一会话再提交**不同**模式 → 409（模式已锁定）。
    let resp = chat_post(&state, &sid, Some("other")).await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "已锁定会话收到不同模式必须 409，而不是静默忽略"
    );

    // ③ 省略模式 → 沿用锁定值（minimal），不是默认全能力。
    let resp = chat_post(&state, &sid, None).await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED, "省略模式应沿用锁定值");
    let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["mode"], "minimal", "已锁定时必须用锁定值: {v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话级锁定（模板：锁定为默认全能力）——首个任务**不带模式** ⇒ 锁定为默认，
/// 之后带具体模式必须被 409 拒（否则「锁了个寂寞」）。
#[tokio::test]
async fn 会话锁定为默认后拒具体模式() {
    let (state, dir) = crate::test_support::state("chat-mode-lock-default");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let resp = chat_post(&state, &sid, None).await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let run_id = v["id"].as_str().unwrap().to_string();
    let (locked, value) = db.session_mode_lock(&sid).unwrap().unwrap();
    assert!(locked, "首个任务后会话必须已锁定（即使不带模式）");
    assert_eq!(value, None, "不带模式 = 锁定为默认全能力");
    db.finish_run_or_log(&run_id, "done", None);

    let resp = chat_post(&state, &sid, Some("minimal")).await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "锁定为默认的会话不得再切到具体模式"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 模式系统对**任何**工作区都可用（存在 `.coder/system.md` 也不禁用：身份只是默认模式
/// 模板的前置内容，见 `crate::modes` 模块文档）。这里保留一条回归：身份文件不得让请求路径变质。
#[tokio::test]
async fn 有身份文件时模式照常可用() {
    let (state, dir) = crate::test_support::state("chat-mode-identity");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    std::fs::create_dir_all(dir.join(".coder")).unwrap();
    std::fs::write(dir.join(".coder/system.md"), "自定义身份").unwrap();

    // 显式模式：受理并落库
    let resp = chat(
        State(state.clone()),
        Json(ChatReq {
            session_id: sid.clone(),
            content: "x".into(),
            images: Vec::new(),
            mode: Some("minimal".into()),
        }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::ACCEPTED,
        "身份文件不得禁用模式（它只替换 system 段的身份）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 指令预览端点必须**同源地**写出模型事实：它直接调 `build_system_prompt*`，事实按
/// `kind` / `session_id` 解析——主对话取该会话生效的模型，子代理走子代理链。
///
/// 为什么走真路由：`prompt_preview` 里少传一次事实，函数级用例全绿，而设置页的预览里就是没有
/// 那两行（本项目栽过「登记了却没有渲染分支」的同类跟头）。反向对照：把 `prompt_preview` 的
/// `model_identity.as_ref()` 换成 `None` → 本用例红。
#[tokio::test]
async fn 指令预览写明模型与图片能力() {
    let (state, dir) = crate::test_support::state("prompt-preview-identity");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let mk = |name: &str, id: &str, vision: bool| crate::settings::ModelCfg {
        name: name.into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: id.into(),
        vision,
        ..crate::settings::ModelCfg::default()
    };
    crate::settings::save_models(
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
    let (status, v) = get(format!(
        "/api/prompt/preview?kind=mode&cwd={qs}&session_id={sid}"
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let system = system_of(&v);
    assert!(
        system.contains("- 模型：看图模型（上游模型 ID：vision-model；"),
        "{system}"
    );
    assert!(system.contains("- 图片输入：支持"), "{system}");

    // ② 会话级换成不能读图的模型 → 预览跟着变（取的是会话生效值，不是全局默认）
    crate::session_models::set(&state.db, &sid, "纯文本模型").unwrap();
    let (_, v) = get(format!(
        "/api/prompt/preview?kind=mode&cwd={qs}&session_id={sid}"
    ))
    .await;
    let system = system_of(&v);
    assert!(
        system.contains("- 模型：纯文本模型（上游模型 ID：text-model；"),
        "{system}"
    );
    assert!(system.contains("- 图片输入：不支持"), "{system}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 内部模式 `plan` 不接受客户端提交：400 且原因里列出真正可用的模式名。
#[tokio::test]
async fn 内部只读模式不接受客户端提交() {
    let (state, dir) = crate::test_support::state("chat-mode-internal");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let resp = chat(
        State(state.clone()),
        Json(ChatReq {
            session_id: sid.clone(),
            content: "x".into(),
            images: Vec::new(),
            mode: Some("plan".into()),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "plan 是内部模式");
    let b = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let err = v["error"].as_str().unwrap();
    assert!(err.contains("minimal"), "要列出可用模式: {err}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：只读模式必须**穿过队列**活下来。
///
/// 反例（很容易写成）：出队时 `create_with_mode(.., None, ..)` —— 用户以 `plan`
/// 排队的任务会在真正执行时静默升级为全能力，那是**扩大权限**且界面上看不出区别。
#[test]
fn 排队任务保留运行模式() {
    let (db, dir) = crate::test_support::db("queue-mode");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    db.enqueue_run(&sid, "只读排查", None, Some("plan"))
        .unwrap();
    db.enqueue_run(&sid, "正常任务", None, None).unwrap();

    let q = db.list_queued_runs(&sid).unwrap();
    assert_eq!(q.len(), 2);
    assert_eq!(q[0].mode.as_deref(), Some("plan"), "入队模式必须可读回");
    assert_eq!(q[1].mode, None);

    let head = db.dequeue_run(&sid).unwrap().expect("队首");
    assert_eq!(head.mode.as_deref(), Some("plan"), "出队不得丢模式");
    let run = db
        .create_run_if_idle(
            &sid,
            &head.content,
            head.mode.as_deref(),
            head.images.as_deref(),
        )
        .unwrap();
    assert_eq!(run.mode.as_deref(), Some("plan"), "落成 run 后仍是只读模式");

    let _ = std::fs::remove_dir_all(&dir);
}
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
            mode: None,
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
            images: vec![crate::llm::ImagePart {
                mime: "image/png".into(),
                data: "A".repeat(MAX_CHAT_IMAGE_BYTES + 1),
            }],
            mode: None,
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
            mode: None,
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

/// 回归护栏：插件保存契约必须同时接受后端 snake_case 与旧前端 camelCase 的
/// original_name / remove_vars。曾因只认 snake_case、serde 静默丢弃 originalName，
/// 导致编辑保存被误判为新增同名插件而 400「插件名已存在」。
#[test]
fn plugin_upsert_req_接受snake与camel两种字段名() {
    let snake: mcp_plugins::PluginUpsertReq = serde_json::from_value(serde_json::json!({
        "name": "github",
        "url": "http://127.0.0.1:1",
        "original_name": "gh",
        "remove_vars": ["token"],
    }))
    .expect("snake_case 应可解析");
    assert_eq!(snake.original_name.as_deref(), Some("gh"));
    assert_eq!(snake.remove_vars, vec!["token"]);

    let camel: mcp_plugins::PluginUpsertReq = serde_json::from_value(serde_json::json!({
        "name": "github",
        "url": "http://127.0.0.1:1",
        "originalName": "gh",
        "removeVars": ["token"],
    }))
    .expect("camelCase 应可解析（alias 兼容旧前端）");
    assert_eq!(camel.original_name.as_deref(), Some("gh"));
    assert_eq!(camel.remove_vars, vec!["token"]);

    // 新增（两者均缺省）→ original_name 为 None，不会被误判为编辑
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
    let run = db.create_run(&sid, "任务", None, None).unwrap();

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
            mode: None,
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
    let q = db.enqueue_run(&sid, "任务C", None, None).unwrap();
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
    let run = db.create_run(&sid, "任务", None, None).unwrap();
    let _sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
    for i in 0..crate::db::Db::MAX_INPUTS_PER_RUN {
        db.push_run_input(&run.id, &format!("纠偏{i}"), None, None)
            .unwrap();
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
        crate::db::Db::MAX_INPUTS_PER_RUN,
        "被拒的条目不得入库"
    );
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
            mode: None,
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

    let db = crate::db::Db::open(&dir).unwrap();
    let session = db.create_session(&cwd).unwrap();
    db.create_run_if_idle(&session.id, "任务", None, None)
        .unwrap();

    // 该会话名下产生过一个 paste 落盘文件。
    let paste = dir.join(".coder").join("tmp").join("paste-regression.txt");
    std::fs::write(&paste, "pasted body").unwrap();
    assert!(paste.exists());

    let enumerated: Vec<String> = db
        .list_sessions_with_runs(false)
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
        .list_sessions_with_runs(false)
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

    let db = crate::db::Db::open(&root).unwrap();
    let session = db.create_session(&live_cwd).unwrap();
    db.create_run_if_idle(&session.id, "任务", None, None)
        .unwrap();
    crate::pins::save(&db, std::slice::from_ref(&orphan_cwd)).unwrap();

    // 多源收集（与 main.rs::spawn_maintenance 同口径）
    let mut cwds: Vec<String> = db
        .list_sessions_with_runs(false)
        .unwrap()
        .into_iter()
        .map(|(s, _)| s.cwd)
        .collect();
    cwds.extend(crate::pins::load(&db));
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

/// 撤销入口的**跨刷新恢复**：`GET /api/sessions/:id/last-changes` 必须选出
/// 「最近一次真的动过手、且已经结束」的任务，并且载荷与 `GET /api/runs/:id/changes` 同形。
///
/// 三条判据各挡一种真实错误：
/// - 无快照的会话回 `run_id:null` + `undoable:false` → 前端不显示按钮（显示了就是骗人）；
/// - **仍在运行**的任务即使有更新的登记也不能被选中（撤销端点对它一律 409）；
/// - 只登记了 `skipped_large`/`failed` 的任务 `undoable=false`（按下去什么都不会发生）。
#[tokio::test]
async fn 会话最后改动端点按可撤销判据选出已结束的任务() {
    use axum::response::Response;

    async fn json_of(resp: Response) -> serde_json::Value {
        serde_json::from_slice(&to_bytes(resp.into_body(), 256 * 1024).await.unwrap()).unwrap()
    }
    async fn last_changes(state: &crate::state::SharedState, sid: &str) -> serde_json::Value {
        json_of(
            runs::session_last_changes(
                axum::extract::State(state.clone()),
                axum::extract::Path(sid.to_string()),
            )
            .await,
        )
        .await
    }
    async fn of_run(state: &crate::state::SharedState, rid: &str) -> serde_json::Value {
        json_of(
            runs::run_changes(
                axum::extract::State(state.clone()),
                axum::extract::Path(rid.to_string()),
            )
            .await,
        )
        .await
    }

    let (state, dir) = crate::test_support::state("last-changes");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

    // ① 干净会话：没有入口
    let v = last_changes(&state, &sid).await;
    assert!(v["run_id"].is_null(), "无快照时不得给出 run_id：{:?}", v);
    assert_eq!(v["undoable"], false);
    assert_eq!(v["changes"].as_array().unwrap().len(), 0);

    // ② 唯一登记是「超限未镜像」→ 有 run_id，但不可撤销。
    //    （backup 传 Some 而不是 None：预算淘汰只看 `backup IS NOT NULL` 的行，
    //      造一条纯占位登记会在下一次任何写类工具执行时被当垃圾清掉，测试就会时好时坏。）
    let r1 = db.create_run(&sid, "t1", None, None).unwrap();
    db.record_file_snapshot(
        &r1.id,
        &sid,
        "D:/w/big.bin",
        "skipped_large",
        Some("D:/w/big.bin.bak"),
        Some(99),
    )
    .unwrap();
    db.finish_run(&r1.id, "done", None).unwrap();
    let v = last_changes(&state, &sid).await;
    assert_eq!(v["run_id"], r1.id.clone());
    assert_eq!(v["undoable"], false, "什么都没镜像成时就该回答「不能撤」");

    // ③ 之后一条**运行中**的任务动了文件：不得被选中（撤销会 409）
    let r2 = db.create_run(&sid, "t2", None, None).unwrap();
    db.record_file_snapshot(
        &r2.id,
        &sid,
        "D:/w/a.txt",
        "overwrite",
        Some("D:/w/a.txt.bak"),
        Some(10),
    )
    .unwrap();
    let v = last_changes(&state, &sid).await;
    assert_eq!(v["run_id"], r1.id.clone(), "running 的任务不能当撤销目标");

    // ④ 它结束并成为「最后一次动手」→ 换成它，且可撤销
    db.finish_run(&r2.id, "done", None).unwrap();
    let v = last_changes(&state, &sid).await;
    assert_eq!(v["run_id"], r2.id.clone());
    assert_eq!(v["undoable"], true);
    assert_eq!(v["changes"].as_array().unwrap().len(), 1);
    assert_eq!(v["changes"][0]["path"], "D:/w/a.txt");

    // ⑤ 与按 run 查的端点**逐字同形**（前端只维护一份判据的前提）
    let one = of_run(&state, &r2.id).await;
    assert_eq!(one["run_id"], v["run_id"]);
    assert_eq!(one["changes"], v["changes"]);
    assert_eq!(one["undoable"], v["undoable"]);
}

/// 会话手动重命名端点：先判归属再判内容，且回显**归一化后**的值。
///
/// 三条判据各挡一种真实错误：
/// - 会话不存在 → **404**（不得塌成 400「标题不能为空」：客户端要靠 404 剔除本地残留项）；
/// - DB 故障 → 500，不得伪装成 404（同 `会话查询失败返回500而非404` 的口径）；
/// - 响应里的 `title` 必须是入库的那一份，前端据此更新侧栏；若回显原始输入，
///   「换行折叠 + 截断」在服务端发生而界面看不见，用户会以为改成功了。
#[tokio::test]
async fn 会话重命名端点判归属并回显归一化标题() {
    use axum::response::Response;

    async fn call(
        state: &crate::state::SharedState,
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

/// `GET /api/runs` 的改动统计字段是前端角标的**契约**：每条 run 必须带
/// `files_touched` / `undoable`，没动过文件的任务也要显式给 `0 / false`
/// （缺字段会让前端把「未知」渲染成空白，用户分不清「没改」与「没统计」）。
#[tokio::test]
async fn 任务列表每条都带文件改动统计() {
    use axum::extract::Query;

    let (state, dir) = crate::test_support::state("runs-change-counts");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    // 一个会话同时只允许一条未结束的任务（`runs.session_id` 上有部分唯一索引），
    // 所以两条必须先后跑完，不能都停在 pending。
    let talked = db.create_run(&sid, "只聊不改", None, None).unwrap();
    db.finish_run(&talked.id, "done", None).unwrap();
    let edited = db.create_run(&sid, "改了文件", None, None).unwrap();
    db.record_file_snapshot(
        &edited.id,
        &sid,
        "D:/w/a.txt",
        crate::snapshots::KIND_OVERWRITE,
        Some("D:/w/a.txt.bak"),
        Some(3),
    )
    .unwrap();
    db.finish_run(&edited.id, "done", None).unwrap();

    let resp = runs::list_runs(
        State(state.clone()),
        Query(TaskListQuery {
            session_id: Some(sid.clone()),
            status: None,
            limit: Some(50),
            include_subagents: false,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 256 * 1024).await.unwrap()).unwrap();

    let find = |id: &str| -> serde_json::Value {
        body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap_or(serde_json::Value::Null)
    };
    let e = find(&edited.id);
    assert_eq!(e["files_touched"], 1, "{e}");
    assert_eq!(e["undoable"], true, "{e}");
    let t = find(&talked.id);
    assert_eq!(t["files_touched"], 0, "{t}");
    assert_eq!(t["undoable"], false, "{t}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话存在性探针的三种答案必须互不混淆（前端据此决定要不要清掉用户正在看的视图）。
///
/// 最要紧的是 500 与 404 的分流：后端失联时若回 404，前端会把「问不到」当成「已删除」，
/// 在用户毫不知情的情况下把他的会话视图清空 —— 比不探测更糟。
#[tokio::test]
async fn 会话探针把存在不存在与库故障分成三种答案() {
    let (state, dir) = crate::test_support::state("session-probe");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;

    let resp = get_session_dto(State(state.clone()), AxumPath(sid.clone())).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = get_session_dto(State(state.clone()), AxumPath("no-such".to_string())).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    {
        let conn = state.db.lock().unwrap();
        conn.execute_batch("DROP TABLE sessions;").unwrap();
    }
    let resp = get_session_dto(State(state.clone()), AxumPath(sid.clone())).await;
    assert_eq!(
        resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "DB 故障不得伪装成「会话已被删除」"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `GET /runs/:id/changes` 每条改动都要带 `will_change`：用户在按下撤销之前，
/// 需要知道「撤销会不会真的改动这个文件」——一致时是空操作，偏离时会吃掉其后的手工编辑。
/// 这里用真文件走一遍两种情形，而不是只断言字段存在（存在但永远是 null 也算"有字段"）。
#[tokio::test]
async fn 改动清单给出撤销会不会真的改动磁盘() {
    let (state, dir) = crate::test_support::state("changes-will-change");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "改一个文件", None, None).unwrap();

    let file = dir.join("a.txt");
    let backup = dir.join("a.txt.mirror");
    std::fs::write(&file, "原始内容").unwrap();
    std::fs::write(&backup, "原始内容").unwrap();
    db.record_file_snapshot(
        &run.id,
        &sid,
        &file.to_string_lossy(),
        crate::snapshots::KIND_OVERWRITE,
        Some(&backup.to_string_lossy()),
        Some(12),
    )
    .unwrap();
    db.finish_run(&run.id, "done", None).unwrap();

    let call = || async {
        let resp = runs::run_changes(State(state.clone()), AxumPath(run.id.clone())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        serde_json::from_slice::<serde_json::Value>(
            &to_bytes(resp.into_body(), 256 * 1024).await.unwrap(),
        )
        .unwrap()
    };

    let v = call().await;
    assert_eq!(
        v["changes"][0]["will_change"], false,
        "内容与镜像一致时撤销是空操作: {v}"
    );

    // 任务之后又被人手工改过 → 撤销会覆盖掉这次手工编辑，必须在按下之前就看见
    std::fs::write(&file, "任务之后手工改的内容").unwrap();
    let v = call().await;
    assert_eq!(v["changes"][0]["will_change"], true, "{v}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 子集撤销端点的校验：点错路径、点了没镜像成的行、空数组，都必须 **400**。
///
/// 为什么不能宽容处理：静默忽略一个不存在的路径，等于让用户以为「那个文件已经撤回去了」，
/// 而它此刻还是任务之后的内容 —— 这类误信比报错难查得多。
#[tokio::test]
async fn 撤销子集入口拒绝点错与未镜像的路径() {
    let (state, dir) = crate::test_support::state("undo-subset");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "改两个文件", None, None).unwrap();
    let a = dir.join("a.txt");
    let bak = dir.join("a.bak");
    std::fs::write(&a, "原始").unwrap();
    std::fs::write(&bak, "原始").unwrap();
    db.record_file_snapshot(
        &run.id,
        &sid,
        &a.to_string_lossy(),
        crate::snapshots::KIND_OVERWRITE,
        Some(&bak.to_string_lossy()),
        Some(6),
    )
    .unwrap();
    let big = dir.join("big.bin");
    std::fs::write(&big, "太大没镜像").unwrap();
    db.record_file_snapshot(
        &run.id,
        &sid,
        &big.to_string_lossy(),
        crate::snapshots::KIND_SKIPPED_LARGE,
        None,
        Some(99_999_999),
    )
    .unwrap();
    db.finish_run(&run.id, "done", None).unwrap();
    std::fs::write(&a, "改后").unwrap();

    let call = |body: Option<axum::Json<super::runs::UndoReq>>| async {
        let resp = runs::undo_run(State(state.clone()), AxumPath(run.id.clone()), body).await;
        let code = resp.status();
        let v: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 256 * 1024).await.unwrap()).unwrap();
        (code, v)
    };
    let pick = |paths: Vec<String>| {
        Some(axum::Json(
            serde_json::from_value(serde_json::json!({ "paths": paths })).unwrap(),
        ))
    };

    // ① 本任务没动过的路径 → 400，且把坏的那个说清楚
    let a_path = a.to_string_lossy().to_string();
    let (code, v) = call(pick(vec!["D:/nope/never-touched.txt".into()])).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{code} {v}");
    assert!(
        v["error"]
            .as_str()
            .unwrap_or_default()
            .contains("never-touched"),
        "拒绝时要点名: {v}"
    );

    // ② 点了「超限未镜像」的行：撤销对它无效，不能说成功
    let (code, v) = call(pick(vec![big.to_string_lossy().to_string()])).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{code} {v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("没镜像"),
        "要说清为什么不能撤: {v}"
    );

    // ③ 空数组语义不明（是「什么都不撤」还是「撤全部」？）→ 拒绝，别猜
    let (code, v) = call(pick(Vec::new())).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{code} {v}");

    // ④ 合法子集：只撤 a.txt，big.bin 的登记原样留着
    let (code, v) = call(pick(vec![a_path.clone()])).await;
    assert_eq!(code, StatusCode::OK, "{code} {v}");
    assert_eq!(v["scope"], "selected", "响应要回显作用范围: {v}");
    assert_eq!(v["results"].as_array().unwrap().len(), 1);
    assert_eq!(v["results"][0]["status"], "restored");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "原始");
    let left = db.list_file_snapshots(&run.id).unwrap();
    assert_eq!(left.len(), 1, "没点选的登记必须留着: {left:?}");
    assert_eq!(left[0].kind, crate::snapshots::KIND_SKIPPED_LARGE);

    // ⑤ 不发 body = 旧行为，撤全部（scope=all）
    // 镜像文件在 ④ 撤销成功时被一并删掉（快照目录不许残留），所以这里要重新落一份才能再登记。
    std::fs::write(&a, "又改了一次").unwrap();
    std::fs::write(&bak, "原始").unwrap();
    db.record_file_snapshot(
        &run.id,
        &sid,
        &a_path,
        crate::snapshots::KIND_OVERWRITE,
        Some(&bak.to_string_lossy()),
        Some(6),
    )
    .unwrap();
    let (code, v) = call(None).await;
    assert_eq!(code, StatusCode::OK, "{code} {v}");
    assert_eq!(v["scope"], "all", "省略 body 必须是全量: {v}");
    // 可撤销的那条被撤掉；「超限未镜像」的占位登记**留着** —— 它是「这几处撤不回来」的证据，
    // 界面上的「另有 N 处未镜像」就数它，删了界面就报不出来。
    let left2 = db.list_file_snapshots(&run.id).unwrap();
    assert_eq!(left2.len(), 1, "{left2:?}");
    assert_eq!(left2[0].kind, crate::snapshots::KIND_SKIPPED_LARGE);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 未知的 `/api/*` 路径必须 404 + JSON，而不是被 SPA 回退接走。
///
/// 实测踩点：`GET /api/runs/<不存在的 id>` 原先返回 **200 + text/html**，于是调用方
/// 只能从「JSON 解析失败」里猜到底发生了什么，而 200 会被任何「状态码即成功」的
/// 客户端读成「查到了，只是内容为空」。回 index.html 只在浏览器刷新前端路由时才需要。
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

/// 回归护栏：`/api/rules` 与 `/api/agents` 接受 **任一** 工作目录来源（`cwd` 或 `session_id`）。
///
/// 缺陷形状：`RulesQuery` 两个字段都是必填 `String`，序列化层在进 handler 之前就把单源请求
/// 判成 400。而前端恰恰是单源的（`getRules(cwd)` / `getAgents(sessionId)`），于是工具弹窗的
/// 「项目规则 / 子代理类型」两栏**恒为空**，`.catch()` 又把错误吞掉——用户只看到 0 条、
/// 没有任何报错（线上 7610 实测如此）。`resolve_query_cwd` 的双源分支与「会话不存在 404」
/// 也因此全是死码。
///
/// 必须走真实 HTTP 抽取器：早先版本直接在 Rust 里构造 `RulesQuery` 字面量，绕过了 serde，
/// 摘掉 `#[serde(default)]` 后测试照样绿——那是假测试。
#[tokio::test]
async fn 规则与子代理端点接受单源查询参数() {
    let (state, dir) = crate::test_support::state("rules-agents-single-source");
    let project = dir.join("proj");
    std::fs::create_dir_all(project.join(".coder/rules")).unwrap();
    std::fs::create_dir_all(project.join(".coder/agents")).unwrap();
    std::fs::write(
        project.join("AGENTS.md"),
        "# 工作区约定
只读优先
",
    )
    .unwrap();
    std::fs::write(project.join(".coder/rules/x.md"), "规则正文").unwrap();
    std::fs::write(
        project.join(".coder/agents/reviewer.md"),
        "---
name: reviewer
description: 只读评审
---

正文
",
    )
    .unwrap();
    let cwd = project.to_string_lossy().into_owned();
    let session = state.db.create_session(&cwd).unwrap();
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

    // ② 只带 session_id（前端 getAgents 的真实形态）
    let (status, v) = get(format!("/api/agents?session_id={}", session.id)).await;
    assert_eq!(status, StatusCode::OK, "只带 session_id 不得再被判 400");
    assert!(
        names(&v, "agents").contains(&"reviewer".to_string()),
        "项目级子代理必须按会话 cwd 列出: {v}"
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
    let (status, _) = get("/api/agents?session_id=no-such-session".to_string()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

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
    let q = db.enqueue_run(&sid, "原正文", None, Some("plan")).unwrap();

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
    assert_eq!(v["mode"], "plan", "编辑不得改掉只读模式: {v}");
    let stored = db.get_queued_run(q.id).unwrap().unwrap();
    assert_eq!(stored.content, "改后的正文");
    assert_eq!(stored.mode.as_deref(), Some("plan"));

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
// 工具清单与模式白名单的**同源门禁**
//
// 白名单校验放行的合法名（`tool_catalog::catalog_names() ∪ protocol_names()`）与
// `/api/tools` 列出的内置清单必须**互相覆盖**：清单是用户「能看见什么」的唯一出处，
// 而白名单的本职就是从看得见的清单里挑。少列一项 = 「能写进去、却看不到它存在」。
// ---------------------------------------------------------------------------

/// `GET /api/tools` 的清单必须覆盖白名单可列出的每一个名字（含协议工具），
/// 且**不得**出现不参与工具列表控制的名字（目标工具）。
///
/// 正向：清单是用户「能看见什么」的唯一出处，而白名单的本职就是从看得见的清单里挑。
/// 少列一项 = 「能写进去、却看不到它存在」。
///
/// 反向：`finish_goal` / `get_goal_status` 是**注入项**（2026-10-19 重构），
/// 不出现在清单里，也不接受写进模式 `tools`。列出来会让设置页多出两个勾选项，
/// 而勾上后在普通对话里永远调不通——不报错的那类失效。
///
/// 反向对照：把 `crate::goal::tool_def_def()` 补回 `list_tools`，第二条断言即红；
/// 把它补回 `catalog_names()`，`tool_catalog.rs::goal工具不参与工具列表控制` 即红。
#[tokio::test]
async fn 工具清单覆盖白名单可列出的全部内置名() {
    let (state, dir) = crate::test_support::state("tools-catalog-same-source");
    let app = super::router().with_state(state.clone());
    let (status, v) = get_json(app, "/api/tools".to_string()).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<String> = v["tools"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut expected = crate::tool_catalog::catalog_names();
    expected.extend(crate::tool_catalog::protocol_names());
    for name in expected {
        assert!(
            listed.contains(&name),
            "白名单可列出 {name}，清单却没列它（用户会看不到自己刚写进去的工具）: {listed:?}"
        );
    }
    // 注入项不得出现在清单里（它们不可配置）。
    for name in crate::tool_catalog::goal_tool_names() {
        assert!(
            !listed.contains(&name),
            "{name} 是注入项（只在目标轮存在），不得出现在工具清单里——列出来等于承诺它可配置: {listed:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 模型用途视图（`GET /api/settings` 的 `model_purposes` / `model_references`）
//
// 这三条钉住的是「界面看到的生效模型必须与执行期用到的模型同源」：
// 解析链只有一处实现（`settings::resolve_model`），端点只做投影。
// 端点若自己再推一遍，就会与 `subagent_model_override` 分叉——那是本功能最坏的失效形态。
// ---------------------------------------------------------------------------

/// 用途视图逐层反映解析链，且每一项都带 `bound` / `effective` / `source`。
#[tokio::test]
async fn 设置视图带出各用途的生效模型与来源() {
    let (state, dir) = crate::test_support::state("settings-purposes");
    crate::settings::save_models(
        &state.db,
        &[
            settings_model("默认", "http://d"),
            settings_model("便宜", "http://c"),
        ],
        "默认",
    )
    .unwrap();
    crate::subagent_models::save(
        &state.db,
        &crate::subagent_models::SubagentModels {
            default: "便宜".into(),
            types: [("explore".to_string(), "默认".to_string())].into(),
        },
    )
    .unwrap();

    let body = crate::test_support::json_body(
        get_settings(State(state.clone()), Query(SettingsQuery { cwd: None })).await,
    )
    .await;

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

    // 子代理默认：生效 = 自己那一层
    let sub = body["model_purposes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "subagent")
        .unwrap();
    assert_eq!(sub["bound"], "便宜");
    assert_eq!(sub["effective"], "便宜");
    assert_eq!(sub["source"], "subagent_default");

    // 类型行：explore 有专属 → 来源是类型；general 没绑定 → 落到子代理默认
    let rows = body["model_purposes"].as_array().unwrap();
    let explore = rows
        .iter()
        .find(|p| p["kind"] == "subagent_type" && p["agent_type"] == "explore")
        .expect("类型行必须出现（否则界面无法按类型绑定）");
    assert_eq!(explore["bound"], "默认");
    assert_eq!(explore["effective"], "默认");
    assert_eq!(explore["source"], "subagent_type");
    let general = rows
        .iter()
        .find(|p| p["kind"] == "subagent_type" && p["agent_type"] == "general")
        .unwrap();
    assert_eq!(general["effective"], "便宜");
    assert_eq!(general["source"], "subagent_default");

    // 引用表：删除提示据此生成（少一项就会出现「删了才发现某用途指向它」）
    assert_eq!(body["model_references"]["便宜"][0], "子代理默认");
    assert_eq!(body["model_references"]["默认"][0], "子代理：explore");

    // 思考可选项与降级状态由后端下发（前端不硬编码等级表/格式表）
    assert_eq!(body["thinking"]["levels"][0], "off");
    assert_eq!(body["thinking"]["levels"][6], "max");
    assert_eq!(body["thinking"]["formats"][0], "auto");
    assert_eq!(body["thinking"]["effort_modes"][0], "auto");
    assert!(body["thinking"]["degraded"].is_array());

    std::fs::remove_dir_all(&dir).ok();
}

/// `PUT` 保存子代理全局并发上限后**立刻在运行中的闸门上生效**（不必重启）。
///
/// 为什么必须有：这一项不只是配置——它是全进程并发的**执行点**。若只落库而不推给闸门，
/// 界面会显示新值、`/api/health` 也可能报新值，而实际并发仍按旧上限跑：
/// 「配置看起来生效了、实际没生效」正是本仓最忌讳的一类缺陷。
///
/// 反向对照：把 `put_settings` 里的 `set_global_limit(clamped)` 删掉 →
/// 设置值变了但闸门仍是旧上限，断言即红。
#[tokio::test]
async fn 子代理并发上限保存后立即在闸门生效() {
    let (state, dir) = crate::test_support::state("settings-concurrency-put");
    let before = crate::subagent::global_gate_stats().0;

    let pick = |v: usize| SettingsPut {
        skills_dir: None,
        llm_models: None,
        llm_active: None,
        subagent_models: None,
        lan_enabled: None,
        ask_timeout_secs: None,
        goal_max_turns: None,
        goal_resume_turns: None,
        goal_ask_timeout_secs: None,
        goal_token_budget: None,
        subagent_max_concurrency: Some(v),
        write_sandbox: None,
    };

    // 合法值：落库 + 闸门同时生效（闸门读数是**唯一判据**，不看设置原值）
    let res = put_settings(State(state.clone()), axum::Json(pick(3))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::subagent::global_gate_stats().0,
        3,
        "保存后闸门必须立刻用新上限（只落库不推闸门＝配置看起来生效了、实际没生效）"
    );
    assert_eq!(
        crate::subagent::setting_global_limit(&state.db),
        3,
        "落库值与闸门值必须一致"
    );

    // 超上限：钳到硬顶，且闸门同样跟着钳
    let res = put_settings(
        State(state.clone()),
        axum::Json(pick(crate::subagent::GLOBAL_CONCURRENCY_LIMIT + 100)),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::subagent::global_gate_stats().0,
        crate::subagent::GLOBAL_CONCURRENCY_LIMIT,
        "超上限必须钳到硬顶（否则一个手填的大数字就能把有界性破掉）"
    );

    // 上限调低到当前占用以下时不得驱逐在飞任务——这里只验「占用读数不会被清零」
    // （真正的在飞语义由 `全局闸门限制跨批次的并发总量` 覆盖）。
    crate::subagent::set_global_limit(1);
    assert_eq!(crate::subagent::global_gate_stats().0, 1);

    // 还原，避免污染同进程的其它用例（闸门是进程级单例）
    crate::subagent::set_global_limit(before);
    assert_eq!(crate::subagent::global_gate_stats().0, before);
    std::fs::remove_dir_all(&dir).ok();
}

/// `PUT` 能写子代理模型，且**省略该字段不动它**（与 `skills_dir` 同口径）。
#[tokio::test]
async fn 设置写入支持子代理模型且省略即不动() {
    let (state, dir) = crate::test_support::state("settings-subagent-put");
    // 先写一份
    let res = put_settings(
        State(state.clone()),
        axum::Json(SettingsPut {
            skills_dir: None,
            llm_models: Some(vec![settings_model("A", "http://a")]),
            llm_active: Some("A".into()),
            subagent_models: Some(crate::subagent_models::SubagentModels {
                default: "A".into(),
                types: Default::default(),
            }),
            lan_enabled: None,
            ask_timeout_secs: None,
            goal_max_turns: None,
            goal_resume_turns: None,
            goal_ask_timeout_secs: None,
            goal_token_budget: None,
            subagent_max_concurrency: None,
            write_sandbox: None,
        }),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(crate::subagent_models::load(&state.db).default, "A");

    // 省略 `subagent_models` → 不得被清空（它就是「不动这一项」）
    let res = put_settings(
        State(state.clone()),
        axum::Json(SettingsPut {
            skills_dir: None,
            llm_models: None,
            llm_active: Some("A".into()),
            subagent_models: None,
            lan_enabled: None,
            ask_timeout_secs: None,
            goal_max_turns: None,
            goal_resume_turns: None,
            goal_ask_timeout_secs: None,
            goal_token_budget: None,
            subagent_max_concurrency: None,
            write_sandbox: None,
        }),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(
        crate::subagent_models::load(&state.db).default,
        "A",
        "省略字段必须是「不动」，否则前端一次局部保存就会静默清空子代理模型"
    );

    // 显式传空配置 → 清空
    let res = put_settings(
        State(state.clone()),
        axum::Json(SettingsPut {
            skills_dir: None,
            llm_models: None,
            llm_active: None,
            subagent_models: Some(crate::subagent_models::SubagentModels::default()),
            lan_enabled: None,
            ask_timeout_secs: None,
            goal_max_turns: None,
            goal_resume_turns: None,
            goal_ask_timeout_secs: None,
            goal_token_budget: None,
            subagent_max_concurrency: None,
            write_sandbox: None,
        }),
    )
    .await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert!(crate::subagent_models::load(&state.db).is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

/// 写路径限制的往返：`PUT` 归一后落库，`GET` 回显**生效值**，省略该项则不动它。
///
/// 三条都要在：只测「写入后读到新值」时，一个把未知取值原样存进去的实现也能过——而那时
/// 界面会显示 `WORKSPACE`、工具侧却按 `off` 跑（`WriteSandbox::parse` 只认小写归一后的
/// `workspace`），是最典型的「配置看着生效了、实际没生效」。
///
/// 反向对照：把 `put_settings` 里的归一（`mode.as_str()`）改成原样写 `raw` →
/// 「乱写被归一成 off」那条即红。
#[tokio::test]
async fn 写路径限制设置往返与归一() {
    let (state, dir) = crate::test_support::state("settings-write-sandbox");
    let put = |v: Option<&str>| SettingsPut {
        skills_dir: None,
        llm_models: None,
        llm_active: None,
        subagent_models: None,
        lan_enabled: None,
        ask_timeout_secs: None,
        goal_max_turns: None,
        goal_resume_turns: None,
        goal_ask_timeout_secs: None,
        goal_token_budget: None,
        subagent_max_concurrency: None,
        write_sandbox: v.map(str::to_string),
    };
    let read = |state: &crate::state::SharedState| crate::tools::sandbox::setting(&state.db);

    // 缺省：off，且 GET 如实回显 off（界面据此显示「不限制」）
    assert_eq!(read(&state), crate::tools::sandbox::WriteSandbox::Off);
    let body = crate::test_support::json_body(
        get_settings(State(state.clone()), Query(SettingsQuery { cwd: None })).await,
    )
    .await;
    assert_eq!(body["write_sandbox"], "off");

    // 正常值
    let res = put_settings(State(state.clone()), axum::Json(put(Some("workspace")))).await;
    assert_eq!(res.status(), axum::http::StatusCode::NO_CONTENT);
    assert_eq!(read(&state), crate::tools::sandbox::WriteSandbox::Workspace);

    // 大小写 / 别名归一（库里只该有两种取值）
    put_settings(
        State(state.clone()),
        axum::Json(put(Some("WORKSPACE-WRITE"))),
    )
    .await;
    assert_eq!(
        state
            .db
            .get_setting(crate::tools::sandbox::SETTING_KEY)
            .unwrap()
            .as_deref(),
        Some("workspace"),
        "落库值必须是归一后的规范串"
    );

    // 乱写 → off（宽容口径，与其它设置一致）
    put_settings(
        State(state.clone()),
        axum::Json(put(Some("danger-full-access"))),
    )
    .await;
    assert_eq!(read(&state), crate::tools::sandbox::WriteSandbox::Off);

    // 省略该字段 = 不动它（前端局部保存不该把它重置）
    put_settings(State(state.clone()), axum::Json(put(Some("workspace")))).await;
    put_settings(State(state.clone()), axum::Json(put(None))).await;
    assert_eq!(
        read(&state),
        crate::tools::sandbox::WriteSandbox::Workspace,
        "省略 write_sandbox 必须是「不动」，否则其它分区的保存会静默关掉它"
    );
    let body = crate::test_support::json_body(
        get_settings(State(state.clone()), Query(SettingsQuery { cwd: None })).await,
    )
    .await;
    assert_eq!(body["write_sandbox"], "workspace");
    std::fs::remove_dir_all(&dir).ok();
}

/// 测试用最小模型配置（字段多了以后不再逐处重复字面量）。
fn settings_model(name: &str, base: &str) -> crate::settings::ModelCfg {
    crate::settings::ModelCfg {
        name: name.into(),
        base_url: base.into(),
        model: format!("{name}-id"),
        ..crate::settings::ModelCfg::default()
    }
}

// ---------------------------------------------------------------------------
// 模型目录端点（`GET /api/model-catalog` / `POST /api/model-catalog/reload`）
//
// 这两条钉住的是「设置页的候选列表与后端缓存同源」：端点若自己解析上游 JSON，
// 就会与常驻维护任务写进缓存的口径分叉（同一个 id 在两处得到不同的上下文窗口）。
// ---------------------------------------------------------------------------

/// 没有缓存时端点必须**如实报 `ready:false`**，而不是返回空表。
///
/// 这两者要做的事不同：前者是「目录还没就绪（首次拉取未完成）」，后者是「目录里没有
/// 这个模型」。把前者渲染成后者，用户会以为上游没有那个模型而去手填一堆参数。
#[tokio::test]
async fn 模型目录端点未就绪时如实报ready为假() {
    let (state, dir) = crate::test_support::state("catalog-not-ready");
    assert!(state.catalog.snapshot().is_none(), "测试夹具不该预置目录");

    let body = crate::test_support::json_body(
        model_catalog_search(
            State(state.clone()),
            Query(CatalogQuery {
                q: Some("glm-5.3".into()),
                limit: None,
            }),
        )
        .await,
    )
    .await;

    assert_eq!(body["ready"], false);
    assert_eq!(body["results"].as_array().unwrap().len(), 0);
    assert_eq!(
        body["updated_at"],
        serde_json::Value::Null,
        "读不到就是 null"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// 有缓存时按查询返回候选，且 `ready:true` 与真实读数（更新时间/条数）一致。
#[tokio::test]
async fn 模型目录端点按缓存返回候选() {
    let (state, dir) = crate::test_support::state("catalog-ready");
    // 直接放一份快照进内存：端点是纯读侧，不需要真去下载上游。
    let entries = vec![
        crate::model_catalog::CatalogEntry {
            id: "glm-5.3".into(),
            name: "GLM-5.3".into(),
            provider: "zai".into(),
            provider_name: "Z.AI".into(),
            context: 1_000_000,
            output: 131_072,
            reasoning: true,
            effort: vec!["low".into(), "high".into(), "max".into()],
            providers: 2,
            ..crate::model_catalog::CatalogEntry::default()
        },
        crate::model_catalog::CatalogEntry {
            id: "glm-5.3-flash".into(),
            name: "GLM-5.3-Flash".into(),
            provider: "zai".into(),
            context: 200_000,
            ..crate::model_catalog::CatalogEntry::default()
        },
    ];
    state
        .catalog
        .store_for_test(crate::model_catalog::CatalogSnapshot {
            updated_at: 1_700_000_000,
            raw_total: 5,
            entries,
        });

    let body = crate::test_support::json_body(
        model_catalog_search(
            State(state.clone()),
            Query(CatalogQuery {
                q: Some("glm-5.3".into()),
                limit: None,
            }),
        )
        .await,
    )
    .await;

    assert_eq!(body["ready"], true);
    assert_eq!(body["updated_at"], 1_700_000_000u64);
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "两条都命中（逐字相等 + 前缀）");
    // 逐字相等必须排第一（排序判据在 model_catalog::search，端点是纯投影）
    assert_eq!(results[0]["id"], "glm-5.3");
    assert_eq!(results[0]["context"], 1_000_000u64);
    assert_eq!(results[0]["output"], 131_072u64);
    assert_eq!(results[0]["providers"], 2);

    std::fs::remove_dir_all(&dir).ok();
}

/// 查询参数 `limit` 生效，且空 `q` 返回空表（不是全量）。
#[tokio::test]
async fn 模型目录端点尊重limit且空查询不返回全量() {
    let (state, dir) = crate::test_support::state("catalog-limit");
    let entries: Vec<crate::model_catalog::CatalogEntry> = (0..30)
        .map(|i| crate::model_catalog::CatalogEntry {
            id: format!("glm-{i:02}"),
            ..crate::model_catalog::CatalogEntry::default()
        })
        .collect();
    state
        .catalog
        .store_for_test(crate::model_catalog::CatalogSnapshot {
            updated_at: 1_700_000_000,
            raw_total: 30,
            entries,
        });

    let body = crate::test_support::json_body(
        model_catalog_search(
            State(state.clone()),
            Query(CatalogQuery {
                q: Some("glm".into()),
                limit: Some(3),
            }),
        )
        .await,
    )
    .await;
    assert_eq!(body["results"].as_array().unwrap().len(), 3);

    let body = crate::test_support::json_body(
        model_catalog_search(
            State(state.clone()),
            Query(CatalogQuery {
                q: Some(String::new()),
                limit: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(
        body["results"].as_array().unwrap().len(),
        0,
        "空查询不得把整个目录倒给前端"
    );

    std::fs::remove_dir_all(&dir).ok();
}

// ------------------------------------------------------------------
// ask_user_question：回答端点（唤醒阻塞中的工具调用）
// ------------------------------------------------------------------

/// 挂起一次真实的提问（与 `ask::execute` 走**同一条**注册路径），返回等待端供断言。
fn pending_ask(state: &SharedState, call_id: &str, run_id: &str) -> crate::ask::AskWaiter {
    let questions = crate::ask::parse_questions(&serde_json::json!({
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
        .create_run(&session.id, "帮我定鉴权", None, None)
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
            answers: vec![crate::ask::AnswerReq {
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
        .create_run(&session.id, "帮我定鉴权", None, None)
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
    let answer = |selected: Vec<String>| crate::ask::AnswerReq {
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
        .create_run(&session2.id, "另一个任务", None, None)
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
        .create_run(&session.id, "帮我定鉴权", None, None)
        .unwrap();
    let questions = crate::ask::parse_questions(&serde_json::json!({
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
// 本项目栽过一模一样的跟头（`catalogTab.test.mjs` 钉的就是「登记了分区但没有渲染分支」）：
// 函数写对了、`.route(...)` 少写一行、或方法挂错（GET 挂了执行、POST 挂了预览），
// 单元级用例全部照绿，而前端点按钮得到 404。
// 这里走真 `router()` + oneshot，断言的是「按 HTTP 语义发一次请求，回来的是什么」。

/// 真路由 + oneshot：只用来验证注册与方法分派，不碰 agent 内部。
async fn call_compact(
    method: &str,
    uri: String,
    state: &crate::state::SharedState,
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
/// 另一半是后端确实按路径段解码。撤销端踩过这个坑（见 `runChanges.test.mjs`），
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
    state.db.create_run(&sid, "在跑的任务", None, None).unwrap();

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
