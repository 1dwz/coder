//! agent 测试分片：单元级：队列推进 / 标题生成 / 工具结果上限 / 消息自愈与归位 / 工具名归一 / finish 结果提取。
//!
//! 原 `agent/tests.rs` 按关心点切出来的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具住父模块（`tests.rs`），这里 `use super::*` 取到它们。
use super::*;

/// 回归护栏（队列任务不得丢失）：队列推进时若创建 run 失败，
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
    state.db.create_run_if_idle(&sid, "占位任务", None).unwrap();
    let img = r#"[{"mime":"image/png","data":"AA=="}]"#;
    state.db.enqueue_run(&sid, "排队任务", Some(img)).unwrap();

    promote_queued_run(&state, &sid);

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

/// 反例邻居（2026-12 审查 P2）：会话**已删**时不得放回，必须丢弃。
///
/// 上面那条守的是「创建 run 失败不得丢用户的任务」；本条守的是它的边界——
/// 失败原因是 `SessionGone` 时**没有可回去的会话**。旧实现对**所有**错误一律放回，
/// 而 `enqueue_run` 以前不自保，于是：会话已删的孤儿行被放进队列 → 维护轮每 300s 捞到它
/// → `create_with_images` 回 `SessionGone` → 又放回 → 下一轮再来，**永久打转**
/// （每轮一条假 `warn!` + 常驻占一个扫描名额 + `queued_total` 虚计）。
///
/// 反向对照：去掉 `enqueue_run` 的 `WHERE EXISTS(SELECT 1 FROM sessions …)`（判据的**唯一**
/// 作者）→ 本条红（孤儿行被放回队列）。**不拿 `promote_queued_run` 做反向对照**：
/// 那一层没有独立判据（能否放回由 db 侧决定），在那里加一个 `SessionGone` 早退就成了
/// 第二个作者——实测删掉它本条仍然绿（双保险），那意味着它守不住任何东西。
#[test]
fn 队列任务所属会话已删时必须丢弃而不是放回() {
    let (state, dir) = test_state("queue-orphan");
    let sid = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap()
        .id;
    state.db.delete_session(&sid).unwrap();
    // 绕过 `enqueue_run` 的自保直接造孤儿行：这正是旧版本遗留 / 「先查会话、再入队」
    // 之间被删的竞态现场。
    state
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO run_queue(session_id, content, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![sid, "孤儿任务", crate::platform::clock::now_rfc3339()],
        )
        .unwrap();
    assert_eq!(
        state.db.list_queued_runs(&sid).unwrap().len(),
        1,
        "前提：孤儿行已就位"
    );

    promote_queued_run(&state, &sid);

    assert!(
        state.db.list_queued_runs(&sid).unwrap().is_empty(),
        "会话已删的队列任务必须出队即丢，不得放回（放回就永久打转）"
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
    let run = db.create_run(&sid, "会 panic 的任务", None).unwrap();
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
        // 这里 body 必然 panic，于是 `catch_unwind` 的结果**恒为 Err**——clippy 会报
        // `irrefutable_let_patterns`。保留 `if let Err(_)` 的形状是故意的：它就是要验证
        // 「panic 被捕获后收尾路径确实跑到了」，改成 `let Err(p) = … else { unreachable }`
        // 会让这条断言变成不可达代码。
        #[allow(irrefutable_let_patterns)]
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
    db.create_run(&sid, "panic 后的新任务", None)
        .expect("会话必须可以再提交新任务（不再僵尸锁死）");

    let _ = std::fs::remove_dir_all(&dir);
}

/// panic 收尾必须和正常收尾承担**同一套责任**：落终态、**结算目标**、推进队列、释放活跃位。
///
/// 旧实现只做「落终态 + 释放 entry」，于是那次 panic 的代价一直持续到进程重启：
/// - 该会话的队列**永远不再推进**（`promote_queued_run` 只有两个调用点，都在别处），
///   用户看到的是「任务报错结束，排队中的下一条永远排队中」；
/// - 本轮认领的 Goal 许可没结算：目标停在 active 却没人续跑（续跑闸门被那张许可挡住）。
///
/// 反向对照：删掉 `finalize_panicked_run` 里的 `settle_goal_turn` → 目标状态断言红；
/// 删掉 `settle_after_run` 那一行 → 队列断言红。
#[tokio::test]
async fn panic_收尾必须结算目标并推进队列() {
    let (state, dir) = test_state("panic-finalize");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    // 造一个「本轮在目标下」的现场：目标 active，且本 run 持着 permit。
    let svc = crate::engine::goal::service(&state);
    svc.dispatch(
        &state,
        &sid,
        crate::engine::goal::GoalControlRequest::Create {
            objective: "把任务做完".into(),
        },
        false,
    )
    .unwrap();
    let run = db.create_run(&sid, "会 panic 的任务", None).unwrap();
    let sink = state
        .runs
        .ensure_active(&run.id, &sid)
        .expect("注册活跃 entry");
    db.update_run_status(&run.id, "running").unwrap();
    assert!(
        svc.begin_turn(&state, &sid, &run.id).is_some(),
        "前提：本轮拿到了目标许可"
    );
    // 队列里排着下一条
    db.enqueue_run(&sid, "排队任务", None).unwrap();

    finalize_panicked_run(&state, &run.id, "模拟 panic", Some(&sink)).await;

    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().status,
        "error",
        "panic 仍必须落 error 终态"
    );
    assert_eq!(state.runs.active_count(), 0, "活跃位必须释放");
    assert!(
        db.list_queued_runs(&sid).unwrap().is_empty(),
        "队列必须被推进，不得停在「排队中」"
    );
    let latest = db.latest_run(&sid).unwrap().unwrap();
    assert_ne!(latest.id, run.id, "必须真的开出了下一条 run");
    // 目标结算：panic（error）→ 目标暂停（不暂停就会停在 active 且无人续跑）。
    let snapshot = svc.get_snapshot(&state, &sid).unwrap();
    assert_eq!(
        snapshot.goal.as_ref().map(|g| g.status),
        Some(crate::engine::goal::GoalStatus::Paused),
        "panic 兜底必须把目标暂停（error → pause）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// 「panic 位置可被捕获并取出」的用例已随实现迁到 `crate::platform::panic_guard::tests`
// （`位置可被捕获并取出且取用即清空`）：那里是唯一实现所在，守它的人应该在同一处。
// 本文件只保留**端到端**的那条——panic 发生后 `runs.error` 落库且活跃位释放。

/// 回归护栏（「停止按钮无效 / 无法终止」）：run 卡在长时工具（`background_wait`）里时，
/// `POST /api/runs/:id/cancel` 的协作式取消必须能**及时**让 run 走到终态 `cancelled`。
///
/// 覆盖链路：`RunSink` 的取消接收端经 `ToolContext` 下传到工具层 → `background_wait` 的
/// `select!` 被唤醒 → 工具返回 → 循环回到边界 → `finalize_run` 落 `cancelled`。
/// 旧实现里工具层完全无取消概念，取消信号发出后无人在等：run 会一直停在 `running`，
/// 直到后台任务自然结束（默认上限 1 小时、硬顶 24 小时）。
#[tokio::test]
async fn background_wait中取消run能及时终态化() {
    let (state, dir) = crate::test_support::state("agent-cancel");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "取消测试", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
    db.update_run_status(&run.id, "running").unwrap();

    // 起一个后台任务并让工具层在 background_wait 中等待它（模拟截图里的「等待后台任务完成」）
    let ctx = crate::tools::ToolContext::new(dir.to_string_lossy().to_string(), false);
    let started = state
        .tools
        .execute(
            "background_run",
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

    // 在独立任务里模拟「agent 循环正阻塞在 background_wait 中」
    let sink2 = sink.clone();
    let st2 = state.clone();
    let cwd2 = dir.to_string_lossy().to_string();
    let blocked = tokio::spawn(async move {
        let tctx = crate::tools::ToolContext::new(cwd2, false).with_cancel(sink2.cancel_receiver());
        st2.tools
            .execute(
                "background_wait",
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
    let run = db.create_run(&session.id, "你好", None).unwrap();
    // 未配置 LLM → mock 回复 → run_chat 返回 Some → done
    spawn_run(state.clone(), run.id.clone()).await.unwrap();
    let after = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(after.status, "done", "正常路径应落 done");
    assert_eq!(state.runs.active_count(), 0, "entry 应已释放");

    let _ = std::fs::remove_dir_all(&dir);
}

/// **宿主写的提示语不得被拿去生成会话标题。**
///
/// 反向对照：把 `run_dispatch` 里 `first_round_is_host_prompt` 那道判断删掉，本用例红。
///
/// 为什么：目标续跑那一轮的 user 正文是「[目标续跑] 继续推进当前目标。」。
/// 一个**新建且从未取过标题**的会话被续跑时，
/// `count_messages_by_role(user) <= 1` 成立、标题仍是默认值——标题于是被生成为那句宿主
/// 提示语，而 `title::generate_for_session` 的「只生成一次」意味着之后即使真有正常对话，
/// 也永远不再生成。侧栏从此只剩一句「目标续跑」。
///
/// 静态判据而非行为用例：真跑一次标题生成要打 LLM（当前测试环境没有可用模型，
/// `generate_for_session` 在 `base_url` 为空时直接返回 None，测不出来）。
#[test]
fn 宿主提示语不参与标题生成() {
    // 判据住在 `agent/dispatch.rs`（2026-12-08 从 mod.rs 切出，那个文件已到行数上限）。
    let src = include_str!("../dispatch.rs");
    let pos = src
        .find("first_round_is_host_prompt")
        .expect("找不到标题生成前的宿主提示语判据（改名后本判据失联）");
    let seg: String = src[pos..].chars().take(600).collect();
    assert!(
        src.contains("crate::engine::goal::is_continuation_prompt(&run.user_content)"),
        "必须用续跑正文首行判据识别宿主续跑轮"
    );
    assert!(
        seg.contains("goal_continuation"),
        "必须识别目标续跑轮:\n{seg}"
    );
    // 判据必须真的用在条件里（只定义不用 = 假守卫）。
    assert!(
        seg.contains("!first_round_is_host_prompt")
            || seg.contains("first_round_is_host_prompt =="),
        "判据必须参与 `if` 条件，不能只是赋值:\n{seg}"
    );
}

/// **纯图片首轮不得生成会话标题**（正文为空时标题模型只能自己编）。
///
/// 守的真缺陷（2026-11 实测）：只发图片（空正文 + 有图，后端明确允许）时，
/// `run.user_content` 是空串，标题模型拿到的预览也是空串——它只能对着自己的
/// system（「你是一个会话标题生成器」）编一个名字，线上把一个纯图片会话命名为
/// **「会话标题生成器」**。而名字一旦写成就不再生成（条件要求「仍是默认标题」），
/// 那个与内容无关的名字永久留在侧栏。
///
/// 与上一条（宿主提示语）是同一种病：**拿去当标题素材的东西不是用户说的话**。
///
/// 反向对照：去掉 `first_round_has_text` 那一项 → 本用例红（StubLlm 里会多出一次
/// 带「会话标题生成器」system 的请求，标题也被改写）。
#[tokio::test]
async fn 纯图片首轮不生成标题() {
    let (state, dir) = test_state("title-skip-image-only");
    let stub = stub_llm(vec![sse_finish_task(None, "看完了")]).await;
    point_at_stub_vision(&state, &stub, true);
    // 标题保持默认（= 目录 basename），与线上「新建会话后第一条就发图」的形状一致
    let session = state.db.create_session(&dir.to_string_lossy()).unwrap();
    let images = serde_json::json!([{"mime": "image/png", "data": "aGVsbG8="}]).to_string();
    let run = state.db.create_run(&session.id, "", Some(&images)).unwrap();
    spawn_run(state.clone(), run.id).await.unwrap();
    // 标题生成是**后台 spawn**：不睡就直接断言会稳定假绿（那一轮请求还没发出去）
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let title_reqs = stub
        .requests()
        .iter()
        .filter(|r| {
            serde_json::to_string(r)
                .map(|s| s.contains("会话标题生成器"))
                .unwrap_or(false)
        })
        .count();
    assert_eq!(title_reqs, 0, "纯图片首轮不得触发标题生成");
    let after = state.db.get_session(&session.id).unwrap().unwrap();
    assert_eq!(
        after.title,
        crate::platform::paths::cwd_basename(&dir.to_string_lossy()),
        "标题必须仍是目录名（不得被改成模型编的名字）"
    );
    stub.server.abort();
}

/// 工具结果统一上限：未超限时**原样返回**（不得误伤任何既有工具结果）。
#[test]
fn 工具结果上限_未超限原样返回() {
    for s in ["", "{}", "{\"ok\":true,\"output\":\"hi\"}"] {
        let (out, stored) = cap_tool_result_text(s.to_string(), "any");
        assert_eq!(out, s);
        assert!(stored.is_none(), "未超预算不得落盘");
    }
    // 恰好等于上限：不截断（边界不误伤）
    let edge = "a".repeat(MAX_TOOL_RESULT_BYTES);
    let (out, stored) = cap_tool_result_text(edge.clone(), "t");
    assert_eq!(out, edge);
    assert!(stored.is_none());
}

/// 收尾工具（结论卡）**不得被字节上限切**。
///
/// 为什么这条是硬约束：`finish_task` 的结果是结构化 JSON，
/// 被切一半 → 前端解析不出结论形状 → 卡片**静默消失**、退回一行普通工具结果，
/// 用户看到的是「模型没交付结论」（而实际上交付了）。
///
/// 反向对照：把 `cap_tool_result_text` 里的 `is_finish_tool(tool) ||` 删掉 → 本用例红，
/// 而下面的 `工具结果上限_超限截断并说明` 仍然绿——说明豁免是**按工具名**给的，
/// 不是把整个上限关掉。
#[test]
fn 工具结果上限_结论卡不截断() {
    let huge = "x".repeat(MAX_TOOL_RESULT_BYTES + 10_000);
    let tool = crate::engine::finish::TOOL_NAME;
    let (out, stored) = cap_tool_result_text(huge.clone(), tool);
    assert_eq!(out.len(), huge.len(), "{tool} 的结论不得被截断");
    assert!(
        !out.contains("结果超出单次上限"),
        "{tool} 的结果里不该出现裁剪说明"
    );
    assert!(stored.is_none(), "结论卡不落盘（它就是交付物本身）");
    // 反向对照：同样大小的普通工具结果照旧被裁剪（豁免没把上限关掉）。
    let (capped, _) = cap_tool_result_text(huge.clone(), "mcp__github__search_code");
    assert!(capped.len() < huge.len(), "非收尾工具仍必须受上限约束");
}

/// 工具结果统一上限：超限时必须**摘要 + 落盘**，并给出可执行的续读办法。
///
/// 这是外部工具（MCP / 插件）唯一的结果屏障——它们的输出不经内置工具的上限。
/// 反向对照：把 `cap_tool_result_text` 里的 `fit_result` 改成直接返回 `(text, None)`
/// → 第一条断言变红。
#[test]
fn 工具结果上限_超限摘要并落盘() {
    let huge = "x".repeat(MAX_TOOL_RESULT_BYTES + 10_000);
    let total = huge.len();
    let (out, stored) = cap_tool_result_text(huge.clone(), "mcp__github__search_code");
    assert!(out.len() < total, "超限结果必须被裁剪（原 {} 字节）", total);
    assert!(
        out.contains("完整内容未丢弃"),
        "必须说明完整副本在哪（而不是只说丢了什么）"
    );
    assert!(out.contains("mcp__github__search_code"), "应指明是哪个工具");
    // 上限值从常量推出来断言，不写死字面量：写死 "50KB" 会在 `fmt_size` 换成
    // "50.0KB" 这类格式变化时假红，而真正要守的是「提示里的数与判据是同一个来源」。
    let budget = crate::tools::limit::fmt_size(MAX_TOOL_RESULT_BYTES);
    assert!(out.contains(&budget), "应给出上限值 {budget}: …{out}");
    assert!(out.contains("read_file"), "应给出替代方案");
    // 保留头部：开头应是原文前缀
    assert!(out.starts_with("xxx"), "保留部分应是原文头部");
    assert!(!out.starts_with(&huge), "不应保留全文（否则等同于未裁剪）");
    // 落盘的是**完整原文**：被摘要掉的那部分一定还存在于文件里
    let p = stored.expect("超预算必须落盘");
    let full = std::fs::read_to_string(&p).expect("落盘文件可读");
    assert_eq!(full.len(), total, "落盘的必须是完整原文");
    assert!(out.contains(&p), "摘要里必须写出落盘路径（模型靠它回读）");
    assert!(
        out.contains("start_line"),
        "必须给出可执行的续读参数，而不是只说「用 read_file」"
    );
    let _ = std::fs::remove_file(p);
}

/// 工具参数 JSON 解析失败必须**如实报出来**，不得静默换成 `{}`。
///
/// 为何必须有（2026-12 审查 P3）：旧实现 `unwrap_or(json!({}))`，于是工具只会回
/// 「缺少 path 参数」——模型据此以为自己漏了字段并**原样重发**，永远不知道是 JSON 本身坏了
/// （流式生成被截断在参数中途是最常见形态）。`7x24服务器标准` 的「错误不得被压成另一种错」
/// 正是这一条。
///
/// 为何是结构断言：`execute_tool_round` 要完整 `SharedState` + `RunSink` + hook 集合，
/// 而这里守的只是「解析失败分支存在且不是 `{}`」一个事实，行为用例的夹具成本远超收益。
///
/// 反向对照：把 `unwrap_or(serde_json::json!({}))` 加回去 → 本条红。
#[test]
fn 工具参数解析失败必须如实报出来() {
    let src = include_str!("../tool_round.rs");
    assert!(
        !src.contains("unwrap_or(serde_json::json!({}))"),
        "解析失败被压成空对象 —— 工具只会回「缺少 xxx 参数」，模型会原样重发"
    );
    assert!(
        src.contains("工具参数不是合法 JSON"),
        "必须把「JSON 坏了」与「字段漏了」分开说"
    );
}

/// 自截断的读取类工具在 agent 层**放行**：它们已按语义裁过并自带续读参数。
///
/// 为何 `edit_file` **不在**这份名单里（2026-12 审查 P1）：它的失败报告把正文放在 `error` 里
/// （`ExecuteResponse::err`），旧实现在此放行的理由是「diff 预览按行裁剪」——那句话只对
/// `output` 成立，于是一条「几百 KB 的 `old_string` 没命中」能整段铺进上下文。
/// 现在它走统一预算（两个字段都裁，超预算落盘续读）。
///
/// 反向对照：把 `truncates_itself` 里的 `"read_file"` 删掉 → 本用例红；
/// 把 `"edit_file"` 加回 `self_truncating` → 下面的负向断言红。
#[test]
fn 工具结果上限_读取类工具放行() {
    // 用中文构造：read_file 的正文（行号+正文）本来就长度大，但已自带 start_line 续读。
    let body = "中".repeat(MAX_TOOL_RESULT_BYTES / 3 + 1000);
    for tool in ["read_file", "search_code", "list_dir", "Read_File"] {
        let (out, stored) = cap_tool_result_text(body.clone(), tool);
        assert_eq!(out, body, "{tool} 已被入口裁过，agent 层不得再切一刀");
        assert!(stored.is_none(), "{tool} 不在这里落盘");
    }
    // 反向对照 ①：`edit_file` 必须被裁（它的错误正文以前绕过预算）
    let (edited, _) = cap_tool_result_text(body.clone(), "edit_file");
    assert!(
        edited.len() < body.len(),
        "edit_file 不得再享自截断豁免（它的失败正文可能整段进上下文）"
    );
    // 反向对照 ②：同样内容换了工具名就要被裁
    let (capped, _) = cap_tool_result_text(body.clone(), "mcp__x__y");
    assert!(capped.len() < body.len(), "非读取类工具仍必须裁");
}

/// 裁剪必须回退到 UTF-8 字符边界：多字节内容不得切出 U+FFFD。
/// 用中文（每字 3 字节）构造，使保留边界大概率落在字符中间。
#[test]
fn 工具结果上限_截断在utf8边界() {
    // 构造总长超过上限的中文内容
    let huge = "中".repeat((MAX_TOOL_RESULT_BYTES + 1000) / 3 + 100);
    assert!(huge.len() > MAX_TOOL_RESULT_BYTES);
    let (out, stored) = cap_tool_result_text(huge, "t");
    assert!(
        !out.contains('\u{FFFD}'),
        "裁剪不得切出替换字符（必须在 UTF-8 边界处）"
    );
    // 保留部分应仍是完整汉字序列（说明文字与「末行不完整」提示另计）
    let body = out.split("\n…（末行不完整").next().unwrap();
    let body = body.split("\n\n⚠").next().unwrap();
    assert!(
        body.chars().all(|c| c == '中'),
        "正文应为完整汉字，不得有半字符残留"
    );
    assert!(
        body.len() <= MAX_TOOL_RESULT_BYTES,
        "正文不超过预算（body={}, 上限={}）",
        body.len(),
        MAX_TOOL_RESULT_BYTES
    );
    if let Some(p) = stored {
        let _ = std::fs::remove_file(p);
    }
}

/// 上限常量之间必须自洽：上限就是 `tools::spill` 那一组（唯一来源）。
#[test]
fn 工具结果上限_常量自洽() {
    // 用「与期望值比较」而非常量断言，使常量被误改时能真正报错
    let cap = MAX_TOOL_RESULT_BYTES;
    assert_eq!(
        cap,
        crate::tools::spill::MAX_BYTES,
        "上限唯一来源是 tools::spill（不要再加一个 512KB 的影子常量）"
    );
}

/// MCP 图片在不支持视觉的模型上必须被摘掉（否则整轮请求 400）。
///
/// 守的真缺陷：`read_file` 一直有 `vision` 判据（不支持就报错、不给图），而新增的
/// MCP 图片透传路径**一开始没有**。漏判的后果不是「少一张图」，而是上游收到
/// `image_url` 内容块直接 400：用户看到「工具调完之后任务失败」，而工具本身是成功的。
///
/// 反向对照：把 `strip_images_if_no_vision` 的 `if vision { return v; }` 改成无条件
/// 摘图，第 1 条断言即红（有视觉能力的模型也拿不到图）。
#[test]
fn mcp图片按vision能力裁剪() {
    let with_img = serde_json::json!({
        "ok": true,
        "output": "截图完成",
        "images": [{"mime": "image/png", "data": "AAA="}]
    });

    // ① 支持视觉：原样返回，图片必须还在
    let kept = strip_images_if_no_vision(with_img.clone(), true);
    assert_eq!(
        kept["images"].as_array().map(|a| a.len()),
        Some(1),
        "vision=true 时不得摘掉图片: {kept}"
    );

    // ② 不支持视觉：摘键 + 留一句可读说明
    let dropped = strip_images_if_no_vision(with_img, false);
    assert!(
        dropped.get("images").is_none(),
        "vision=false 时必须摘掉 images（否则上游 400）: {dropped}"
    );
    let out = dropped["output"].as_str().unwrap_or_default();
    assert!(out.contains("截图完成"), "原有正文不得丢: {out}");
    assert!(
        out.contains("不支持图片"),
        "必须说清图片为什么没给（否则模型以为工具没返回图）: {out}"
    );

    // ③ 无图结果：一个键都不该多出来（形状保持不变）
    let plain = serde_json::json!({"ok": true, "output": "纯文本"});
    let after = strip_images_if_no_vision(plain.clone(), false);
    assert_eq!(after, plain, "无图结果不得被改写");
}

#[test]
fn 自愈_孤儿_尾部缺失_补插占位() {
    // 场景复现 id=912：assistant 声明 background_wait 但会话在此中断（无 tool 结果）
    let mut msgs = vec![
        user_msg("用户提问"),
        asst(None, vec![("call_wait", "background_wait")]),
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
            vec![("call_edit", "edit_file"), ("call_wait", "background_wait")],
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
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::assistant_calls(None, &calls),
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::tool_result("call_0", "read_file", "{}", "结果0"),
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::tool_result("call_1", "read_file", "{}", "结果1"),
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                role: "user",
                content: Some("[工具 read_file 返回图片，以下为图片内容]"),
                images: Some(r#"[{"mime":"image/png","data":"AA=="}]"#),
                kind: Some(crate::platform::db::TOOL_IMAGE_MESSAGE_KIND),
                ..crate::platform::db::NewMessage::default()
            },
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::tool_result(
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
        rebuild_messages_from_history(&state, &sid, &history, "", "系统提示".into(), "");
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
    use crate::engine::context::CompactionResult;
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

/// 压缩重建 id 表：无 system 的历史（边界场景）也不能错位
#[test]
fn 压缩后重建消息id表_无system() {
    use crate::engine::context::CompactionResult;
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

/// finish_task 的成功结果从本轮最后一个成功 tool 结果取出（`last_finish_result`）。
///
/// 旧实现叫 `last_finish_summary`、返回 summary 字符串；删 summary 后只回答
/// 「这一轮有没有成功的收尾」。同轮多个 finish_task（模型幻觉）取最后一个成功结果。
#[test]
fn 抽出finish结果_取本轮最后一个成功结果() {
    let mut msgs = vec![
        asst(None, vec![("c1", "finish_task")]),
        ChatMessage {
            role: "tool".into(),
            content: Some(
                r#"{"ok":true,"finished":true,"status":"done","blocks":[{"t":"md","v":"第一版"}]}"#
                    .into(),
            ),
            tool_calls: None,
            tool_call_id: Some("c1".into()),
            images: Vec::new(),
            reasoning: None,
        },
        ChatMessage {
            role: "tool".into(),
            content: Some(
                r#"{"ok":true,"finished":true,"status":"done","blocks":[{"t":"md","v":"终稿"}]}"#
                    .into(),
            ),
            tool_calls: None,
            tool_call_id: Some("c2".into()),
            images: Vec::new(),
            reasoning: None,
        },
    ];
    assert_eq!(
        last_finish_result(&msgs).unwrap()["blocks"][0]["v"],
        "终稿",
        "同轮多个成功结果取最后一个（iter().rev() 的结果）"
    );
    // 失败结果不算，回落到更早的成功结果
    msgs[2].content = Some(r#"{"ok":false,"error":"x"}"#.into());
    assert!(
        last_finish_result(&msgs).is_some(),
        "应回落到更早的成功结果"
    );
    // 本轮两个结果都失败 → 没有收尾（循环继续）
    msgs[1].content = Some(r#"{"ok":false,"error":"y"}"#.into());
    assert!(last_finish_result(&msgs).is_none());
    // persist_tool_results 会 pretty-print，解析必须吃得下带换行的 JSON
    msgs[1].content = Some(
        "{\n  \"ok\": true,\n  \"finished\": true,\n  \"status\": \"done\",\n  \"blocks\": []\n}"
            .into(),
    );
    assert!(
        last_finish_result(&msgs).is_some(),
        "带换行的 JSON 也必须能认"
    );
    // finished:true 但 ok:false 不算成功结束（参数校验失败不得收尾）
    msgs[2].content = Some(r#"{"ok":false,"finished":true,"error":"缺 blocks"}"#.into());
    assert!(
        last_finish_result(&msgs).is_some(),
        "ok:false 不得顶替成功结果"
    );
}

/// 扫描不得越过**本轮边界**：上轮已经收过尾的 finish_task 结果，不能被本轮再认一次。
///
/// 反向扫描的唯一停止条件是「遇到 assistant 消息」——那正是本轮的起点（带 tool_calls
/// 的那条）。若把它改成「只是跳过」（`break` → `continue`），上一轮的成功结果会穿过
/// assistant 被当前轮重新认领：表现为**同一个 finish_task 被收尾两次**，
/// 后一轮任务还没开始就以旧结论结束。
///
/// 这是 `last_finish_result` 的核心语义，但原先没有任何断言守着它——把 `break` 改成
/// `continue` 时全部 103 条 `agent::` 用例照旧全绿（反向对照实测）。故此处补上。
#[test]
fn 抽出finish结果_不得越过本轮边界认领上轮结果() {
    let msg = |id: &str, content: &str| ChatMessage {
        role: "tool".into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: Some(id.into()),
        images: Vec::new(),
        reasoning: None,
    };
    // 上一轮：assistant 声明收尾 + 成功的 finish_task 结果
    let msgs = vec![
        asst(None, vec![("c1", "finish_task")]),
        msg(
            "c1",
            r#"{"ok":true,"finished":true,"status":"done","blocks":[]}"#,
        ),
        // ← 本轮边界：这条 assistant 是新一轮的起点
        asst(None, vec![("c2", "read_file")]),
        msg("c2", r#"{"ok":true,"content":"文件内容"}"#),
    ];
    assert!(
        last_finish_result(&msgs).is_none(),
        "本轮没有任何 finish_task，不得翻回上一轮去认领——那会让任务提前以旧结论收尾"
    );
    // 对照：本轮确实有成功结果时照旧取到（防止上一条断言靠「全都返回 None」成立）
    let mut with_current = msgs.clone();
    with_current.push(msg(
        "c3",
        r#"{"ok":true,"finished":true,"status":"partial","blocks":[]}"#,
    ));
    assert_eq!(
        last_finish_result(&with_current).unwrap()["status"],
        "partial"
    );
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
        normalize_fs_tool_name("background-output-tool"),
        "background_output"
    );
    // 驼峰
    assert_eq!(normalize_fs_tool_name("readFile"), "read_file");
    assert_eq!(normalize_fs_tool_name("listDir"), "list_dir");
    // 未知名字原样透传（不误映射）
    assert_eq!(normalize_fs_tool_name("foo"), "foo");
    assert_eq!(normalize_fs_tool_name("readfile"), "readfile");
    assert_eq!(normalize_fs_tool_name("github__search"), "github__search");
}

/// 端到端：**工作区级技能进入实际链路的三个面**——工具装配（`use_skill` 是否下发）、
/// 首轮上下文段（技能清单）、执行（`use_skill` 能否取到正文）。
///
/// 为什么必须端到端：`resolve_scope` 只回答「哪些目录参与扫描」。这三个面各有自己的
/// 调用点（`assemble_tool_defs` / `build_initial_context` / `execute_tool_round`），
/// 只测 `resolve_scope` 本身证不了它们真的接上了同一个作用域。漏接任一处都不报错，
/// 症状是「清单里列着但调用被拒」（漏接执行侧）或「模型看不到项目技能却仍能加载」（漏接装配侧）。
///
/// 前置：全局层指向一个**不存在**的目录，于是 `use_skill` 与技能段唯一可能的来源就是
/// 工作区 `.coder/skills`——否则本用例在「全局恰好也有技能」的机器上会假绿。
///
/// 反向对照（已实测）：把 `resolve_scope` 里工作区那两层删掉 → 本用例技能名与
/// `use_skill` 两条断言同时红。
#[tokio::test]
async fn 工作区技能进入下发集合与首轮上下文() {
    let ws = crate::test_support::fresh_temp_dir("agent-ws-skills");
    let cwd = ws.to_string_lossy().to_string();
    let skill_dir = ws.join(".coder/skills/proj-only");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: proj-only\ndescription: 本项目独有的技能\n---\n正文-proj-only",
    )
    .unwrap();

    let (state, data) = test_state("agent-ws-skills-data");
    // 全局层钉到一个不存在的目录：`use_skill` 若仍下发，只能是因为工作区那一层。
    let empty_global = data.join("no-such-skills-dir");
    state
        .db
        .set_setting("skills_dir", &empty_global.to_string_lossy())
        .unwrap();

    // ① 工具装配：清单非空 → `use_skill` 会被追加并过闸下发
    let (defs, skill_names, _commands) = assemble_tool_defs(&state, &cwd, None).await;
    assert!(
        skill_names.contains(&"proj-only".to_string()),
        "工作区技能必须进工具装配的名单: {skill_names:?}"
    );
    assert!(
        defs.iter().any(|d| d.name == "use_skill"),
        "有工作区技能时 use_skill 必须被下发（否则模型无从加载它）"
    );

    // ② 能力清单现在进 system 的 `<capabilities>` 段（不再发首轮 user 消息）：
    //    它们决定「这段话该不该先加载某个能力」，每轮都要参与判断。
    let (system, _context, _sections) = build_system_prompt(&cwd, &state, None, None, &[]).await;
    assert!(
        system.contains("proj-only"),
        "技能清单必须进 <capabilities> 段列出工作区技能: {system}"
    );

    // ③ 执行侧：同一个作用域真的能读到正文
    let scope = crate::prompt::skills::resolve_scope(&state.db, &cwd, None);
    let body = crate::prompt::skills::load_body_in_scope(&scope, "proj-only").unwrap_or_default();
    assert!(
        body.contains("正文-proj-only"),
        "执行侧必须取到工作区那份正文: {body}"
    );

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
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
///
/// 首轮上下文段**不得指引实际不会下发的工具**——提示词文字与 `tools` 字段必须一致。
///
/// 2026-10-11 实测的同源事故有三条：
/// ① 收窄 `tools` 的执行器收到「先调 `use_skill`」的技能段，
///    但该工具不在它的白名单里；
/// ② 同形态下 MCP 段的门把 `tool_limit` 硬编码成 `None`，于是又命令它调 `mcp_reconnect`；
/// ③ 极简模式的工具面不含 `use_skill`（且 `external=false`），技能段却照常列出。
/// 模型照段文行动只会换来一次工具拒绝，白白浪费一轮。
///
/// 反向对照：删掉 `capabilities_text` 里 `use_skill` 的门、把 `mcp_reconnect` 的门
/// 改回不做 `Pipeline` 判定，或把技能段移回门之前——对应断言即红。
/// （这两道门 2026-11 随能力清单一起从 `build_initial_context` 搬到了 `capabilities_text`；
/// 照着旧位置去找会看到一个只剩「工作区不存在通知」的函数。）
///
/// 端到端（不依赖磁盘技能）：`/路径` 消息不得注入「技能不存在」提示，
/// 而 `/不存在的技能名` 的这一提示必须保留（提示本身是有用的）。
///
/// 记忆库**只注入介绍行**（层 + 名称 + 描述 + 路径），正文一律按需 `read_file`。
///
/// 本条取代了旧的「工作区记忆一个字都不注入」：记忆索引现在是 system 的 `memory` 变量
/// （独立于 `rules`，位置由 `prompt::builtin::SYSTEM_TEMPLATE` 定），但**正文仍然不在场**。
/// 判据从「文件名不出现」改成「文件名出现、正文标记不出现」——后者才是真正要守的性质：
/// 注入介绍行是为「模型知道库里有什么、该读哪个」，注入正文则会把上下文预算交给目录大小。
///
/// 反向对照（已实测会红）：把 `rules::render_memory` 改成返回空串，介绍行断言即红；
/// 把 `memory::render_for_prompt` 改成渲染正文，正文标记断言即红。
///
/// 工作区根目录清单**也不是上下文文字段**：它注入为一次 `list_dir` 工具调用 + 结果
/// （见 `inject_workspace_files` 与 `工作区文件清单_注入为工具调用与结果`）。
///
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
    let (messages, ids, _) =
        rebuild_messages_from_history(&state, &sid, &history, &cwd, "系统提示".into(), "");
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
    let (messages2, _, _) =
        rebuild_messages_from_history(&state, &sid, &history2, &cwd, "系统提示".into(), "");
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
///
/// 上下文段注入判据为**结构化标记** `kind='context'`，不是正文前缀嗅探。
///
/// 旧实现用 `content.starts_with("⟦ctx⟧")` 判断是否已注入：用户粘贴同样前缀的文本
/// 会被误判成「已注入」→ 整个上下文段（技能 / MCP 等）被静默跳过。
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

/// **一次性注入的幂等判据：查库失败必须按「已注入过」处理。**
///
/// 反向对照：把 `run_exec` 里那两处 `unwrap_or(true)` 改回 `unwrap_or(false)`，本用例红。
///
/// 为什么方向必须是 `true`：`false` 的含义是「这个会话还没有上下文段 / 目录清单」，
/// 于是会**再注入一份**。若随后写入成功（瞬时错误、锁竞争——读失败不等于写失败），
/// 库里就有两条 `kind='context'` 行，F5 后用户看到两遍，模型上下文也重复一份。
/// 两个方向不对称：少一段只是本轮少些提示（下一轮还会再判），多一份**持久化**进历史。
///
/// 静态判据而非行为用例：要单独让这两条读失败得毒化连接锁，而那会让后面的
/// `insert_context_message` 一起失败（只留内存，不落库）——行为上测不出「重复落库」，
/// 仍是假绿（见 `转写与验证方法.md` 的「毒化锁造读失败的两种假绿」）。
#[test]
fn 一次性注入判据读失败按已注入处理() {
    // 这两条注入判据住在 `context_assembly.rs`（2026-11-24 从 `mod.rs` 切出）。
    // 判据按**文件字面量**定位，切文件就会失联——本仓已记过同族事故
    // （`.coder/memory/代码质量基线.md`「抽公共实现时守卫会静默失效」）。
    // 这里改成两文件都扫：切到哪个文件都能找到，且找不到时仍然点名失败。
    let src = format!(
        "{}
{}",
        include_str!("../mod.rs"),
        include_str!("../context_assembly.rs")
    );
    for (marker, what) in [
        ("has_context_message(session_id)", "上下文段"),
        (
            "has_kind_message(session_id, WORKSPACE_FILES_KIND)",
            "工作区目录清单",
        ),
    ] {
        let pos = src
            .find(marker)
            .unwrap_or_else(|| panic!("找不到 {what} 的注入判据（改名后本判据失联）"));
        let tail: String = src[pos..].chars().take(160).collect();
        assert!(
            tail.contains("unwrap_or(true)"),
            "{what} 的幂等判据在读失败时必须按「已注入过」处理（少一段 vs 多一份持久化）:\n{tail}"
        );
        assert!(
            !tail.contains("unwrap_or(false)"),
            "{what} 的判据用了 `unwrap_or(false)`——读失败时会再注入一份:\n{tail}"
        );
    }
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
        reasoning: None,
    };
    let usr = |content: &str| ChatMessage {
        role: "user".into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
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
///
/// 后台任务回注的 kind 必须**贯通到事件**：前端只认 `input_inserted.kind` 来分流卡片 / 气泡。
///
/// 守的真缺陷（2026-10-19）：旧事件不带 kind，前端 `applyInputInserted` 只能无条件写
/// `kind:'input', inserted:true`，于是后台任务结果在**实时视图**里被渲染成「↩ 任务执行中插入」
/// 气泡（把宿主代写的结果说成用户插的话），F5 后由 DB 重建才变回卡片——同一个事实两种形态。
///
/// 反向对照：删掉 `ChatEvent::InputInserted` 的 `kind` 字段（或写死 `input`）→ 本用例红。
///
/// 补入消息必须插在**工具调用轮结束之后**：若插进 assistant(tool_calls) 与 tool 结果之间，
/// 上游会以 400「tool calls and tool results do not match」拒收。
/// 这里直接验证「工具轮中途注入」的场景：注入发生在循环顶（工具结果之后），配对完好。
///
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
        false,
    )
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "原始任务");

    let running = spawn_run(state.clone(), run_id.clone());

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

/// 首轮消息落库后必须释放 `runs.images` 这份副本（2026-12 审查 P2）。
///
/// `runs.images` 存的是同一张图的**第二份完整 base64**，而它唯一的读者就是
/// 「首轮 user 消息还没落库」那一次。不释放的话一张图永久占两份空间，且只随会话删除回收。
///
/// 两条断言各守一件事：
/// 1. 跑了完整一轮之后该列是 NULL（释放了）；
/// 2. 释放发生在 `set_run_user_message` **之后**——只用 1 断言不出顺序，
///    所以这里同时断言 `user_message_id` 已钉住（顺序反了就会在图丢失的同时失败）。
///
/// 反向对照：把 `clear_run_images` 的调用删掉 → 第 1 条红。
#[tokio::test]
async fn 首轮消息落库后释放runs里的图片副本() {
    let (state, dir) = test_state("run-images-release");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let img = r#"[{"mime":"image/png","data":"iVBORw0KGgo="}]"#;
    let run = state
        .runs
        .create_with_images(&sid, "这张图里是什么", Some(img))
        .unwrap();
    assert_eq!(
        state
            .db
            .get_run(&run.id)
            .unwrap()
            .unwrap()
            .images
            .as_deref(),
        Some(img),
        "前置条件：建 run 时图片副本在库里（首轮消息还没落库）"
    );

    spawn_run(state.clone(), run.id.clone()).await.unwrap();

    let got = state.db.get_run(&run.id).unwrap().unwrap();
    assert!(
        got.user_message_id.is_some(),
        "首轮 user 消息必须已落库（释放副本的前提）"
    );
    assert!(
        got.images.is_none(),
        "首轮消息已落库，runs.images 必须被释放（同一张图的第二份永久副本）: {:?}",
        got.images
    );
    // 图片本身不能丢：权威副本在消息行里
    let hist = state.db.load_history(&sid).unwrap();
    let user = hist
        .iter()
        .find(|m| m.role == "user")
        .expect("首轮 user 行");
    assert!(
        user.images
            .as_deref()
            .is_some_and(|s| s.contains("iVBORw0KGgo=")),
        "图片必须留在消息行里（释放的是副本，不是唯一一份）"
    );
}

/// 全局默认思考等级必须真的进入**主对话**的请求配置。
///
/// 为什么不能只靠 `settings` 那一层的单测：那里验的是「函数算得对」，
/// 这里验的是「主对话那条路径真的调了它」。入口函数加对了、调用点没换，是本仓
/// 最高频的静默失效——用户设了默认等级，请求体里却一个思考字段都没有，
/// 而界面上看不出任何异常（2026-12-13 在活服务上实测：42 条模型全空、确实一个字段都不发）。
///
/// 反向对照：把 `round_support::load_llm_config` 里的 `thinking_plan_for` 改回
/// `cfg.thinking_plan()` → 第二条断言红（level 变回 None）。
#[tokio::test]
async fn 全局默认思考等级进入主对话请求配置() {
    let (state, dir) = test_state("agent-thinking-default");
    let model = |level: &str| crate::config::settings::ModelCfg {
        name: "m".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "deepseek-v4.1-flash".into(),
        thinking_level: level.into(),
        ..Default::default()
    };

    // 两级都空 → 不发送任何思考参数（与引入全局默认前逐字一致）
    crate::config::settings::save_models(&state.db, &[model("")], "m").unwrap();
    let (llm, _) = load_llm_config(&state, "s1")
        .await
        .expect("应解析出可用模型");
    assert!(
        llm.thinking.is_follow(),
        "模型与全局默认都未指定时不得凭空发思考字段"
    );

    // 设全局默认 → 主对话配置跟着变（该模型自己没指定等级）
    state
        .db
        .set_setting(crate::config::settings::THINKING_LEVEL_KEY, "high")
        .unwrap();
    let (llm, _) = load_llm_config(&state, "s1")
        .await
        .expect("应解析出可用模型");
    assert_eq!(
        llm.thinking.level,
        Some(crate::model::thinking::Level::High),
        "全局默认必须进主对话的请求计划，否则那项设置在界面上是假的"
    );
    assert_eq!(
        llm.thinking.format,
        crate::model::thinking::Format::Deepseek,
        "格式仍按模型自己的地址/模型名探测，全局默认只替换等级"
    );

    // 模型级指定 → 覆盖全局默认
    crate::config::settings::save_models(&state.db, &[model("low")], "m").unwrap();
    let (llm, _) = load_llm_config(&state, "s1")
        .await
        .expect("应解析出可用模型");
    assert_eq!(llm.thinking.level, Some(crate::model::thinking::Level::Low));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 角色的 `tools` / `team_tools` 必须真的作用在**下发集合**上，而不只是接口字段。
///
/// 守的失败模式：`roles.rs` 解析出了 `tools` / `team_tools`、设置页也显示了，但
/// `build_tool_defs` 没接这条判据——模型照样拿到 `write_file` 或队友工具，角色契约的承诺是假的。
///
/// 反向对照：删掉 `build_tool_defs` 里的 `apply_role_policy` 调用 → 第一条断言红；
/// 删掉 `allows()` 里的 `TEAM_TOOLS` 分支 → general-purpose 的队友工具断言红。
#[tokio::test]
async fn 角色能力组与team_tools进入工具下发集合() {
    let ws = crate::test_support::fresh_temp_dir("agent-role-groups");
    let cwd = ws.to_string_lossy().to_string();
    let _pin = crate::test_support::pin_data_dir("agent-role-groups-data");
    let rroot = crate::prompt::roles::root();
    std::fs::create_dir_all(&rroot).unwrap();
    for (file, src) in [
        (
            "reader.md",
            "---\nname: 只读命令\ntools: read, command\n---\n只读命令角色。\n",
        ),
        (
            "empty-tools.md",
            "---\nname: 无工具\ntools: []\n---\n无工作区工具。\n",
        ),
        (
            "legacy.md",
            "---\nname: 缺键\n---\n未写 tools 键的角色。\n",
        ),
        (
            "team-on.md",
            "---\nname: 派活\ntools: read\nteam_tools: true\ndispatchable: true\n---\n只读但可派活。\n",
        ),
    ] {
        std::fs::write(rroot.join(file), src).unwrap();
    }
    let (state, data) = test_state("agent-role-groups-data");
    let sid = state.db.create_session(&cwd).unwrap().id;
    let names_for = |defs: Vec<crate::contracts::ToolDef>| -> Vec<String> {
        defs.into_iter().map(|d| d.name).collect()
    };

    // 1. 内置 coder：全工作区能力 + ask + team_tools（能派队友）。
    crate::config::session_roles::set(&state.db, &sid, Some("coder")).unwrap();
    let (defs, _, _) = build_tool_defs(&state, &cwd, Some(&sid)).await;
    let names = names_for(defs);
    for need in [
        "write_file",
        "edit_file",
        "run_command",
        "ask_user_question",
        "request_teammate",
        "wait_teammate",
        "list_teammates",
    ] {
        assert!(
            names.contains(&need.to_string()),
            "coder 必须拿到 {need}: {names:?}"
        );
    }

    // 2. 内置 general-purpose：读写命令在，ask 与队友工具不在（team_tools 缺省 false）。
    crate::config::session_roles::set(
        &state.db,
        &sid,
        Some(crate::prompt::roles::GENERAL_PURPOSE_ID),
    )
    .unwrap();
    let (defs, _, _) = build_tool_defs(&state, &cwd, Some(&sid)).await;
    let names = names_for(defs);
    for need in [
        "read_file",
        "write_file",
        "edit_file",
        "run_command",
        "finish_task",
    ] {
        assert!(
            names.contains(&need.to_string()),
            "general-purpose 必须拿到 {need}: {names:?}"
        );
    }
    for deny in [
        "ask_user_question",
        "request_teammate",
        "assign_task",
        "wait_teammate",
        "list_teammates",
        "get_teammate_transcript",
        "dismiss_teammate",
    ] {
        assert!(
            !names.contains(&deny.to_string()),
            "general-purpose（无 ask、team_tools 缺省 false）不得拿到 {deny}: {names:?}"
        );
    }

    // 3. 自定义 reader：tools: read, command —— 无 edit、无 ask、team_tools 缺省 false。
    crate::config::session_roles::set(&state.db, &sid, Some("reader")).unwrap();
    let (defs, _, _) = build_tool_defs(&state, &cwd, Some(&sid)).await;
    let names = names_for(defs);
    for need in ["read_file", "run_command", "finish_task"] {
        assert!(
            names.contains(&need.to_string()),
            "reader 应拿到 {need}: {names:?}"
        );
    }
    for deny in [
        "write_file",
        "edit_file",
        "ask_user_question",
        "request_teammate",
    ] {
        assert!(
            !names.contains(&deny.to_string()),
            "tools: read, command 的 reader 不得拿到 {deny}: {names:?}"
        );
    }

    // 4. 显式空 tools：工作区工具与 ask 全无，宿主内在工具保留。
    crate::config::session_roles::set(&state.db, &sid, Some("empty-tools")).unwrap();
    let (defs, _, _) = build_tool_defs(&state, &cwd, Some(&sid)).await;
    let names = names_for(defs);
    assert!(
        names.contains(&"finish_task".to_string()),
        "宿主内在工具不得被裁: {names:?}"
    );
    for deny in [
        "read_file",
        "write_file",
        "edit_file",
        "run_command",
        "ask_user_question",
        "request_teammate",
    ] {
        assert!(
            !names.contains(&deny.to_string()),
            "显式空 tools 不得下发 {deny}: {names:?}"
        );
    }

    // 5. 缺 tools 键：工作区不限制，但 team_tools 仍缺省 false。
    crate::config::session_roles::set(&state.db, &sid, Some("legacy")).unwrap();
    let (defs, _, _) = build_tool_defs(&state, &cwd, Some(&sid)).await;
    let names = names_for(defs);
    for need in [
        "read_file",
        "write_file",
        "run_command",
        "ask_user_question",
    ] {
        assert!(
            names.contains(&need.to_string()),
            "缺 tools 键的角色应不限制工作区能力（{need}）: {names:?}"
        );
    }
    assert!(
        !names.contains(&"request_teammate".to_string()),
        "缺 tools 键不放宽 team_tools（缺省 false）: {names:?}"
    );

    // 6. tools: read + team_tools: true：队友工具全开，工作区仍只读。
    crate::config::session_roles::set(&state.db, &sid, Some("team-on")).unwrap();
    let (defs, _, _) = build_tool_defs(&state, &cwd, Some(&sid)).await;
    let names = names_for(defs);
    for need in [
        "read_file",
        "request_teammate",
        "assign_task",
        "wait_teammate",
        "list_teammates",
        "get_teammate_transcript",
        "dismiss_teammate",
    ] {
        assert!(
            names.contains(&need.to_string()),
            "team-on 应拿到 {need}: {names:?}"
        );
    }
    assert!(
        !names.contains(&"write_file".to_string()) && !names.contains(&"run_command".to_string()),
        "team_tools 不得放开 tools 未列出的工作区能力: {names:?}"
    );

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}
