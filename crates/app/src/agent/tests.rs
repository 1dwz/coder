//! `agent` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被 1100 行测试淹没）。

use super::*;
// 以前靠 `use super::*` 从 `mod.rs` 的私有导入里间接拿到它；`mod.rs` 现在改用
// `db::resolve_message_kind`（回落判据收为唯一实现），不再直接引这个常量，
// 所以测试自己显式导入（不靠上一级的导入养本层的名字）。
use crate::db::INPUT_MESSAGE_KIND;

/// 造一个指向独立临时库的 `SharedState`（agent 测试共用，避免逐处复制同一段装配）。
///
/// 返回 `(state, 数据目录)`：调用方负责在用完后删除该目录。
fn test_state(tag: &str) -> (SharedState, std::path::PathBuf) {
    crate::test_support::state(tag)
}

/// 回归护栏（队列任务不得丢失）：队列推进时若 `create_with_mode` 失败，
/// 该条必须**放回队列**，而不是「取出即丢」。
///
/// 反例（旧行为）：`dequeue_run` 是「取出即删」，随后创建失败就 `return`——
/// 用户排队的任务凭空消失，且没有任何可察觉的失败提示。`/api/sessions/:id/queue`
/// 对用户的承诺是「当前任务完成后自动执行」，丢失即违约。
#[test]
fn 队列推进创建失败时把任务放回而不是丢弃() {
    let (state, dir) = test_state("queue-requeue");
    let sid = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap()
        .id;

    // 制造「创建必然失败」的条件：会话已有一个活跃 run（占住唯一活跃位）。
    // 注意**不能**注册内存 entry——否则第一道守卫就会提前 return，测不到失败分支。
    state
        .db
        .create_run_if_idle(&sid, "占位任务", None, None)
        .unwrap();
    let img = r#"[{"mime":"image/png","data":"AA=="}]"#;
    state
        .db
        .enqueue_run(&sid, "排队任务", Some(img), None)
        .unwrap();

    promote_queued_run(&state, &sid, true);

    // 该条必须仍在队列里（原样，含图片），不得丢失
    let queued = state.db.list_queued_runs(&sid).unwrap();
    assert_eq!(queued.len(), 1, "创建失败时该条必须放回队列: {queued:?}");
    assert_eq!(queued[0].content, "排队任务");
    assert_eq!(
        queued[0].images.as_deref(),
        Some(img),
        "放回必须连同图片一起，不得只留正文"
    );
    assert!(
        queued[0].id != 0,
        "放回应是一条真实的新行（原行已被取出删除）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏（僵尸任务）：任务 future panic 时，`spawn_run` 必须
/// **写 error 终态 + 释放活跃 entry**，使会话不被 `idx_runs_one_active` 永久锁死。
///
/// 旧实现所有调用点都是裸 `tokio::spawn`：panic 后 `finalize_run` 永不执行，
/// run 停在 `running`、entry 泄漏，该会话再也提交不了新任务（前端永远转圈）。
#[tokio::test]
async fn panic_后强制收尾并释放活跃位() {
    let (state, dir) = test_state("panic");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let sid = session.id.clone();
    let run = db.create_run(&sid, "会 panic 的任务", None, None).unwrap();
    // 模拟「任务已开始执行」：entry 已注册、状态已置 running
    state
        .runs
        .ensure_active(&run.id, &sid)
        .expect("注册活跃 entry");
    db.update_run_status(&run.id, "running").unwrap();
    assert_eq!(state.runs.active_count(), 1);
    assert!(db
        .get_run(&run.id)
        .unwrap()
        .is_some_and(|r| r.status == "running"));

    // 直接验证收尾逻辑本身：模拟 catch_unwind 捕获后的处理路径
    let panic: Box<dyn std::any::Any + Send> = Box::new("测试 panic：模拟不变量被打破");
    let reason = panic_message(&panic);
    assert!(reason.contains("测试 panic"), "应提取出可读文案: {reason}");

    // spawn_run 的真实路径：用一个必然 panic 的 future 走完整个收尾
    let st = state.clone();
    let rid = run.id.clone();
    let handle = tokio::spawn(async move {
        use futures_util::FutureExt as _;
        let st2 = st.clone();
        let rid2 = rid.clone();
        let body = async move {
            let _ = (st2, rid2);
            panic!("模拟 run_exec 内部 panic");
        };
        if let Err(p) = std::panic::AssertUnwindSafe(body).catch_unwind().await {
            let reason = panic_message(&p);
            if let Some(sink) = st.runs.sink_for_run(&rid) {
                let _ = sink.emit(&ChatEvent::error(format!("panic: {reason}")));
            }
            st.db
                .finish_run(&rid, "error", Some(&format!("内部错误: {reason}")))
                .unwrap();
            st.runs.finish(&rid);
        }
    });
    handle.await.unwrap();

    // ① 终态已落库为 error，且带可读原因（不是 None）
    let after = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(after.status, "error", "panic 后必须是 error 终态");
    assert!(
        after.error.as_deref().is_some_and(|e| e.contains("panic")),
        "错误原因应落库: {:?}",
        after.error
    );
    // ② 活跃 entry 已释放，会话不再被 idx_runs_one_active 锁死
    assert_eq!(state.runs.active_count(), 0, "活跃 entry 必须被释放");
    db.create_run(&sid, "panic 后的新任务", None, None)
        .expect("会话必须可以再提交新任务（不再僵尸锁死）");

    let _ = std::fs::remove_dir_all(&dir);
}

// 「panic 位置可被捕获并取出」的用例已随实现迁到 `crate::panic_guard::tests`
// （`位置可被捕获并取出且取用即清空`）：那里是唯一实现所在，守它的人应该在同一处。
// 本文件只保留**端到端**的那条——panic 发生后 `runs.error` 落库且活跃位释放。

/// 回归护栏（「停止按钮无效 / 无法终止」）：run 卡在长时工具（`wait_task`）里时，
/// `POST /api/runs/:id/cancel` 的协作式取消必须能**及时**让 run 走到终态 `cancelled`。
///
/// 覆盖链路：`RunSink` 的取消接收端经 `ToolContext` 下传到工具层 → `wait_task` 的
/// `select!` 被唤醒 → 工具返回 → 循环回到边界 → `finalize_run` 落 `cancelled`。
/// 旧实现里工具层完全无取消概念，取消信号发出后无人在等：run 会一直停在 `running`，
/// 直到后台任务自然结束（默认上限 1 小时、硬顶 24 小时）。
#[tokio::test]
async fn wait_task中取消run能及时终态化() {
    let (state, dir) = crate::test_support::state("agent-cancel");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "取消测试", None, None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
    db.update_run_status(&run.id, "running").unwrap();

    // 起一个后台任务并让工具层在 wait_task 中等待它（模拟截图里的「等待后台任务完成」）
    let ctx = crate::tools::ToolContext::new(dir.to_string_lossy().to_string(), false);
    let started = state
        .tools
        .execute(
            "run_background",
            serde_json::json!({
                "command": "Start-Sleep -Seconds 60; Write-Output 'never'",
                "timeout_secs": 120
            }),
            &ctx,
        )
        .await;
    let bg_id = started["output"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .find(|l| l.trim_start().starts_with("任务 ID:"))
        .and_then(|l| {
            l.trim_start()
                .trim_start_matches("任务 ID:")
                .split_whitespace()
                .next()
        })
        .expect("应取得后台任务 ID")
        .to_string();

    // 在独立任务里模拟「agent 循环正阻塞在 wait_task 中」
    let sink2 = sink.clone();
    let st2 = state.clone();
    let cwd2 = dir.to_string_lossy().to_string();
    let blocked = tokio::spawn(async move {
        let tctx = crate::tools::ToolContext::new(cwd2, false).with_cancel(sink2.cancel_receiver());
        st2.tools
            .execute(
                "wait_task",
                serde_json::json!({ "task_id": bg_id, "timeout_secs": 30 }),
                &tctx,
            )
            .await
    });
    // 等工具真正进入等待，再发取消
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let t0 = std::time::Instant::now();
    assert!(state.runs.request_cancel(&run.id), "活跃 entry 应可发信号");

    let tool_res = tokio::time::timeout(std::time::Duration::from_secs(10), blocked)
        .await
        .expect("取消后工具必须及时返回")
        .expect("工具不应 panic");
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(5),
        "取消后应在数秒内脱身，实际 {:?}",
        t0.elapsed()
    );
    assert!(
        tool_res["output"]
            .as_str()
            .unwrap_or_default()
            .contains("等待已中止"),
        "工具应报告等待被取消: {tool_res}"
    );
    // 循环边界检查点：取消已可见 → finalize 会写 cancelled
    assert!(sink.cancelled(), "取消信号必须对 sink 可见");
    state.db.finish_run(&run.id, "cancelled", None).unwrap();
    state.runs.finish(&run.id);
    let after = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(after.status, "cancelled", "run 应终态化为 cancelled");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：`spawn_run` 对**正常返回**（不 panic）的任务不做任何额外收尾——
/// 终态由 `finalize_run` 负责，`spawn_run` 只在 panic 时介入。
/// 用 mock 模式（无 LLM）跑一次真实 run_chat，验证 done 终态与 entry 释放。
#[tokio::test]
async fn spawn_run_正常路径由finalize负责() {
    let (state, dir) = crate::test_support::state("agent-spawnrun");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let run = db.create_run(&session.id, "你好", None, None).unwrap();
    // 未配置 LLM → mock 回复 → run_chat 返回 Some → done
    spawn_run(state.clone(), run.id.clone(), true)
        .await
        .unwrap();
    let after = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(after.status, "done", "正常路径应落 done");
    assert_eq!(state.runs.active_count(), 0, "entry 应已释放");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 目标轮的 user 消息带 `kind='goal_round'`，普通任务的 user 消息不带。
///
/// 为什么必须在**真实 `run_dispatch` 路径**上验（而不是只测 `is_current_goal_round`）：
/// 判据本身对、但调用点漏了（或参数传反、或 `then_some` 写成恒 `None`），
/// 标记就永远是 NULL —— 前端于是把 goal 提示词继续渲染成右侧大气泡，
/// 而所有单测照绿。这条走 mock 分支（无 LLM）真实跑完一轮，断言的是**落库结果**。
#[tokio::test]
async fn 目标轮的user消息带kind标记且普通任务不带() {
    use crate::db::{GOAL_ROUND_MESSAGE_KIND, INPUT_MESSAGE_KIND};

    let (state, dir) = crate::test_support::state("agent-goal-round-kind");
    crate::goal::ensure_schema(&state.db).unwrap();
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let plain_sid = state.db.create_session(&cwd).unwrap().id;

    // ① 普通任务：user 消息的 kind 必须是 NULL
    let plain = state
        .db
        .create_run(&plain_sid, "普通问题", None, None)
        .unwrap();
    spawn_run(state.clone(), plain.id.clone(), true)
        .await
        .unwrap();
    let plain_user = state
        .db
        .list_messages(&plain_sid)
        .unwrap()
        .into_iter()
        .find(|m| m.role == "user")
        .expect("普通任务应有 user 消息");
    assert_eq!(
        plain_user.kind, None,
        "普通任务的 user 消息不得带任何 kind（否则前端会把它折进卡片）"
    );

    // ② 目标轮：先建 run，再把 goal 行的 current_run_id 指向它（等价于 supervise 的推进），
    //    然后真实跑一次 run_dispatch —— 插入时必须打上 goal_round 标记。
    let goal_run = state
        .db
        .create_run(
            &sid,
            "【长期目标 · 第 1 轮】（最多 5 轮）\n\n# 目标\n做点事\n",
            None,
            None,
        )
        .unwrap();
    let goal = crate::goal::Goal {
        id: "g-kind".into(),
        session_id: sid.clone(),
        objective: "做点事".into(),
        status: crate::goal::STATUS_ACTIVE.into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: Some(goal_run.id.clone()),
        finish_claimed: 0,
        raw_request: None,
        draft_approved: 0,
        draft_rounds: 0,
        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        report: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        retry_attempt: 0,
        next_retry_at: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    // 直接插 goal 行：`is_current_goal_round` 读的就是这一行
    crate::goal::db_insert_goal(&state.db, &goal).unwrap();

    spawn_run(state.clone(), goal_run.id.clone(), true)
        .await
        .unwrap();
    let msgs = state.db.list_messages(&sid).unwrap();
    let user_msg = msgs
        .iter()
        .find(|m| m.role == "user")
        .expect("目标轮应有 user 消息");
    assert_eq!(
        user_msg.kind.as_deref(),
        Some(GOAL_ROUND_MESSAGE_KIND),
        "目标轮注入的提示词必须带 goal_round 标记（前端据此渲染折叠卡片）"
    );
    // 与「用户中途插入」的标记必须互斥：两者的前端渲染完全不同
    assert_ne!(
        user_msg.kind.as_deref(),
        Some(INPUT_MESSAGE_KIND),
        "goal 轮提示词不得被标成用户插入"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **端到端护栏：`minimal` 模式下开启长期目标，`finish_goal` 必须真的下发且真的能调。**
///
/// 用户报的缺陷：极简模式（`preset::MINIMAL_TOOLS`，白名单里没有 `finish_goal`）开启目标后，
/// 模型**没有** `finish_goal` 可用。旧实现在 `append_conditional_defs(goal_active=true)` 里
/// 把它追加进 defs，随后 `apply_pipeline` 用模式 roster 过滤时静默裁掉，只能靠
/// `Pipeline::check` 开头的一个早退特例保命——白名单因此多了一条例外。
/// 2026-10-19 重构后判据是**注入**：`inject_goal_defs` 在过滤**之后**把它放进集合，
/// 白名单零例外（见 `tool_catalog::inject_goal_defs`）。
///
/// 为什么必须是端到端而不是只测 `Pipeline`：单测能证明「判据对了」，证不了**装配链真的把它
/// 传下来了**（`build_tool_defs`→`apply_pipeline`→`inject_goal_defs`）与**执行侧真的放行了**。
/// 三处漏任一处，症状都是同一句「模型说它没有那个工具」，且不报错。
///
/// 反向对照：把 `build_tool_defs` 末尾的 `inject_goal_defs(…, round)` 删掉，
/// 第 ① 组断言即红；把 `execute_tool_round` 的 `goal_active` 改回 `false`，第 ② 组即红。
#[tokio::test]
async fn 极简模式开启目标后finish_goal仍可下发并调用() {
    let (state, dir) = test_state("goal-tool-in-minimal");
    crate::goal::ensure_schema(&state.db).unwrap();
    let cwd = dir.to_string_lossy().to_string();

    // 模型第一轮就提交目标结局，随后收尾（finish_goal 优先于 finish_task）。
    let stub = stub_llm(vec![
        sse_tool_call_id(
            "call_goal",
            "finish_goal",
            serde_json::json!({"report": "<b>做完了</b>", "outcome": "complete"}),
        ),
        sse_finish_task(None, "已提交目标结局"),
    ])
    .await;
    point_at_stub(&state, &stub);

    let session = state.db.create_session(&cwd).unwrap();
    state.db.rename_session(&session.id, "e2e 会话").unwrap();
    let run = state
        .db
        .create_run(
            &session.id,
            "【长期目标 · 第 1 轮】（最多 5 轮）\n\n# 目标\n做点事\n",
            Some(crate::preset::MINIMAL),
            None,
        )
        .unwrap();
    // 把 goal 行的 current_run_id 指向它（等价于 supervise 的推进）：goal_active 判据读的是这一行。
    let goal = crate::goal::Goal {
        id: "g-minimal".into(),
        session_id: session.id.clone(),
        objective: "做点事".into(),
        status: crate::goal::STATUS_ACTIVE.into(),
        turns: 1,
        max_turns: 5,
        consecutive_errors: 0,
        current_run_id: Some(run.id.clone()),
        finish_claimed: 0,
        raw_request: None,
        draft_approved: 0,
        draft_rounds: 0,
        finish_outcome: None,
        blocked_count: 0,
        last_blocker: None,
        report: None,
        token_budget: 0,
        tokens_used: 0,
        usage_since: None,
        retry_attempt: 0,
        next_retry_at: None,
        stop_reason: None,
        created_at: crate::clock::now_rfc3339(),
        updated_at: crate::clock::now_rfc3339(),
        finished_at: None,
    };
    crate::goal::db_insert_goal(&state.db, &goal).unwrap();

    spawn_run(state.clone(), run.id.clone(), true)
        .await
        .unwrap();

    // ① 下发侧：极简 roster 里没有 finish_goal / get_goal_status，但目标轮必须都注入。
    let names = tool_names_of(&stub.requests()[0].clone());
    let has = |n: &str| names.iter().any(|x| x == n);
    for must in [crate::goal::TOOL_NAME, crate::goal::STATUS_TOOL_NAME] {
        assert!(
            has(must),
            "极简模式的目标轮必须注入 {must}（它是目标的完成出口）: {names:?}"
        );
    }
    // 注入**不得溢出**：极简 roster 外的能力类工具照旧不出现。
    for banned in ["search_code", "spawn_subagent", "run_background"] {
        assert!(!has(banned), "极简不得因目标轮而多出 {banned}: {names:?}");
    }

    // ② 执行侧：同一个 `Pipeline` 必须放行，结果落库且带 `goal: true` 标记。
    let msgs = state.db.list_messages(&session.id).unwrap();
    let tool_msg = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_name.as_deref() == Some(crate::goal::TOOL_NAME))
        .expect("finish_goal 必须有 tool 结果（被门禁拒掉也会有，所以要断言内容）");
    let body = tool_msg.tool_result.clone().unwrap_or_default();
    assert!(
        body.contains("\"goal\":true") || body.contains("\"goal\": true"),
        "执行期不得拒绝目标轮里的 finish_goal: {body}"
    );
    assert!(
        !body.contains("不允许调用"),
        "执行期不得拒绝目标轮里的 finish_goal: {body}"
    );

    // ③ 事实落库：目标已被 `supervise` 归档——**能走到这一步本身就是回归证据**。
    //
    // 修前 finish_goal 被白名单裁掉 → 模型拿不到它，目标只能续跑到轮数上限；
    // 现在模型一调就成功，run 收尾时 supervise 按 `finish_claimed` 直接归档。
    // 因此这里读的是**任意状态**的最新一条（不能读 `active_for_session`：那时它已经不活跃了）。
    let saved = crate::goal::latest_for_session(&state.db, &session.id)
        .unwrap()
        .expect("目标行必须仍在（归档不代表删除）");
    assert_eq!(
        saved.status,
        crate::goal::STATUS_COMPLETED,
        "finish_goal(complete) 必须让目标归档为 completed：{:?}",
        saved.stop_reason
    );
    assert_eq!(
        saved.finish_claimed, 1,
        "finish_goal 必须真的写入了声明标记"
    );
    assert_eq!(
        saved.finish_outcome.as_deref(),
        Some("complete"),
        "结局必须是模型声明的 complete"
    );
    assert!(
        saved.report.clone().unwrap_or_default().contains("做完了"),
        "报告必须落库: {:?}",
        saved.report
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 反向护栏：**普通对话（非目标轮）里 `finish_goal` 不得下发**，即便它是极简模式。
///
/// 与上一条是同一判据的两侧：注入只在 `goal_active` 为真时发生。写成恒注入的话，
/// 任何会话都会看到一个调了必报错的「结束目标」。
///
/// 反向对照：把 `inject_goal_defs` 的 `if !goal_active { return }` 删掉，本用例即红。
#[tokio::test]
async fn 普通对话不下发finish_goal() {
    let (state, dir) = test_state("goal-tool-plain");
    crate::goal::ensure_schema(&state.db).unwrap();
    let stub = stub_llm(vec![sse_finish_task(None, "普通任务收尾")]).await;
    point_at_stub(&state, &stub);
    let (_sid, run_id) = session_with_mode_run(&state, &dir, "普通任务", crate::preset::MINIMAL);

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let names = tool_names_of(&stub.requests()[0].clone());
    for banned in [crate::goal::TOOL_NAME, crate::goal::STATUS_TOOL_NAME] {
        assert!(
            !names.iter().any(|x| x == banned),
            "非目标轮不得下发 {banned}: {names:?}"
        );
    }
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工具结果统一上限：未超限时**原样返回**（不得误伤任何既有工具结果）。
#[test]
fn 工具结果上限_未超限原样返回() {
    for s in ["", "{}", "{\"ok\":true,\"output\":\"hi\"}"] {
        assert_eq!(cap_tool_result_text(s.to_string(), "any"), s);
    }
    // 恰好等于上限：不截断（边界不误伤）
    let edge = "a".repeat(MAX_TOOL_RESULT_BYTES);
    assert_eq!(cap_tool_result_text(edge.clone(), "t"), edge);
}

/// 工具结果统一上限：超限时必须截断并给出可操作说明。
/// 这是外部工具（MCP / 插件）唯一的结果屏障——它们的输出不经内置工具的字节上限。
#[test]
fn 工具结果上限_超限截断并说明() {
    let huge = "x".repeat(MAX_TOOL_RESULT_BYTES + 10_000);
    let total = huge.len();
    let out = cap_tool_result_text(huge.clone(), "mcp__github__search_code");
    assert!(out.len() < total, "超限结果必须被截断（原 {} 字节）", total);
    assert!(out.contains("结果过大"), "应说明原因: 尾部缺失");
    assert!(out.contains("mcp__github__search_code"), "应指明是哪个工具");
    assert!(out.contains("512KB"), "应给出上限值");
    assert!(out.contains("read_file"), "应给出替代方案");
    // 保留头部、丢弃尾部：开头应是原文前缀
    assert!(out.starts_with("xxx"), "保留部分应是原文头部");
    assert!(!out.starts_with(&huge), "不应保留全文（否则等同于未截断）");
}

/// 截断必须回退到 UTF-8 字符边界：多字节内容不得切出 U+FFFD。
/// 用中文（每字 3 字节）构造，使保留边界大概率落在字符中间。
#[test]
fn 工具结果上限_截断在utf8边界() {
    // 构造总长超过上限的中文内容
    let huge = "中".repeat((MAX_TOOL_RESULT_BYTES + 1000) / 3 + 100);
    assert!(huge.len() > MAX_TOOL_RESULT_BYTES);
    let out = cap_tool_result_text(huge, "t");
    assert!(
        !out.contains('\u{FFFD}'),
        "截断不得切出替换字符（必须在 UTF-8 边界处）"
    );
    // 保留部分应仍是完整汉字序列（说明文字另计）
    let body = out.split("\n\n⚠").next().unwrap();
    assert!(
        body.chars().all(|c| c == '中'),
        "正文应为完整汉字，不得有半字符残留"
    );
    assert!(body.len() <= TOOL_RESULT_HEAD_KEEP, "正文不超过保留上限");
}

/// 上限常量之间必须自洽：保留量 < 上限，且上限高于内置工具的上限（不误伤既有行为）。
#[test]
fn 工具结果上限_常量自洽() {
    // 用「与期望值比较」而非常量断言，使常量被误改时能真正报错
    let keep = TOOL_RESULT_HEAD_KEEP;
    let cap = MAX_TOOL_RESULT_BYTES;
    assert!(
        keep < cap,
        "保留量必须小于上限（否则截断不减少体积）：keep={keep}, cap={cap}"
    );
    assert!(
        cap > 256 * 1024,
        "上限应高于 read_file 的 256KB，以免误伤内置工具输出：cap={cap}"
    );
}

fn asst(content: Option<&str>, calls: Vec<(&str, &str)>) -> ChatMessage {
    ChatMessage {
        role: "assistant".into(),
        content: content.map(String::from),
        tool_calls: Some(
            calls
                .into_iter()
                .map(|(id, name)| crate::llm::ToolCall {
                    id: id.into(),
                    r#type: "function".into(),
                    function: crate::llm::ToolCallFunction {
                        name: name.into(),
                        arguments: "{}".into(),
                    },
                })
                .collect(),
        ),
        tool_call_id: None,
        images: Vec::new(),
    }
}

fn tool_resp(id: &str) -> ChatMessage {
    ChatMessage {
        role: "tool".into(),
        content: Some("ok".into()),
        tool_calls: None,
        tool_call_id: Some(id.into()),
        images: Vec::new(),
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
        thinking: crate::thinking::Plan::follow(),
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
    }
}

/// 恢复子代理结果必须扫**全部**含 spawn_subagent 的 assistant，且插入顺序与声明一致。
///
/// 反例（旧实现）：`find_map` 只拿第一条，后续轮次漏恢复；固定 `assistant + 1`
/// 会把多条子任务倒序塞进去。
#[test]
fn 恢复子代理结果覆盖全部轮次且按声明顺序() {
    let (state, dir) = test_state("recover-sa");
    crate::subagent::ensure_schema(&state.db).unwrap();
    let parent = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap();
    let parent_run = "run-recover-sa";

    let mk_done = |id: &str, idx: usize, name: &str, result: &str| crate::subagent::SubagentRun {
        id: id.into(),
        parent_session_id: parent.id.clone(),
        parent_run_id: Some(parent_run.into()),
        parent_tool_call_id: Some(format!("call-{name}")),
        task_index: Some(idx),
        name: name.into(),
        task: "t".into(),
        status: crate::subagent::RunStatus::Done,
        result: Some(result.into()),
        error: None,
        session_id: None,
        attempts: 1,
        retry_history: Vec::new(),
        created_at: "2020-01-01".into(),
        updated_at: "2020-01-01".into(),
    };
    crate::subagent::db_insert_run(&state.db, &mk_done("sa-a", 0, "a", "结果甲")).unwrap();
    crate::subagent::db_insert_run(&state.db, &mk_done("sa-b", 0, "b", "结果乙")).unwrap();
    crate::subagent::db_insert_run(&state.db, &mk_done("sa-c", 0, "c", "结果丙")).unwrap();

    let mut messages = vec![
        user_msg("第一轮"),
        asst(None, vec![("call-a", "spawn_subagent")]),
        user_msg("第二轮"),
        asst(
            None,
            vec![("call-b", "spawn_subagent"), ("call-c", "spawn_subagent")],
        ),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; messages.len()];
    recover_subagent_results(&state, &parent.id, parent_run, &mut messages, &mut ids);

    let tools: Vec<_> = messages
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| m.tool_call_id.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(
        tools,
        vec!["call-a", "call-b", "call-c"],
        "必须恢复全部三轮且按声明顺序，不得只恢复第一条或倒序: {tools:?}"
    );
    assert_eq!(messages.len(), ids.len());
    assert_paired(&messages);
    assert!(messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-a"))
        .unwrap()
        .content
        .as_deref()
        .unwrap()
        .contains("结果甲"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 误标的中断占位必须被真实子代理结果覆盖（内存 + 落库）。
#[test]
fn 恢复子代理结果覆盖误标的中断占位() {
    let (state, dir) = test_state("recover-placeholder");
    crate::subagent::ensure_schema(&state.db).unwrap();
    let parent = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap();
    let parent_run = "run-ph";
    crate::subagent::db_insert_run(
        &state.db,
        &crate::subagent::SubagentRun {
            id: "sa-ph".into(),
            parent_session_id: parent.id.clone(),
            parent_run_id: Some(parent_run.into()),
            parent_tool_call_id: Some("call-ph".into()),
            task_index: Some(0),
            name: "ph".into(),
            task: "t".into(),
            status: crate::subagent::RunStatus::Done,
            result: Some("真实结论".into()),
            error: None,
            session_id: None,
            attempts: 1,
            retry_history: Vec::new(),
            created_at: "2020-01-01".into(),
            updated_at: "2020-01-01".into(),
        },
    )
    .unwrap();

    let placeholder = r#"{"ok":false,"error":"工具结果缺失：上次任务中断（进程重启/看门狗重启）；调用 call-ph（spawn_subagent）未返回结果。"}"#;
    state
        .db
        .insert_message(
            &parent.id,
            crate::db::NewMessage::tool_result("call-ph", "spawn_subagent", "{}", placeholder),
        )
        .unwrap();

    let mut messages = vec![
        asst(None, vec![("call-ph", "spawn_subagent")]),
        ChatMessage {
            role: "tool".into(),
            content: Some(placeholder.into()),
            tool_calls: None,
            tool_call_id: Some("call-ph".into()),
            images: Vec::new(),
        },
    ];
    let mut ids: Vec<Option<i64>> = vec![None, None];
    recover_subagent_results(&state, &parent.id, parent_run, &mut messages, &mut ids);

    assert_eq!(messages.len(), 2, "已有占位时不得再插一行");
    let text = messages[1].content.as_deref().unwrap();
    assert!(text.contains("真实结论"), "内存应换成真实结果: {text}");
    assert!(!text.contains("工具结果缺失"), "不得保留假失败");
    let hist = state.db.load_history(&parent.id).unwrap();
    let stored = hist
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-ph"))
        .unwrap()
        .tool_result
        .as_deref()
        .unwrap_or("");
    assert!(stored.contains("真实结论"), "DB 也必须覆盖占位: {stored}");

    let _ = std::fs::remove_dir_all(&dir);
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

#[test]
fn 自愈_孤儿_尾部缺失_补插占位() {
    // 场景复现 id=912：assistant 声明 wait_task 但会话在此中断（无 tool 结果）
    let mut msgs = vec![
        user_msg("用户提问"),
        asst(None, vec![("call_wait", "wait_task")]),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    heal_orphan_tool_calls(&mut msgs, &mut ids);
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[2].role, "tool");
    assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_wait"));
    assert!(msgs[2].content.as_deref().unwrap_or("").contains("占位"));
    assert_paired(&msgs);
}

#[test]
fn 自愈_孤儿_中间缺失_保留已有结果() {
    // 场景复现 id=842：assistant 声明两个调用，仅第一个有结果，第二个缺失
    // 之后直接跟 user 消息（中断后用户继续发言）
    let mut msgs = vec![
        user_msg("改 bug"),
        asst(
            None,
            vec![("call_edit", "edit_file"), ("call_wait", "wait_task")],
        ),
        tool_resp("call_edit"),
        user_msg("继续完成"),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    heal_orphan_tool_calls(&mut msgs, &mut ids);
    // 原 4 条 + 补插 1 条占位
    assert_eq!(msgs.len(), 5);
    // 顺序：asst -> tool(call_edit) -> tool(占位 call_wait) -> user
    assert_eq!(msgs[1].role, "assistant");
    assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_edit"));
    assert_eq!(msgs[3].tool_call_id.as_deref(), Some("call_wait"));
    assert_eq!(msgs[3].role, "tool");
    assert_eq!(msgs[4].role, "user");
    // assistant 的 tool_calls 必须保留（不能剥离，否则已有结果变游离）
    assert_eq!(msgs[1].tool_calls.as_ref().unwrap().len(), 2,);
    assert_paired(&msgs);
}

#[test]
fn 自愈_游离tool消息_删除() {
    // 畸形序列：tool 结果出现在没有任何声明的 assistant 之前
    let mut msgs = vec![
        user_msg("开始"),
        tool_resp("call_orphan"), // 游离 tool：前面无声明
        asst(None, vec![("call_a", "read_file")]),
        tool_resp("call_a"),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    heal_orphan_tool_calls(&mut msgs, &mut ids);
    assert_eq!(msgs.len(), 3);
    // 游离 tool 被删除，序列变为 user -> asst(call_a) -> tool(call_a)
    assert_eq!(msgs[1].role, "assistant");
    assert_eq!(msgs[1].tool_calls.as_ref().unwrap()[0].id, "call_a");
    assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_a"));
    assert!(!msgs
        .iter()
        .any(|m| m.tool_call_id.as_deref() == Some("call_orphan")));
    assert_paired(&msgs);
}

#[test]
fn 自愈_正常序列不动() {
    let mut msgs = vec![
        user_msg("任务"),
        asst(None, vec![("call_1", "run_command")]),
        tool_resp("call_1"),
        user_msg("继续"),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    heal_orphan_tool_calls(&mut msgs, &mut ids);
    assert_eq!(msgs.len(), 4);
    assert_paired(&msgs);
}

#[test]
fn 自愈_重复结果_保留一条() {
    // 同一 call_id 出现两个结果：后者视为游离删除，序列仍合法
    let mut msgs = vec![
        user_msg("任务"),
        asst(None, vec![("call_1", "run_command")]),
        tool_resp("call_1"),
        tool_resp("call_1"), // 重复结果
        user_msg("继续"),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    heal_orphan_tool_calls(&mut msgs, &mut ids);
    assert_eq!(msgs.len(), 4);
    assert!(
        !msgs[..]
            .iter()
            .filter(|m| m.tool_call_id.as_deref() == Some("call_1") && m.role == "tool")
            .count()
            > 1
    );
    assert_paired(&msgs);
}

/// 回归护栏（2026-09-28 线上 400 事故）：夹在工具块中间的非 tool 消息必须移到本块
/// 最后一条 tool 结果之后，恢复「assistant(tool_calls) → 连续 tool 结果」的配对。
///
/// 事故现场：`assistant(3 调用) → tool → tool → user(工具图片) → tool`，图片行落库 11ms
/// 后的下一次请求即被上游 400 拒收（tool calls and tool results do not match），
/// 其后 12 次重试全败。
#[test]
fn 归位_夹层消息移到工具块之后() {
    let mut msgs = vec![
        user_msg("任务"),
        asst(
            None,
            vec![
                ("call_0", "read_file"),
                ("call_1", "read_file"),
                ("call_2", "read_file"),
            ],
        ),
        tool_resp("call_0"),
        user_msg("[工具 read_file 返回图片，以下为图片内容]"),
        tool_resp("call_1"),
        tool_resp("call_2"),
        user_msg("继续"),
    ];
    // id 与消息一一对应（100 起）：归位必须连带 id 一起移动，
    // 否则压缩落库时「位置 → DB 行 id」的翻译会错位。
    let mut ids: Vec<Option<i64>> = (0..msgs.len() as i64).map(|i| Some(100 + i)).collect();
    hoist_tool_block_interlopers(&mut msgs, &mut ids);

    let roles: Vec<&str> = msgs.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(
        roles,
        ["user", "assistant", "tool", "tool", "tool", "user", "user"],
        "工具结果必须连续，图片消息移到整批之后"
    );
    assert_eq!(msgs[3].tool_call_id.as_deref(), Some("call_1"));
    assert_eq!(msgs[4].tool_call_id.as_deref(), Some("call_2"));
    assert!(msgs[5]
        .content
        .as_deref()
        .unwrap_or("")
        .contains("返回图片"));
    // id 跟着各自的消息走：tool(call_1) 原下标 4 → id 104；图片原下标 3 → id 103
    assert_eq!(ids[3], Some(104));
    assert_eq!(ids[4], Some(105));
    assert_eq!(ids[5], Some(103));
    assert_eq!(ids[6], Some(106));
    assert_paired(&msgs);
}

/// 归位的边界：块尾/中断块的消息不得被误移；多轮历史每块各自归位。
#[test]
fn 归位_块尾消息与中断块不动() {
    // ① 中断块：assistant 声明两个调用只回来一个，图片已在**全部已有结果之后**——
    //    它不在工具结果之间，移动没有意义（缺失的 call_1 由 heal 补占位）。
    let mut msgs = vec![
        user_msg("任务"),
        asst(None, vec![("call_0", "read_file"), ("call_1", "read_file")]),
        tool_resp("call_0"),
        user_msg("[工具 read_file 返回图片，以下为图片内容]"),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    hoist_tool_block_interlopers(&mut msgs, &mut ids);
    let roles: Vec<&str> = msgs.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(
        roles,
        ["user", "assistant", "tool", "user"],
        "块尾消息不得被挪动"
    );

    // ② 正常边界：调用已全部满足，之后的 user 消息保持原位
    let mut msgs = vec![
        user_msg("任务"),
        asst(None, vec![("call_0", "read_file")]),
        tool_resp("call_0"),
        user_msg("继续"),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    hoist_tool_block_interlopers(&mut msgs, &mut ids);
    let roles: Vec<&str> = msgs.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(roles, ["user", "assistant", "tool", "user"]);

    // ③ 多轮历史：两个块各自归位，互不影响
    let mut msgs = vec![
        user_msg("任务"),
        asst(None, vec![("c1", "read_file"), ("c2", "read_file")]),
        tool_resp("c1"),
        user_msg("[图片1]"),
        tool_resp("c2"),
        user_msg("继续"),
        asst(None, vec![("c3", "read_file"), ("c4", "read_file")]),
        tool_resp("c3"),
        user_msg("[图片2]"),
        tool_resp("c4"),
    ];
    let mut ids: Vec<Option<i64>> = vec![None; msgs.len()];
    hoist_tool_block_interlopers(&mut msgs, &mut ids);
    let roles: Vec<&str> = msgs.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(
        roles,
        [
            "user",
            "assistant",
            "tool",
            "tool",
            "user",
            "user",
            "assistant",
            "tool",
            "tool",
            "user"
        ]
    );
    assert!(msgs[4].content.as_deref().unwrap_or("").contains("图片1"));
    assert!(msgs[9].content.as_deref().unwrap_or("").contains("图片2"));
    assert_paired(&msgs);
}

/// 回归护栏（400 事故的存量库修复）：库里已写坏的「夹层」历史（工具图片 user 消息夹在
/// 并行批次的 tool 结果中间）重建时必须归位，且**不得丢掉其后真实的 tool 结果**。
///
/// 旧行为：`heal_orphan_tool_calls` 把夹层当块边界 → 给尚未返回的调用补「结果缺失」占位，
/// 再把其后真实的 tool 结果当游离消息删掉——库里明明有结果，模型却永远看不到。
#[test]
fn 重建_夹层历史归位且不丢真实结果() {
    let (state, dir) = test_state("hoist-rebuild");
    let sid = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap()
        .id;
    // 事故现场序列：assistant(3 调用) → tool → tool → user(图片) → tool
    let calls = serde_json::json!([
        {"id": "call_0", "type": "function", "function": {"name": "read_file", "arguments": "{}"}},
        {"id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}},
        {"id": "call_2", "type": "function", "function": {"name": "mcp__browser__browser_status", "arguments": "{}"}}
    ])
    .to_string();
    state
        .db
        .insert_message(&sid, crate::db::NewMessage::assistant_calls(None, &calls))
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::db::NewMessage::tool_result("call_0", "read_file", "{}", "结果0"),
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::db::NewMessage::tool_result("call_1", "read_file", "{}", "结果1"),
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::db::NewMessage {
                role: "user",
                content: Some("[工具 read_file 返回图片，以下为图片内容]"),
                images: Some(r#"[{"mime":"image/png","data":"AA=="}]"#),
                kind: Some(crate::db::TOOL_IMAGE_MESSAGE_KIND),
                ..crate::db::NewMessage::default()
            },
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::db::NewMessage::tool_result(
                "call_2",
                "mcp__browser__browser_status",
                "{}",
                "结果2",
            ),
        )
        .unwrap();

    let history = state.db.load_history(&sid).unwrap();
    // cwd 传空串：本用例专测「夹层历史归位」，工作区文件清单的注入会额外插入一对
    // assistant/tool，干扰这里的角色序列断言。传一个不存在的目录即让
    // `collect_root_files` 返回空 → 不注入，从而隔离被测行为（注入本身另有
    // `工作区文件清单_注入为工具调用与结果` 覆盖）。
    let (messages, ids, injected) =
        rebuild_messages_from_history(&state, &sid, "run-x", &history, "", "系统提示".into(), "");
    assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");
    // 第三个返回值是「本次新注入的上下文段行 id」。这里 context_text 为空 → 不该注入，
    // 也就不该发 ContextInjected 事件：写成 `let _` 会让「空上下文仍落一行」这种
    // 回归（历史里莫名多出一条工作区上下文卡）无人拦截。
    assert_eq!(injected, None, "空 context_text 不得注入上下文段");

    let roles: Vec<&str> = messages.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(
        roles,
        ["system", "assistant", "tool", "tool", "tool", "user"],
        "工具结果必须连续，图片消息归位到整批之后"
    );
    let real = messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call_2"))
        .expect("call_2 的真实结果必须还在（旧行为会当游离消息删掉）");
    assert!(real.content.as_deref().unwrap_or("").contains("结果2"));
    assert!(
        !messages
            .iter()
            .any(|m| m.content.as_deref().unwrap_or("").contains("工具结果缺失")),
        "已有结果的调用不得被补插「结果缺失」占位: {messages:#?}"
    );
    assert_paired(&messages);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 压缩重建 id 表：位置完全对齐（system=None / summary=新 id / 尾部沿用原 id）
#[test]
fn 压缩后重建消息id表_位置对齐() {
    use crate::context::CompactionResult;
    // 原始：[system, u1, a1, u2, a2]（下标 0..4），被取代 [1,3]
    let original: Vec<Option<i64>> = vec![None, Some(11), Some(12), Some(13), Some(14)];
    let res = CompactionResult {
        // 新序列：[system, summary, u2, a2]
        messages: vec![
            user_msg("sys-placeholder"),
            user_msg("摘要"),
            user_msg("u2"),
            user_msg("a2"),
        ],
        summary: "摘要".into(),
        tokens_before: 500,
        tokens_after: 100,
        dropped_count: 2,
        summary_index: Some(1),
        superseded_range: Some((1, 2)),
    };
    // 把首条改成真的 system 角色
    let mut res = res;
    res.messages[0].role = "system".into();

    // superseded_end = 2 → 保留尾部从原始下标 3 开始
    let ids = rebuild_ids_after_compaction(&res, 2, Some(99), &original);
    assert_eq!(ids.len(), res.messages.len());
    assert_eq!(ids[0], None); // system：无 DB 行
    assert_eq!(ids[1], Some(99)); // summary：新插入的检查点行
    assert_eq!(ids[2], Some(13)); // u2：沿用原 id（原始下标 3 = end+1）
    assert_eq!(ids[3], Some(14)); // a2：原始下标 4
}

/// 压缩重建 id 表：无 system 的历史（子代理/边界场景）也不能错位
#[test]
fn 压缩后重建消息id表_无system() {
    use crate::context::CompactionResult;
    // 原始：[u1, a1, u2]（下标 0..2），被取代 [0,1] → 新序列 [summary, u2]
    let original: Vec<Option<i64>> = vec![Some(21), Some(22), Some(23)];
    let res = CompactionResult {
        messages: vec![user_msg("摘要"), user_msg("u2")],
        summary: "摘要".into(),
        tokens_before: 300,
        tokens_after: 50,
        dropped_count: 2,
        summary_index: Some(0),
        superseded_range: Some((0, 1)),
    };
    let ids = rebuild_ids_after_compaction(&res, 1, Some(77), &original);
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], Some(77)); // summary
    assert_eq!(ids[1], Some(23)); // u2：原始下标 2 = end+1
}

#[test]
fn 内置工具名容错匹配() {
    // 规范名直接命中
    assert_eq!(resolve_builtin_tool("use_skill"), Some("use_skill"));
    assert_eq!(
        resolve_builtin_tool("spawn_subagent"),
        Some("spawn_subagent")
    );
    // 连字符 / 大小写容错
    assert_eq!(resolve_builtin_tool("use-skill"), Some("use_skill"));
    // 内置工具集（fs/shell）不在容错表内，走工具集分发
    assert_eq!(resolve_builtin_tool("read_file"), None);
    assert_eq!(resolve_builtin_tool("run_command"), None);
    assert_eq!(resolve_builtin_tool("fs-tool"), None);
    assert_eq!(resolve_builtin_tool("shell-tool"), None);
    // 任意 xxx-tool 不应误映射到内置
    assert_eq!(resolve_builtin_tool("foo-tool"), None);
    // MCP 重连工具：规范名与容错名都要命中
    assert_eq!(resolve_builtin_tool("mcp_reconnect"), Some("mcp_reconnect"));
    assert_eq!(resolve_builtin_tool("mcp-reconnect"), Some("mcp_reconnect"));
    assert_eq!(resolve_builtin_tool("MCP_RECONNECT"), Some("mcp_reconnect"));
    assert_eq!(resolve_builtin_tool("finish_task"), Some("finish_task"));
    assert_eq!(resolve_builtin_tool("finish-task"), Some("finish_task"));
    assert_eq!(resolve_builtin_tool("FINISH_TASK"), Some("finish_task"));
}

/// finish_task 的 summary 从本轮最后一个成功 tool 结果取出。
#[test]
fn 抽出finish摘要_取本轮最后一个成功结果() {
    let mut msgs = vec![
        asst(None, vec![("c1", "finish_task")]),
        ChatMessage {
            role: "tool".into(),
            content: Some(r#"{"ok":true,"finished":true,"summary":"第一版"}"#.into()),
            tool_calls: None,
            tool_call_id: Some("c1".into()),
            images: Vec::new(),
        },
        ChatMessage {
            role: "tool".into(),
            content: Some(r#"{"ok":true,"finished":true,"summary":"终稿"}"#.into()),
            tool_calls: None,
            tool_call_id: Some("c2".into()),
            images: Vec::new(),
        },
    ];
    assert_eq!(last_finish_summary(&msgs).as_deref(), Some("终稿"));
    // 失败结果不算，回落到更早的成功结果
    msgs[2].content = Some(r#"{"ok":false,"error":"x"}"#.into());
    assert_eq!(last_finish_summary(&msgs).as_deref(), Some("第一版"));
    // 本轮两个结果都失败 → 无摘要（调用方回落到正文）
    msgs[1].content = Some(r#"{"ok":false,"error":"y"}"#.into());
    assert_eq!(last_finish_summary(&msgs), None);
    // 空 summary 仍返回 Some("")，调用方回落到本轮正文
    msgs[2].content = Some(r#"{"ok":true,"finished":true,"summary":""}"#.into());
    assert_eq!(last_finish_summary(&msgs).as_deref(), Some(""));
    // persist_tool_results 会 pretty-print，解析必须吃得下带换行的 JSON
    msgs[2].content =
        Some("{\n  \"ok\": true,\n  \"finished\": true,\n  \"summary\": \"美化后\"\n}".into());
    assert_eq!(last_finish_summary(&msgs).as_deref(), Some("美化后"));
    // finished:true 但 ok:false 不算成功结束（参数校验失败不得收尾）
    msgs[1].content = Some(r#"{"ok":true,"finished":true,"summary":"第一版"}"#.into());
    msgs[2].content = Some(r#"{"ok":false,"finished":true,"summary":"不该用"}"#.into());
    assert_eq!(last_finish_summary(&msgs).as_deref(), Some("第一版"));
}

/// 扫描不得越过**本轮边界**：上轮已经收过尾的 finish_task 结果，不能被本轮再认一次。
///
/// 反向扫描的唯一停止条件是「遇到 assistant 消息」——那正是本轮的起点（带 tool_calls
/// 的那条）。若把它改成「只是跳过」（`break` → `continue`），上一轮的成功结果会穿过
/// assistant 被当前轮重新认领：表现为**同一个 finish_task 被收尾两次**，
/// 后一轮任务还没开始就以旧结论结束。
///
/// 这是 `last_tool_result`（`last_finish_summary` / `last_goal_report` 的共享骨架）的
/// 核心语义，但原先没有任何断言守着它——把 `break` 改成 `continue` 时全部 103 条
/// `agent::` 用例照旧全绿（反向对照实测）。故此处补上。
#[test]
fn 抽出finish摘要_不得越过本轮边界认领上轮结果() {
    let msg = |id: &str, content: &str| ChatMessage {
        role: "tool".into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: Some(id.into()),
        images: Vec::new(),
    };
    // 上一轮：assistant 声明收尾 + 成功的 finish_task 结果
    let msgs = vec![
        asst(None, vec![("c1", "finish_task")]),
        msg(
            "c1",
            r#"{"ok":true,"finished":true,"summary":"上轮的结论"}"#,
        ),
        // ← 本轮边界：这条 assistant 是新一轮的起点
        asst(None, vec![("c2", "read_file")]),
        msg("c2", r#"{"ok":true,"content":"文件内容"}"#),
    ];
    assert_eq!(
        last_finish_summary(&msgs),
        None,
        "本轮没有任何 finish_task，不得翻回上一轮去认领——那会让任务提前以旧结论收尾"
    );
    // 对照：本轮确实有成功结果时照旧取到（防止上一条断言靠「全都返回 None」成立）
    let mut with_current = msgs.clone();
    with_current.push(msg(
        "c3",
        r#"{"ok":true,"finished":true,"summary":"本轮的结论"}"#,
    ));
    assert_eq!(
        last_finish_summary(&with_current).as_deref(),
        Some("本轮的结论")
    );
    // 同一规则对 last_goal_report 同样成立
    let goal_msgs = vec![
        asst(None, vec![("g1", "finish_goal")]),
        msg("g1", r#"{"ok":true,"goal":true,"report":"上轮的报告"}"#),
        asst(None, vec![("g2", "read_file")]),
        msg("g2", r#"{"ok":true,"content":"文件内容"}"#),
    ];
    assert_eq!(last_goal_report(&goal_msgs), None);
}

#[test]
fn 追问文案要求finish_task() {
    assert!(FINISH_NUDGE_HINT.contains("finish_task"));
    assert!(EMPTY_ROUND_HINT.contains("finish_task"));
    assert!(TRUNCATION_HINT.contains("finish_task"));
}

#[test]
fn fs工具名归一化_覆盖常见幻觉变体() {
    // 已是规范名：原样
    assert_eq!(normalize_fs_tool_name("read_file"), "read_file");
    assert_eq!(normalize_fs_tool_name("run_command"), "run_command");
    // 连字符 / 点 / 空格 / 大小写
    assert_eq!(normalize_fs_tool_name("read-file"), "read_file");
    assert_eq!(normalize_fs_tool_name("Read_File"), "read_file");
    assert_eq!(normalize_fs_tool_name("list.dir"), "list_dir");
    assert_eq!(normalize_fs_tool_name("write file"), "write_file");
    // `_tool` 后缀剥离
    assert_eq!(normalize_fs_tool_name("edit_file_tool"), "edit_file");
    assert_eq!(
        normalize_fs_tool_name("get-task-output-tool"),
        "get_task_output"
    );
    // 驼峰
    assert_eq!(normalize_fs_tool_name("readFile"), "read_file");
    assert_eq!(normalize_fs_tool_name("listDir"), "list_dir");
    // 未知名字原样透传（不误映射）
    assert_eq!(normalize_fs_tool_name("foo"), "foo");
    assert_eq!(normalize_fs_tool_name("readfile"), "readfile");
    assert_eq!(normalize_fs_tool_name("github__search"), "github__search");
}

/// 回归护栏：`/` 开头的 **Unix 绝对路径**不得被当成技能调用。
///
/// 旧实现只要消息以 `/` 打头就把首个 token 当技能名：`/etc/hosts 看一下` 会被解析为
/// 技能名 `etc/hosts`（技能目录名不可能含路径分隔符），凭空注入一条
/// 「用户输入了 /etc/hosts，但该技能不存在」的误导提示——污染上下文且与用户意图无关。
#[test]
fn 斜杠前缀路径不当作技能调用() {
    // 路径形态：都不应被判为技能 token
    assert!(!is_skill_token("etc/hosts"));
    assert!(!is_skill_token("usr/local/bin"));
    assert!(!is_skill_token("/"));
    assert!(!is_skill_token(""));
    assert!(!is_skill_token(".."));
    assert!(!is_skill_token("~"));
    assert!(!is_skill_token("~/.config"));
    assert!(!is_skill_token(r"Users\me\proj"));
    // 正常技能名（含连字符/下划线/中文）仍应通过
    assert!(is_skill_token("my-skill"));
    assert!(is_skill_token("code_review"));
    assert!(is_skill_token("代码审查"));
}

/// 端到端：**模式专属技能进入实际链路的三个面**——工具装配（`use_skill` 是否下发）、
/// 上下文段（技能清单）、执行（`use_skill` 能否取到正文）。
///
/// 为什么必须端到端：这三个面各有自己的调用点，只测 `skills::resolve_scope` 本身
/// 证不了它们真的接上了同一个作用域。漏接任一处都不报错，症状是
/// 「清单里列着但调用被拒」（漏接执行侧）或「模型看不到技能却仍能加载」（漏接装配侧）。
#[tokio::test]
async fn 模式专属技能接进装配与执行三个面() {
    let (state, dir) = crate::test_support::state("mode-skills-e2e");
    let cwd = dir.to_string_lossy().to_string();
    // 模式容器：定义 + 专属技能目录（`<模式名>/skills/<技能名>/SKILL.md`）
    let container = dir.join(crate::modes::MODES_DIR).join("with-skills");
    std::fs::create_dir_all(&container).unwrap();
    std::fs::write(
        container.join(crate::modes::MODE_FILE),
        "---\ndescription: 带专属技能\n---\n正文\n",
    )
    .unwrap();
    let skill_dir = container
        .join(crate::modes::MODE_SKILLS_DIR)
        .join("own-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: own-skill\ndescription: 专属技能的说明\n---\n专属流程正文。\n",
    )
    .unwrap();

    let mode = crate::run_mode::RunMode::parse_stored(&cwd, Some("with-skills"));

    // ① 装配面：专属技能进清单 → `use_skill` 被下发
    let (_defs, names, _cmds) = crate::agent::build_tool_defs(
        &state,
        &cwd,
        true,
        &mode,
        crate::goal::GoalRound::None,
        None,
    )
    .await;
    assert!(
        names.contains(&"own-skill".to_string()),
        "专属技能必须进 `use_skill` 的追加判据（清单）: {names:?}"
    );
    let (_s, ctx) = crate::agent::build_system_prompt(&cwd, &state, true, &mode, None, None).await;
    assert!(
        ctx.contains("own-skill"),
        "专属技能必须出现在 context 段的技能清单里: {ctx}"
    );

    // ② 执行面：本轮作用域内可读到正文
    let scope = crate::skills::resolve_scope(&state.db, &cwd, &mode);
    let r = crate::skills::execute_use_skill(&scope, &serde_json::json!({ "name": "own-skill" }));
    assert!(r.ok, "专属技能正文应能读出: {:?}", r.error);
    assert!(
        r.output.unwrap().contains("专属流程正文。"),
        "读出的应是专属技能自己的正文"
    );

    // ③ `/技能名` 注入也走同一作用域
    let injected = augment_user_content(&scope, &cwd, "/own-skill 干活");
    assert!(
        injected.contains("专属流程正文。"),
        "斜杠调用必须命中专属技能: {injected}"
    );

    // 反向对照：`skills: none` 的模式下三面同时收窄（装配不下发、清单不列、执行取不到）
    std::fs::write(
        container.join(crate::modes::MODE_FILE),
        "---\ndescription: 关掉技能\nskills: none\n---\n正文\n",
    )
    .unwrap();
    let off = crate::run_mode::RunMode::parse_stored(&cwd, Some("with-skills"));
    let (_d2, names2, _c2) =
        crate::agent::build_tool_defs(&state, &cwd, true, &off, crate::goal::GoalRound::None, None)
            .await;
    assert!(
        !names2.contains(&"own-skill".to_string()),
        "skills: none 时专属技能不得进清单: {names2:?}"
    );
    let scope2 = crate::skills::resolve_scope(&state.db, &cwd, &off);
    assert!(
        !crate::skills::execute_use_skill(&scope2, &serde_json::json!({ "name": "own-skill" })).ok,
        "skills: none 时 use_skill 必须取不到正文"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 首轮上下文段**不得指引实际不会下发的工具**——提示词文字与 `tools` 字段必须一致。
///
/// 2026-10-11 实测的同源事故有三条：
/// ① 收窄 `tools` 的子代理（内置 `explore` 形状）收到「先调 `use_skill`」的技能段，
///    但该工具不在它的白名单里；
/// ② 同形态下 MCP 段的门把 `tool_limit` 硬编码成 `None`，于是又命令它调 `mcp_reconnect`；
/// ③ 极简模式 roster 不含 `use_skill`（且 `external=false`），技能段却照常列出。
/// 模型照段文行动只会换来一次工具拒绝，白白浪费一轮。
///
/// 反向对照：删掉 `build_initial_context` 里 `use_skill` 的门、把 `mcp_reconnect` 的门
/// 改回 `Pipeline::new(..., None)`，或把技能段移回门之前——对应断言即红。
#[tokio::test]
async fn 收窄形态的上下文段不指引缺失工具() {
    // 先写配置再建 state：`McpManager::load` 读到 lazy server（lazy 不在加载时连接，
    // 因此稳定停留在「已启用且未连接」的可列出状态）。
    let dir = crate::test_support::fresh_temp_dir("ctx-gate");
    std::fs::write(
        dir.join("mcp.json"),
        r#"{ "mcpServers": { "lazy-s": { "command": "node", "lifecycle": "lazy" } } }"#,
    )
    .unwrap();
    let state = crate::test_support::state_with_dir(&dir);
    let cwd = dir.to_string_lossy().to_string();

    // 全局技能：用 settings.skills_dir 显式指定，避开进程级 CODER_DATA_DIR 的并行竞争。
    let skill_dir = dir.join("skills").join("demo-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: 演示技能\n---\n演示流程正文。\n",
    )
    .unwrap();
    state
        .db
        .set_setting("skills_dir", dir.join("skills").to_string_lossy().as_ref())
        .unwrap();

    let default_mode = crate::run_mode::RunMode::Default;

    // 对照组：主任务形态（无白名单）——两个段都必须在场（证明后面的「缺席」不是恒真）。
    let (_, ctx_full) = build_system_prompt(&cwd, &state, true, &default_mode, None, None).await;
    assert!(
        ctx_full.contains("## 可用技能") && ctx_full.contains("demo-skill"),
        "对照组 default 主任务应注入技能段: {ctx_full}"
    );
    assert!(
        ctx_full.contains("## 可按需加载的 MCP 服务器") && ctx_full.contains("lazy-s"),
        "对照组 default 主任务应注入 lazy MCP 段: {ctx_full}"
    );

    // 实验组 ① ：explore 形状的收窄白名单（经子代理的 override 入口）——两个段都不得出现，
    // 段里的工具名字面量也不得出现。
    let readonly_limit: Vec<String> = ["read_file", "list_dir", "search_code"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let (_, ctx_narrow) = build_system_prompt_with_override(
        &cwd,
        &state,
        false,
        &default_mode,
        None,
        Some("你是探索子代理。\n{{env}}\n{{project_context}}\n"),
        Some(&readonly_limit),
    )
    .await;
    assert!(
        !ctx_narrow.contains("## 可用技能"),
        "白名单不含 use_skill 时不得注入技能段: {ctx_narrow}"
    );
    assert!(
        !ctx_narrow.contains("use_skill"),
        "连工具名字面量都不得出现: {ctx_narrow}"
    );
    assert!(
        !ctx_narrow.contains("## 可按需加载的 MCP 服务器"),
        "白名单不含 mcp_reconnect 时不得注入 MCP 段: {ctx_narrow}"
    );
    assert!(
        !ctx_narrow.contains("mcp_reconnect"),
        "连工具名字面量都不得出现: {ctx_narrow}"
    );

    // 实验组 ②：极简模式（roster 无 use_skill，external=false）——同样两段皆无。
    let minimal = crate::run_mode::RunMode::parse_requested(&cwd, Some("minimal")).unwrap();
    let (_, ctx_minimal) = build_system_prompt(&cwd, &state, true, &minimal, None, None).await;
    assert!(
        !ctx_minimal.contains("## 可用技能"),
        "极简模式拿不到 use_skill，不得列出技能: {ctx_minimal}"
    );
    assert!(
        !ctx_minimal.contains("mcp_reconnect"),
        "极简模式不接外部扩展，不得出现 MCP 段: {ctx_minimal}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端（不依赖磁盘技能）：`/路径` 消息不得注入「技能不存在」提示，
/// 而 `/不存在的技能名` 的这一提示必须保留（提示本身是有用的）。
#[tokio::test]
async fn 斜杠路径消息不注入误导提示_技能名缺失仍提示() {
    let (state, dir) = crate::test_support::state("agent-slash");
    // 作用域取默认全局目录（本用例只验证 `/路径` 与技能名的判别，不依赖磁盘上有什么技能）
    let scope = crate::skills::resolve_scope(&state.db, "", &crate::run_mode::RunMode::Default);

    // ① 绝对路径：原文完整保留，且不带任何「技能」提示
    let out = augment_user_content(&scope, &dir.to_string_lossy(), "/etc/hosts 看一下内容");
    assert_eq!(out, "/etc/hosts 看一下内容", "路径消息应原样保留: {out}");
    assert!(!out.contains("技能"), "路径消息不应注入技能提示: {out}");

    // ② 形似技能名但不存在：保留「不存在」提示（帮助用户发现拼写错误）
    // 文案现在要把「命令」也算进去（模型侧多了一个 `use_command` 入口），
    // 因此断言的是「不存在 + 用户输入的名字」这两件必须有的事，不锁死整句措辞。
    let out2 = augment_user_content(&scope, &dir.to_string_lossy(), "/no-such-skill 干活");
    assert!(out2.contains("不存在"), "不存在的名字应给出提示: {out2}");
    assert!(out2.contains("no-such-skill"), "提示应含用户输入名: {out2}");
    assert!(!out2.contains("No such"), "不应混入英文文案");

    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn mcp_reconnect工具定义完整() {
    let td = mcp_reconnect_tool_def();
    let f = &td.function;
    assert_eq!(
        f.get("name").and_then(|v| v.as_str()),
        Some("mcp_reconnect")
    );
    assert!(f
        .get("description")
        .and_then(|v| v.as_str())
        .map(|d| d.contains("重连"))
        .unwrap_or(false));
    // 必填参数 server
    let params = f.get("parameters").expect("应有 parameters");
    let required = params
        .get("required")
        .and_then(|v| v.as_array())
        .expect("应有 required");
    assert!(required.iter().any(|v| v.as_str() == Some("server")));
}

/// 记忆库**只注入介绍行**（层 + 名称 + 描述 + 路径），正文一律按需 `read_file`。
///
/// 本条取代了旧的「工作区记忆一个字都不注入」：记忆索引现在是 system 的一部分
/// （`rules::render_project_context` 在规则之后追加 `## 记忆库` 一段），但**正文仍然不在场**。
/// 判据从「文件名不出现」改成「文件名出现、正文标记不出现」——后者才是真正要守的性质：
/// 注入介绍行是为「模型知道库里有什么、该读哪个」，注入正文则会把上下文预算交给目录大小。
///
/// 反向对照（已实测会红）：把 `render_project_context` 里追加记忆那段删掉，介绍行断言即红；
/// 把 `memory::render_for_prompt` 改成渲染正文，正文标记断言即红。
///
/// 工作区根目录清单**也不是上下文文字段**：它注入为一次 `list_dir` 工具调用 + 结果
/// （见 `inject_workspace_files` 与 `工作区文件清单_注入为工具调用与结果`）。
#[tokio::test]
async fn 记忆只注入介绍行正文按需读取() {
    let (state, dir) = crate::test_support::state("agent-mem");
    // 钉住数据目录：全局层就在它底下，否则本用例会读到本机真实的 `<数据目录>/memory/`，
    // 于是「没有记忆时不得产生空段」这条断言取决于这台机器上攒了多少记忆。
    let _pin = crate::test_support::pin_data_dir("agent-mem-global");
    let cwd = dir.to_string_lossy().to_string();

    let (sys0, ctx0) = build_system_prompt(
        &cwd,
        &state,
        true,
        &crate::run_mode::RunMode::Default,
        None,
        None,
    )
    .await;
    assert!(
        !sys0.contains("## 记忆库"),
        "三层都空时不得产生空段: {sys0}"
    );
    assert!(
        !ctx0.contains("## 记忆库"),
        "记忆段在 system 里，不占首轮上下文: {ctx0}"
    );
    assert!(
        !ctx0.contains("## 工作区文件"),
        "工作区文件不是上下文文字段（以工具调用注入）: {ctx0}"
    );

    // 建记忆：一条带 frontmatter（描述在 frontmatter 里），一条只有正文（描述回退首行）
    std::fs::create_dir_all(dir.join(".coder/memory")).unwrap();
    std::fs::write(
        dir.join(".coder/memory/facts.md"),
        "---\ndescription: 既有结论\n---\n正文标记-甲\n",
    )
    .unwrap();
    std::fs::write(dir.join(".coder/memory/note.txt"), "说明行\n正文标记-乙\n").unwrap();

    let (sys1, ctx1) = build_system_prompt(
        &cwd,
        &state,
        true,
        &crate::run_mode::RunMode::Default,
        None,
        None,
    )
    .await;
    assert!(sys1.contains("## 记忆库"), "记忆段应进入 system: {sys1}");
    assert!(
        sys1.contains("### 工作区（"),
        "记忆段须按层分组并给出层目录（2026-10-20 起的渲染形态）: {sys1}"
    );
    assert!(
        sys1.contains("- facts: 既有结论（facts.md）"),
        "介绍行须含名称 / 描述 / 相对路径: {sys1}"
    );
    assert!(
        sys1.contains("facts.md"),
        "路径必须在场（模型按它读取）: {sys1}"
    );
    assert!(sys1.contains("note.txt"), "{sys1}");
    assert!(
        !sys1.contains("正文标记-甲") && !sys1.contains("正文标记-乙"),
        "记忆正文不得进提示词: {sys1}"
    );
    assert!(
        !ctx1.contains("## 记忆库"),
        "记忆段不得重复进首轮上下文: {ctx1}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区根目录一层清单**注入为一次 `list_dir` 工具调用 + 结果**（不是上下文文字段）：
/// assistant 行带 `tool_calls`（`list_dir`，args `{"path":"."}`），紧随一条 tool 行承载清单正文；
/// 两行都落库、且各带配对用的 call_id。第二次重建**不再重复注入**（`kind` 结构化判据幂等）。
///
/// 反向对照（已实测会红）：把 `inject_workspace_files` 的落库 `kind` 去掉，或把幂等判据
/// 改回「一律注入」，本用例的「只注入一次」断言即红。
#[tokio::test]
async fn 工作区文件清单_注入为工具调用与结果() {
    let (state, dir) = crate::test_support::state("agent-ws-files");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    std::fs::write(dir.join("README.md"), "# 临时工作区").unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();

    let history = state.db.load_history(&sid).unwrap();
    let (messages, ids, _) = rebuild_messages_from_history(
        &state,
        &sid,
        "run-ws",
        &history,
        &cwd,
        "系统提示".into(),
        "",
    );
    assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");

    // assistant(tool_calls) + tool(result) 紧跟在 system 之后，且严格相邻
    let ai = messages
        .iter()
        .position(|m| {
            m.tool_calls
                .as_ref()
                .is_some_and(|c| c.iter().any(|t| t.function.name == "list_dir"))
        })
        .expect("必须注入 list_dir 工具调用");
    assert_eq!(messages[ai].role, "assistant");
    assert!(
        messages[ai].content.is_none(),
        "注入的 assistant 行只带工具调用，不带正文"
    );
    let call_id = messages[ai].tool_calls.as_ref().unwrap()[0].id.clone();
    assert_eq!(messages[ai + 1].role, "tool", "工具结果必须紧随其后");
    assert_eq!(
        messages[ai + 1].tool_call_id.as_deref(),
        Some(call_id.as_str()),
        "tool 行必须与 assistant 行按 call_id 配对"
    );
    let body = messages[ai + 1].content.as_deref().unwrap_or("");
    assert!(body.contains("README.md"), "清单应含 README.md: {body}");
    assert!(body.contains("src/"), "目录应带尾随 / 列出: {body}");
    assert!(
        ids[ai].is_some() && ids[ai + 1].is_some(),
        "两行都必须落库（重新打开会话时要能回放）"
    );

    // 落库后再查：判据（kind 标记 + 查库）认定已注入，第二次重建不再重复
    let history2 = state.db.load_history(&sid).unwrap();
    let (messages2, _, _) = rebuild_messages_from_history(
        &state,
        &sid,
        "run-ws-2",
        &history2,
        &cwd,
        "系统提示".into(),
        "",
    );
    let injected_calls = messages2
        .iter()
        .filter(|m| {
            m.tool_calls
                .as_ref()
                .is_some_and(|c| c.iter().any(|t| t.function.name == "list_dir"))
        })
        .count();
    assert_eq!(
        injected_calls, 1,
        "工作区文件清单只能注入一次（重复注入会在历史里出现两遍）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧身份 / 追加文件已移除：工作区里放着这些文件也不得改变 system。
///
/// 这是对「宿主不做分节拼接」的回归守卫：曾经 `.coder/system.md`（以及 `.pi` 兼容兜底）
/// 会前置进默认模式模板、`system_append.md` 会追加到末尾，形成一条绕过规则系统的
/// 第二指令通道。移除后指令只有「模式模板 + 规则 + 记忆索引」一条装配路径。
#[tokio::test]
async fn 旧身份与追加文件不再影响system() {
    let (state, dir) = crate::test_support::state("agent-identity-removed");
    let cwd = dir.to_string_lossy().to_string();
    std::fs::create_dir_all(dir.join(".coder")).unwrap();
    std::fs::create_dir_all(dir.join(".pi")).unwrap();
    std::fs::write(dir.join(".coder/system.md"), "旧身份正文").unwrap();
    std::fs::write(dir.join(".coder/system_append.md"), "旧追加正文").unwrap();
    std::fs::write(dir.join(".pi/system.md"), "pi 身份正文").unwrap();
    std::fs::write(dir.join(".pi/system_append.md"), "pi 追加正文").unwrap();

    let (sys, _) = build_system_prompt(
        &cwd,
        &state,
        true,
        &crate::run_mode::RunMode::Default,
        None,
        None,
    )
    .await;
    for gone in ["旧身份正文", "旧追加正文", "pi 身份正文", "pi 追加正文"] {
        assert!(!sys.contains(gone), "旧指令通道已移除，不得再注入: {gone}");
    }
    assert!(sys.contains("你是 coder"), "内置角色声明仍应在场");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 上下文段注入判据为**结构化标记** `kind='context'`，不是正文前缀嗅探。
///
/// 旧实现用 `content.starts_with("⟦ctx⟧")` 判断是否已注入：用户粘贴同样前缀的文本
/// 会被误判成「已注入」→ 整个上下文段（技能/规则/子代理）被静默跳过。
#[tokio::test]
async fn 上下文注入判据用kind而非正文前缀() {
    let (_state, dir) = crate::test_support::state("agent-ctxkind");
    let db = _state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let sid = session.id.clone();

    // 用户粘贴了与标记同前缀的普通消息（kind=NULL）→ 不得被当作「已注入」
    db.insert_message(
        &sid,
        NewMessage {
            role: "user",
            content: Some(&format!("{CONTEXT_MARK_PREFIX}这是我粘贴的文本")),
            ..NewMessage::default()
        },
    )
    .unwrap();
    assert!(
        !db.has_context_message(&sid).unwrap(),
        "普通消息不应被计为已注入上下文"
    );

    // 真正注入上下文段后标记为 context
    db.insert_context_message(&sid, &format!("{CONTEXT_MARK_PREFIX}\nctx body"))
        .unwrap();
    assert!(
        db.has_context_message(&sid).unwrap(),
        "注入后应按 kind 判为已注入"
    );
    let hist = db.load_history(&sid).unwrap();
    let ctx_msg = hist
        .iter()
        .find(|m| m.kind.as_deref() == Some(CONTEXT_KIND))
        .expect("历史应带回 kind");
    assert!(ctx_msg
        .content
        .as_deref()
        .unwrap_or("")
        .contains("ctx body"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：硬裁剪（降级路径）后 messages 与 msg_ids 必须仍等长，且检查点消息
/// 出现在内存序列中（system 之后）。旧实现只往 new_ids 加摘要槽位、不往 trimmed 插
/// 消息 → debug 断言 panic（任务卡 running）、release 静默错位（下一次压缩把错误行
/// 标记 superseded）。E2E 实测触发：context_window 小时溢出路径走 hard trim 即 panic。
#[tokio::test]
async fn 硬裁剪后消息与id对齐且检查点在序列中() {
    let (state, dir) = crate::test_support::state("agent-hardtrim");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let sid = session.id.clone();
    // 3 条真实消息（DB 行），模拟可被裁剪的历史
    let id1 = db
        .insert_message(
            &sid,
            NewMessage {
                role: "user",
                content: Some("第一轮问题"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let id2 = db
        .insert_message(
            &sid,
            NewMessage {
                role: "assistant",
                content: Some("第一轮回答"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let id3 = db
        .insert_message(
            &sid,
            NewMessage {
                role: "user",
                content: Some("第二轮问题"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;

    let sys = |content: &str| ChatMessage {
        role: "system".into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let usr = |content: &str| ChatMessage {
        role: "user".into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    };
    let mut messages = vec![
        sys("S"),
        usr("第一轮问题"),
        asst(Some("第一轮回答"), vec![]),
        usr("第二轮问题"),
    ];
    let mut msg_ids = vec![None, Some(id1), Some(id2), Some(id3)];
    // trimmed = system + 保留尾部（第二轮问题）；dropped = 前 2 条 body
    let trimmed = vec![sys("S"), usr("第二轮问题")];

    let sink = state
        .runs
        .ensure_active("run-test-hardtrim", &sid)
        .expect("注册 run");
    apply_hard_trim(&state, &sid, trimmed, 2, &sink, &mut messages, &mut msg_ids);

    // 对齐不变量：messages 与 msg_ids 等长（旧实现此处 debug_assert panic）
    assert_eq!(
        messages.len(),
        msg_ids.len(),
        "messages 与 msg_ids 必须等长"
    );
    // 检查点消息在 system 之后（index 1），内容带定界标签
    assert_eq!(messages[1].role, "user");
    assert!(
        messages[1]
            .content
            .as_deref()
            .unwrap_or("")
            .contains("<compacted-summary>"),
        "index 1 应为检查点消息: {:?}",
        messages[1].content
    );
    // 尾部保留消息的 id 仍指向原 DB 行（不错位）
    assert_eq!(msg_ids[2], Some(id3), "尾部 id 不应错位: {msg_ids:?}");
    // DB：被裁行已标记 superseded，可见行 = 检查点 + 保留尾部
    let visible = db.load_history(&sid).unwrap();
    assert_eq!(
        visible.len(),
        2,
        "可见行应为检查点 + 保留尾部: {}",
        visible.len()
    );
    assert_eq!(visible[0].role, "summary");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 运行中补入的消息：注入后 messages / msg_ids **仍严格等长**（项目核心不变量），
/// 内容过 `augment_user_content` 增强、`kind='input'` 落库、内存输入队列被排空。
///
/// 这是「立即插入」功能的正确性核心：注入点在轮边界，位置与 id 表必须保持对齐，
/// 否则后续压缩会把错误的 DB 行标记为 superseded（release 下静默错位）。
#[tokio::test]
async fn 补入消息注入后消息与id表仍等长() {
    let (state, dir) = crate::test_support::state("agent-inject");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let sid = session.id.clone();
    let run = db.create_run(&sid, "原始任务", None, None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    // 模拟「执行到一半」的上下文：system + 一条 assistant(tool_calls) + 其 tool 结果
    let mut messages = vec![
        ChatMessage {
            role: "system".into(),
            content: Some("S".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        },
        asst(None, vec![("call_1", "run_command")]),
        tool_resp("call_1"),
    ];
    // 与 messages 等长：system / assistant / tool 各有真实 DB 行 id
    // 另插一条首轮用户提问（run 开始时幂等落库的那条）——旧锚点逻辑据它把插入消息
    // 表面顺序钉在提问之后，正是本测试要防的回归。
    db.insert_message(&sid, crate::db::NewMessage::user("原始任务"))
        .unwrap();
    let a_id = db
        .insert_message(&sid, crate::db::NewMessage::assistant_calls(None, "[]"))
        .unwrap()
        .id;
    let t_id = db
        .insert_message(
            &sid,
            crate::db::NewMessage::tool_result("call_1", "run_command", "{}", "ok"),
        )
        .unwrap()
        .id;
    let mut msg_ids: Vec<Option<i64>> = vec![None, Some(a_id), Some(t_id)];

    // 任务执行中途用户插入一条（含 @文件 引用，验证增强路径）
    std::fs::write(dir.join("note.txt"), "文件内容XYZ").unwrap();
    state
        .runs
        .request_input(&run.id, "请改成正则 @note.txt", None, None)
        .unwrap()
        .expect("活跃 run 应接受输入");

    let ok = inject_pending_inputs(
        &state,
        &sid,
        &dir.to_string_lossy(),
        &crate::run_mode::RunMode::Default,
        &sink,
        &mut messages,
        &mut msg_ids,
    );
    assert!(ok, "注入应成功");
    // 核心不变量
    assert_eq!(
        messages.len(),
        msg_ids.len(),
        "messages 与 msg_ids 必须等长"
    );
    assert_eq!(messages.len(), 4, "应追加一条 user 消息");
    assert_eq!(messages[3].role, "user");
    // 增强生效：@文件 内容被注入发给模型的那份
    let sent = messages[3].content.as_deref().unwrap();
    assert!(
        sent.contains("文件内容XYZ"),
        "发给模型的内容应含 @引用文件正文: {sent}"
    );
    assert!(sent.contains("请改成正则"), "应保留用户原文: {sent}");
    // 落库的是原文 + kind='input'；id 表指向该行
    let hist = db.load_history(&sid).unwrap();
    let inserted = hist
        .iter()
        .find(|m| m.kind.as_deref() == Some(INPUT_MESSAGE_KIND))
        .expect("应落库 kind=input");
    assert_eq!(
        inserted.content.as_deref(),
        Some("请改成正则 @note.txt"),
        "DB 应存原文"
    );
    assert_eq!(msg_ids[3], Some(inserted.id), "id 表应指向该行");
    // 历史顺序（按 COALESCE(surface_seq, id)）：插入消息必须位于工具结果**之后**，
    // 即真实时间线位置；回归护栏——旧实现用 surface_seq 锚回首轮提问，中途插入会漂到会话顶部。
    let hist_ids: Vec<i64> = hist.iter().map(|m| m.id).collect();
    let input_pos = hist_ids.iter().position(|&id| id == inserted.id).unwrap();
    let tool_pos = hist_ids.iter().position(|&id| id == t_id).unwrap();
    assert!(
        input_pos > tool_pos,
        "插入消息应排在工具结果之后（真实时间线），实际顺序: {hist_ids:?}"
    );
    assert_eq!(
        inserted.surface_seq, None,
        "普通追加不写 surface_seq，按 id 落座在轮边界时点"
    );
    // 工具调用配对未被破坏（补入消息插在 tool 结果**之后**，不在中间）
    assert_paired(&messages);
    // 输入队列已排空（不重复注入）
    assert!(sink.take_inputs().is_empty(), "排空后队列应为空");
    // input ↔ message 关联已回填
    let inputs = db.list_run_inputs(&run.id).unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].message_id, Some(inserted.id));

    state.runs.finish(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 后台任务回注的 kind 必须**贯通到事件**：前端只认 `input_inserted.kind` 来分流卡片 / 气泡。
///
/// 守的真缺陷（2026-10-19）：旧事件不带 kind，前端 `applyInputInserted` 只能无条件写
/// `kind:'input', inserted:true`，于是后台任务结果在**实时视图**里被渲染成「↩ 任务执行中插入」
/// 气泡（把宿主代写的结果说成用户插的话），F5 后由 DB 重建才变回卡片——同一个事实两种形态。
///
/// 反向对照：删掉 `ChatEvent::InputInserted` 的 `kind` 字段（或写死 `input`）→ 本用例红。
#[tokio::test]
async fn 后台任务回注的kind贯通到落库与事件() {
    let (state, dir) = crate::test_support::state("agent-inject-bg-kind");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let sid = session.id.clone();
    let run = db.create_run(&sid, "任务", None, None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let mut messages = vec![ChatMessage {
        role: "system".into(),
        content: Some("S".into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let mut msg_ids: Vec<Option<i64>> = vec![None];

    let text = "[后台任务结束] t1\n命令: echo hi\n状态: completed（退出码 0）\n";
    state
        .runs
        .request_input(
            &run.id,
            text,
            None,
            Some(crate::db::BACKGROUND_TASK_MESSAGE_KIND),
        )
        .unwrap()
        .expect("活跃 run 应接受输入");

    assert!(inject_pending_inputs(
        &state,
        &sid,
        &dir.to_string_lossy(),
        &crate::run_mode::RunMode::Default,
        &sink,
        &mut messages,
        &mut msg_ids,
    ));

    // ① 落库的 kind 必须是 background_task（不得退化成 input）
    let hist = db.load_history(&sid).unwrap();
    let row = hist
        .iter()
        .find(|m| m.kind.as_deref() == Some(crate::db::BACKGROUND_TASK_MESSAGE_KIND))
        .unwrap_or_else(|| {
            panic!(
                "应落库 kind=background_task；实际 kinds={:?}",
                hist.iter().map(|m| m.kind.clone()).collect::<Vec<_>>()
            )
        });

    // ② 事件必须带着同一个 kind：前端就靠它分流渲染
    let events: Vec<serde_json::Value> = db
        .list_run_events(&run.id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| serde_json::from_str(&e.payload).ok())
        .collect();
    let ev = events
        .iter()
        .find(|e| e["type"] == "input_inserted")
        .expect("应有 input_inserted 事件");
    assert_eq!(
        ev["kind"], "background_task",
        "事件必须带真实 kind，否则前端只能写死 input（实时视图与 F5 后分叉）: {ev}"
    );
    assert_eq!(
        ev["message_id"], row.id,
        "事件里的 message_id 必须指向那条落库行"
    );

    state.runs.finish(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 补入消息必须插在**工具调用轮结束之后**：若插进 assistant(tool_calls) 与 tool 结果之间，
/// 上游会以 400「tool calls and tool results do not match」拒收。
/// 这里直接验证「工具轮中途注入」的场景：注入发生在循环顶（工具结果之后），配对完好。
#[tokio::test]
async fn 补入消息不插在工具调用与结果之间() {
    let (state, dir) = crate::test_support::state("agent-inject-pair");
    let db = state.db.clone();
    let session = db.create_session(&dir.to_string_lossy()).unwrap();
    let sid = session.id.clone();
    let run = db.create_run(&sid, "任务", None, None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    // 多工具一轮：assistant 声明 2 个调用，结果按序回填
    let mut messages = vec![
        ChatMessage {
            role: "system".into(),
            content: Some("S".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        },
        asst(None, vec![("c1", "read_file"), ("c2", "list_dir")]),
        tool_resp("c1"),
        tool_resp("c2"),
    ];
    let mut msg_ids: Vec<Option<i64>> = vec![None, Some(1), Some(2), Some(3)];

    state
        .runs
        .request_input(&run.id, "插一句纠偏", None, None)
        .unwrap();
    assert!(inject_pending_inputs(
        &state,
        &sid,
        &dir.to_string_lossy(),
        &crate::run_mode::RunMode::Default,
        &sink,
        &mut messages,
        &mut msg_ids
    ));
    // 注入位置 = 末尾（两个 tool 结果之后），配对完整
    assert_eq!(messages.last().unwrap().role, "user");
    assert_eq!(messages.len(), msg_ids.len());
    assert_paired(&messages);
    // 每个 tool 消息之前都有声明它的 assistant
    let tool_positions: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == "tool")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(tool_positions, vec![2, 3], "工具结果位置不应被插入消息挤动");

    state.runs.finish(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 收尾边界上的补入输入不得被丢弃（真实缺陷回归）。
///
/// 「运行中插入」的语义是「加入**本次任务**」，注入点固定在轮边界（上一轮 LLM 请求完成后）。
/// 而模型恰好会在最后一轮声明收尾（`finish_task`）——此时用户刚提交的纠偏既是「上一轮之后
/// 到达」也是「最后机会」。旧实现在收尾分支直接 `return`，那批输入就落在「从未进过模型
/// 上下文、也不再有轮边界」的夹缝里：前端已按「已插入」呈现，模型却从未看到它。
///
/// 本用例用闸门把「第一轮请求在飞」做成确定性窗口，在其中投递纠偏，然后断言：
/// ① 任务没有在那一轮就结束（它必须先消费掉这条纠偏）；
/// ② 纠偏正文出现在**第二次请求**的上下文里（模型真的看到了它）；
/// ③ 它作为 `kind='input'` 的消息落库，且排在首轮提问之后（真实时间线）。
///
/// 反向对照：把 `inject_before_finish!` 那一步注释掉，②③ 两条同时变红。
#[tokio::test]
async fn 收尾边界到达的补入输入仍会被注入() {
    let (state, dir) = test_state("agent-inject-before-finish");
    // 闸门：每个请求先挂住，由测试放行 → 「请求在飞」窗口可确定性命中
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(
        vec![
            sse_finish_task(None, "第一轮就想收尾"),
            sse_finish_task(None, "已按纠偏做完"),
        ],
        Some(gate.clone()),
    )
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "原始任务");

    let running = spawn_run(state.clone(), run_id.clone(), true);

    // ── 窗口：第一轮请求已抵达上游、尚未返回 ────────────────────────
    for _ in 0..300 {
        if !stub.requests().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(stub.requests().len(), 1, "第一轮请求应已在飞");
    state
        .runs
        .request_input(&run_id, "请改成按正则处理", None, None)
        .unwrap()
        .expect("活跃 run 应接受输入");

    // 放行：第一轮回一个「收尾」，此刻纠偏已在 inbox 里
    gate.add_permits(1);
    // 任务必须继续跑（去消费那条纠偏）——若在收尾分支直接结束，下面的断言全看不到
    for _ in 0..300 {
        if stub.requests().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        stub.requests().len(),
        2,
        "收尾轮发现未消费的补入输入时必须再开一轮，而不是直接结束任务"
    );
    // ② 模型真的看到了它
    let sent = stub.contents_of(1, "user");
    assert!(
        sent.contains("请改成按正则处理"),
        "纠偏必须出现在下一轮请求的上下文里: {sent}"
    );
    // ③ 落库位置：普通追加（真实时间线），在首轮提问之后
    let hist = state.db.load_history(&sid).unwrap();
    let inserted = hist
        .iter()
        .find(|m| m.kind.as_deref() == Some(INPUT_MESSAGE_KIND))
        .expect("应落库 kind=input");
    assert_eq!(inserted.surface_seq, None, "轮边界追加不写 surface_seq");
    let ask_pos = hist
        .iter()
        .position(|m| m.role == "user" && m.content.as_deref() == Some("原始任务"))
        .expect("首轮提问应在历史里");
    let input_pos = hist.iter().position(|m| m.id == inserted.id).unwrap();
    assert!(input_pos > ask_pos, "纠偏应排在首轮提问之后");

    gate.add_permits(1);
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("任务必须跑完")
        .expect("任务不应 panic");
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------
// 端到端：假 LLM 服务驱动真实 `run_chat`，验证「任务何时结束」
// ------------------------------------------------------------------
// 为什么需要这套装配：`finish_task` 改的是 `run_exec` 主循环的**终止条件**，
// 单元级断言（`last_finish_summary`）只证明「结果解析对了」，证明不了
// 「模型只吐正文时任务不会被伪装成 done」。而此前唯一跑通 `run_chat` 的用例
// 走的是未配置 LLM 的 mock 分支，根本不进循环。

/// 一条正文应答（`finish_reason=stop`，无工具调用）。
fn sse_text(text: &str) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}]
    })])
}

/// 一条「调用 finish_task 并给出 summary」的应答（`body` = 同一轮流出的正文）。
fn sse_finish_task(body: Option<&str>, summary: &str) -> String {
    sse_body(&[serde_json::json!({
        "choices": [{
            "delta": {"content": body, "tool_calls": [{
                "index": 0,
                "id": "call_finish",
                "type": "function",
                "function": {
                    "name": "finish_task",
                    "arguments": serde_json::json!({"summary": summary}).to_string()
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
}

use axum::response::IntoResponse as _;

async fn stub_reply(
    axum::extract::State(st): axum::extract::State<StubShared>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> axum::response::Response {
    st.requests.lock().unwrap().push(body);
    if let Some(gate) = &st.gate {
        // 请求已抵达并挂起 → 等测试 `add_permits` 放行。
        let _ = gate.acquire().await;
    }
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
    stub_llm_gated(script, None).await
}

/// 同 [`stub_llm`]，但可选装一道闸门：装了之后每个请求会**挂住**，直到测试
/// `add_permits(1)` 放行。用于把「请求在飞」做成可观测、可操作的确定性窗口。
async fn stub_llm_gated(
    script: Vec<String>,
    gate: Option<std::sync::Arc<tokio::sync::Semaphore>>,
) -> StubLlm {
    let shared = StubShared {
        script: std::sync::Arc::new(std::sync::Mutex::new(script.into())),
        requests: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        gate,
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
    crate::settings::save_models(
        &state.db,
        &[crate::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "stub-model".into(),
            context_window: 0,
            max_tokens: 0,
            vision,
            ..crate::settings::ModelCfg::default()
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
    let run = state.db.create_run(&session.id, task, None, None).unwrap();
    (session.id, run.id)
}

/// 同 [`session_with_run`]，但指定运行模式（`Some("plan")` = 只读）。
fn session_with_run_mode(
    state: &SharedState,
    dir: &std::path::Path,
    task: &str,
    mode: Option<&str>,
) -> (String, String) {
    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    state.db.rename_session(&session.id, "e2e 会话").unwrap();
    let run = state.db.create_run(&session.id, task, mode, None).unwrap();
    (session.id, run.id)
}

/// 同 [`session_with_run_mode`]，但直接传模式名（`None` = 默认全能力）。
fn session_with_mode_run(
    state: &SharedState,
    dir: &std::path::Path,
    task: &str,
    mode: &str,
) -> (String, String) {
    session_with_run_mode(state, dir, task, Some(mode))
}

/// 一条「调用指定工具」的应答（用于构造只读模式下不该被执行的调用）。
fn sse_tool_call(name: &str, args: serde_json::Value) -> String {
    sse_tool_call_id("call_x", name, args)
}

/// 同 [`sse_tool_call`]，但可指定 `call_id`。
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

/// 只读模式：写类工具**既不下发也不可执行**，且模型被告知的边界与真实集合一致。
///
/// 两条保证都必须钉住，各测一条都会漏掉另一半：
/// - 只测「不下发」→ 模型幻觉出同名调用时是否被挡无人验证（那才是真正的执行路径）；
/// - 只测「执行期拒绝」→ 工具照样出现在请求里，模型会去试并白烧轮次。
#[tokio::test]
async fn 只读模式不下发也不可执行写类工具() {
    let (state, dir) = test_state("plan-mode-e2e");
    let stub = stub_llm(vec![
        sse_tool_call(
            "write_file",
            serde_json::json!({"path": "pwned.txt", "content": "越权写入"}),
        ),
        sse_finish_task(None, "已查清，未做任何改动"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run_mode(&state, &dir, "先看看这个仓库", Some("plan"));

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    // ① 下发集合：读类在、写类不在
    let req0 = stub.requests()[0].clone();
    let names = tool_names_of(&req0);
    assert!(
        names.contains(&"read_file".to_string()) && names.contains(&"list_dir".to_string()),
        "只读模式必须保留读类工具: {names:?}"
    );
    for banned in ["write_file", "edit_file", "run_command", "run_background"] {
        assert!(
            !names.iter().any(|n| n == banned),
            "只读模式不得下发 {banned}（模型视野里没有它才不会去试）: {names:?}"
        );
    }
    // ② 提示词如实声明模式（模式提示词在 system 消息里下发）
    assert!(
        stub.contents_of(0, "system").contains("只读模式"),
        "只读模式必须在 system 提示词里声明，否则模型不知道限制存在"
    );
    // ③ 模型幻觉出的 write_file 调用被拒绝，且**没有真的落盘**
    assert!(
        !dir.join("pwned.txt").exists(),
        "被拒绝的调用绝不能落盘： {:?}",
        dir.join("pwned.txt")
    );
    let msgs = state.db.list_messages(&sid).unwrap();
    let rejected = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_name.as_deref() == Some("write_file"))
        .expect("被拒绝的调用仍要有 tool 结果，保持 calls↔results 配对");
    let body = rejected.tool_result.clone().unwrap_or_default();
    assert!(
        body.contains("只读模式") && body.contains("默认模式"),
        "拒绝原因必须可读且给出下一步: {body}"
    );
    // ④ 任务照常以 finish_task 收尾（拒绝工具不等于任务失败）
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：极简模式**不加载外部扩展**（MCP / 插件 / 技能），且**文件读写真的能用**。
///
/// 为什么必须是端到端：`build_tool_defs` 与 `build_system_prompt` 是两条独立实现（一个装配
/// 工具、一个拼上下文），单元测试只能各测一半。「极简不加载 MCP」不是一个过滤条件，而是
/// **四处同一判据**：工具不下发、技能清单不注入、插件指令段不注入、上下文里不得出现
/// 任何外部工具名。少了任一处，模型会去试一个不存在的工具。
///
/// 反向对照：同一用例里的默认模式必须**有**这些（下方第二个 case），否则「少了就是对的」
/// 可能只是因为本测试环境根本没有技能/MCP，而不是闸门生效。
#[tokio::test]
async fn 极简模式不加载外部扩展且文件读写可用() {
    let (state, dir) = test_state("minimal-external");
    // 装一个技能 + 放开全部内置工具：技能非空时才可能追加 `use_skill`，
    // 而「极简不得出现 use_skill」才有意义。
    let skills = dir.join("skills");
    std::fs::create_dir_all(skills.join("demo")).unwrap();
    std::fs::write(
        skills.join("demo/SKILL.md"),
        "---\nname: demo\ndescription: 示例技能\n---\n流程。\n",
    )
    .unwrap();
    state
        .db
        .set_setting("skills_dir", skills.to_string_lossy().as_ref())
        .unwrap();
    enable_all_tools(&dir);

    // 模型第一轮就想写文件（极简允许），随后收尾
    for (mode, expect_external) in [(Some("minimal"), false), (None, true)] {
        let stub = stub_llm(vec![
            sse_tool_call(
                "write_file",
                serde_json::json!({"path": "note.txt", "content": "极简写的"}),
            ),
            sse_finish_task(None, "写完了"),
        ])
        .await;
        point_at_stub(&state, &stub);
        let (sid, run_id) = session_with_run_mode(&state, &dir, "写个说明", mode);

        spawn_run(state.clone(), run_id.clone(), true)
            .await
            .unwrap();

        let names = tool_names_of(&stub.requests()[0].clone());
        let ctx = stub.contents_of(0, "user");
        let has = |n: &str| names.iter().any(|x| x == n);

        // ① 文件读写与执行命令：两种模式下都必须可用（极简**不是**只读模式）
        for must in [
            "read_file",
            "write_file",
            "edit_file",
            "list_dir",
            "run_command",
        ] {
            assert!(has(must), "mode={mode:?} 必须下发 {must}: {names:?}");
        }
        // ② 极简 roster 之外的检索/后台/派发工具一概不下发（roster 是绝对白名单）
        for banned in ["run_background", "search_code", "spawn_subagent"] {
            if mode.is_some() {
                assert!(!has(banned), "极简不得下发 {banned}: {names:?}");
            }
        }
        // ③ 技能：极简不接入（清单为空 → 不追加 use_skill；上下文也不得出现技能段），
        //    默认模式则有（这就是反向对照）
        assert_eq!(
            has("use_skill"),
            expect_external,
            "mode={mode:?} 的 use_skill 是否下发与 external 开关不一致: {names:?}"
        );
        assert_eq!(
            ctx.contains("## 可用技能"),
            expect_external,
            "mode={mode:?} 的「可用技能」段与 external 开关不一致: {ctx}"
        );
        // ④ 上下文不得出现任何外部工具段落名
        for seg in ["## MCP 连接状态", "## 工具插件"] {
            if mode.is_some() {
                assert!(!ctx.contains(seg), "极简不得注入 {seg}: {ctx}");
            }
        }
        // ⑤ 写文件的调用真的执行了（拒绝工具 ≠ 拒绝写文件）
        assert!(
            dir.join("note.txt").is_file(),
            "mode={mode:?} 下 write_file 必须真的生效"
        );
        assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");
        let _ = state.db.list_messages(&sid).unwrap();
        std::fs::remove_file(dir.join("note.txt")).ok();

        stub.server.abort();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：改模式定义（设置页保存的正是这个文件）**下一轮任务立即生效**，
/// 且**不需要重启、也不需要 reload 端点**。
///
/// 这是用户报的「工具开关生效有问题？变更后要立即生效！！！」的接替回归：机制从
/// `.coder/tools.json` 换成了模式 `.md`，但**这条保证必须仍在**——用户在设置页把
/// `run_command` 从白名单里去掉，期望的是下一个任务就不再下发它。
///
/// 写法：两段独立的 run 共用同一个会话与模式，中间由**测试**改写定义文件
/// （设置页保存是服务端文件写，不是工具调用，本用例照样用文件写——同一条路径）。
///
/// 两个断言缺一不可：只测下发侧会漏掉「模型幻觉出未下发工具名」（那要执行侧挡），
/// 只测执行侧会漏掉「工具仍在视野里、模型反复去试」（白烧轮次）。
#[tokio::test]
async fn 改模式白名单后下一轮立即生效() {
    let (state, dir) = test_state("mode-roster-live");
    let mode_file = dir
        .join(crate::modes::MODES_DIR)
        .join("live")
        .join(crate::modes::MODE_FILE);
    std::fs::create_dir_all(mode_file.parent().unwrap()).unwrap();
    // 起始：白名单含 run_command，否则本用例测不出「改小之后才变」。
    std::fs::write(
        &mode_file,
        "---\ndescription: 全开\ntools: [read_file, run_command]\n---\n先全开。\n",
    )
    .unwrap();

    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    state.db.rename_session(&session.id, "e2e 会话").unwrap();

    // —— 第 1 个任务：run_command 在下发集合里，且真的能跑 ——
    let stub1 = stub_llm(vec![
        sse_tool_call_id(
            "call_cmd1",
            "run_command",
            serde_json::json!({"command": "echo BEFORE_OK"}),
        ),
        sse_finish_task(None, "跑过了"),
    ])
    .await;
    point_at_stub(&state, &stub1);
    let run1 = state
        .db
        .create_run(&session.id, "先跑一条命令", Some("live"), None)
        .unwrap();
    spawn_run(state.clone(), run1.id.clone(), true)
        .await
        .unwrap();
    let before = tool_names_of(&stub1.requests()[0]);
    assert!(
        before.contains(&"run_command".to_string()),
        "前提：改之前 run_command 应当在下发集合里: {before:?}"
    );
    let msgs = state.db.list_messages(&session.id).unwrap();
    assert!(
        msgs.iter()
            .filter(|m| m.role == "tool" && m.tool_name.as_deref() == Some("run_command"))
            .any(|m| m
                .tool_result
                .clone()
                .unwrap_or_default()
                .contains("BEFORE_OK")),
        "前提：改之前命令必须真的执行过"
    );
    stub1.server.abort();

    // —— 用户去设置页把 run_command 从白名单里去掉（= 服务端改写该 `.md`）——
    std::fs::write(
        &mode_file,
        "---\ndescription: 只读\ntools: [read_file]\n---\n先全开。\n",
    )
    .unwrap();

    // —— 第 2 个任务：同一个会话、同一个模式，但工具已经收紧 ——
    let stub2 = stub_llm(vec![
        sse_tool_call_id(
            "call_cmd2",
            "run_command",
            serde_json::json!({"command": "echo pwned > pwned.txt"}),
        ),
        sse_finish_task(None, "白名单已变，未执行被禁工具"),
    ])
    .await;
    point_at_stub(&state, &stub2);
    let run2 = state
        .db
        .create_run(&session.id, "现在再跑一条", Some("live"), None)
        .unwrap();
    spawn_run(state.clone(), run2.id.clone(), true)
        .await
        .unwrap();

    // ① 下发集合：同一个模式的名单一改，下一个任务就不再下发 run_command
    let after = tool_names_of(&stub2.requests()[0]);
    assert!(
        !after.contains(&"run_command".to_string()),
        "改白名单后，下一个任务的下发集合必须立刻不含 run_command: {after:?}"
    );
    assert!(
        after.contains(&"read_file".to_string()),
        "新名单里的 read_file 必须仍在: {after:?}"
    );

    // ② 执行侧同样收紧：调用被拒，且**没有真的执行**
    let msgs = state.db.list_messages(&session.id).unwrap();
    let denied = msgs
        .iter()
        .find(|m| {
            m.role == "tool"
                && m.tool_name.as_deref() == Some("run_command")
                && m.tool_result
                    .clone()
                    .unwrap_or_default()
                    .contains("不允许调用")
        })
        .expect("被拒绝的调用仍要有 tool 结果，保持 calls↔results 配对");
    assert!(
        denied
            .tool_result
            .clone()
            .unwrap_or_default()
            .contains("live"),
        "拒绝文案要点名是哪个模式挡下的: {:?}",
        denied.tool_result
    );
    assert!(
        !dir.join("pwned.txt").exists(),
        "被拒绝的命令绝不能真的执行"
    );

    // ③ 任务照常收尾（收紧能力不等于任务失败）
    assert_eq!(state.db.get_run(&run2.id).unwrap().unwrap().status, "done");

    stub2.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端：**模式白名单里没有 `spawn_subagent` 时，模型幻觉出的派发调用不得真的派发出去**。
///
/// 这是一条曾经真实存在的漏洞：子代理走的是并发分支（JoinSet），而两道门禁原先只写在
/// 普通工具的分支里，子代理分支**直接派发**——用户把该工具从能力面去掉，调用照样执行。
/// 现在能力面只剩模式的 `tools` 白名单，因此本用例用它来守住同一个保证。
#[tokio::test]
async fn 模式白名单不含子代理时幻觉调用不派发() {
    let (state, dir) = test_state("subagent-gate-e2e");
    let cwd = dir.to_string_lossy().to_string();
    // 白名单**不含** spawn_subagent，但 read_file / run_command 在（证明是这一项被拦，不是全被拦）
    let mode_file = dir
        .join(crate::modes::MODES_DIR)
        .join("narrow")
        .join(crate::modes::MODE_FILE);
    std::fs::create_dir_all(mode_file.parent().unwrap()).unwrap();
    std::fs::write(
        &mode_file,
        "---\ndescription: 不能派发\ntools: [read_file, run_command]\n---\n正文\n",
    )
    .unwrap();

    let stub = stub_llm(vec![
        sse_tool_call_id(
            "call_sub",
            "spawn_subagent",
            serde_json::json!({"tasks": [{"name": "t", "description": "d", "task": "干点活"}]}),
        ),
        sse_finish_task(None, "未派发"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_mode_run(&state, &dir, "试着派个子代理", "narrow");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    // 引擎层：不得多出任何会话——子代理派发会先建一个 `[子代理] …` 子会话，
    // 所以「属于本工作区的会话仍然只有 1 个」就是「没真的派发」的可靠观测点。
    let sessions = state.db.list_sessions_with_runs(true).unwrap_or_default();
    let same_cwd: Vec<&str> = sessions
        .iter()
        .filter(|(s, _)| s.cwd == cwd)
        .map(|(s, _)| s.title.as_str())
        .collect();
    assert_eq!(
        same_cwd.len(),
        1,
        "白名单外的 spawn_subagent 不得真的派发（旧实现在这里直接派发，漏了门禁）: {same_cwd:?}"
    );
    // 用户可见层：要有一条明确的拒绝说明
    let msgs = state.db.list_messages(&sid).unwrap();
    let denied = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_name.as_deref() == Some("spawn_subagent"))
        .expect("被拒绝的派发仍要有 tool 结果");
    let body = denied.tool_result.clone().unwrap_or_default();
    assert!(
        body.contains("不允许调用") || body.contains("不许调用"),
        "要说清是当前模式不允许该工具: {body}"
    );
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：模型真的调用 `write_file` 时，快照必须在**写入之前**被抓到。
///
/// 单元测试证不了这件事——镜像的时机在 `execute_tool_round` 里，且只有那一层
/// 同时拿得到 run_id / session_id。接线一旦断开（工具改名、换分发路径、挪进并发分支），
/// 后果是「撤销」永远报没有改动，而没有任何报错。
#[tokio::test]
async fn 模型写文件时先镜像再落盘() {
    let (state, dir) = test_state("snapshot-hook");
    std::fs::write(dir.join("target.txt"), "任务开始前的内容").unwrap();
    let stub = stub_llm(vec![
        sse_tool_call(
            "write_file",
            serde_json::json!({"path": "target.txt", "content": "改后"}),
        ),
        sse_finish_task(None, "已写入"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "把 target.txt 改成改后");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let rows = state.db.list_file_snapshots(&run_id).unwrap();
    assert_eq!(
        rows.len(),
        1,
        "一次 write_file 必须留下一条快照登记（会话 {sid}）: {rows:?}"
    );
    assert_eq!(rows[0].kind, crate::snapshots::KIND_OVERWRITE);
    assert_eq!(
        std::fs::read_to_string(rows[0].backup.as_ref().unwrap()).unwrap(),
        "任务开始前的内容",
        "镜像必须是**动手之前**的内容——写完之后再去读就只剩新内容了"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("target.txt")).unwrap(),
        "改后",
        "任务确实写了新内容（否则撤销无从谈起）"
    );

    let out = crate::snapshots::undo(&state.db, &run_id);
    assert_eq!(out.len(), 1, "撤销应逐文件报告结果: {out:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("target.txt")).unwrap(),
        "任务开始前的内容",
        "撤销必须真的把文件恢复"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：**子代理真的用上了按类型/默认配置的模型**。
///
/// 单元测试（`settings::tests::执行期覆盖与展示解析同值`）只能证到「解析结果一致」，
/// 证不了「子代理执行时真把那个模型名发给了上游」。这条走真链路：
/// 配好子代理默认模型 → 调 `run_subagent`（带 `subagent_model_override` 的结果）
/// → 断言请求体的 `model` 字段。
///
/// 反例（真实发生过的形态）：子代理跑在**独立子会话**里，而子会话在 `session_models`
/// 没有条目，于是历史实现下「父会话选了模型 X、子代理却用默认模型」——用户无法解释。
#[tokio::test]
async fn 子代理按配置用上专属模型() {
    let (state, dir) = test_state("subagent-model-e2e");
    let stub = stub_llm(vec![sse_finish_task(None, "干完了")]).await;
    // 两个模型都指向同一个 stub 地址（只靠请求体里的 model 字段区分）
    crate::settings::save_models(
        &state.db,
        &[
            crate::settings::ModelCfg {
                name: "默认".into(),
                base_url: format!("http://{}/v1", stub.addr),
                api_key: "root".into(),
                model: "默认-model".into(),
                ..crate::settings::ModelCfg::default()
            },
            crate::settings::ModelCfg {
                name: "探索专用".into(),
                base_url: format!("http://{}/v1", stub.addr),
                api_key: "root".into(),
                model: "探索-model".into(),
                ..crate::settings::ModelCfg::default()
            },
        ],
        "默认",
    )
    .unwrap();
    crate::subagent_models::save(
        &state.db,
        &crate::subagent_models::SubagentModels {
            default: "探索专用".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // 子会话（子代理的真实形态：独立会话，`session_models` 里没有它）
    let child = state.db.create_session(&dir.to_string_lossy()).unwrap();
    state.db.rename_session(&child.id, "[子代理] t").unwrap();
    let run = state
        .db
        .create_run(&child.id, "干点活", None, None)
        .unwrap();

    // 与 `subagent::run_single` 同一条解析：拿到覆盖名后再调 run_subagent
    let override_name = crate::settings::subagent_model_override(&state.db, "general", "父会话");
    assert_eq!(override_name.as_deref(), Some("探索专用"));
    spawn_run_with_override(state.clone(), run.id.clone(), override_name).await;

    let reqs = stub.requests();
    assert!(!reqs.is_empty(), "子代理应当真的发起了请求");
    assert_eq!(
        reqs[0]["model"], "探索-model",
        "子代理必须用配置里的模型，而不是默认模型: {}",
        reqs[0]["model"]
    );
    // 自述事实也必须跟着**它自己**那份配置走：子代理轮拿到的 system 若写着父会话/默认模型，
    // 模型会在被问到「你是什么模型」时答错——那是同一个 ModelIdentity 没随 override 流转。
    let system = stub.contents_of(0, "system");
    assert!(
        system.contains("- 模型：探索专用（上游模型 ID：探索-model；"),
        "子代理的 system 必须自述它自己的模型: {system}"
    );
    assert_eq!(state.db.get_run(&run.id).unwrap().unwrap().status, "done");
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 思考配置必须真的进到**请求体**里 —— 这是「设置里配了」与「上游收到什么」之间唯一的连接点。
///
/// 单元测试逐个格式断言 `apply_thinking` 的写入结果，但那条路径的数据来源
/// （`settings::ModelCfg` → `thinking::Plan::from_model` → `LlmConfig`）只有**真跑一轮**才能覆盖：
/// 字段名写错、忘了透传、或归一环节把值吃掉，纯单元测试都看不出来。
#[tokio::test]
async fn 思考等级真的进了请求体且不发预算() {
    let (state, dir) = test_state("thinking-e2e");
    let stub = stub_llm(vec![sse_finish_task(None, "干完了")]).await;
    // 模型名里带 `deepseek` ⇒ `thinking_format = auto` 探测出 deepseek 格式
    // （本项目网关地址不含上游线索，探测必须看得见模型 id）。
    crate::settings::save_models(
        &state.db,
        &[crate::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "deepseek-stub".into(),
            thinking_level: "max".into(),
            thinking_map: "low,high".into(),
            ..crate::settings::ModelCfg::default()
        }],
        "stub",
    )
    .unwrap();

    let (_sid, run_id) = session_with_run_mode(&state, &dir, "干点活", None);
    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let reqs = stub.requests();
    assert!(!reqs.is_empty(), "应当真的发起了请求");
    let req = &reqs[0];
    // ① 等级按模型能力收敛：请求 max、模型只声明到 high → 发 high
    assert_eq!(req["thinking"]["type"], "enabled", "{req}");
    assert_eq!(
        req["reasoning_effort"], "high",
        "max 未被该模型声明支持，必须收敛到 high: {req}"
    );
    // ② 一个预算字段都不发（`budget_tokens` 那套是旧玩法）
    let text = req.to_string();
    for key in ["budget_tokens", "thinking_budget", "thinking_token_budget"] {
        assert!(!text.contains(key), "不得发送预算字段 {key}: {req}");
    }
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 起一个子代理 run（带模型覆盖），并等它跑完。
///
/// 与 `spawn_run(state, id, false)` 等价，但把覆盖直接透传给 `run_subagent`——
/// 生产路径上这份覆盖由 `subagent::run_single` 算出后经 `SubagentRunner` 传入，
/// 测试里直接构造以免连带拉起整个子代理批次（那需要先注册 runner，与用例目标无关）。
async fn spawn_run_with_override(state: SharedState, run_id: String, model: Option<String>) {
    let _ = crate::agent::run_subagent(state, run_id, None, model, None).await;
}

/// `enable_all_tools`：给会话工作区写一份「全部内置工具都启用」的**默认模式定义**。
///
/// 历史上它是写 `.coder/tools.json` 的冗余全开声明；项目级工具开关已删除，同样的意图现在
/// 用「一份 `tools` 缺省（= 不裁剪）的模式定义」表达。仍是**冗余的显式声明**，但用例仍需它：
/// 凡是验证**别的能力**（技能、子代理、MCP……）的端到端用例都应先把能力面写成明确的全开态，
/// 这样将来若默认值再变，被测路径不会在工具门禁处静默断掉——那是门禁在起作用，不是功能失败。
///
/// 写入的文件名与 `session_with_run` 无关：它写的是 `default.md`，覆盖**默认模式**的定义，
/// 而 `session_with_run` 建的任务落的就是默认模式（`runs.mode = NULL`）。
fn enable_all_tools(dir: &std::path::Path) {
    let f = dir
        .join(crate::modes::MODES_DIR)
        .join(crate::preset::DEFAULT)
        .join(crate::modes::MODE_FILE);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    // 不写 `tools:` 行 = 不裁剪（全量）；只描述一句，避免空正文的模式看起来像坏了。
    std::fs::write(
        &f,
        "---\ndescription: 测试用全开\nexternal: true\n---\n本工作区允许全部内置工具。\n",
    )
    .expect("写入测试用的模式定义失败");
}

/// 端到端护栏：默认模式（无 `tools` 白名单）**不限制**——全部内置工具都下发，且真的能执行。
///
/// 与下一条（自定义模式收窄后必须拦住）成对：只测「不限制」会漏掉执行期闸门；
/// 只测「收窄」会漏掉「默认态其实是能用的」。两条一起才钉住「默认全开、显式收窄」这条语义。
#[tokio::test]
async fn 默认模式不限制时全部内置工具都下发且可执行() {
    let (state, dir) = test_state("mode-open-e2e");
    let stub = stub_llm(vec![
        sse_tool_call(
            "run_command",
            serde_json::json!({"command": "echo POLICY_DEFAULT_OPEN"}),
        ),
        sse_finish_task(None, "命令已执行"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run_mode(&state, &dir, "列一下目录", None);

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    // ① 下发集合：全部内置工具都在（含新加的 search_code）
    let names = tool_names_of(&stub.requests()[0]);
    for must in [
        "read_file",
        "write_file",
        "list_dir",
        "edit_file",
        "search_code",
        "run_command",
        "run_background",
        "wait_task",
        "get_task_output",
        "kill_task",
        "mcp_reconnect",
    ] {
        assert!(
            names.iter().any(|n| n == must),
            "默认（不裁剪）必须下发 {must}: {names:?}"
        );
    }
    // ② 默认模式不产生任何模式限制说明（描述一个不存在的限制只会让模型分神）
    assert!(
        !stub.contents_of(0, "user").contains("## 运行模式"),
        "默认模式不得向模型描述限制"
    );
    // ③ 真的执行了（而不是被拒后模型编了个结果）
    let msgs = state.db.list_messages(&sid).unwrap();
    let ran = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_name.as_deref() == Some("run_command"))
        .expect("run_command 应有 tool 结果");
    assert!(
        ran.tool_result
            .clone()
            .unwrap_or_default()
            .contains("POLICY_DEFAULT_OPEN"),
        "默认态必须真的能执行命令: {:?}",
        ran.tool_result
    );
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：自定义模式的白名单外工具**既不下发，执行时也被拒绝、绝不落地执行**。
///
/// 单元测试（`tool_catalog::模式白名单收窄后只留名单内工具`）证不了第二件事：执行分发
/// 只看工具名能否被分支匹配，压根不查询本轮下发了什么。少了执行期那道闸门，
/// 模型一句 `run_command` 照样能在本机执行命令。
#[tokio::test]
async fn 模式白名单外的工具既不下发也不能执行() {
    let (state, dir) = test_state("mode-roster-e2e");
    // 自建模式：白名单只留读类工具。
    let mf = dir
        .join(crate::modes::MODES_DIR)
        .join("readonly-ish")
        .join(crate::modes::MODE_FILE);
    std::fs::create_dir_all(mf.parent().unwrap()).unwrap();
    std::fs::write(
        &mf,
        "---\ndescription: 只读类\ntools: [read_file, list_dir]\n---\n正文\n",
    )
    .unwrap();
    let stub = stub_llm(vec![
        sse_tool_call(
            "run_command",
            serde_json::json!({"command": "echo PWNED > policy-switch.txt"}),
        ),
        sse_finish_task(None, "已按可用工具完成任务"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_mode_run(&state, &dir, "列一下目录", "readonly-ish");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    // ① 下发集合：白名单里的两个，其余全部不可见
    let names = tool_names_of(&stub.requests()[0]);
    for must in ["read_file", "list_dir"] {
        assert!(
            names.iter().any(|n| n == must),
            "白名单内必须保留 {must}: {names:?}"
        );
    }
    for banned in [
        "write_file",
        "edit_file",
        "search_code",
        "run_command",
        "run_background",
        "wait_task",
        "use_skill",
        "spawn_subagent",
        "mcp_reconnect",
        "ask_user_question",
        // roster 是**绝对白名单**：协议工具也在名单外，同样不下发
        "update_plan",
        "finish_task",
    ] {
        assert!(
            !names.iter().any(|n| n == banned),
            "白名单外的 {banned} 不得下发（模型视野里没有它才不会去试）: {names:?}"
        );
    }
    // ② 自定义模式的正文就是它的 system 全文
    assert!(
        stub.contents_of(0, "system").contains("正文"),
        "自定义模式的正文应作为 system 全文下发"
    );
    // ③ 被拒的调用**没有真的执行**
    assert!(
        !dir.join("policy-switch.txt").exists(),
        "被拒绝的命令绝不能在本机留下痕迹"
    );
    let msgs = state.db.list_messages(&sid).unwrap();
    let rejected = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_name.as_deref() == Some("run_command"))
        .expect("被拒绝的调用仍要有 tool 结果，保持 calls↔results 配对");
    let body = rejected.tool_result.clone().unwrap_or_default();
    assert!(
        body.contains("不允许调用") || body.contains("不许调用"),
        "拒绝原因要说清是当前模式不允许: {body}"
    );
    assert!(
        body.contains("readonly-ish") || body.contains("模式"),
        "拒绝理由要点名是哪个模式挡下的，否则模型会换个变体再试: {body}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：改模式定义**不需要重启**，下一轮任务就按新白名单下发并真的能执行。
///
/// 反向也证：白名单外的 `edit_file` 同样不下发。这条是「模式白名单是否接进了主链路」
/// 的唯一证据，单元测试只能证到过滤函数本身。
#[tokio::test]
async fn 模式白名单生效后未列入的工具仍不可用() {
    let (state, dir) = test_state("mode-enabled-e2e");
    let mf = dir
        .join(crate::modes::MODES_DIR)
        .join("exec")
        .join(crate::modes::MODE_FILE);
    std::fs::create_dir_all(mf.parent().unwrap()).unwrap();
    std::fs::write(
        &mf,
        "---\ndescription: 能执行\ntools: [read_file, run_command]\n---\n正文\n",
    )
    .unwrap();
    let stub = stub_llm(vec![
        sse_tool_call(
            "run_command",
            serde_json::json!({"command": "echo POLICY_RAN"}),
        ),
        sse_finish_task(None, "命令已执行"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_mode_run(&state, &dir, "跑一条命令", "exec");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let names = tool_names_of(&stub.requests()[0]);
    assert!(
        names.iter().any(|n| n == "run_command"),
        "白名单里启用了 run_command，必须下发: {names:?}"
    );
    for banned in ["write_file", "list_dir", "edit_file"] {
        assert!(
            !names.iter().any(|n| n == banned),
            "白名单外的 {banned} 不得下发: {names:?}"
        );
    }
    // 真的执行了（而不是被拒后模型编了个结果）
    let msgs = state.db.list_messages(&sid).unwrap();
    let ran = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_name.as_deref() == Some("run_command"))
        .expect("run_command 应有 tool 结果");
    assert!(
        ran.tool_result
            .clone()
            .unwrap_or_default()
            .contains("POLICY_RAN"),
        "白名单内必须真的执行并回传输出: {:?}",
        ran.tool_result
    );
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 默认模式必须**不**受任何影响：写类工具照常下发（防止门禁误伤主路径）。
#[tokio::test]
async fn 默认模式仍然下发写类工具() {
    let (state, dir) = test_state("plan-mode-default");
    // 本用例证的是**运行模式**门禁，与项目工具开关无关；先按全开解耦
    // （不下写类工具的可能性来自开关，不是只读门禁泄漏）。
    enable_all_tools(&dir);
    let stub = stub_llm(vec![sse_finish_task(None, "完成")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "改个文件");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let names = tool_names_of(&stub.requests()[0]);
    for must in ["write_file", "edit_file", "run_command"] {
        assert!(
            names.iter().any(|n| n == must),
            "默认模式必须能用到 {must}（只读门禁不得泄漏到默认路径）: {names:?}"
        );
    }
    assert!(
        !stub.contents_of(0, "user").contains("只读模式"),
        "默认模式不得向模型描述一个不存在的限制"
    );
    assert!(
        !stub.contents_of(0, "user").contains("工具白名单"),
        "白名单未裁剪时同样不得描述限制（一个字都不加）"
    );
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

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

/// 一轮只吐正文 ⇒ 不结束任务，追问一次；随后的 `finish_task` 才收尾，
/// 且终态正文取 `summary`（不是模型那句开场白）。
#[tokio::test]
async fn 只吐正文不结束_调用finish_task才收尾() {
    let (state, dir) = test_state("finish-e2e-ok");
    let stub = stub_llm(vec![
        sse_text("我先说一下思路"),
        sse_finish_task(None, "已完成：改了 a.rs 并通过测试"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "改一个文件");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    assert_eq!(
        stub.requests().len(),
        2,
        "第一轮只吐正文必须被追问、第二轮 finish 后立即停止"
    );
    assert!(
        stub.contents_of(1, "user").contains(FINISH_NUDGE_HINT),
        "第二次请求必须带上「未 finish」的追问"
    );
    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "finish_task 成功才应落 done");
    assert_eq!(
        outcome_event(&state, &run_id)["status"].as_str(),
        Some("done"),
        "终态摘要必须留证"
    );
    // 结论必须落进 messages：终态 run 的重型事件会被 `finish_run` 清掉，
    // 前端刷新时只从 messages 加载——只活在 Done 事件里的正文等于没交付。
    let msgs = state.db.list_messages(&after.session_id).unwrap();
    let plain: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
        .filter_map(|m| m.content.as_deref())
        .collect();
    assert_eq!(
        plain.last().copied(),
        Some("已完成：改了 a.rs 并通过测试"),
        "只写在 summary 里的结论要补成一条正文气泡，且不得与开场白重复: {plain:?}"
    );
    // 工具结果照常入库（前端据此渲染「结束任务」卡）
    assert!(
        msgs.iter()
            .any(|m| m.role == "tool" && m.tool_name.as_deref() == Some("finish_task")),
        "finish_task 结果必须入库: {:?}",
        msgs.iter()
            .map(|m| (&m.role, &m.tool_name))
            .collect::<Vec<_>>()
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 被追问后仍只吐正文 ⇒ **按完成收尾**（不记 error）。
///
/// 为什么钉这条（2026-09-25 实测）：只读模式的两条真实任务都给出过完整、正确的结论，
/// 但没调用 `finish_task`，旧行为把它们记成 `error`「模型连续两轮都没有调用 finish_task，
/// 请重试」。那不是失败：答案已经交付，「请重试」只会让人重跑一次已经成功的任务。
/// 追问本身要保留（能拉回真正只说了句开场白就停下的模型），拉不回来才按正文交付。
#[tokio::test]
async fn 追问后仍以正文收尾_按完成结束不记error() {
    let (state, dir) = test_state("finish-e2e-text-only-done");
    let stub = stub_llm(vec![sse_text("第一段说明"), sse_text("第二段说明")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "再查一件事");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    assert_eq!(
        stub.requests().len(),
        2,
        "追问只发一次，不得与模型互相空转: 请求数 {}",
        stub.requests().len()
    );
    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "以正文交付的任务算完成，不是失败");
    assert_eq!(after.error, None, "done 不得残留失败原因");
    assert_eq!(
        outcome_event(&state, &run_id)["status"].as_str(),
        Some("done"),
        "终态摘要与 runs.status 必须一致"
    );
    // 终态交付的正文必须是**最后一轮**的结论（不是被追问前那句），并且真的落了库
    // —— 终态 run 的重型事件会被 `finish_run` 清掉，只剩 `messages` 与 outcome 摘要。
    let last_plain = state
        .db
        .list_messages(&after.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
        .filter_map(|m| m.content.clone())
        .next_back()
        .unwrap_or_default();
    assert_eq!(last_plain, "第二段说明", "以正文收尾时最后一段就是交付物");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 空 summary 的 `finish_task` 回落到本轮正文（模型常把结论直接写在正文里）。
#[tokio::test]
async fn finish空摘要回落到本轮正文() {
    let (state, dir) = test_state("finish-e2e-empty");
    let stub = stub_llm(vec![sse_finish_task(None, "  ")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "答一句话");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "空摘要也是显式结束");
    assert_eq!(stub.requests().len(), 1, "finish 当轮即停，不得再追问");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 正文里已经说过一遍的结论，不得因 summary 重复而补出第二条气泡。
#[tokio::test]
async fn 正文与摘要重复时不补第二条气泡() {
    let (state, dir) = test_state("finish-e2e-dup");
    let stub = stub_llm(vec![sse_finish_task(Some("结论是 42"), "结论是 42")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "答一句话");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let run = state.db.get_run(&run_id).unwrap().unwrap();
    let dup = state
        .db
        .list_messages(&run.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.content.as_deref() == Some("结论是 42"))
        .count();
    assert_eq!(dup, 1, "同一段结论只应出现一次: {dup}");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **热切换**：任务运行中改会话模型，**下一个工具轮**起就用新模型——含 system 自述事实同步刷新。
///
/// 为什么必须端到端：`cfg` 与 `model_identity` 在 `run_exec` 里是**局部变量**，只有真跑一轮
/// 并且把「切模型」插进两个请求之间，才能证明轮边界真的重解析了；函数级单测只能证到解析函数本身。
///
/// 断言读的三样东西都取自**发给上游的请求体**（请求体 `model` / 每轮 system 的模型行 / 两轮 system
/// 除事实外逐字节相同），因此「界面显示新模型、任务还在用旧的」这类分叉在这一条里无处躲藏。
///
/// 反向对照：把轮边界那段重解析整块删掉（回到 run 入口解析一次），第一组断言即红。
#[tokio::test]
async fn 运行中切模型从下一个工具轮起生效() {
    let (state, dir) = test_state("model-hot-switch");
    // 闸门：把「第一轮请求在飞」做成确定性窗口，在其中改会话模型
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(
        vec![
            sse_tool_call_id("call_1", "list_dir", serde_json::json!({})),
            sse_finish_task(None, "换完模型继续干完了"),
        ],
        Some(gate.clone()),
    )
    .await;
    // 两个模型都指向同一个 stub（只靠请求体 `model` 与 system 自述区分）
    crate::settings::save_models(
        &state.db,
        &[
            crate::settings::ModelCfg {
                name: "旧模型".into(),
                base_url: format!("http://{}/v1", stub.addr),
                api_key: "root".into(),
                model: "old-id".into(),
                vision: false,
                ..crate::settings::ModelCfg::default()
            },
            crate::settings::ModelCfg {
                name: "新模型".into(),
                base_url: format!("http://{}/v1", stub.addr),
                api_key: "root".into(),
                model: "new-id".into(),
                vision: true,
                ..crate::settings::ModelCfg::default()
            },
        ],
        "旧模型",
    )
    .unwrap();
    let (sid, run_id) = session_with_run(&state, &dir, "先看一眼目录");

    let running = spawn_run(state.clone(), run_id.clone(), true);

    // ── 窗口：第一轮请求已抵达上游、尚未返回 ────────────────────────
    for _ in 0..300 {
        if !stub.requests().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(stub.requests().len(), 1, "第一轮请求应已在飞");
    crate::session_models::set(&state.db, &sid, "新模型").unwrap();

    gate.add_permits(2);
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("任务必须跑完")
        .expect("任务不应 panic");

    let reqs = stub.requests();
    assert_eq!(
        reqs.len(),
        2,
        "工具轮 + 收尾轮，不应有额外请求: {}",
        reqs.len()
    );
    // ① 第一轮用旧模型，自述也是旧的
    assert_eq!(reqs[0]["model"], "old-id");
    let sys0 = stub.contents_of(0, "system");
    assert!(
        sys0.contains("- 模型：旧模型（上游模型 ID：old-id；"),
        "{sys0}"
    );
    assert!(sys0.contains("- 图片输入：不支持"), "{sys0}");
    // ② 第二轮（切模型之后）用新模型，且自述同步换新
    assert_eq!(
        reqs[1]["model"], "new-id",
        "运行中切模型必须从下一个工具轮起生效"
    );
    let sys1 = stub.contents_of(1, "system");
    assert!(
        sys1.contains("- 模型：新模型（上游模型 ID：new-id；"),
        "{sys1}"
    );
    assert!(
        sys1.contains("- 图片输入：支持"),
        "自述的图片能力必须跟着新模型走（否则模型会按旧能力行事）: {sys1}"
    );
    // ③ 改的只是环境段那几行：system 的其余部分逐字节不动（前缀缓存只在真变了的那一轮失效）
    assert_eq!(
        sys0.replace(
            &crate::prompt_render::env_text(&dir.to_string_lossy(), Some(&old_identity())),
            "<env>"
        ),
        sys1.replace(
            &crate::prompt_render::env_text(&dir.to_string_lossy(), Some(&new_identity())),
            "<env>"
        ),
        "除环境段外，两轮 system 必须逐字节相同（不得顺带重写整份前缀）"
    );
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

fn old_identity() -> crate::settings::ModelIdentity {
    crate::settings::ModelIdentity {
        name: "旧模型".into(),
        upstream: "old-id".into(),
        vision: false,
    }
}

fn new_identity() -> crate::settings::ModelIdentity {
    crate::settings::ModelIdentity {
        name: "新模型".into(),
        upstream: "new-id".into(),
        vision: true,
    }
}
/// **稳态零重建**：模型没变时，连续多轮的 system 必须逐字节一致。
///
/// 这条守的是热切换的代价面：每轮都重写 system 会让上游前缀缓存每轮失效，症状是响应变慢与
/// token 账单上升，而两边都不报错。反向对照：把轮边界改成「每轮无条件重建 system」→ 本用例红。
#[tokio::test]
async fn 未改模型时多轮system逐字节一致() {
    let (state, dir) = test_state("model-steady-system");
    let stub = stub_llm(vec![
        sse_tool_call_id("call_1", "list_dir", serde_json::json!({})),
        sse_tool_call_id("call_2", "list_dir", serde_json::json!({})),
        sse_finish_task(None, "三轮都在干活"),
    ])
    .await;
    point_at_stub_vision(&state, &stub, true);
    let (_sid, run_id) = session_with_run(&state, &dir, "看两次目录");

    spawn_run(state.clone(), run_id, true).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 3, "两轮工具 + 一轮收尾: {}", reqs.len());
    let sys0 = stub.contents_of(0, "system");
    for (i, req) in reqs.iter().enumerate().skip(1) {
        let sys = req["messages"][0]["content"].as_str().unwrap_or_default();
        assert_eq!(
            sys, sys0,
            "第 {i} 轮的 system 与首轮不一致——稳态下不得重建前缀"
        );
    }

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **热切的 `vision` 真的改变 `read_file` 的行为**：旧模型（不支持图片）读图被拒，
/// 切到支持图片的模型后**下一个工具轮**的同一调用就能读到图（能力面与提示词面同源，不允许只改一边）。
///
/// 顺带钉住一件容易搞错的事：**轮 = 一次请求 + 它触发的工具执行**，因此在飞的那一轮里发出的工具调用
/// 仍按该轮开始时的能力判定（第一次 read_file 被拒）；切换在**下一轮**生效。
#[tokio::test]
async fn 切到支持图片的模型后读图即被放行() {
    let (state, dir) = test_state("model-hot-switch-vision");
    // 真实 PNG 头（`read_file` 按魔数判定图片）
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52,
    ];
    std::fs::write(dir.join("shot.png"), PNG_1X1).unwrap();
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(
        vec![
            sse_tool_call_id(
                "call_1",
                "read_file",
                serde_json::json!({"path": "shot.png"}),
            ),
            sse_tool_call_id(
                "call_2",
                "read_file",
                serde_json::json!({"path": "shot.png"}),
            ),
            sse_finish_task(None, "读完了"),
        ],
        Some(gate.clone()),
    )
    .await;
    point_at_stub_vision(&state, &stub, false); // 起始：该模型不支持图片
    let (sid, run_id) = session_with_run(&state, &dir, "看一下这张图");

    let running = spawn_run(state.clone(), run_id.clone(), true);
    for _ in 0..300 {
        if !stub.requests().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(stub.requests().len(), 1, "第一轮请求应已在飞");
    // 同一配置名与上游 id，只把能力位翻成 true —— 切的是**能力**，不是名字
    point_at_stub_vision(&state, &stub, true);

    gate.add_permits(3);
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("任务必须跑完")
        .expect("任务不应 panic");

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 3, "三轮：被拒 → 放行 → 收尾: {}", reqs.len());
    // 第一轮（旧能力）发出的读图调用被拒；system 里也是「不支持」
    let sys0 = stub.contents_of(0, "system");
    assert!(sys0.contains("- 图片输入：不支持"), "{sys0}");
    let msgs = state.db.list_messages(&sid).unwrap();
    let read_results: Vec<String> = msgs
        .iter()
        .filter(|m| m.role == "tool" && m.tool_name.as_deref() == Some("read_file"))
        .map(|m| m.tool_result.clone().unwrap_or_default())
        .collect();
    assert_eq!(read_results.len(), 2, "应有两条读图结果");
    assert!(
        read_results[0].contains("不支持图片"),
        "在飞那一轮发出的调用仍按该轮开始时的能力判定: {}",
        read_results[0]
    );
    assert!(
        !read_results[1].contains("不支持图片"),
        "下一轮起应能读图: {}",
        read_results[1]
    );
    // 第二轮起 system 自述与能力位都换了，且第三轮请求里真的带上了图片
    let sys1 = stub.contents_of(1, "system");
    assert!(sys1.contains("- 图片输入：支持"), "{sys1}");
    assert!(
        count_image_parts(&reqs[2]) >= 1,
        "切到支持图片的模型后，读回的图片必须真的作为多模态输入投喂"
    );
    assert_eq!(
        state.db.tool_image_states(&sid).unwrap().len(),
        1,
        "只有放行的那次留下一行工具图片"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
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

/// 连拍 5 张工具图片后：**库与请求体一起**收敛到保留上限。
///
/// 为什么必须端到端跑（DB 单测证不了这件事）：真正发给模型的上下文是内存里的
/// `messages`，不是库。只回收库而不同步内存，本 run 剩下的每一轮仍会带上全部历史
/// 截图 —— 实测单张全屏截图 base64 约 4.98 MB，那才是最贵的一笔。
#[tokio::test]
async fn 工具图片超限后库与请求体一起收敛() {
    let (state, dir) = test_state("image-prune-e2e");
    // 5 个 .png：`read_file` 按扩展名即判定为图片（内容不会被解码，无需真 PNG 结构）
    for i in 0..5 {
        std::fs::write(dir.join(format!("p{i}.png")), format!("PNG{i}-content")).unwrap();
    }
    let mut script = Vec::new();
    for i in 0..5 {
        script.push(sse_tool_call_id(
            &format!("call_img{i}"),
            "read_file",
            serde_json::json!({"path": format!("p{i}.png")}),
        ));
    }
    script.push(sse_finish_task(None, "五张都看过了"));
    let stub = stub_llm(script).await;
    point_at_stub_vision(&state, &stub, true);
    let (sid, run_id) = session_with_run(&state, &dir, "依次读这五张图");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    // 库里：5 行工具图片，只有最新 3 行还带着 base64
    let states = state.db.tool_image_states(&sid).unwrap();
    assert_eq!(states.len(), 5, "每次 read_file 都应留下一行工具图片");
    assert_eq!(
        states.iter().filter(|(_, kept)| *kept).count(),
        crate::db::TOOL_IMAGE_KEEP_LAST as usize,
        "保留上限必须恰好生效"
    );
    assert_eq!(states.iter().filter(|(_, kept)| !*kept).count(), 2);

    // 请求体：finish 那一轮（最后一次请求）只可能带着上限数量的图片
    let reqs = stub.requests();
    let last = reqs.last().expect("模型至少被请求过一次");
    assert_eq!(
        count_image_parts(last),
        crate::db::TOOL_IMAGE_KEEP_LAST as usize,
        "发给模型的请求体里图片必须已收敛（否则每轮都重发全部历史截图）"
    );
    // 回收要留痕：被回收的那两行正文里说清了图片为什么没了
    let msgs = state.db.list_messages(&sid).unwrap();
    let noted = msgs
        .iter()
        .filter(|m| {
            m.kind.as_deref() == Some(crate::db::TOOL_IMAGE_MESSAGE_KIND)
                && m.content.as_deref().unwrap_or_default().contains("已回收")
        })
        .count();
    assert_eq!(
        noted, 2,
        "被回收的两条要各留一句说明，人和模型都要看得懂: {noted}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏（2026-09-28 线上 400 事故）：一个并行批次里只有**前一个**调用返回图片时，
/// 图片 user 消息必须追加在整批 tool 结果之后，绝不能插进块中间。
///
/// 事故现场（DB 实测）：`assistant(3 调用) → tool → tool → user(图片) → tool`——图片行落库
/// 11ms 后的下一次请求即被上游 400 拒收「tool calls and tool results do not match」，
/// 其后 12 次重试（含跨渠道）全败。旧实现把图片消息就地追加在产出它的那条 tool 结果之后，
/// 于是第 k 个调用返回图片就切断了「assistant(tool_calls) → 连续 tool 结果」的配对。
///
/// 断言只看**发给模型的请求体**：那才是上游校验的对象（内存 messages 是否合规的唯一证据）。
#[tokio::test]
async fn 并行批次图片消息追加在全部tool结果之后() {
    let (state, dir) = test_state("image-batch-order");
    // 第一个调用读图（产图片），第二个读普通文本（不产图）——夹层才会出现在块中间
    std::fs::write(dir.join("shot.png"), "PNG-content").unwrap();
    std::fs::write(dir.join("note.txt"), "文本内容").unwrap();
    let script = vec![
        sse_tool_batch(&[
            (
                "call_a",
                "read_file",
                serde_json::json!({"path": "shot.png"}),
            ),
            (
                "call_b",
                "read_file",
                serde_json::json!({"path": "note.txt"}),
            ),
        ]),
        sse_finish_task(None, "两个都看过了"),
    ];
    let stub = stub_llm(script).await;
    point_at_stub_vision(&state, &stub, true);
    let (sid, run_id) = session_with_run(&state, &dir, "读图再读文本");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    // 第二次请求 = 带着本批工具结果的那一轮：此时工具块必须连续，图片消息在其后
    let reqs = stub.requests();
    assert_eq!(reqs.len(), 2, "一轮工具 + 一轮 finish，不应有额外请求");
    let msgs = reqs[1]["messages"].as_array().expect("messages 数组");
    let start = msgs
        .iter()
        .position(|m| {
            m.get("tool_calls")
                .and_then(|c| c.as_array())
                .is_some_and(|cs| {
                    cs.iter()
                        .any(|c| c.get("id").and_then(|i| i.as_str()) == Some("call_a"))
                })
        })
        .expect("本轮 assistant(tool_calls) 必须在请求里");
    let roles: Vec<&str> = msgs[start + 1..]
        .iter()
        .map(|m| m.get("role").and_then(|r| r.as_str()).unwrap_or("?"))
        .collect();
    assert_eq!(
        &roles[..3],
        ["tool", "tool", "user"],
        "整批 tool 结果必须连续，图片消息只能跟在其后（夹在中间会被上游 400 拒收）: {roles:?}"
    );
    assert_eq!(
        count_image_parts(&reqs[1]),
        1,
        "图片仍须作为多模态输入发出去，不能被丢弃"
    );

    // 库里行序与内存一致：图片行排在本批全部 tool 结果之后（重建顺序依赖它）
    let rows = state.db.list_messages(&sid).unwrap();
    let row_id = |what: &str, pred: &dyn Fn(&crate::db::Message) -> bool| {
        rows.iter()
            .find(|m| pred(m))
            .map(|m| m.id)
            .unwrap_or_else(|| panic!("库中找不到 {what}"))
    };
    let tool_a = row_id("call_a 的 tool 行", &|m: &crate::db::Message| {
        m.tool_call_id.as_deref() == Some("call_a")
    });
    let tool_b = row_id("call_b 的 tool 行", &|m: &crate::db::Message| {
        m.tool_call_id.as_deref() == Some("call_b")
    });
    let img = row_id("工具图片行", &|m: &crate::db::Message| {
        m.kind.as_deref() == Some(crate::db::TOOL_IMAGE_MESSAGE_KIND)
    });
    assert!(
        img > tool_a && img > tool_b,
        "图片行必须排在本批全部 tool 结果之后（tool_a={tool_a} tool_b={tool_b} img={img}）"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：与上下文长度**无关**的错误不得改动会话上下文，只如实报错。
///
/// 旧行为：`try_recover` 对任何终态错误都「强制压缩 → 失败则硬裁剪（**落库**，把历史行
/// 标记 superseded）→ 重试」。于是 API key 填错一次，就会在报错之前永久改掉这个会话的
/// 活动上下文，而重试拿到的还是同一个 401 —— 代价付了，收益为零。
#[tokio::test]
async fn 非溢出错误只报错不动上下文() {
    use crate::llm::LlmError;

    let (state, dir) = test_state("recover-auth-error");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let mut msg_ids = Vec::new();
    for (role, text) in [
        ("user", "第一轮问题"),
        ("assistant", "第一轮回答"),
        ("user", "第二轮问题"),
    ] {
        msg_ids.push(
            db.insert_message(
                &sid,
                NewMessage {
                    role,
                    content: Some(text),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id,
        );
    }
    let run = db
        .create_run(&sid, "认证失败时不该压缩上下文", None, None)
        .unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let cfg = mock_cfg(&sid, 1000);
    let mut messages = vec![
        mk_msg("system", "S"),
        mk_msg("user", "第一轮问题"),
        mk_msg("assistant", "第一轮回答"),
    ];
    let mut ids = vec![None, Some(msg_ids[0]), Some(msg_ids[1])];
    let mut budget = crate::agent::compaction::RecoveryBudget::default();

    let ok = try_recover(
        &state,
        &cfg,
        &sid,
        &mut messages,
        &mut ids,
        &[],
        &sink,
        &mut budget,
        &LlmError::Auth("401: bad key".into()),
    )
    .await;

    assert!(!ok, "认证失败不该进入重试（重试还是同一个 401）");
    assert!(
        !budget.compact_used && !budget.retry_used,
        "没做任何恢复动作，也就不该消耗任何一份配额"
    );
    assert_eq!(messages.len(), 3, "内存里的上下文必须一字未动");
    assert_eq!(ids.len(), 3, "messages 与 msg_ids 必须仍等长");
    assert_eq!(
        db.message_stats().unwrap().superseded,
        0,
        "库里一条历史都不许被标记为已取代"
    );
    // 但必须让用户看到失败原因，而不是静默终止
    let events = db.list_run_events(&run.id, 0).unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.payload.contains("认证失败") && e.payload.contains("\"error\"")),
        "要向前端发出可读的 error 事件，实际事件：{:?}",
        events.iter().map(|e| &e.payload).collect::<Vec<_>>()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 溢出错误仍必须走强制压缩（分档不能把该救的也一起关掉）。
/// 这里 `base_url` 为空 → 压缩调用必失败 → 降级为硬裁剪并落库，正是「确实在动手」的证据。
#[tokio::test]
async fn 溢出错误仍会尝试压缩后重试() {
    use crate::llm::LlmError;

    let (state, dir) = test_state("recover-overflow");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let first = db
        .insert_message(
            &sid,
            NewMessage {
                role: "user",
                content: Some("第一轮问题"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let run = db.create_run(&sid, "溢出时要压缩重试", None, None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let cfg = mock_cfg(&sid, 40);
    let long = "很长".repeat(60);
    let mut messages = vec![
        mk_msg("system", "S"),
        mk_msg("user", &long),
        mk_msg("user", &long),
    ];
    let mut ids = vec![None, Some(first), None];
    let mut budget = crate::agent::compaction::RecoveryBudget::default();

    let ok = try_recover(
        &state,
        &cfg,
        &sid,
        &mut messages,
        &mut ids,
        &[],
        &sink,
        &mut budget,
        &LlmError::Overflow("maximum context length".into()),
    )
    .await;

    assert!(ok, "溢出必须进入「压缩后重试」");
    assert!(budget.compact_used, "压缩那份配额被用掉");
    assert!(
        !budget.retry_used,
        "原样重试那份配额不得被溢出消耗（两档独立，见 RecoveryBudget）"
    );
    assert_eq!(
        messages.len(),
        ids.len(),
        "压缩/裁剪后 messages 与 msg_ids 必须仍等长"
    );
    // 本用例只钉「溢出这一档确实走了恢复分支」。压缩到底裁没裁动，由
    // `硬裁剪后消息与id对齐且检查点在序列中` 那个用例负责，不在此处重复断言。

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（本项目真实的功能退化）**：瞬时抖动不得吃掉「溢出压缩」那份配额。
///
/// 旧实现两档共用一份 `recovered_once`。后果实测可推：网关上抖一下（它确实会把上游
/// 报错包成 `HTTP 200 + 内嵌 api_error`，见 `llm` 模块的内嵌错误处理）先消耗掉那唯一
/// 一次机会；紧接着上下文真溢出时，`recovered_once` 已置位 → 直接以 error 终止任务，
/// **而它本可以压缩后继续**。反之（先溢出再抖动）同样退化。
///
/// 本用例按真实时序驱动三件事：① 先把「原样重试」那份用掉；② 再报溢出，必须仍被
/// 接受（不再直接终止）；③ 两份都用完后才终止。
///
/// 反向对照：把 `RecoveryBudget` 换回单个 bool（两档共用）→ 第 ② 步立即变红。
#[tokio::test]
async fn 瞬时抖动不消耗溢出压缩的配额() {
    use crate::llm::LlmError;

    let (state, dir) = test_state("recover-budget-independent");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let first = db
        .insert_message(
            &sid,
            NewMessage {
                role: "user",
                content: Some("第一轮问题"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let run = db.create_run(&sid, "配额独立", None, None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let cfg = mock_cfg(&sid, 40);
    let long = "很长".repeat(60);
    let mut messages = vec![
        mk_msg("system", "S"),
        mk_msg("user", &long),
        mk_msg("user", &long),
    ];
    let mut ids = vec![None, Some(first), None];
    let mut budget = crate::agent::compaction::RecoveryBudget::default();

    // ① 瞬时抖动（Server 5xx）→ 原样重试一次

    // 本用例三处调用逐字只差最后那个错误值（9 个实参、11 行样板）。
    // 收敛成一个宏（不用闭包：闭包返回借用的 future 会撞生命周期，实测过）。
    // 用意不在省行数——三处各写一份时，`try_recover` 签名改动漏改一处**不会编译失败**
    // （`&[]` 与 `&mut budget` 这类引用参数能互相顶替，类型仍然对得上）。
    macro_rules! recover {
        ($e:expr) => {
            try_recover(
                &state,
                &cfg,
                &sid,
                &mut messages,
                &mut ids,
                &[],
                &sink,
                &mut budget,
                $e,
            )
            .await
        };
    }

    let ok = recover!(&LlmError::Server {
        retry_after: None,
        detail: "上游 502".into()
    });
    assert!(ok, "瞬时故障应被接受（原样重试一次）");
    assert!(budget.retry_used, "原样重试那份被用掉");
    assert!(
        !budget.compact_used,
        "抖动不得消耗压缩配额——旧实现两档共用一份，这一步就会置位"
    );

    // ② 紧接着真溢出：**必须仍被接受**（旧实现在这里直接终止任务）
    let ok = recover!(&LlmError::Overflow("maximum context length".into()));
    assert!(
        ok,
        "抖动过后遇到溢出仍必须能压缩重试（旧实现：配额已被抖动吃掉，任务当场死）"
    );
    assert!(budget.compact_used, "现在压缩那份才被用掉");
    assert_eq!(
        messages.len(),
        ids.len(),
        "压缩后 messages 与 msg_ids 必须仍等长"
    );

    // ③ 两档都用完后再遇溢出 → 才终止（防止无限循环）
    let ok = recover!(&LlmError::Overflow("maximum context length".into()));
    assert!(!ok, "压缩配额已用完，不得再恢复（否则会无限循环）");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏（本项目曾真实判错）：`run_chat`(`mod.rs:32`) 与 `run_subagent`(`mod.rs:38`)
/// 只是 `allow_subagents` 取值不同的两个入口，二者都汇聚到 `run_dispatch → run_exec`，
/// 项目规则（`AGENTS.md` / `.coder/rules/*`）经 `{{project_context}}` 无条件注入 **system**，
/// 主 agent 与子代理都拿到（子代理用自己的类型指令做 system 全文，但项目上下文同样填入）。
#[tokio::test]
async fn 项目规则进入system且主代理与子代理都拿到() {
    let (state, dir) = test_state("agent-subagent-inherit");
    let cwd = dir.to_string_lossy().to_string();
    std::fs::write(dir.join("AGENTS.md"), "# 规则\n- 这条规则必须到达子代理。").unwrap();

    // allow_subagents=true → 主 agent；false → 子代理（见两个执行入口）
    let (main_sys, _) = build_system_prompt(
        &cwd,
        &state,
        true,
        &crate::run_mode::RunMode::Default,
        None,
        None,
    )
    .await;
    let (sub_sys, _) = build_system_prompt(
        &cwd,
        &state,
        false,
        &crate::run_mode::RunMode::Default,
        None,
        None,
    )
    .await;

    assert!(
        main_sys.contains("这条规则必须到达子代理。"),
        "主 agent 的 system 必须含项目规则: {main_sys}"
    );
    assert!(
        sub_sys.contains("这条规则必须到达子代理。"),
        "子代理的 system 同样必须含项目规则: {sub_sys}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 重试中必须让前端看得见：真 429 → 真 `spawn_run` → 事件流里出现 `retry`，任务最终成功。
///
/// 为什么必须走真链路：重试发生在 `chat_stream_with_retry` **内部**，而事件要靠
/// agent 传进去的回调发出去。只测回调本身等于测测试自己写的闭包；只有真 429 打进来、
/// 真 run 跑完，才能证明「用户会看到重试倒计时」这件事真的成立。
///
/// 反向对照：把 `stream_round` 的 `Some(&on_retry)` 改回 `None`（旧行为），
/// 本用例第一条断言即红。
#[tokio::test]
async fn 重试期间向前端发出retry事件并最终成功() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone)]
    struct Gate {
        hits: Arc<AtomicUsize>,
        /// 第二个请求先挂住，等测试读完事件再放行。
        ///
        /// 为何必须挂住：`finish_run` 在终态只留 summary（重型事件被裁剪），
        /// 而 `retry` 属于重型事件——直接 `await` 到任务结束再读，事件已经不在了。
        /// 这里把「重试已发出、任务未结束」做成确定性窗口。
        gate: Arc<tokio::sync::Semaphore>,
    }

    async fn handler(
        axum::extract::State(g): axum::extract::State<Gate>,
    ) -> axum::response::Response {
        let n = g.hits.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            // 首次 429，并带一个比阶梯首档更大的建议时长
            let mut r = (axum::http::StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response();
            r.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                axum::http::HeaderValue::from_static("7"),
            );
            return r;
        }
        let _ = g.gate.acquire().await;
        (
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            sse_text("重试之后成功"),
        )
            .into_response()
    }

    let (state, dir) = test_state("agent-retry-event");
    // 进程级 static：换成立即返回，不让这条用例真等 7s
    crate::llm::noop_retry_wait();
    let hits = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let app = axum::Router::new()
        .route("/v1/chat/completions", axum::routing::post(handler))
        .with_state(Gate {
            hits: hits.clone(),
            gate: gate.clone(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    crate::settings::save_models(
        &state.db,
        &[crate::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: "root".into(),
            model: "stub-model".into(),
            context_window: 0,
            max_tokens: 0,
            vision: false,
            ..crate::settings::ModelCfg::default()
        }],
        "stub",
    )
    .unwrap();

    let (sid, run_id) = session_with_run(&state, &dir, "重试事件");
    // 不能 await 到结束：`retry` 属于重型事件，`finish_run` 终态只留 summary，
    // 先挂住第二个请求把这些事件读到手，再放行。
    let task = spawn_run(state.clone(), run_id.clone(), true);

    let db = state.db.clone();
    let mut found = None;
    for _ in 0..300 {
        if let Ok(events) = db.list_run_events(&run_id, 0) {
            if let Some(e) = events
                .iter()
                .find(|e| e.payload.contains("\"type\":\"retry\""))
            {
                found = Some(e.clone());
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let payloads: Vec<String> = db
        .list_run_events(&run_id, 0)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.payload)
        .collect();
    let retry = found.unwrap_or_else(|| panic!("事件流里必须有 retry 事件：{payloads:?}"));
    let v: serde_json::Value = serde_json::from_str(&retry.payload).unwrap();
    assert_eq!(
        v["scope"], "llm",
        "层次必须是 llm（goal 轮间重试走 Goal DTO）"
    );
    assert_eq!(v["attempt"], 1, "第一次就抖成功，只能是第 1 次重试");
    assert_eq!(
        v["max_attempts"],
        crate::llm::MAX_RETRIES,
        "上限必须与阶梯表同源"
    );
    assert_eq!(
        v["delay_ms"], 7000,
        "上游 Retry-After=7s 大于首档 3s，界面上的倒计时必须是 7s"
    );
    // 绝对到期时刻：前端只用它判断「还在等吗」。缺了它，前端只能按
    // 「现在 + delay_ms」推算——而重放历史事件时那就是一个凭空的未来。
    let next_at = v["next_at"]
        .as_str()
        .unwrap_or_else(|| panic!("retry 事件必须带绝对到期时刻 next_at：{v}"));
    let secs = crate::clock::secs_since(next_at)
        .unwrap_or_else(|| panic!("next_at 必须是可解析的 RFC3339：{next_at}"));
    assert!(
        (-10..=0).contains(&secs),
        "next_at 应约等于 now+7s（实测 {secs}s，负数为未来）: {next_at}"
    );
    assert_eq!(v["kind"], "rate_limit", "前端按这个值选文案");
    assert!(
        v["message"].as_str().is_some_and(|m| m.contains("429")),
        "错误摘要要能说明是限流：{v}"
    );
    // 相位当场写成 retrying（侧栏与阶段条都靠它）
    assert_eq!(
        db.get_run(&run_id).unwrap().unwrap().phase.as_deref(),
        Some("retrying"),
        "重试等待期间相位必须是 retrying（否则界面停在上一阶段一动不动）"
    );

    // 放行第二个请求，等任务真的跑完
    gate.add_permits(1);
    task.await.unwrap();

    // 任务确实被救回来（不是「发了事件但还失败」）
    assert_eq!(
        db.get_run(&run_id).unwrap().unwrap().status,
        "done",
        "重试成功的那一轮必须是 done"
    );
    let said = db
        .list_messages(&sid)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .map(|m| m.content.clone().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        said.contains("重试之后成功"),
        "第二次请求的正文必须真的落库：{said}"
    );
    // 相位最终不应停在 retrying（首包/正文会把相位推进到别的值）
    assert_ne!(
        db.get_run(&run_id).unwrap().unwrap().phase.as_deref(),
        Some("retrying"),
        "重试成功后相位必须复位，否则界面一直显示「等待重试」"
    );

    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区目录被删除后出发的任务**执行期**必须只读：写类工具不再下发。
///
/// 这条覆盖的是「创建之后目录才被删」与「本次改动之前落库、又被重启恢复的旧 run」——
/// 那两类任务的 `runs.mode` 里什么都没写，唯一还能拦住它们的地方就是执行期的同一个判据。
/// 用 mock 分支（未配置 LLM）跑**真实** `spawn_run → run_exec`：mock 回复列出的工具清单与
/// 真实下发同源（`build_tool_defs`），所以「清单里没有 write_file」就等于「没下发写工具」。
#[tokio::test]
async fn 工作区目录被删除后任务执行期只读() {
    let (state, dir) = crate::test_support::state("agent-wsgone");
    let db = state.db.clone();
    let project = dir.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let sid = db.create_session(project.to_str().unwrap()).unwrap().id;

    // 直接用 db 建 run（绕过 `create_with_mode` 的创建期判定），
    // 制造「mode 什么都没写、但工作区已经不在了」这一真实形态。
    let run = db.create_run(&sid, "你好", None, None).unwrap();
    assert_eq!(run.mode, None);

    // 目录在：写文件类工具应当在清单里（对照组，证明这个断言不是恒真）
    spawn_run(state.clone(), run.id.clone(), true)
        .await
        .unwrap();
    let before = db
        .list_messages(&sid)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .map(|m| m.content.clone().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        before.contains("write_file") && before.contains("read_file"),
        "对照组：目录仍在时写文件工具必须可用: {before}"
    );

    // 目录被删 → 同一形态的任务再跑一次
    std::fs::remove_dir_all(&project).unwrap();
    let run2 = db.create_run(&sid, "你好", None, None).unwrap();
    spawn_run(state.clone(), run2.id.clone(), true)
        .await
        .unwrap();
    let after = db
        .list_messages(&sid)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .map(|m| m.content.clone().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    // 取最后一次 assistant 回复（mock 清单只出现在它里面）
    let last = after.rsplit("[mock 模式]").next().unwrap_or("");
    assert!(
        last.contains("read_file") && last.contains("list_dir"),
        "只读模式仍应保留读类工具: {last}"
    );
    for blocked in ["write_file", "edit_file", "run_command"] {
        assert!(
            !last.contains(blocked),
            "工作区目录不存在时必须剔除写类工具 {blocked}: {last}"
        );
    }
    // 执行期判定**不回写** run.mode：那一列记的是「创建时请求了什么」，
    // 把它当唯一真相来读的调用方必须自己再过一次 `RunMode::effective`。
    assert_eq!(
        db.get_run(&run2.id).unwrap().unwrap().mode,
        None,
        "执行期闸门不得悄悄改写 runs.mode"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区目录不存在时，提示词必须同时给出「只读」与**为什么**。
///
/// 只读模式的既有说明只讲「不许写」：模型会把它当成用户设的偏好，于是换个工具继续试，
/// 或猜「是不是权限不够」。缺了原因段，本轮的每一次工具失败都要靠模型自己去归因。
#[tokio::test]
async fn 工作区不存在时提示词给出原因() {
    let (state, dir) = crate::test_support::state("agent-wsgone-prompt");
    let project = dir.join("gone");
    std::fs::create_dir_all(&project).unwrap();
    let cwd = project.to_string_lossy().to_string();

    // 目录仍在：整段缺席（不能凭空描述一个不存在的状况）
    let (_, ctx_before) = build_system_prompt(
        &cwd,
        &state,
        false,
        &crate::run_mode::RunMode::Default,
        None,
        None,
    )
    .await;
    assert!(
        !ctx_before.contains("## 工作区\n"),
        "目录正常时不得出现「工作区不存在」段: {ctx_before}"
    );

    // 目录被删：出现原因段，且与只读说明同时在场
    std::fs::remove_dir_all(&project).unwrap();
    let mode = crate::run_mode::RunMode::Default.effective(&cwd);
    assert!(mode.readonly(), "前提：该工作区已不可用");
    let (sys_after, ctx_after) = build_system_prompt(&cwd, &state, false, &mode, None, None).await;
    let section = ctx_after
        .split("## 工作区\n")
        .nth(1)
        .expect("目录不存在时必须给出「工作区」段")
        .split("\n\n##")
        .next()
        .unwrap_or("")
        .to_string();
    assert!(section.contains("不存在"), "要说清物理事实: {section}");
    assert!(
        section.contains("只读"),
        "要点明本次任务已被强制只读: {section}"
    );
    assert!(
        section.contains("重新指定工作区"),
        "要给出人的下一步（选目录 / 恢复目录），否则模型只会提议重试: {section}"
    );
    // 该段属上下文，不进 system（system 要逐字节稳定、可复用前缀缓存）
    assert!(!sys_after.contains("## 工作区"), "原因段不得进 system");
    // 路径按仓内约定用正斜杠展示（与「运行环境」段一致）
    assert!(
        !section.contains('\\'),
        "段内路径必须归一为正斜杠: {section}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：模式白名单在**执行期**也拦得住幻觉出的调用。
///
/// 为什么必须单独测这一处：MCP 的分发是按模型请求里的**原始全名**精确路由的
/// （`mcp.call_by_full_name`），而下发侧过滤只保证「模型视野里没有它」——模型仍可能
/// 凭记忆/猜测造出一个 `mcp__*` 名。此时若执行期不拦，调用会直接打到外部 server，白名单
/// 形同不存在。护栏判据是**工具结果文案**：被模式拦下与「本机没有该 server」是两种不同的
/// 结果（后者会说路由失败/未知工具），只有前者才是我们要的证据。
///
/// 这是原「MCP 静态白名单」用例的接替者：那条轴（`.coder/tools.json` 的 `mcp.static`）
/// 已随项目级工具开关删除，但「执行期必须拦」这个保证不能跟着消失——现在它由模式 roster 承担。
#[tokio::test]
async fn 模式白名单在执行期拦住名单外的调用() {
    let (state, dir) = test_state("mode-mcp-e2e");
    // 自建模式：白名单里只放一个**名字不同**的 MCP 工具，不含被测的那个。
    let mf = dir
        .join(crate::modes::MODES_DIR)
        .join("mcp-窄")
        .join(crate::modes::MODE_FILE);
    std::fs::create_dir_all(mf.parent().unwrap()).unwrap();
    std::fs::write(
        &mf,
        "---\ndescription: MCP 窄名单\ntools: [read_file, mcp__allowed__ok]\n---\n正文\n",
    )
    .unwrap();

    let stub = stub_llm(vec![
        sse_tool_call("mcp__blocked__do_thing", serde_json::json!({"x": 1})),
        sse_finish_task(None, "该工具不在本模式白名单内，已如实说明"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_mode_run(&state, &dir, "调一下那个 MCP 工具", "mcp-窄");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    // ① 下发集合里不得出现它（本机也没有这两个 server，因此这里断言的是「不存在」；
    //    真正的 roster 过滤已在 tool_catalog 单测里用合成 defs 覆盖）
    let names = tool_names_of(&stub.requests()[0].clone());
    assert!(
        !names.iter().any(|n| n == "mcp__blocked__do_thing"),
        "白名单外的 MCP 工具不得下发: {names:?}"
    );

    // ② 执行期**确实拒了**它（内容判据），而不要求特定文案：
    //    模型幻觉出的名字不在 roster 里 → 装配期就被剔出下发集合；执行期再问一次
    //    `Pipeline::check`，而模式 roster 是**绝对白名单**，名单外一律拒。
    //    这条与「server 没连上」的结果不同：后者会真的去发一个 MCP 请求。本机没有这两个
    //    server，因此「没有真的打到外部 server」与「结果里没有 MCP 调用痕迹」就是可靠证据。
    let msgs = state.db.list_messages(&sid).unwrap();
    let rejected = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_name.as_deref() == Some("mcp__blocked__do_thing"))
        .expect("被拒绝的调用仍要有 tool 结果，保持 calls↔results 配对");
    let body = rejected.tool_result.clone().unwrap_or_default();
    let refused =
        body.contains("不允许调用") || body.contains("不许调用") || body.contains("未知工具");
    assert!(
        refused,
        "名单外的 MCP 工具必须被拒（无论由模式抵下还是因 server 不存在而未路由）: {body}"
    );
    // 关键：**没有真的派发到外部**——被拒绝的结果不得是调用成功
    assert!(
        !body.contains("\"ok\": true") && !body.contains("\"ok\":true"),
        "被拒的 MCP 调用不得返回成功: {body}"
    );

    // ③ 任务照常收尾
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 新模式模型：**system = 该模式的完整提示词**；已移除的四段不再出现。
///
/// 覆盖本轮验收点：system 里能看到模式差异；MCP 状态 / 工具插件 / 子代理协作 / 工作区记忆
/// 四段不再注入；两个占位符已替换。
#[tokio::test]
async fn 模式提示词进入system且旧四段已移除() {
    let (state, dir) = crate::test_support::state("agent-mode-system");
    let cwd = dir.to_string_lossy().to_string();

    let default_mode = crate::run_mode::RunMode::Default;
    let (sys_default, ctx_default) =
        build_system_prompt(&cwd, &state, true, &default_mode, None, None).await;
    let minimal = crate::run_mode::RunMode::parse_requested(&cwd, Some("minimal")).unwrap();
    let (sys_minimal, _) = build_system_prompt(&cwd, &state, true, &minimal, None, None).await;

    // 模式 = system 全文：不同模式的 system 必须不同
    assert_ne!(sys_default, sys_minimal, "不同模式的 system 必须不同");
    assert!(
        sys_minimal.contains("极简模式"),
        "极简模式的提示词必须在 system 里: {sys_minimal}"
    );

    // 已移除的四段：任何模式下都不得出现
    for sys in [&sys_default, &sys_minimal] {
        for gone in [
            "## 子代理协作",
            "## MCP 连接状态",
            "## 工具插件",
            "## 工作区记忆",
        ] {
            assert!(!sys.contains(gone), "该段应已移除: {gone}\n{sys}");
        }
    }
    // 占位符已替换：正向断言替换后的内容在场。
    // **不能**反向断言「不含 {{env}} 字面量」——内置规则（工程事实）会**文档性**地
    // 提到占位符语法本身，那是给模式作者的说明，不是未替换残留。
    assert!(sys_default.contains("工作目录："), "env 占位符须已替换");
    assert!(
        sys_default.contains("## 内置规则"),
        "project_context 占位符须已替换（内置规则应已注入）"
    );

    // 上下文段不再含运行模式 / 项目规则（它们已进 system）
    assert!(!ctx_default.contains("## 运行模式"));
    assert!(!ctx_default.contains("## 项目规则"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 系统提示词必须写明**本轮用的模型是谁、能不能读图**：模型对自己的能力只能靠这两行，
/// 猜错的两个方向都真实发生过（明明能读图却声称「我看不了」→ 绕命令行；读不了图却描述画面）。
///
/// 断言读的是**发给上游的请求体**（不是渲染函数的返回值）：这条链上任一环断开
/// （`load_llm_config` 没带出事实 / `render_template` 没透传 / 调用点传了 `None`）都会在这里红。
/// 反向对照：让 `env_text` 忽略传入的模型事实 → 本用例红。
#[tokio::test]
async fn 系统提示词写明模型身份与图片能力() {
    for (vision, needle, tag) in [(true, "支持", "vision-on"), (false, "不支持", "vision-off")]
    {
        let (state, dir) = test_state(&format!("model-identity-{tag}"));
        let stub = stub_llm(vec![sse_finish_task(None, "好")]).await;
        point_at_stub_vision(&state, &stub, vision);
        let (_sid, run_id) = session_with_run(&state, &dir, "看看这张图");
        spawn_run(state.clone(), run_id, true).await.unwrap();

        let system = stub.contents_of(0, "system");
        assert!(
            system.contains("- 模型：stub（上游模型 ID：stub-model；"),
            "system 必须写明配置名与上游模型 ID（{tag}）: {system}"
        );
        assert!(
            system.contains(&format!("- 图片输入：{needle}")),
            "system 必须写明图片能力（{tag}）: {system}"
        );
        assert!(
            system.contains("read_file"),
            "能力描述要落到真正受影响的工具上（{tag}）: {system}"
        );
        // 声明 == 实际：自述里的模型 id 就是这次请求用的那个（同一次解析得出，不允许分叉）
        assert_eq!(
            stub.requests()[0]["model"],
            "stub-model",
            "请求体里的模型必须与自述一致（{tag}）"
        );

        stub.server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 自定义模式**只写角色定义**（不写两个占位符）时，环境与项目上下文由宿主补在正文之后。
///
/// 这条守的是**装配链**（`build_system_text` → `prompt_render::fill`）：`prompt_render.rs` 的单测
/// 只证替换函数本身，证不到模式定义真的经它下发。反向对照：把 `fill` 里的兜底去掉即红。
#[test]
fn 自定义模式只写角色定义时两段由宿主补齐() {
    let (_state, dir) = test_state("mode-role-only");
    let cwd = dir.to_string_lossy().to_string();
    let mf = dir
        .join(crate::modes::MODES_DIR)
        .join("role-only")
        .join(crate::modes::MODE_FILE);
    std::fs::create_dir_all(mf.parent().unwrap()).unwrap();
    std::fs::write(
        &mf,
        "---\ndescription: 只写角色定义\n---\n\
         你是复核员。\n\n# 模式专属规则\n- 只读。\n",
    )
    .unwrap();

    let mode = crate::run_mode::RunMode::parse_requested(&cwd, Some("role-only")).unwrap();
    // 模型事实随「宿主补齐的环境段」一起送达——它不属于任何单个模式，自定义模式也拿得到。
    let identity = crate::settings::ModelIdentity {
        name: "自述模型".into(),
        upstream: "upstream-id".into(),
        vision: true,
    };
    let sys = build_system_text(&cwd, &mode, Some(&identity));
    assert!(
        sys.contains("- 模型：自述模型（上游模型 ID：upstream-id；"),
        "模型事实必须随补齐的环境段一起送达（它对所有模式一致生效）: {sys}"
    );
    assert!(sys.contains("- 图片输入：支持"), "{sys}");

    let sys_no_model = build_system_text(&cwd, &mode, None);
    assert!(
        !sys_no_model.contains("- 模型："),
        "不给事实时不得凭空写出模型行: {sys_no_model}"
    );

    let role = sys.find("你是复核员").expect("角色定义必须在 system 里");
    let env_at = sys.find("- 工作目录：").expect("环境段须由宿主补上");
    let ctx_at = sys.find("## 内置规则").expect("项目上下文须由宿主补上");
    assert!(
        role < env_at && env_at < ctx_at,
        "顺序须为「指令 → 环境 → 项目上下文」: {sys}"
    );
    assert!(
        !sys.contains("<instructions>") && !sys.contains("</instructions>"),
        "宿主不得再补任何包裹标签: {sys}"
    );
    let model_at = sys.find("- 模型：").expect("模型事实须在环境段里");
    assert!(
        env_at < model_at && model_at < ctx_at,
        "模型事实属于环境段，须落在「环境段 → 项目上下文」之间: {sys}"
    );
    assert_eq!(
        sys.matches("- 工作目录：").count(),
        1,
        "环境段不得重复: {sys}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端：`ask_user_question` 必须**真的阻塞**，并把用户的回答作为工具结果交给模型。
///
/// 覆盖本功能的全部价值所在（链路任一环断开都表现为「提问没人能答」或「答了模型看不到」）：
///   假 LLM 发出提问工具调用 → 事件流里出现带 `run_id` 的工具块（前端据此渲染卡片并提交）
///   → 回答投递唤醒挂起的工具调用 → 工具返回 → 答案进入**下一次**请求的 tool 消息。
///
/// 断言顺序刻意如此：先在「提问已挂起、尚未作答」的窗口里查事件日志（run 终态时重型事件
/// 会被回收，那时就查不到了），再投递回答，最后看模型是否真的收到了答案。
#[tokio::test]
async fn 提问工具阻塞等待回答并把回答交给模型() {
    let (state, dir) = test_state("ask-e2e");
    enable_all_tools(&dir);
    let stub = stub_llm(ask_script("已按用户选择的 Bearer 实现")).await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "帮我定一个鉴权方式");

    let running = spawn_run(state.clone(), run_id.clone(), true);

    // ── 窗口一：提问已挂起、用户尚未作答 ────────────────────────────────
    // 工具进入等待的唯一可靠信号是注册表里出现挂起项（比 sleep 猜时间稳）。
    let reg = std::sync::Arc::clone(state.tools.ask_registry());
    for _ in 0..300 {
        if reg.stats().pending == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(reg.stats().pending, 1, "工具必须真的挂起等待用户作答");
    // 工具块必须带 `run_id`：前端在运行期只渲染 blocks，卡片全靠它去 POST 回答。
    let events: Vec<serde_json::Value> = state
        .db
        .list_run_events(&run_id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| serde_json::from_str(&e.payload).ok())
        .collect();
    let tool_block = events
        .iter()
        .find(|e| {
            e["type"] == "block_start"
                && e["block_type"] == "tool"
                && e["data"]["call_id"] == "call_ask"
        })
        .expect("应有工具块事件（前端据此渲染提问卡）");
    assert_eq!(
        tool_block["data"]["run_id"], run_id,
        "工具块必须带 run_id，否则卡片无法提交: {tool_block}"
    );
    assert_eq!(
        tool_block["data"]["args"]["questions"][0]["header"], "鉴权",
        "问题必须原样下发到前端: {tool_block}"
    );
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "tool_start" && e["tool"] == "ask_user_question"),
        "应有 tool_start 事件"
    );
    // 挂起期间不得有第二次请求：这正是「阻塞」的含义（旧行为是模型自问自答往下做）
    assert_eq!(stub.requests().len(), 1, "工具挂起期间不得继续请求模型");

    // ── 窗口二：用户作答 ──────────────────────────────────────────────
    reg.submit(
        "call_ask",
        &run_id,
        &crate::ask::Submission {
            answers: vec![crate::ask::AnswerReq {
                question_index: 0,
                selected: vec!["Bearer".into()],
                custom: String::new(),
            }],
            ..Default::default()
        },
    )
    .expect("回答必须被投递给挂起的提问");

    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("作答后任务必须继续跑完")
        .expect("任务不应 panic");

    assert_eq!(
        state.db.get_run(&run_id).unwrap().unwrap().status,
        "done",
        "任务应以正常终态结束"
    );
    // 答案必须以**工具结果**落到消息里（刷新 / 重开会话后模型仍看得到）
    let msgs = state.db.list_messages(&sid).unwrap();
    let tool_msg = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_ask"))
        .expect("应有 ask_user_question 的工具结果");
    let body = tool_msg.tool_result.clone().unwrap_or_default();
    // 工具结果本身是 JSON（`{ok, output, duration_ms}`），问答对在 `output` 里。
    let result: serde_json::Value = serde_json::from_str(&body).expect("工具结果应是 JSON");
    assert_eq!(result["ok"], serde_json::json!(true), "提问应成功: {body}");
    let out = result["output"].as_str().unwrap_or_default().to_string();
    assert!(
        out.contains("\"用哪种鉴权？\" = \"Bearer\""),
        "工具结果必须回填问答对: {out}"
    );
    // 且真的进了下一次 LLM 请求（模型据此决策，而不是只落到库里）
    assert!(
        stub.contents_of(1, "tool").contains("Bearer"),
        "答案必须进入下一轮请求: {}",
        stub.contents_of(1, "tool")
    );
    // 挂起项已释放（7x24 有界性的直接观测点）
    assert_eq!(reg.stats().pending, 0, "提问结束后不得残留挂起项");
    assert_eq!(reg.stats().answered_total, 1);
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端：子代理拿不到交互通道，调用 `ask_user_question` 必须**立刻**如实拒绝，
/// 而不是挂到超时（那会把子代理和父任务一起拖住 30 分钟）。
#[tokio::test]
async fn 子代理调用提问工具被明确拒绝而不是挂到超时() {
    let (state, dir) = test_state("ask-subagent-e2e");
    enable_all_tools(&dir);
    let stub = stub_llm(ask_script("子代理已按自己的判断继续")).await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "子代理里问一句");

    // allow_subagents = false 就是子代理路径（`run_subagent`）
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        spawn_run(state.clone(), run_id.clone(), false),
    )
    .await
    .expect("不得挂住：无交互界面时必须立刻返回")
    .expect("任务不应 panic");

    assert_eq!(state.tools.ask_registry().stats().pending, 0);
    let msgs = state.db.list_messages(&sid).unwrap();
    let tool_msg = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_ask"))
        .expect("应有工具结果（拒绝也必须是可读的结果，保持 calls↔results 配对）");
    let body = tool_msg.tool_result.clone().unwrap_or_default();
    assert!(body.contains("没有交互界面"), "必须如实说明原因: {body}");
    assert!(body.contains("交付说明"), "必须给出替代做法: {body}");
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 端到端：真实 `run_chat` + 假上游，验证「输出不完整」被补救
// ---------------------------------------------------------------------------
//
// 这两条对应用户报的两类故障，钉的是**任务最终交付了什么**而不是某个内部函数：
// 假上游在 SSE 上做手脚（断开 / 只给思考），真跑 `spawn_run` 走完整链路。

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

/// 断流之后模型接着写完：**交付物是拼接后的完整正文**，且半截内容不重复。
///
/// 为何必须拼：前端在流式阶段已经逐 token 显示了前半段，`done` 事件的权威全文
/// 若只有后半段，界面上就会出现「前半段 + 后半段」而 DB 只存后半段——
/// 刷新后正文从中间开始，这正是「输出一半截断」的一种变体。
#[tokio::test]
async fn 流式断流后自动续写且交付拼接全文() {
    let (state, dir) = test_state("stream-break-continue");
    let stub = stub_llm(vec![
        sse_broken("第一段正文。"),
        sse_done("第二段正文。"),
        // 追问「未 finish」之后模型直接结束
        sse_finish_task(None, "第一段正文。第二段正文。"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "写一段话");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let reqs = stub.requests().len();
    assert!(
        reqs >= 2,
        "断流后必须自动再发一次请求（旧行为：补一个 Done 就当模型说完了）: {reqs}"
    );
    // 第二次请求必须带上「继续写」的提示，且上下文里有第一段（模型才知道从哪续）
    assert!(
        stub.contents_of(1, "user").contains("接着往下写")
            || stub.contents_of(1, "user").contains("续写"),
        "续写提示必须发给模型: {:?}",
        stub.contents_of(1, "user")
    );
    assert!(
        stub.contents_of(1, "assistant").contains("第一段正文。"),
        "半截正文必须留在上下文里（否则模型不知道从哪接）: {:?}",
        stub.contents_of(1, "assistant")
    );

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "续写成功后任务应当完成: {after:?}");
    // 交付物必须是**拼接后的完整正文**（半截 + 续写），不是只有后半段
    let plain: Vec<String> = state
        .db
        .list_messages(&after.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
        .filter_map(|m| m.content.clone())
        .collect();
    assert!(
        plain.iter().any(|c| c == "第一段正文。第二段正文。"),
        "交付物必须是拼接后的完整正文: {plain:?}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **只输出思考、没有正文**：必须自动追问要点正文，最终交付正文而不是空手收尾。
///
/// 旧行为把它当「空轮」，追问文案是「你没有输出任何内容」——与模型看到的事实不符
/// （它写了一整段思考），于是往往再想一遍还是不写正文；追问用尽后任务甚至记 error。
#[tokio::test]
async fn 只输出思考时追问正文并交付() {
    let (state, dir) = test_state("reasoning-only");
    let stub = stub_llm(vec![
        sse_reasoning_only("让我先想想……"),
        sse_finish_task(Some("正文来了。"), "正文来了。"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "回答一个问题");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    assert!(
        stub.requests().len() >= 2,
        "只有思考时必须自动追问正文（旧行为：当成空轮或直接收尾）"
    );
    let second = stub.contents_of(1, "user");
    assert!(
        second.contains("没有任何正文") || second.contains("直接给出正文"),
        "追问必须明确要正文，而不是笼统说「你没输出任何内容」: {second:?}"
    );

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "{after:?}");
    // 断言口径：带 `finish_task` 的收尾轮把正文与 tool_calls 写在同一行 assistant 上，
    // 因此不能只看「无 tool_calls 的 assistant 行」（那会把正文本身筛掉）。
    let delivered: Vec<String> = state
        .db
        .list_messages(&after.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .filter_map(|m| m.content.clone())
        .collect();
    assert!(
        delivered.iter().any(|c| c == "正文来了。"),
        "最终必须交付正文: {delivered:?}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 追问上限：上游一直只给思考时必须**有界收尾**（记 error、给出原因），不得无声打转。
///
/// 反向对照：把 `MAX_CONTINUES` 的判据去掉（改成无条件 continue）→ 本用例会挂住。
#[tokio::test]
async fn 持续只有思考时有界收尾() {
    let (state, dir) = test_state("reasoning-only-bounded");
    // 永远只回思考（脚本耗尽后 stub 回一条兜底正文，但我们提前断言终态）
    let script: Vec<String> = (0..8).map(|_| sse_reasoning_only("又想了想……")).collect();
    let stub = stub_llm(script).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "一个问题");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(
        after.status, "error",
        "追问用尽后必须以可解释的失败收尾，而不是无声停住: {after:?}"
    );
    assert!(
        after.error.as_deref().is_some_and(|e| e.contains("思考")),
        "失败原因要写明「只输出了思考」: {:?}",
        after.error
    );
    let reqs = stub.requests().len();
    assert!(
        reqs <= MAX_CONTINUES as usize + 3,
        "追问次数必须有界（含初次与 finish 追问）: {reqs} 次请求"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 断流发生在**建立阶段之后、首包之前**（什么都没收到）时：重发本轮流，零代价。
///
/// 与「已收到部分」分开的意义：那种情形重发会双写正文，这种不会——
/// 若两者混为一谈，要么丢内容（都续写，模型看到空上下文），要么双写。
#[tokio::test]
async fn 断流且无输出时重发本轮() {
    let (state, dir) = test_state("stream-break-empty");
    // 一条 data 行都不给结束信号（相当于首包后立刻断）——用空 SSE 体模拟
    let stub = stub_llm(vec![String::new(), sse_finish_task(Some("好了"), "好了")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "做件事");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(
        after.status, "done",
        "空断流后重发应当继续走完任务: {after:?}"
    );
    assert!(
        stub.requests().len() >= 2,
        "空断流必须重发本轮流（旧行为：补 Done → 空轮 → 空转）"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

// ─── 手动压缩上下文（manual_compaction）───────────────────────────────────

// ─── 手动压缩上下文（manual_compaction）───────────────────────────────────
//
// 为什么必须有：这条路径**直接改写会话历史**（把早期行标记 superseded、插入摘要行），
// 而且是用户主动按下的动作。它此前一条测试都没有，而它的三条边界——有任务在跑时必须
// 拒绝、压不动时不许假装成功、摘要失败时不许改库——任何一条被改坏，代价都是**用户丢历史**。
//
// 用真实 stub LLM 走完整链路（`compact_with_llm` → `commit_compaction` → DB），
// 而不是只单测 `rebuild_visible`：只测纯函数的话，「位置区间翻译成 DB 行 id 时翻错了」
// 这一类（把 system 行算进 shadowed、或把区间当成 id 列表）根本测不到。
//
// 数字是算过的：`context::est_tokens` = (字符数 + 4) / 2，`keep_recent_tokens` 默认
// 20000 且从尾部回退累积。一轮 = user + assistant 各一条（都独立成组）。
// 12 轮 × 每条 4000 字 ⇒ 每条 ~2002 tokens ⇒ body ~48k tokens，
// 从尾部最多保留 ~9 条（9×2002=18018，第 10 条会到 20020 > 20000 而停），
// 于是**必然**有 ~15 条前缀可丢 —— 压得动。反之 1 轮 40 字全被保留 ⇒ 压不动。

/// 手动压缩用的模型配置：指向 stub，但 `context_window` 由调用方指定。
///
/// 为什么不复用现成的 `point_at_stub`：它把窗口写死为 0（= 永不自动触发），而这里要
/// 验证 `preview` 的 `auto_threshold_reached` 真/假两种取值，必须能把窗口调大调小。
/// 两处共用一份就会有一处测不到。
fn point_at_stub_window(state: &SharedState, stub: &StubLlm, window: u64) {
    crate::settings::save_models(
        &state.db,
        &[crate::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "stub-model".into(),
            context_window: window,
            max_tokens: 0,
            vision: false,
            ..crate::settings::ModelCfg::default()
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
                .insert_message(&session.id, crate::db::NewMessage::user(&body))
                .unwrap()
                .id,
        );
        let reply = format!("第{i}轮助手回答：{pad2}");
        ids.push(
            state
                .db
                .insert_message(
                    &session.id,
                    crate::db::NewMessage {
                        role: "assistant",
                        content: Some(&reply),
                        ..crate::db::NewMessage::default()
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

#[tokio::test]
async fn 手动压缩真的落库_可见历史变短而原文仍在库里() {
    let (state, dir, stub, sid, ids) = compactable_session("mc-real").await;

    let out = crate::agent::manual_compact(&state, &sid).await.unwrap();
    assert!(out.compacted, "压得动时必须真的压缩: {out:?}");
    assert!(out.dropped_count > 0);
    assert!(
        out.tokens_after < out.tokens_before,
        "压缩后必须更小: {:?}",
        (out.tokens_before, out.tokens_after)
    );
    assert_eq!(out.reason, None, "压成了就不该带原因");
    let summary_id = out.summary_id.expect("必须返回新摘要行 id");

    // ① 库里确实多了一条 role="summary"，且信封形状与自动路径一致
    let all = state.db.list_messages(&sid).unwrap();
    let summary = all
        .iter()
        .find(|m| m.id == summary_id)
        .expect("摘要行必须落库");
    assert_eq!(summary.role, "summary");
    let env: serde_json::Value = serde_json::from_str(summary.content.as_deref().unwrap()).unwrap();
    assert_eq!(env["summary"], "已折叠早期对话：目标是修前端。");
    assert!(env["checkpoint"]
        .as_str()
        .unwrap()
        .contains("已折叠早期对话"));
    assert_eq!(
        env["dropped_count"].as_u64().unwrap(),
        out.dropped_count as u64
    );

    // ② **替换语义**：被取代的行不删，只打标记；可见集合因此变短
    let visible = state.db.load_history(&sid).unwrap();
    assert!(
        visible.len() < all.len(),
        "可见历史必须变短（可见 {} / 全量 {}）",
        visible.len(),
        all.len()
    );
    let superseded: Vec<i64> = all
        .iter()
        .filter(|m| m.superseded_by == Some(summary_id))
        .map(|m| m.id)
        .collect();
    assert_eq!(
        superseded.len(),
        out.dropped_count,
        "被标记的行数必须等于 dropped_count"
    );
    // 关键防呆：被打标记的**必须全是原来的消息行**——把 system / 摘要行自己算进去，
    // 或区间平移一格，都是只有落库后才看得见、且后果是「历史凭空消失」的错。
    for id in &superseded {
        assert!(
            ids.contains(id),
            "被取代的必须是原有消息行，got {id}（区间翻译错位了）"
        );
        assert!(all.iter().any(|m| m.id == *id), "被取代的行不得物理删除");
    }
    // **必须是 body 的最早 N 条**（`keep_recent_groups` 永远从尾部保留、丢的是前缀）。
    // 只断言「条数相等 + 都是原来的行」挡不住整体平移一格：那样条数不变、
    // 每一行也都真实存在，但被折叠的是「最近一段的开头」而留下「最老的一条」——
    // 用户看到的上下文顺序直接错乱，而上面的两条断言全部照过（反向对照实测踩过）。
    assert_eq!(
        superseded,
        ids[..out.dropped_count],
        "被取代的必须是会话最早的 dropped_count 行"
    );

    // ③ 摘要行的表层位置落在被取代区间**之前**（否则 UI 把检查点甩到整段对话末尾）
    let seq = |id: i64| {
        all.iter()
            .find(|m| m.id == id)
            .and_then(|m| m.surface_seq)
            .unwrap_or(id as f64)
    };
    assert!(
        seq(summary_id) < seq(superseded[0]),
        "检查点必须排在它取代的那段历史之前: {} !< {}",
        seq(summary_id),
        seq(superseded[0])
    );

    // ④ 审计表写了一条
    let recs = state.db.list_compactions(&sid).unwrap();
    assert_eq!(recs.len(), 1, "一次压缩应有一条审计记录");
    assert_eq!(recs[0].summary_message_id, Some(summary_id));
    assert_eq!(recs[0].dropped_count, out.dropped_count as i64);

    // ⑤ 只发了一次 LLM 调用（摘要）——没有顺手跑一轮 agent、没有改任何文件
    assert_eq!(stub.requests().len(), 1, "手动压缩不得触发对话轮");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 有任务在跑时拒绝压缩且一条都不改库() {
    let (state, dir, stub, sid, _) = compactable_session("mc-active").await;
    // 只在库里造 pending run：判据是 DB 而非内存注册表（LAN 上别的设备提交也算）
    state
        .db
        .create_run(&sid, "正在跑的任务", None, None)
        .unwrap();

    let before = state.db.list_messages(&sid).unwrap();
    let err = crate::agent::manual_compact(&state, &sid)
        .await
        .expect_err("有活跃任务时必须拒绝");
    assert!(
        err.to_string().contains("任务正在执行"),
        "拒绝理由要能直接给用户看: {err}"
    );

    // 三件都没发生：没请求摘要、没插摘要行、没打取代标记
    assert!(
        stub.requests().is_empty(),
        "拒绝必须发生在调用摘要之前（否则白烧一次 token 还多等一次往返）"
    );
    let after = state.db.list_messages(&sid).unwrap();
    assert_eq!(after.len(), before.len(), "库里一条都不许多");
    assert_eq!(state.db.list_compactions(&sid).unwrap().len(), 0);
    assert!(
        !after.iter().any(|m| m.role == "summary"),
        "拒绝后不得留下摘要行"
    );
    assert!(
        !after.iter().any(|m| m.superseded_by.is_some()),
        "拒绝后不得有任何行被标记取代——那会让历史在下次重建时凭空消失"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 摘要不缩小时报错且历史完好() {
    let (state, dir) = test_state("mc-llm-fail");
    let cwd = dir.to_string_lossy().into_owned();
    // 被替换区域约 15 × 2002 ≈ 30k tokens；摘要故意给到 ~40k（模型跑偏/膨胀输出）。
    // `compact` 的缩小校验必须拒收——否则上下文越压越大，而用户以为压好了。
    let fat = format!("摘要跑偏：{}", "肥".repeat(82_000));
    let stub = stub_llm(vec![sse_text(&fat)]).await;
    point_at_stub_window(&state, &stub, 100_000);
    let (sid, _) = session_with_long_history(&state, &cwd, 12, 4000);

    let before = state.db.list_messages(&sid).unwrap();
    let err = crate::agent::manual_compact(&state, &sid)
        .await
        .expect_err("摘要不缩小时必须报错而不是硬塞");
    assert!(
        err.to_string().contains("摘要"),
        "原因要指向摘要环节: {err}"
    );

    let after = state.db.list_messages(&sid).unwrap();
    assert_eq!(
        after.len(),
        before.len(),
        "摘要失败不得改库（一条都不许多）"
    );
    assert!(
        !after.iter().any(|m| m.superseded_by.is_some()),
        "半途而废的压缩（历史已标记、摘要没写进去）等于直接丢历史"
    );
    assert_eq!(state.db.list_compactions(&sid).unwrap().len(), 0);

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 压不动时如实返回未压缩且不烧摘要调用() {
    let (state, dir) = test_state("mc-skip");
    let cwd = dir.to_string_lossy().into_owned();
    let stub = stub_llm(vec![sse_text("不该被用到")]).await;
    point_at_stub_window(&state, &stub, 100_000);
    // 单轮小内容：最近一组无条件保留 ⇒ 没有可丢的前缀
    let (sid, _) = session_with_long_history(&state, &cwd, 1, 40);

    let out = crate::agent::manual_compact(&state, &sid).await.unwrap();
    assert!(!out.compacted, "压不动时必须是 false，不许静默成功");
    assert!(
        out.reason.is_some(),
        "必须给出人话原因，否则用户会反复按一个看起来毫无反应的按钮"
    );
    assert_eq!(out.dropped_count, 0);
    assert_eq!(out.summary_id, None);
    assert_eq!(
        out.tokens_before, out.tokens_after,
        "没压成就不能报出一个更小的数字"
    );
    // 关键：`dropped_groups` 为空时 `compact` 根本不调 summarize ⇒ 一次请求都没发
    assert!(
        stub.requests().is_empty(),
        "压不动时不该白烧一次摘要调用（它同步阻塞用户点击）"
    );
    assert_eq!(state.db.list_compactions(&sid).unwrap().len(), 0);
    assert_eq!(state.db.list_messages(&sid).unwrap().len(), 2);

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 空会话压缩返回未压缩且不向库里注入任何东西() {
    let (state, dir) = test_state("mc-empty");
    let cwd = dir.to_string_lossy().into_owned();
    let stub = stub_llm(vec![sse_text("不该被用到")]).await;
    point_at_stub_window(&state, &stub, 100_000);
    let sid = state.db.create_session(&cwd).unwrap().id;
    state.db.rename_session(&sid, "空会话").unwrap();

    let out = crate::agent::manual_compact(&state, &sid).await.unwrap();
    assert!(!out.compacted);
    assert!(
        out.reason.unwrap().contains("还没有"),
        "要说清是「没内容」而不是笼统的「压不动」"
    );
    // 最容易犯的错：这条路径顺手注入工作区上下文段（`rebuild_visible` 刻意不做）——
    // 一旦注入，用户只是点了下「压缩」，库里就凭空多出一条他没写过的消息。
    assert!(
        state.db.list_messages(&sid).unwrap().is_empty(),
        "手动压缩不得向库里写入任何消息（包括上下文段）"
    );
    assert!(stub.requests().is_empty());

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 会话不存在时报错而不是panic或静默成功() {
    let (state, dir) = test_state("mc-nosuch");
    let err = crate::agent::manual_compact(&state, "no-such-session")
        .await
        .expect_err("不存在的会话必须报错");
    assert!(err.to_string().contains("会话不存在"));
    let err = crate::agent::manual_compact_preview(&state, "no-such-session")
        .await
        .expect_err("预览同样要报错");
    assert!(err.to_string().contains("会话不存在"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 预览只估算不写入且如实报告窗口与活跃状态() {
    let (state, dir) = test_state("mc-preview");
    let cwd = dir.to_string_lossy().into_owned();
    let stub = stub_llm(vec![sse_text("不该被用到的摘要")]).await;
    // 窗口故意小于当前估算 ⇒ auto_threshold_reached=true
    point_at_stub_window(&state, &stub, 3_000);
    // ⚠ 这里必须用**真的压得动**的体量（12 轮 × 4000 字，见上面的算式），不能用小样本。
    // 小样本下 `compact_session` 自己也压不动（返回 compacted=false、不写库），于是
    // 「预览不得写入」这条断言会**因为前提不成立而恒真**：哪天 preview 里多手调了一次
    // 压缩，这条用例照样绿（反向对照实测到这一点）。只有数据本身压得动，
    // 「库里条数没变」才是真的在守东西。
    let (sid, _) = session_with_long_history(&state, &cwd, 12, 4000);

    let before = state.db.list_messages(&sid).unwrap().len();
    let v = crate::agent::manual_compact_preview(&state, &sid)
        .await
        .unwrap();
    assert!(v["est_tokens"].as_u64().unwrap() > 0, "估算必须有值: {v}");
    assert_eq!(v["context_window"].as_u64().unwrap(), 3_000);
    assert_eq!(
        v["auto_threshold_reached"].as_bool(),
        Some(true),
        "超过触发预算就该报「已到自动阈值」: {v}"
    );
    assert_eq!(v["message_count"].as_u64().unwrap(), 12 * 2);
    assert_eq!(v["active_run"].as_bool(), Some(false));

    // 预览是只读的：一条都不许多、一次请求都不该发
    assert_eq!(state.db.list_messages(&sid).unwrap().len(), before);
    assert!(stub.requests().is_empty(), "预览不该调用模型");
    assert_eq!(state.db.list_compactions(&sid).unwrap().len(), 0);

    // 有活跃任务时 active_run 必须翻成 true（前端据此禁用按钮，与压缩入口同一判据）
    state.db.create_run(&sid, "在跑", None, None).unwrap();
    let v = crate::agent::manual_compact_preview(&state, &sid)
        .await
        .unwrap();
    assert_eq!(v["active_run"].as_bool(), Some(true));

    // 未配置窗口（0）：必须报 0 而不猜一个，且永不得报「已到阈值」
    point_at_stub_window(&state, &stub, 0);
    let v = crate::agent::manual_compact_preview(&state, &sid)
        .await
        .unwrap();
    assert_eq!(v["context_window"].as_u64().unwrap(), 0);
    assert_eq!(
        v["auto_threshold_reached"].as_bool(),
        Some(false),
        "窗口未知时不得判「已到阈值」——那会误导用户以为不用手动压"
    );

    // **完全没有配置模型**（一个模型都没有）：预览仍必须能用，且窗口报 0。
    // 这条是上面那条测不到的分支：`active_model_for_session(...).map(|m| m.context_window)
    // .unwrap_or(0)` 里，`unwrap_or` 只在**解析不到模型**时才走到；有模型但窗口为 0 时
    // 拿到的是 `Some(0)`，永远碰不到兜底值。所以只测「窗口=0」挡不住兜底值被改成
    // 一个凭空猜的数（反向对照 ⑧ 实测到：改成 `unwrap_or(999_999)` 后原断言全部照过）。
    // 预览还必须是**只读且不依赖模型**的：它用来决定按钮该不该亮，
    // 用户很可能就是在他还没配好模型时打开会话——此时 preview 报 500 会让整块输入区失去提示。
    crate::settings::save_models(&state.db, &[], "").unwrap();
    let v = crate::agent::manual_compact_preview(&state, &sid)
        .await
        .expect("没有模型时预览也要能用（它只估算，不需要调用模型）");
    assert_eq!(
        v["context_window"].as_u64().unwrap(),
        0,
        "无模型时不得凭空造一个窗口数字: {v}"
    );
    assert_eq!(v["auto_threshold_reached"].as_bool(), Some(false));
    assert!(
        v["est_tokens"].as_u64().unwrap() > 0,
        "估算与模型无关，仍要有值: {v}"
    );
    assert_eq!(
        state.db.list_messages(&sid).unwrap().len(),
        24,
        "预览依旧不写入"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 未配置模型时报错并说清是模型的问题() {
    let (state, dir) = test_state("mc-nomodel");
    let cwd = dir.to_string_lossy().into_owned();
    let (sid, _) = session_with_long_history(&state, &cwd, 12, 4000);
    crate::settings::save_models(&state.db, &[], "").unwrap();

    let err = crate::agent::manual_compact(&state, &sid)
        .await
        .expect_err("没有模型就不能生成摘要");
    assert!(
        err.to_string().contains("模型"),
        "要指向「未配置模型」，否则用户只看到一个陌生词: {err}"
    );
    assert_eq!(state.db.list_compactions(&sid).unwrap().len(), 0);
    assert!(!state
        .db
        .list_messages(&sid)
        .unwrap()
        .iter()
        .any(|m| m.superseded_by.is_some()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 手动压缩的检查点与自动路径同构_重建后不重复不丢失() {
    // 这条守的是「同一份压缩形状」：手动压完的历史，下一轮由 `load_history` 重建必须
    // 得到 [摘要, 未被取代的尾部]——既不重复（原文又回来了，等于白压）也不丢（尾部被吃掉）。
    let (state, dir, stub, sid, ids) = compactable_session("mc-shape").await;

    let out = crate::agent::manual_compact(&state, &sid).await.unwrap();
    assert!(out.compacted);

    let visible = state.db.load_history(&sid).unwrap();
    let kept = ids
        .iter()
        .filter(|id| visible.iter().any(|m| m.id == **id))
        .count();
    assert_eq!(
        visible.len(),
        kept + 1,
        "可见集合必须恰是 [摘要] + [未取代的原始行]，不得混入别的东西"
    );
    assert!(kept > 0, "最近一组必须无条件保留，否则等于删掉当前话题");
    // 摘要行的 content 是 JSON 信封（前端 SummaryCard 与重建都按这个形状读）
    let summary = visible.iter().find(|m| m.role == "summary").unwrap();
    let env: serde_json::Value = serde_json::from_str(summary.content.as_deref().unwrap()).unwrap();
    for key in [
        "summary",
        "checkpoint",
        "tokens_before",
        "tokens_after",
        "dropped_count",
    ] {
        assert!(
            env.get(key).is_some(),
            "信封缺 {key}（与自动路径漂移了）: {env}"
        );
    }

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 事件的**线上名字**就是前后端的契约（前端整段逻辑只看 `ev.type`）。
///
/// 为什么必须单独钉：`ContextInjected` 序列化成 `context_injected` 靠的是
/// `#[serde(rename_all = "snake_case")]` 的**推导**，全仓没有任何一处写着这个字符串。
/// 于是「给这个变体单独加 rename」与「把变体重命名」（名字变了、类型照样编译）两种改法
/// 都会安静地破坏前端而全仓测试照绿。后果不是报错，而是**回到本轮要修的那个缺陷本身**：
/// 事件发了、前端不认，「工作区上下文」卡又变成只有 F5 才出现——最难查的那种失效。
/// `App.jsx` 里消费的是字面量 `'context_injected'`（`compactContext.test.mjs` 只能静态查到它），
/// 所以这里断言的是**后端真的产出那个字符串**。
#[test]
fn 上下文注入事件的线上名字是前端在听的那个() {
    let v = serde_json::to_value(&crate::agent::ChatEvent::ContextInjected {
        session_id: "s1".into(),
        message_id: Some(7),
    })
    .unwrap();
    assert_eq!(v["type"], "context_injected", "前端按这个字面量分支: {v}");
    assert_eq!(v["session_id"], "s1");
    assert_eq!(v["message_id"], 7);

    // 压缩事件同理（两条都要重拉消息列表，前端各有一个分支）
    let c = serde_json::to_value(&crate::agent::ChatEvent::Compacted {
        dropped_count: 3,
        tokens_before: 100,
        tokens_after: 40,
        summary_id: Some(9),
    })
    .unwrap();
    assert_eq!(c["type"], "compacted", "{c}");
}

/// 项目宪法进 system（**装配链**，非单测）：`.specify/memory/constitution.md` 的正文
/// 经 `rules::collect` → `render_for_prompt` → `{{project_context}}` → `prompt_render::fill`
/// 一路下发到最终 system 里；无该文件时一字不出。
///
/// 为什么单测之外还要这一条：`rules/tests.rs` 只能证明 collect/render 正确，
/// 而「宪法到底有没有进模型看到的那段文本」要跨`agent`/`rules`/`prompt_render`三个模块才能回答——
/// 中间任何一环漏接（例如 render 写了但 `{{project_context}}` 没带上）都只有本用例能发现。
///
/// 反向对照（已实测会红）：注释掉 `rules::collect` 里读宪法那段，本用例第一条断言即红。
#[tokio::test]
async fn 项目宪法进system且无文件时一字不出() {
    let _pin = crate::test_support::pin_data_dir("constitution-chain");
    let dir = crate::test_support::fresh_temp_dir("constitution-chain-ws");
    let state = crate::test_support::state_with_dir(&dir);
    let cwd = dir.to_string_lossy().to_string();
    let mode = crate::run_mode::RunMode::Default;

    // 先无宪法：system 里不得出现宪法痕迹（证明后面的「在场」不是恒真）。
    let (sys_before, _) = build_system_prompt(&cwd, &state, true, &mode, None, None).await;
    assert!(
        !sys_before.contains("宪法标记行"),
        "没放宪法就不该出现宪法内容"
    );

    // 放一份宪法（带 AGENTS.md 以便验证相对位置）。
    std::fs::write(
        dir.join(crate::rules::AGENTS_FILE),
        "# 工作区硬约束\n\nAGENTS 标记行。\n",
    )
    .unwrap();
    let cpath = dir.join(crate::rules::CONSTITUTION_REL);
    std::fs::create_dir_all(cpath.parent().unwrap()).unwrap();
    std::fs::write(
        &cpath,
        "# 项目宪法\n\n### I. 代码与实测是唯一事实源\n\n宪法标记行。\n",
    )
    .unwrap();

    let (sys_after, _) = build_system_prompt(&cwd, &state, true, &mode, None, None).await;
    assert!(
        sys_after.contains("宪法标记行"),
        "宪法正文必须进最终 system（每轮生效）"
    );
    let at_agents = sys_after.find("AGENTS 标记行").expect("AGENTS.md 应在场");
    let at_const = sys_after.find("宪法标记行").expect("宪法应在场");
    assert!(
        at_agents < at_const,
        "宪法应在 AGENTS.md 之后（工作区硬约束在前）"
    );
    assert_eq!(
        sys_after.matches("宪法标记行").count(),
        1,
        "宪法在 system 里只应出现一次（重复注入会让上下文双倍付费）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 默认模式 = 三层骨架（角色行 + 规则注入 + 环境注入）+ **它自己那份行为要求**；
/// **任何内置模式都不注入 spec-kit 快照段或命令清单段**（没有内置指令引用它们）。
///
/// 这条守两件事：
/// 1. **空工作区自足**：默认模式的行为要求必须写在那份模板里，不能靠工作区恰好有
///    `AGENTS.md` / `.coder/rules` 才有。本用例的工作区是 `fresh_temp_dir` 建的**空目录**，
///    因此断言挂在「`## 规则` 之前的模板正文」上——那一段不来自任何规则文件。
/// 2. **不波及其他 mode**：快照资源本身有 `spec_kit` 模块自己的单测，这里守的是**装配链**——
///    即使快照仍在盘上，默认模式也不再拿到它，别的模式也没被顺带污染。
///
/// 反向对照（已实测）：把 `default.md` 换回引用 `spec-kit` 的版本，本用例两条「不得出现」断言即红；
/// 把下面 `MUST_IN_TEMPLATE` 里任意一条从模板挪进内置规则，对应断言即红（模板段不含它）。
#[tokio::test]
async fn 默认模式指令自带行为要求且不注入快照与命令段() {
    // 本用例会经 `paths::data_dir()` 取快照目录，必须钉住进程级数据目录
    // （否则并行用例改了它，这里读到的是真实 `%APPDATA%/coder`）。
    let _pin = crate::test_support::pin_data_dir("minimal-mode");
    let dir = crate::test_support::fresh_temp_dir("minimal-mode-ws");
    let state = crate::test_support::state_with_dir(&dir);
    let cwd = dir.to_string_lossy().to_string();

    // 快照仍落盘（生产由 `bootstrap` 调用）：本用例守的是「即使它在，也不进默认模式」。
    crate::spec_kit::sync_layer();

    // ① 默认模式的 system：三层锚点（角色行 + 规则注入 + 环境注入），且不含规范驱动内容。
    let default_mode = crate::run_mode::RunMode::Default;
    let (sys_default, ctx_default) =
        build_system_prompt(&cwd, &state, true, &default_mode, None, None).await;
    for needle in [
        "你是 coder",
        "## 规则",
        "## 环境",
        "- 工作目录：",
        "- 操作系统：",
    ] {
        assert!(
            sys_default.contains(needle),
            "默认模式 system 缺 {needle}: {sys_default}"
        );
    }
    assert!(
        sys_default.contains("## 内置规则"),
        "项目上下文层（内置规则）须进 system: {sys_default}"
    );
    // ①-b 空工作区自足：行为要求必须写在默认模式自己的模板正文里（`## 规则` 之前那一段），
    // 而不是靠工作区恰好写了 AGENTS.md / .coder/rules。
    //
    // 为什么断言在「模板段」而不是整份 system：整份 system 含内置规则与工作区规则，
    // 那些是**共享面**（改它会波及 minimal / plan / 子代理）。若把行为要求挪进共享面，
    // 这几条断言照样绿，但「默认模式自己会这么做」就成了工作区的功劳——这正是本用例要防的假绿。
    //
    // 只列**默认模式专属**的行为要求。注释纪律、安全编码这类「所有会写代码的模式都适用」
    // 的纪律住在内置规则（由 `prompt_render.rs::空工作区默认system覆盖行为契约` 守），
    // 不在这里重复，否则 minimal 又得另抄一份。
    let template_body = sys_default
        .split("## 规则")
        .next()
        .expect("system 必有 `## 规则` 段")
        .to_string();
    for needle in [
        // 问人边界：能查清的不问，只问偏好 / 授权 / 查不到且猜错代价高。
        "能自己查清",
        // 工具选择：先定位再读，不整文件通读；专用工具优先于 shell。
        "search_code",
        "list_dir",
        // 多步才上计划（唯一的任务清单入口）。
        "update_plan",
        // 并行与长命令：run_background + wait_task。
        "run_background",
        "wait_task",
        // 子代理判据（含「派出去就别自己再搜一遍」）。
        "子代理",
        // 不可逆动作先备退路（回滚 / 分级 / 授权范围）。
        "回滚",
        "授权",
        // 交付定义与验证分级。
        "交付",
        "未验证",
        // 文风：结论先行 + 表情符号 + 文件与行号。
        "结论先行",
        "表情",
        "行号",
        // 收尾要求：必须调 finish_task。
        "finish_task",
    ] {
        assert!(
            template_body.contains(needle),
            "默认模式模板正文缺「{needle}」——空工作区下模型拿不到这条要求（行为要求不得只住在共享规则里）:\n{template_body}"
        );
    }
    assert!(
        !sys_default.contains("spec-kit") && !sys_default.contains(".specify/"),
        "默认模式 system 不得再含规范驱动内容: {sys_default}"
    );
    // ①-c 分段骨架：正文必须是「角色 + 四段」的可读结构。
    //
    // 分段锚点：四个标题各管一类行为，缺一个就有整类要求失去归属（模型读到的是散落的句子）。
    // 不设字节上限：指令长度由作者决定，宿主不再截断或拒绝。
    for heading in [
        "## 干活方式",
        "## 交付与验证",
        "## 沟通与文风",
        "## 安全与边界",
    ] {
        assert!(
            template_body.contains(heading),
            "默认模式模板缺分段标题「{heading}」——行为要求会散成无归属的句子:\n{template_body}"
        );
    }
    // ② 首轮上下文：既不注入 spec-kit 快照段，也不注入命令清单段。
    assert!(
        !ctx_default.contains(crate::spec_kit::CONTEXT_TITLE),
        "默认模式不得注入快照段: {ctx_default}"
    );
    assert!(
        !ctx_default.contains(&format!("## {}", crate::commands::CONTEXT_TITLE)),
        "默认模式不得注入命令清单段: {ctx_default}"
    );

    // ③ 其他模式：指令与上下文同样不得出现快照 / 命令段的内容或标题。
    let minimal = crate::run_mode::RunMode::parse_requested(&cwd, Some("minimal")).unwrap();
    let (sys_minimal, ctx_minimal) =
        build_system_prompt(&cwd, &state, true, &minimal, None, None).await;
    let (sys_plan, ctx_plan) = build_system_prompt(
        &cwd,
        &state,
        true,
        &crate::run_mode::RunMode::Plan,
        None,
        None,
    )
    .await;
    let (sys_sub, ctx_sub) = build_system_prompt_with_override(
        &cwd,
        &state,
        false,
        &default_mode,
        None,
        Some("你是探索子代理。\n{{env}}\n{{project_context}}\n"),
        None,
    )
    .await;
    for (name, sys, ctx) in [
        ("minimal", &sys_minimal, &ctx_minimal),
        ("plan", &sys_plan, &ctx_plan),
        ("子代理", &sys_sub, &ctx_sub),
    ] {
        assert!(
            !sys.contains("spec-kit") && !sys.contains(".specify/"),
            "{name} 的 system 不得被默认模式的流程污染: {sys}"
        );
        assert!(
            !ctx.contains("spec-kit") && !ctx.contains(".specify/"),
            "{name} 的上下文不得注入快照段: {ctx}"
        );
        assert!(
            !ctx.contains(&format!("## {}", crate::commands::CONTEXT_TITLE)),
            "{name} 的上下文不得注入命令清单段: {ctx}"
        );
    }

    // ④ 共享规则段（`{{project_context}}`，所有模式共用）也不得混入 spec-kit。
    let shared = crate::rules::render_for_prompt(&crate::rules::collect(&cwd));
    assert!(
        !shared.contains("spec-kit") && !shared.contains(".specify/"),
        "共享规则段不得出现 spec-kit 内容（会污染所有模式）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **反向对照的真身**：项目上下文（AGENTS.md / 工作区规则）里提到 `spec-kit` 时，
/// 其它模式**不得**因此拿到快照段。
///
/// 2026-10-13 线上实测：注入判据最初读的是**渲染后的 system**，而渲染结果里含
/// `{{project_context}}` 展开的 AGENTS.md 与工作区规则——本仓 `.coder/rules/系统指令构建.md`
/// 里有一句提到 `spec-kit`，于是 `GET /api/prompt/preview?name=minimal` 返回的 context
/// 里凭空多出一段默认模式专属的快照段。此前的用例（用的是空工作区）**测不到**这条路径。
///
/// 反向对照（已实测会红）：把 `build_initial_context` 的 `instruction` 参数改回传渲染后的
/// system（`&system`）而不是指令模板，本用例第二条断言即红。
#[tokio::test]
async fn 项目上下文提到快照不得让其他模式拿到快照段() {
    let _pin = crate::test_support::pin_data_dir("sdd-leak");
    let dir = crate::test_support::fresh_temp_dir("sdd-leak-ws");
    let state = crate::test_support::state_with_dir(&dir);
    let cwd = dir.to_string_lossy().to_string();
    crate::spec_kit::sync_layer();

    // 两份项目上下文载体（AGENTS.md 全量 + 工作区规则）都写上标记词。
    std::fs::write(
        dir.join(crate::rules::AGENTS_FILE),
        "# 工作区硬约束\n\n细则与模板见 spec-kit 快照，产物放 .specify/ 下。\n",
    )
    .unwrap();
    let rules = dir.join(".coder").join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(
        rules.join("a.md"),
        "---\ninject: full\n---\n改动 spec-kit 相关流程时先读它自己的 README。\n",
    )
    .unwrap();

    // 对照：换成一份**显式引用** `spec-kit` 的指令，段就应在场（证明这道门不是「恒不注入」）。
    let (_, ctx_ref) = build_system_prompt_with_override(
        &cwd,
        &state,
        false,
        &crate::run_mode::RunMode::Default,
        None,
        Some("细则见首轮上下文「spec-kit 参考快照」段。\n{{env}}\n{{project_context}}\n"),
        None,
    )
    .await;
    assert!(
        ctx_ref.contains(crate::spec_kit::CONTEXT_TITLE),
        "指令显式引用快照时应拿到段: {ctx_ref}"
    );

    // 其他形态：指令自己没引用，就一个都不许有。
    let minimal = crate::run_mode::RunMode::parse_requested(&cwd, Some("minimal")).unwrap();
    let (sys_minimal, ctx_minimal) =
        build_system_prompt(&cwd, &state, true, &minimal, None, None).await;
    assert!(
        sys_minimal.contains("spec-kit"),
        "前置条件：共享的项目上下文里确实带着标记词（否则本用例是假绿）: {sys_minimal}"
    );
    assert!(
        !ctx_minimal.contains("## spec-kit 参考快照") && !ctx_minimal.contains(".specify/"),
        "项目上下文提到 spec-kit 不得让 minimal 拿到快照段: {ctx_minimal}"
    );
    let (_, ctx_sub) = build_system_prompt_with_override(
        &cwd,
        &state,
        false,
        &crate::run_mode::RunMode::Default,
        None,
        Some("你是探索子代理。\n{{env}}\n{{project_context}}\n"),
        None,
    )
    .await;
    assert!(
        !ctx_sub.contains("## spec-kit 参考快照"),
        "子代理类型指令未引用时不得拿到快照段: {ctx_sub}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 半截正文缓冲（`carry`）的消费语义
// ---------------------------------------------------------------------------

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

/// `carry` 是**一次性缓冲**：拼进交付物之后必须清空，否则同一段正文会被拼进之后每一轮。
///
/// 为什么这条必须有（2026-10-22 实测缺陷）：模型先来一轮「带正文 + 被截断的工具调用」，
/// 那段正文进 `carry` 后任务继续（`continue`）；之后每一轮以正文收尾时都走
/// 「`carry` + 本轮正文」的拼接，而旧实现从不清空 → 落库形状实测为
/// `["A段半截正文。B第一次正文。", "A段半截正文。C第二次正文。"]`。
/// 用户看到的是「同一段话莫名出现两遍、越往后越积越多」。
///
/// 反向对照（已实测）：把 `std::mem::take(&mut carry)` 改回 `{carry}`，
/// 本用例第二、三条断言即红（第二条交付物变成 `A段半截正文。C第二次正文。`）。
#[tokio::test]
async fn 半截正文被消费后不得残留到下一轮() {
    let (state, dir) = test_state("carry-consumed-once");
    // ① 截断的工具调用轮（正文进 carry）②、③ 两次纯正文收尾
    let stub = stub_llm(vec![
        sse_truncated_tool_call("A段半截正文。"),
        sse_text("B第一次正文。"),
        sse_text("C第二次正文。"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "做件事");

    spawn_run(state.clone(), run_id.clone(), true)
        .await
        .unwrap();

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "{after:?}");
    let bodies: Vec<String> = state
        .db
        .list_messages(&after.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .filter_map(|m| m.content.clone())
        .collect();

    // 第一条：截断轮的正文与续写正文拼在一起（这是 carry 的**正当**用途，别把它一起改掉）
    assert!(
        bodies.iter().any(|b| b == "A段半截正文。B第一次正文。"),
        "半截正文必须与续写内容拼接后交付: {bodies:?}"
    );
    // 第二条：**只**含本轮正文。旧实现这里会是 `A段半截正文。C第二次正文。`
    assert!(
        bodies.iter().any(|b| b == "C第二次正文。"),
        "carry 已消费，第二轮交付物不得再带上它: {bodies:?}"
    );
    assert!(
        !bodies.iter().any(|b| b == "A段半截正文。C第二次正文。"),
        "carry 未被清空：同一段半截正文被拼进了后续轮次: {bodies:?}"
    );
    // 全量口径：这段半截正文在整个会话的助手正文里只该出现**一次**（那份拼接结果）
    let occurrences = bodies.iter().filter(|b| b.contains("A段半截正文")).count();
    assert_eq!(
        occurrences, 1,
        "被丢弃的半截正文只应随第一份交付物出现一次: {bodies:?}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
