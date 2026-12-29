//! 定时任务端点的契约：校验文案、状态码、合并式更新与「不叠加」。
//!
//! 为什么在路由层再验一遍（领域层已有单测）：状态码与文案是**界面唯一能读到的东西**
//! ——400/404/409 混用会让前端把「参数写错」显示成「服务器坏了」。这里逐条钉住。

use super::*;
use axum::body::Body;

/// 发一条请求，返回 `(状态码, JSON)`；204 时体为 `Value::Null`。
async fn send(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let builder = Request::builder().method(method).uri(uri);
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(v.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("构造请求失败");
    let resp = app.oneshot(req).await.expect("路由未响应");
    let status = resp.status();
    if status == StatusCode::NO_CONTENT {
        return (status, serde_json::Value::Null);
    }
    let bytes = to_bytes(resp.into_body(), 256 * 1024)
        .await
        .expect("读响应体失败");
    // 抽取器层面的拒绝（422）在本测试里是**纯文本**：`jsonify_extractor_errors`
    // 挂在 `app::http_app` 上，而这里走的是裸 `routes::router()`（鉴权门要
    // `ConnectInfo`，oneshot 拿不到）。所以解析失败时把原文塞进 `raw` 而不是 panic
    // ——那条用例要断言的正是「服务端点名了哪个字段」。
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| serde_json::json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, json)
}

fn body(dir: &std::path::Path, kind: &str, spec: &str) -> serde_json::Value {
    serde_json::json!({
        "title": "每日巡检",
        "cwd": dir.to_string_lossy(),
        "prompt": "看一遍构建日志",
        "kind": kind,
        "spec": spec,
        "enabled": true,
    })
}

/// 非法草稿：400 + 文案点出要改哪里（不是「参数错误」这种没法行动的话）。
#[tokio::test]
async fn 新建校验失败给400与可执行文案() {
    let (state, dir) = crate::test_support::state("sched-api-validate");
    let app = crate::api::routes::router().with_state(state);

    // 相对路径
    let mut b = body(&dir, "cron", "0 9 * * *");
    b["cwd"] = serde_json::json!("relative/path");
    let (status, v) = send(app.clone(), "POST", "/api/schedules", Some(b)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("绝对路径"),
        "文案要点出是路径问题: {v}"
    );

    // 坏 cron
    let (status, v) = send(
        app.clone(),
        "POST",
        "/api/schedules",
        Some(body(&dir, "cron", "0 9 * *")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("5 段"),
        "文案要点出段数问题: {v}"
    );

    // 未知字段：**当场 422**，不静默忽略（静默忽略的表现是「设置了却不生效」）
    let mut b = body(&dir, "cron", "0 9 * * *");
    b["next_run_at"] = serde_json::json!(123);
    let (status, v) = send(app, "POST", "/api/schedules", Some(b)).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "服务端事实（next_run_at）由服务端算，前端带上就该被拒: {v}"
    );
    assert!(
        v["raw"]
            .as_str()
            .unwrap_or_default()
            .contains("next_run_at"),
        "拒绝文案要点名是哪一段多余: {v}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 建 → 列 → 改 → 删 全链路的状态码与形状。
#[tokio::test]
async fn 定时任务增删改查往返() {
    let (state, dir) = crate::test_support::state("sched-api-crud");
    let app = crate::api::routes::router().with_state(state);

    let (status, created) = send(
        app.clone(),
        "POST",
        "/api/schedules",
        Some(body(&dir, "cron", "0 9 * * *")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().expect("必须返回 id").to_string();
    assert_eq!(created["enabled"], true);
    assert!(
        created["next_run_at"].as_u64().unwrap_or(0) > 0,
        "服务端要算出下一次触发时刻: {created}"
    );

    let (status, listed) = send(app.clone(), "GET", "/api/schedules", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["tasks"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(
        listed["limit"].as_i64(),
        Some(crate::engine::schedule::MAX_SCHEDULES),
        "上限要由服务端给出，界面不硬编码"
    );

    // 只改标题：其余字段保持原值（合并语义），且下一次触发时刻仍在未来
    let patch = serde_json::json!({ "title": "改名后的巡检" });
    let (status, updated) = send(
        app.clone(),
        "PATCH",
        &format!("/api/schedules/{id}"),
        Some(patch),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["title"], "改名后的巡检");
    assert_eq!(updated["spec"], "0 9 * * *", "没发的字段必须保持原值");
    assert_eq!(updated["prompt"], "看一遍构建日志");

    // 改排期：下一次触发时刻必须跟着重算（否则「改了排期按旧时刻跑」）
    let before = updated["next_run_at"].as_u64().unwrap_or(0);
    let patched_at = crate::platform::clock::unix_secs();
    let patch = serde_json::json!({ "kind": "interval", "spec": "3600" });
    let (status, updated) = send(
        app.clone(),
        "PATCH",
        &format!("/api/schedules/{id}"),
        Some(patch),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["kind"], "interval");
    assert_eq!(updated["spec"], "3600");
    let after = updated["next_run_at"].as_u64().unwrap_or(0);
    assert_ne!(after, before, "换了排期就必须重算下一次（不能用旧时刻）");
    assert!(
        after >= patched_at + 3600 && after <= patched_at + 3600 + 5,
        "间隔 1 小时的下一次应约等于「现在 + 3600」：{after} vs {}",
        patched_at + 3600
    );

    // 不存在的 id：404（三种动词都要一致，不能一个 404 一个 200）
    for (method, uri_suffix, payload) in [
        ("PATCH", "", Some(serde_json::json!({ "title": "x" }))),
        ("DELETE", "", None),
        ("POST", "/run", None),
    ] {
        let (status, v) = send(
            app.clone(),
            method,
            &format!("/api/schedules/nope{uri_suffix}"),
            payload,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri_suffix}: {v}");
    }

    let (status, v) = send(app.clone(), "DELETE", &format!("/api/schedules/{id}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{v}");
    let (_, listed) = send(app, "GET", "/api/schedules", None).await;
    assert_eq!(listed["tasks"].as_array().map(|a| a.len()), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 预览端点：合法排期给接下来三次时刻；非法排期是**正常结果**（`valid:false` + 原因），
/// 不是请求失败（用户正在打字，那不是错误）。
///
/// 反向对照：把 `preview_schedule` 里的 `next_run_at` 换成硬编码 `now + 3600`
/// → 「预览的下一次必须与真实触发同一个判据」那条红。
#[tokio::test]
async fn 预览给接下来三次且非法排期不报错() {
    let (state, dir) = crate::test_support::state("sched-api-preview");
    let app = crate::api::routes::router().with_state(state);

    // 每天 9:00 → 三次都在 9:00，彼此相隔一天
    let (status, v) = send(
        app.clone(),
        "POST",
        "/api/schedules/preview",
        Some(serde_json::json!({ "kind": "cron", "spec": "0 9 * * *" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["valid"], true, "{v}");
    let runs: Vec<u64> = v["next_runs"]
        .as_array()
        .expect("要给 next_runs")
        .iter()
        .map(|x| x.as_u64().unwrap_or(0))
        .collect();
    assert_eq!(runs.len(), 3, "给三次是为了看出节奏：{v}");
    // 相邻两次相差一天（本机时区下夏令时也没有，直接比秒差）
    assert_eq!(
        runs[1] - runs[0],
        86400,
        "每天 9:00 的间隔必须是 24 小时：{runs:?}"
    );
    assert_eq!(runs[2] - runs[1], 86400, "{runs:?}");
    assert!(
        runs[0] > crate::platform::clock::unix_secs(),
        "第一次必须在未来：{runs:?}"
    );

    // 间隔排期：三次等距
    let (status, v) = send(
        app.clone(),
        "POST",
        "/api/schedules/preview",
        Some(serde_json::json!({ "kind": "interval", "spec": "3600" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["spec"], "3600", "归一后的形态要回给界面: {v}");

    // 非法排期：200 + valid:false（不是 4xx——用户正在输入，那是正常状态）
    let (status, v) = send(
        app.clone(),
        "POST",
        "/api/schedules/preview",
        Some(serde_json::json!({ "kind": "cron", "spec": "0 9 * *" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["valid"], false, "{v}");
    assert!(
        v["message"].as_str().unwrap_or_default().contains("5 段"),
        "预览的拒绝文案要与保存时同一句话: {v}"
    );

    // `:id` 与 `preview` 同级不冲突：静态段优先。DELETE 落在 `preview` 上是
    // **405（此路径只接受 POST）**——这正好证明它没有被 `/api/schedules/:id` 吞掉
    // （被吞掉的话会走删除分支、返回 404「定时任务不存在」）。
    let (status, _v) = send(app, "DELETE", "/api/schedules/preview", None).await;
    assert_eq!(
        status,
        StatusCode::METHOD_NOT_ALLOWED,
        "静态段必须先命中：被 `:id` 吞掉就说明预览路径落到了删除分支"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 立即运行：202 + 真的建出 run，且**每次触发都新建一条会话**；上一次的同一任务还在跑时
/// 409（不叠加），被拒的那次不留会话、不留 run、不动记账。
#[tokio::test]
async fn 立即运行每次都新建会话且忙时返回409() {
    let (state, dir) = crate::test_support::state("sched-api-run");
    let cwd = dir.to_string_lossy().to_string();
    let (status, created) = send(
        crate::api::routes::router().with_state(state.clone()),
        "POST",
        "/api/schedules",
        Some(body(&dir, "interval", "3600")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap_or_default().to_string();

    let (status, ran) = send(
        crate::api::routes::router().with_state(state.clone()),
        "POST",
        &format!("/api/schedules/{id}/run"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{ran}");
    let run_id = ran["run_id"].as_str().expect("要返回 run id").to_string();
    let session_id = ran["session_id"]
        .as_str()
        .expect("要返回会话 id")
        .to_string();
    let first_run = state
        .db
        .get_run(&run_id)
        .expect("读 run")
        .expect("返回的 run 必须真实落库");
    assert_eq!(
        first_run.session_id, session_id,
        "run 必须落在返回的新会话里"
    );
    let task = state
        .db
        .get_scheduled_task(&id)
        .expect("读回")
        .expect("行还在");
    assert_eq!(task.session_id.as_deref(), Some(session_id.as_str()));
    assert_eq!(task.run_count, 1, "立即运行也要记账");
    let before_next = task.next_run_at;

    // 手工造一条仍活跃（pending）的上一轮 run 并按生产记账路径记到任务上：
    // 模拟「上一次的同一任务还在跑」——本次必须 409，且不得新建会话/run。
    let busy_session = state
        .db
        .create_scheduled_session(&cwd, "定时 · 忙")
        .expect("建会话");
    let busy_run = state
        .db
        .create_run_if_idle(&busy_session.id, "上一轮", None)
        .expect("建上一轮 run");
    state
        .db
        .record_schedule_fired(
            &id,
            crate::platform::clock::unix_secs(),
            before_next,
            &busy_session.id,
            &busy_run.id,
        )
        .expect("记上一次触发");
    let before_skip = state
        .db
        .get_scheduled_task(&id)
        .expect("读回")
        .expect("行还在");
    let sessions_before = state.db.all_session_ids().expect("列会话");
    let (status, v) = send(
        crate::api::routes::router().with_state(state.clone()),
        "POST",
        &format!("/api/schedules/{id}/run"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("还在跑"),
        "409 的文案要说清是「上一次还没跑完」: {v}"
    );
    assert_eq!(
        state.db.all_session_ids().expect("列会话"),
        sessions_before,
        "忙的时候不得悄悄新建会话"
    );
    assert_eq!(
        state
            .db
            .latest_run(&busy_session.id)
            .expect("查最新")
            .map(|r| r.id),
        Some(busy_run.id.clone()),
        "忙的时候不得悄悄建一条排队任务"
    );
    let after = state
        .db
        .get_scheduled_task(&id)
        .expect("读回")
        .expect("行还在");
    assert_eq!(after.next_run_at, before_next, "立即运行不推进排期");
    assert_eq!(after.run_count, before_skip.run_count, "被拒的那次不算跑过");
    assert_eq!(
        after.last_run_id.as_deref(),
        Some(busy_run.id.as_str()),
        "被拒的那次不得改掉上一次的 run 指向"
    );

    // 上一次结束后再次立即运行：必须**新建一条会话**，不得续写旧会话
    state
        .db
        .finish_run(&busy_run.id, "cancelled", None)
        .expect("上一轮收尾");
    let (status, again) = send(
        crate::api::routes::router().with_state(state.clone()),
        "POST",
        &format!("/api/schedules/{id}/run"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{again}");
    let again_run = again["run_id"].as_str().expect("要返回 run id").to_string();
    let again_session = again["session_id"]
        .as_str()
        .expect("要返回会话 id")
        .to_string();
    assert_ne!(
        again_session, busy_session.id,
        "必须新建会话，不得续写旧会话"
    );
    assert_ne!(again_session, session_id, "每次立即运行都新建会话");
    let run = state
        .db
        .get_run(&again_run)
        .expect("读 run")
        .expect("新 run 必须真实落库");
    assert_eq!(run.session_id, again_session, "新 run 必须落在新建的会话里");
    let task_after = state
        .db
        .get_scheduled_task(&id)
        .expect("读回")
        .expect("行还在");
    assert_eq!(
        task_after.session_id.as_deref(),
        Some(again_session.as_str()),
        "session_id 指向最近一次触发新建的会话"
    );
    assert_eq!(
        state
            .db
            .latest_run(&busy_session.id)
            .expect("查最新")
            .map(|r| r.id),
        Some(busy_run.id.clone()),
        "旧会话不得被续写"
    );
    let _ = state.runs.request_cancel(&again_run);
    let _ = std::fs::remove_dir_all(&dir);
}
