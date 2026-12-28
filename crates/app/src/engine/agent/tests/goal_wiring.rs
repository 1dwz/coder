//! Goal 系统与 agent 执行器的接线（G3a）端到端判据。
//!
//! 覆盖四件事（每条都写明守的失败模式与「改坏哪一处会红」）：
//! 1. 目标轮结束 → `finish_turn` 结算 → 宿主自动新建续跑 run；消息三列（goal_id /
//!    goal_revision / goal_turn_id）落在 user / assistant / tool 行上；
//! 2. 取消 run → 目标暂停（用户中断原因），且不再自动续跑；
//! 3. 排队用户消息优先于自动续跑（`run_queue` 里的 run 被 promote 后认领 Goal 许可）；
//! 4. 未配置 LLM（mock 分支）下目标轮会暂停而不是「建 run → mock → 再续跑」自激。

use super::*;

/// 1. 目标轮结束 → 续跑新建 run；消息三列写对；轮次预算用满后 wind-down → usage_limited。
///
/// 守的失败模式：
/// - `finalize_run` 不调 `settle_goal_turn` → 目标永远 active 却不续跑（请求数停在首轮）；
/// - 续跑 run 的 permit 没被 dispatch 认领（`rebind_turn_key` / `begin_turn` 漏一边）→
///   续跑轮的消息三列为空（assistant 行 goal_turn_id 为 None）；
/// - 续跑没有预算闸 → 轮次预算 2 却继续无限新建 run。
///
/// 反向对照：把 `finalize_run` 里的 `goal_host::settle_goal_turn(...)` 删掉 → 目标停在
/// active（turn_count == 0）且请求数只有首轮的 2 条，本用例红。
#[tokio::test]
async fn 目标轮结束后续跑新建run且消息带三列() {
    let (state, base) = test_state("goal-wiring-followup");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    // 三轮：用户首轮（工具 + 收尾）→ 自动续跑收尾 → wind-down 交接轮。
    // `goal_max_turns = 2`：两轮用满后先给一次 wind-down 交接轮，再落 usage_limited。
    let stub = stub_llm(vec![
        sse_tool_call_id("call_1", "list_dir", serde_json::json!({})),
        sse_finish_task(None, "用户轮收尾"),
        sse_finish_task(None, "续跑轮收尾"),
        sse_finish_task(None, "交接轮收尾"),
    ])
    .await;
    point_at_stub(&state, &stub);
    state
        .db
        .set_setting(crate::engine::goal::settings::GOAL_MAX_TURNS_KEY, "2")
        .unwrap();
    let (sid, run_id) = session_with_run(&state, &dir, "把任务做完");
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

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    // 续跑轮由 spawn_run 在后台异步拉起：等目标落 usage_limited（有界轮询，最多 ~5s）。
    let mut snapshot = svc.get_snapshot(&state, &sid).unwrap();
    let mut reached = false;
    for _ in 0..500 {
        snapshot = svc.get_snapshot(&state, &sid).unwrap();
        if snapshot.goal.as_ref().map(|g| g.status)
            == Some(crate::engine::goal::GoalStatus::UsageLimited)
        {
            reached = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        reached,
        "轮次预算用满 + wind-down 交付后必须落 usage_limited（否则续跑停不下来）：{:?}",
        snapshot.goal.as_ref().map(|g| (g.status, g.turn_count))
    );
    let goal = snapshot.goal.clone().expect("目标必须在");
    assert_eq!(
        goal.limit_kind,
        Some(crate::engine::goal::GoalLimitKind::TurnBudget),
        "停因必须记成轮次预算"
    );
    assert_eq!(goal.turn_count, 3, "用户轮 + 续跑轮 + wind-down 轮各记一轮");

    // ---- 消息三列：本轮 permit 写进 user / assistant / tool 行 ----
    let msgs = state.db.list_messages(&sid).unwrap();
    let user_run_msg = msgs
        .iter()
        .find(|m| m.role == "user" && m.content.as_deref() == Some("把任务做完"))
        .expect("首轮用户消息必须在");
    assert_eq!(
        user_run_msg.kind.as_deref(),
        None,
        "真实用户消息不带宿主 kind"
    );
    let t1 = user_run_msg
        .goal_turn_id
        .clone()
        .expect("首轮用户消息必须带 goal_turn_id");
    assert_eq!(
        user_run_msg.goal_id.as_deref(),
        Some(goal.goal_id.as_str()),
        "goal_id 必须与当前目标一致"
    );
    assert_eq!(user_run_msg.goal_revision, Some(goal.revision));
    // 首轮内的 assistant 与 tool 行共用同一 turn_id
    let t1_assistant = msgs
        .iter()
        .find(|m| m.role == "assistant" && m.goal_turn_id.as_deref() == Some(t1.as_str()));
    assert!(
        t1_assistant.is_some(),
        "首轮 assistant 行必须带同一个 goal_turn_id"
    );
    let t1_tool = msgs
        .iter()
        .find(|m| m.role == "tool" && m.goal_turn_id.as_deref() == Some(t1.as_str()));
    assert!(
        t1_tool.is_some(),
        "首轮 tool 结果行必须带同一个 goal_turn_id"
    );
    // 自动续跑轮：user 行 kind=goal_continuation、正文以续跑提示开头、turn_id 与首轮不同；
    // 该轮的 assistant 行也带同一个新 turn_id（= 续跑 run 认领到了 permit）。
    let continuations: Vec<_> = msgs
        .iter()
        .filter(|m| {
            m.role == "user" && m.kind.as_deref() == Some(crate::engine::goal::CONTINUATION_KIND)
        })
        .collect();
    assert_eq!(
        continuations.len(),
        2,
        "应有两次自动续跑轮（普通续跑 + wind-down 交接轮），实际 {}",
        continuations.len()
    );
    for m in &continuations {
        let content = m.content.as_deref().unwrap_or_default();
        assert!(
            crate::engine::goal::is_continuation_prompt(content),
            "续跑消息必须命中续跑正文判据: {content}"
        );
        let tid = m
            .goal_turn_id
            .clone()
            .expect("续跑用户消息必须带 goal_turn_id");
        assert_ne!(tid, t1, "续跑轮必须是新的 turn_id（一轮一个 permit）");
        assert_eq!(m.goal_id.as_deref(), Some(goal.goal_id.as_str()));
        let has_assistant = msgs
            .iter()
            .any(|r| r.role == "assistant" && r.goal_turn_id.as_deref() == Some(tid.as_str()));
        assert!(
            has_assistant,
            "续跑轮的 assistant 行必须带同一个 turn_id {tid}（permit 没被 dispatch 认领？）"
        );
    }

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 2. 取消 run → 目标暂停（用户中断原因），且不自动续跑。
///
/// 守的失败模式：`finalize_run` 对 cancelled 只落终态不结算目标 → 目标停在 active，
/// 且被取消 run 的 permit 没释放（后续续跑被那张永不结算的许可挡住）。
///
/// 反向对照：把 `settle_goal_turn` 的 `"cancelled"` 分支删掉 → 状态断言红（仍 active）。
#[tokio::test]
async fn 取消run把active目标暂停() {
    let (state, dir) = test_state("goal-wiring-cancel");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let svc = crate::engine::goal::service(&state);
    svc.dispatch(
        &state,
        &sid,
        crate::engine::goal::GoalControlRequest::Create {
            objective: "取消目标".into(),
        },
        false,
    )
    .unwrap();
    let run = db.create_run(&sid, "会取消的任务", None).unwrap();
    let sink = state
        .runs
        .ensure_active(&run.id, &sid)
        .expect("注册活跃 entry");
    db.update_run_status(&run.id, "running").unwrap();
    assert!(
        svc.begin_turn(&state, &sid, &run.id).is_some(),
        "前提：本轮认领了目标许可"
    );
    state.runs.request_cancel(&run.id);
    assert!(sink.cancelled(), "前提：取消信号已到达 sink");

    let out = finalize_run(&state, &run.id, &sink, None, &sid).await;
    assert!(out.is_none(), "被取消的 run 没有最终文本");

    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().status,
        "cancelled",
        "run 必须落 cancelled 终态"
    );
    let snapshot = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snapshot.goal.expect("目标必须还在");
    assert_eq!(
        goal.status,
        crate::engine::goal::GoalStatus::Paused,
        "取消 → 目标暂停（不是停在 active 等续跑）"
    );
    assert_eq!(
        goal.last_reason.as_deref(),
        Some(crate::engine::goal::protocol::GOAL_PAUSE_REASON_USER_INTERRUPT),
        "暂停原因必须是用户中断"
    );
    assert_eq!(
        db.latest_run(&sid).unwrap().map(|r| r.id),
        Some(run.id.clone()),
        "取消后不得再建出续跑 run"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 3. 排队用户消息优先于自动续跑：promoted 的用户 run 认领 Goal 许可，续跑让位。
///
/// 守的失败模式：首轮结束时自动续跑先抢到许可/先建 run → 排队的用户消息被挤到后面
/// （用户明确排的队输给系统自动续跑）；或续跑被 SessionBusy 拒掉后直接丢弃、用户 run
/// 反而拿不到 permit（二者都表现为：`permit_for_turn(r2)` 为 None 或 R2 不存在）。
///
/// 反向对照：把 `finalize_run` 里的 `resume_after_run` 挪到 `settle_after_run` 之前、
/// 且让 `start_goal_turn` 不等 SessionBusy 而是按普通失败处理（不再 defer）→
/// 过程也仍会被 promote，但 `R2` 认领许可的断言取决于 `begin_turn` 能拿到空许可；
/// 若把 `settle_after_run`（promote）删掉 → R2 不存在、本用例红。
#[tokio::test]
async fn 排队的用户消息优先于自动续跑() {
    let (state, base) = test_state("goal-wiring-queued");
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    // 闸门：放行首轮请求；第二个请求（promoted 的用户 run）挂住 —— 此时它的 dispatch
    // 已经认领了许可、它还是本轮唯一活跃 run，断言据此可判。
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(
        vec![
            sse_finish_task(None, "首轮收尾"),
            sse_finish_task(None, "排队任务收尾"),
        ],
        Some(gate.clone()),
        false,
    )
    .await;
    point_at_stub(&state, &stub);
    let (sid, run1) = session_with_run(&state, &dir, "首轮任务");
    let svc = crate::engine::goal::service(&state);
    svc.dispatch(
        &state,
        &sid,
        crate::engine::goal::GoalControlRequest::Create {
            objective: "排队优先".into(),
        },
        false,
    )
    .unwrap();
    // 用户排了一条消息（run_queue）；它必须在首轮结束后优先于自动续跑被拉起。
    state.db.enqueue_run(&sid, "排队任务", None).unwrap();

    gate.add_permits(1); // 只放行首轮请求
    spawn_run(state.clone(), run1.clone()).await.unwrap();

    // 等 Promoted 的用户 run 出现并认领 Goal 许可（它的 dispatch 已跑过 begin_turn+消息落库，
    // 正卡在第二个 LLM 请求的闸门上）。
    let mut r2: Option<String> = None;
    for _ in 0..500 {
        if let Ok(Some(latest)) = state.db.latest_run(&sid) {
            if latest.id != run1
                && latest.user_content == "排队任务"
                && svc.permit_for_turn(&state, &sid, &latest.id).is_some()
            {
                r2 = Some(latest.id);
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let r2 = r2.expect("排队的用户 run 必须被 promote 并认领 Goal 许可（不能输给自动续跑）");
    assert_ne!(r2, run1);

    // 用户 run 是本轮唯一活跃 run，且许可在它手里（不是被续跑占着）。
    assert_eq!(state.runs.active_run_for_session(&sid), Some(r2.clone()));
    // 目标仍是 active 且只结算了首轮（续跑被延后，没有多出 run）。
    let snapshot = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snapshot.goal.expect("目标仍在");
    assert_eq!(goal.status, crate::engine::goal::GoalStatus::Active);
    assert_eq!(goal.turn_count, 1, "只有首轮结算了；用户 run 还在跑");
    // 用户 run 的用户消息也带三列（它是 Goal 轮）。
    let rows = state.db.list_messages(&sid).unwrap();
    let r2_user = rows
        .iter()
        .find(|m| m.role == "user" && m.content.as_deref() == Some("排队任务"))
        .expect("排队消息必须已落成 user 行");
    assert_eq!(
        r2_user.kind.as_deref(),
        None,
        "排队的用户正文不是宿主续跑提示"
    );
    let expected_turn = svc.permit_for_turn(&state, &sid, &r2).unwrap().turn_id;
    assert_eq!(
        r2_user.goal_turn_id.as_deref(),
        Some(expected_turn.as_str())
    );

    // 放行剩余请求让后台任务收尾（不等待结果：断言已完成；这里只避免悬挂任务拖住进程）。
    gate.add_permits(4);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 4. 未配置 LLM（mock 分支）下目标轮会暂停，而不是「建 run → mock → 再续跑」自激。
///
/// 守的失败模式：mock 路径把目标轮当正常 done 收尾 → `finish_turn` 排下一轮续跑 →
/// 新 run 又是 mock → 每轮零 token（预算永不花光）→ 无限建 run 刷库吃 CPU。
///
/// 反向对照：把 `run_exec_inner` mock 分支里的 `pause_active_goal_for` 删掉 → 目标保持
/// active（且续跑无限），本用例红。
#[tokio::test]
async fn 目标轮遇mock分支暂停而不是自激() {
    let (state, dir) = test_state("goal-wiring-mock");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    db.rename_session(&sid, "mock 会话").unwrap();
    // 不配置任何模型 → run_exec 走 mock 分支。
    let svc = crate::engine::goal::service(&state);
    svc.dispatch(
        &state,
        &sid,
        crate::engine::goal::GoalControlRequest::Create {
            objective: "mock 目标".into(),
        },
        false,
    )
    .unwrap();
    let run = db.create_run(&sid, "跑一轮", None).unwrap();
    spawn_run(state.clone(), run.id.clone()).await.unwrap();

    let snapshot = svc.get_snapshot(&state, &sid).unwrap();
    let goal = snapshot.goal.expect("目标仍在");
    assert_eq!(
        goal.status,
        crate::engine::goal::GoalStatus::Paused,
        "未配置 LLM 时目标必须暂停（否则续跑自激）"
    );
    assert!(
        goal.last_reason.unwrap_or_default().contains("未配置 LLM"),
        "暂停原因必须说清是未配置 LLM"
    );
    assert_eq!(
        db.latest_run(&sid).unwrap().map(|r| r.id),
        Some(run.id.clone()),
        "不得再建出续跑 run"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
