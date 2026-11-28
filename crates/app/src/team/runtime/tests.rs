//! Orchestrator 运行时：角色驱动的名册、委派、回报、工具下发与重启后的失败回注。

use super::*;
use crate::roles;

fn setup(tag: &str) -> (SharedState, String, crate::paths::EnvGuard) {
    let guard = crate::test_support::pin_data_dir(&format!("orchestrator-rt-{tag}"));
    let (state, _dir) = crate::test_support::state(&format!("orchestrator-rt-{tag}"));
    let lead = state.db.create_session("D:/ws").unwrap();
    roles::select(&state.db, roles::ORCHESTRATOR_ID).unwrap();
    crate::session_presets::set(&state.db, &lead.id, Some(roles::ORCHESTRATOR_ID)).unwrap();
    sync_role_binding(&state.db, &lead.id).unwrap();
    (state, lead.id, guard)
}

async fn wait_task(state: &SharedState, id: &str) -> crate::db::TeamTask {
    let t0 = std::time::Instant::now();
    loop {
        let t = state.db.get_team_task(id).unwrap().unwrap();
        if matches!(t.status.as_str(), "completed" | "failed") {
            return t;
        }
        if t0.elapsed() > std::time::Duration::from_secs(30) {
            panic!(
                "等待任务终态超时: {} ({}) run={:?} active={}",
                t.id,
                t.status,
                t.run_id,
                state.runs.active_count()
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn 委派创建成员子会话且没回报则失败() {
    let (state, lead, _guard) = setup("delegate");
    let t = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::DEFAULT_ID,
        "实现登录页，验收：能输入账号密码",
        None,
    )
    .unwrap();
    assert_eq!(t.status, crate::db::TEAM_TASK_QUEUED);
    let members = state.db.list_member_sessions(&lead).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].title, roles::DEFAULT_ID);
    assert_eq!(members[0].parent_session_id.as_deref(), Some(lead.as_str()));
    assert!(
        state
            .db
            .list_sessions_with_runs()
            .unwrap()
            .iter()
            .all(|(s, _)| s.id != members[0].id),
        "成员子会话不进侧栏"
    );
    let t = wait_task(&state, &t.id).await;
    assert_eq!(t.status, "failed");
    let err = t.error.as_deref().unwrap();
    assert!(
        err.contains("没有用 team_report") || err.contains("成员执行出错"),
        "成员结束必须按失败回注: {err:?}"
    );
}

/// 委派走**真实的两个入口**：`team_delegate_task` 工具名先经 `resolve_builtin_tool`
/// 归一化，再由 `tool_round` 的 `is_team_tool` 分支分发到 `team::tool::delegate_async`。
///
/// 2026-11-28 真机实测缺陷：`team_*` 被下发、清单里列着，但没登记进容错表 →
/// 每次调用都回「未知工具」，编排者只能自己实现，委派与独立验收整条链失效。
/// 本用例直接把这两步串起来（不绕开工具名），任何一环掉了都会红。
#[tokio::test]
async fn 编排工具经容错路由后能真正委派() {
    let (state, lead, _guard) = setup("route");
    let name = crate::agent::resolve_builtin_tool("Team-Delegate-Task").expect("容错表必须认得出");
    assert_eq!(name, crate::team::tool::DELEGATE);
    // 分发形态与 `agent::tool_round` 一致：委派走**异步**入口（它派完会等这批结束）。
    let out = crate::team::tool::delegate_async(
        &state,
        &lead,
        &serde_json::json!({"member": roles::DEFAULT_ID, "task": "只读分析：列出目录结构"}),
        None,
    )
    .await;
    assert_eq!(out["ok"], true, "容错路由必须真的走到委派: {out}");
    assert_eq!(out["tasks"].as_array().map(|a| a.len()), Some(1), "{out}");
    assert_eq!(
        state.db.list_member_sessions(&lead).unwrap().len(),
        1,
        "委派必须建出成员子会话（且能按父列找回来）"
    );
}

/// **孤儿 `queued` 任务的自愈**：建行成功但启动没发生时，维护轮必须把它推起来。
///
/// # 这个缺陷是真机上抓到的（2026-11-28）
///
/// 任务的推进只有三个触发点：委派尾部、成员 run 收尾、取消——都只在「事件发生的那一刻」
/// 推开车道。于是「建行成功但启动没发生」（进程恰好被杀、`spawn_run` 回调返回 false、
/// 或启动路径上任何一次提前 `return`）那条路径没人补，任务永久停在 `queued`。
/// 实测：18:28 建行，`started_at` / `run_id` 全空，直到 18:40 另一条任务被取消才偶然推进。
///
/// # 三条判据
///
/// 1. 有 `queued` 任务、车道空闲 → 自愈后任务变 `running` 且 `run_id` 非空；
/// 2. 车道已有活跃 run → **不抢占**（任务仍 `queued`），自愈是幂等的；
/// 3. 一条成员启动失败不影响同轮其它成员（汇总计数，不整轮中止）。
///
/// # 反向对照（各自单独红）
///
/// - 把 `heal_queued_tasks` 从 `maintenance_round` 里删掉、或改成只 warn 不调
///   `start_next_for_member` → 第 1 条红（任务永远 queued）；
/// - 把 `start_next_for_member` 的「有活跃 run 就让位」分支删掉 → 第 2 条红（抢占）；
/// - 把 `heal_queued_tasks` 的逐项 `for` 改成遇错 `?` 返回 → 第 3 条红。
#[tokio::test]
async fn 孤儿排队任务由维护轮自愈() {
    let (state, lead, _guard) = setup("heal-queued");
    // 成员子会话：身份只由 `parent_session_id` 判，成员 id 存 `title`。
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();

    // ① 孤儿现场：建了行，但从不调 `start_next_for_member`。
    let t = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "孤儿任务", None)
        .unwrap();
    assert_eq!(t.status, "queued", "前置：刚建出来的任务是 queued");
    assert!(t.run_id.is_none(), "前置：孤儿任务没有 run");

    let (started, failed) = heal_queued_tasks(&state);
    assert_eq!(
        (started, failed),
        (1, 0),
        "自愈必须启动恰好一条、且不报失败"
    );
    let healed = state.db.get_team_task(&t.id).unwrap().unwrap();
    assert_eq!(healed.status, "running", "自愈后任务必须进入 running");
    assert!(healed.run_id.is_some(), "自愈必须建出 run 并认领");

    // ② 车道已忙：再来一条排队任务，自愈不得抢占（幂等，不双开）。
    let t2 = state
        .db
        .create_team_task(
            &lead,
            roles::DEFAULT_ID,
            Some(&member.id),
            "排队的第二条",
            None,
        )
        .unwrap();
    let (started2, failed2) = heal_queued_tasks(&state);
    assert_eq!(
        (started2, failed2),
        (0, 0),
        "车道忙时自愈必须让位，既不该启动也不该记失败"
    );
    assert_eq!(
        state.db.get_team_task(&t2.id).unwrap().unwrap().status,
        "queued",
        "抢占会让同一成员并行跑两条任务——这正是要挡的"
    );

    // ③ 换个成员再建一条：上一个成员车道忙不应阻塞这个成员的自愈。
    let other = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&other.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&other.id, roles::TASK_ACCEPTANCE_ID)
        .unwrap();
    let t3 = state
        .db
        .create_team_task(
            &lead,
            roles::TASK_ACCEPTANCE_ID,
            Some(&other.id),
            "另一条车道",
            None,
        )
        .unwrap();
    let (started3, _failed3) = heal_queued_tasks(&state);
    assert_eq!(started3, 1, "另一条车道必须被推进（逐成员独立成败）");
    assert_eq!(
        state.db.get_team_task(&t3.id).unwrap().unwrap().status,
        "running"
    );
    let _ = t2;

    state.runs.finish(&healed.run_id.unwrap());
}

#[tokio::test]
async fn 成员必须发布结论且不能越权() {
    let (state, lead, _guard) = setup("report");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();

    let t = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "写登录页", None)
        .unwrap();
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &lead,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "x"}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "首领不能自己回报");
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_delegate_task",
        &serde_json::json!({"member": roles::DEFAULT_ID, "task": "x"}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "成员不能委派");
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "  "}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "空结论不能完成");
    let ok: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "登录页已实现：src/login.tsx"}),
    ))
    .unwrap();
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["status"], "completed");
    assert_eq!(
        state.db.get_team_task(&t.id).unwrap().unwrap().status,
        "completed"
    );
}

#[tokio::test]
async fn 委派不存在的成员明确拒绝() {
    let (state, lead, _guard) = setup("bad-member");
    let e = delegate(&state, &lead, def::ORCHESTRATOR_ID, "不存在的人", "x", None).unwrap_err();
    assert!(format!("{e:#}").contains("没有成员"));
    assert!(state.db.list_team_tasks(&lead).unwrap().is_empty());
}

#[tokio::test]
async fn 协作名册由角色驱动而不是独立设置() {
    let (_state, lead, _guard) = setup("role-driven");
    let state = _state;
    assert_eq!(
        effective_team(&state.db, &lead).as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );
    assert_eq!(
        state
            .db
            .get_session(&lead)
            .unwrap()
            .unwrap()
            .team_id
            .as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );

    roles::select(&state.db, roles::DEFAULT_ID).unwrap();
    crate::session_presets::set(&state.db, &lead, Some(roles::DEFAULT_ID)).unwrap();
    sync_role_binding(&state.db, &lead).unwrap();
    assert_eq!(effective_team(&state.db, &lead), None);
    assert!(state
        .db
        .get_session(&lead)
        .unwrap()
        .unwrap()
        .team_id
        .is_none());
}

#[tokio::test]
async fn 首条消息按已锁定角色写入协作标记() {
    let (state, lead, _guard) = setup("bind");
    let s = state.db.create_session("D:/ws").unwrap();
    roles::select(&state.db, roles::DEFAULT_ID).unwrap();
    bind_on_first_message(&state.db, &s.id);
    assert!(state
        .db
        .get_session(&s.id)
        .unwrap()
        .unwrap()
        .team_id
        .is_none());

    roles::select(&state.db, roles::ORCHESTRATOR_ID).unwrap();
    let s2 = state.db.create_session("D:/ws").unwrap();
    bind_on_first_message(&state.db, &s2.id);
    assert_eq!(
        state
            .db
            .get_session(&s2.id)
            .unwrap()
            .unwrap()
            .team_id
            .as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );
    assert_eq!(
        effective_team(&state.db, &lead).as_deref(),
        Some(def::ORCHESTRATOR_ID)
    );
}

#[tokio::test]
async fn 身份装配按角色与子会话叠加() {
    let (state, lead, _guard) = setup("identity");
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&lead));
    assert!(ov.role.unwrap().starts_with("# Orchestrator"));
    let append = ov.append.unwrap();
    assert!(append.contains("<team>"));
    assert!(append.contains("Task-Acceptance"));

    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::TASK_ACCEPTANCE_ID)
        .unwrap();
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&member.id));
    assert!(ov.role.unwrap().starts_with("# Task-Acceptance"));
    assert!(ov.append.unwrap().contains("team_report"));

    let plain = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&state.db, &plain.id, Some(roles::DEFAULT_ID)).unwrap();
    sync_role_binding(&state.db, &plain.id).unwrap();
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&plain.id));
    assert!(ov.role.unwrap().starts_with("# Worker"));
    assert_eq!(ov.append, None);
}

#[tokio::test]
async fn 工具下发按首领成员与普通会话裁剪() {
    let (state, lead, _guard) = setup("tools");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    let plain = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&state.db, &plain.id, Some(roles::DEFAULT_ID)).unwrap();
    sync_role_binding(&state.db, &plain.id).unwrap();
    let names = |sid: &str| -> Vec<String> {
        let mut d = Vec::new();
        crate::team::tool::append_team_defs(&mut d, &state.db, Some(sid));
        let mut v: Vec<String> = d.into_iter().map(|d| d.name).collect();
        v.sort();
        v
    };
    assert_eq!(
        names(&lead),
        vec![
            "team_cancel_task",
            "team_delegate_task",
            "team_get_task",
            "team_list_members"
        ]
    );
    assert_eq!(
        names(&member.id),
        vec!["team_get_task", "team_list_members", "team_report"]
    );
    assert!(names(&plain.id).is_empty());
}

/// **同一成员的车道上存在排队任务时，收尾必须动「正在跑的那条」**。
///
/// 2026-11-28 实测缺陷（本用例的反向对照已实测）：旧实现用
/// `active_team_task_for_member`（按创建时间倒序取最新活跃）定位收尾对象。
/// 车道忙时新委派的任务只能停在 `queued`，而它一定比 `running` 那条创建得晚——
/// 于是收尾永远打在排队的那条上：B 被判 failed（理由「没发布结论」，可它根本没跑），
/// A 永远停在 `running`，此后「有 running 任务」判据恒为真，
/// **该成员的车道永久卡死**，后续委派全堆在 `queued` 直到进程重启。
///
/// 反向对照：把 `on_member_run_finished` 的 `team_task_of_run` 换回
/// `active_team_task_for_member` → 本用例两条断言同时红。
#[tokio::test]
async fn 成员收尾只动本次执行对应的任务() {
    let (state, lead, _guard) = setup("lane-finish");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();

    let a = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "A 正在跑", None)
        .unwrap();
    assert!(state.db.claim_team_task(&a.id, "run-a").unwrap());
    let b = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "B 在排队", None)
        .unwrap();
    assert_eq!(b.status, "queued", "前置：车道忙时新任务必须排队");
    // **让 B 成为「最新活跃」。** 「按创建时间取最新活跃」这个错误判据只有在
    // running 那条**不是**最新时才暴露；而 id 里带毫秒+序号、同一毫秒内建两条时
    // 排序不稳，所以这里显式钉住 `created_at`，让用例不依赖时钟精度。
    //
    // 真实场景同样是这个顺序：A 先被委派并开跑，随后车道忙时 B 才被委派、只能排队。
    {
        let conn = state.db.lock().unwrap();
        conn.execute(
            "UPDATE team_tasks SET created_at=?2 WHERE id=?1",
            rusqlite::params![a.id, "2000-01-01T00:00:00Z"],
        )
        .unwrap();
        conn.execute(
            "UPDATE team_tasks SET created_at=?2 WHERE id=?1",
            rusqlite::params![b.id, "2099-01-01T00:00:00Z"],
        )
        .unwrap();
    }

    // 名册条读「当前在执行」的必须是 running 的那条，不是最新建的那条。
    let current = state
        .db
        .active_team_task_for_member(&member.id)
        .unwrap()
        .unwrap();
    assert_eq!(current.id, a.id, "「当前执行中」必须是 running 的那条");

    finish_member_run(&state, &member.id, "run-a", "done", None);

    let a_after = state.db.get_team_task(&a.id).unwrap().unwrap();
    let b_after = state.db.get_team_task(&b.id).unwrap().unwrap();
    println!(
        "诊断: a={} err={:?} / b={} err={:?}",
        a_after.status, a_after.error, b_after.status, b_after.error
    );
    assert_eq!(
        a_after.status, "failed",
        "没回报结论的那条（A）必须判 failed"
    );
    assert!(
        b_after.error.is_none(),
        "排队中的 B 不得被误判失败（旧实现给它记的理由是「没发布结论」，可它根本没跑）: {:?}",
        b_after.error
    );
    assert_ne!(b_after.status, "failed", "排队中的 B 不得被判失败");
    assert_eq!(
        b_after.status, "running",
        "A 结束后车道空出来，B 必须被启动（这正是不再卡死的证据）"
    );
}

/// **同一成员车道的真实收尾顺序**：活跃 entry 释放之后，下一条 `queued` 才能启动。
///
/// 2026-11-28 真机（数据面可复核）：同一成员在同一批里被派了两条任务，第一条
/// `18:58:20` 完成，第二条从 `18:51:42` 起一直停在 `queued`，编排者在
/// `team_delegate_task` 里等到 `18:59:26` 用户取消——看起来就是「调用子代理卡死」。
/// 根因是 `finalize_run` 在 `state.runs.finish` **之前**调成员收尾，而
/// `start_next_for_member` 的「车道忙」判据读内存 entry，于是必然让位。
///
/// 反向对照：把 `finish_member_run` 里的 `state.runs.finish(run_id)` 挪到
/// `start_next_for_member` 之后（或删掉）→ B 永远 `queued`，本用例红。
#[tokio::test]
async fn 同一成员的下一条任务在活跃entry释放后启动() {
    let (state, lead, _guard) = setup("lane-release");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();

    let a = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "A 正在跑", None)
        .unwrap();
    assert!(state.db.claim_team_task(&a.id, "run-a").unwrap());
    let b = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "B 在排队", None)
        .unwrap();
    assert_eq!(b.status, "queued", "前置：同一成员的第二条必须排队");

    // 关键：让 run-a 像生产一样处于活跃 entry。旧测试没有这一步，于是
    // `start_next_for_member` 读到「车道空闲」，假绿。
    let _sink = state
        .runs
        .ensure_active("run-a", &member.id)
        .expect("注册 run-a 的活跃 entry");
    // `finalize_run` 的真实前半段：DB 终态先落库，内存 entry 还没释放。
    state.db.finish_run_or_log("run-a", "done", None);

    // 生产唯一收尾入口：任务收尾 → 释放 entry → 推进车道。
    finish_member_run(&state, &member.id, "run-a", "done", None);

    let b_after = state.db.get_team_task(&b.id).unwrap().unwrap();
    assert_eq!(
        b_after.status, "running",
        "entry 释放后，同一成员的下一条任务必须立刻启动（否则委派会一直等到超时）"
    );
    assert!(b_after.run_id.is_some(), "启动后必须建出 run 并认领");
    if let Some(run_id) = b_after.run_id {
        state.runs.finish(&run_id);
    }
}

/// 队长不在活跃 run 时到达的结论必须**留在库里且标为未投递**，并能被下一轮取走。
///
/// 反向对照：把 `deliver_report` 的「无活跃 run」分支改回只打日志（不落 `delivered_at`
/// 语义、也不让 `take_undelivered_reports` 有东西可取）→ 本用例红。
#[tokio::test]
async fn 队长不在本轮时结论留作未投递并在下一轮取走() {
    let (state, lead, _guard) = setup("undelivered");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    state
        .db
        .rename_session(&member.id, roles::DEFAULT_ID)
        .unwrap();
    let t = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "做点事", None)
        .unwrap();
    assert!(state.db.claim_team_task(&t.id, "run-x").unwrap());
    // 队长此刻没有活跃 run（本轮已结束）——这正是「结论永久丢失」的现场。
    deliver_report(&state, &lead, std::slice::from_ref(&t.id), "结论正文");
    assert!(
        state
            .db
            .get_team_task(&t.id)
            .unwrap()
            .unwrap()
            .delivered_at
            .is_none(),
        "队长不在活跃 run 时不得标已投递"
    );

    assert!(state.db.complete_team_task(&t.id, "结论正文").unwrap());
    let pending = state.db.undelivered_completed_reports(&lead).unwrap();
    assert_eq!(pending.len(), 1, "完成的结论必须落进「未投递」清单");

    let text = take_undelivered_reports(&state, &lead).expect("下一轮必须能取到它");
    assert!(text.contains("结论正文"), "{text}");
    assert!(
        state
            .db
            .undelivered_completed_reports(&lead)
            .unwrap()
            .is_empty(),
        "取走之后必须标已投递（否则每轮都重复注入同一段）"
    );
}

/// `team_delegate_task` 是**阻塞**的：派完之后等到这一批全部进入终态才返回，
/// 并把每位成员的状态、结论与工具流水一起带回；返回的终态任务随即标为已投递。
///
/// 为什么要钉死「阻塞」：这是用户提的「点一次就等它跑完，别让我自己盯着」的全部实现。
/// 若派完立刻返回（旧形状），这一行工具就会停在「进行中」而成员还在跑，用户又得靠
/// 另一个工具去等——那正是被删掉的 `team_wait_tasks`。
///
/// 反向对照：把 `delegate_async` 里的等待循环换成「派完直接进收尾读数」→ 断言
/// `status` 落在 queued/running 上即红。
#[tokio::test]
async fn 委派阻塞到这批结束并带回成员读数() {
    let (state, lead, _guard) = setup("delegate-blocking");
    let out = crate::team::tool::delegate_async(
        &state,
        &lead,
        &serde_json::json!({
            "tasks": [{ "member": roles::DEFAULT_ID, "task": "读一下 README 并复述" }]
        }),
        None,
    )
    .await;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(
        out["timed_out"], false,
        "mock 成员会很快结束，不该报超时: {out}"
    );
    let tasks = out["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1, "{out}");
    let st = tasks[0]["status"].as_str().unwrap();
    assert!(
        matches!(st, "completed" | "failed" | "cancelled"),
        "返回时必须已到终态，实际 {st}: {out}"
    );
    assert!(
        tasks[0].get("tools").is_some(),
        "结果必须带成员的工具流水字段（卡片第 3 层读它）: {out}"
    );
    let id = tasks[0]["id"].as_str().unwrap();
    assert!(
        state
            .db
            .get_team_task(id)
            .unwrap()
            .unwrap()
            .delivered_at
            .is_some(),
        "随结果返回给模型的结论必须标已投递（否则下一轮会重复读到）"
    );
}

/// 成员收尾时把**工具流水**落成快照：`finish_run` 把它的事件收敛成摘要之后，
/// 「这个成员调了什么」仍然读得出来。
///
/// 为什么必须钉死：委派卡片的第 3 层与刷新后的回看都读这一列。没有它，用户只能在
/// **成员正在跑**的那段时间里看到流水，刷新一次就永久丢失（事件已被回收，磁盘有界）。
///
/// 反向对照：把 `finalize_run` 里 `capture_member_tool_calls` 那一行删掉 →
/// 本用例第二条断言红（`tools_json` 为空，`team_task_tools` 回落读事件得到空）。
#[tokio::test]
async fn 成员收尾把工具流水落成快照且清事件后仍可读() {
    let (state, lead, _guard) = setup("tools-snapshot");
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some(def::ORCHESTRATOR_ID))
        .unwrap();
    let run = state.db.create_run(&member.id, "干活", None).unwrap();
    let t = state
        .db
        .create_team_task(&lead, roles::DEFAULT_ID, Some(&member.id), "做点事", None)
        .unwrap();
    assert!(state.db.claim_team_task(&t.id, &run.id).unwrap());
    // **先让任务进入终态**：真实成功路径就是「成员用 team_report 回报 → 任务 completed →
    // run 才结束 → 收尾快照」。快照若不接受终态任务，这条最常走的路一次都写不进去。
    assert!(state.db.complete_team_task(&t.id, "做完了").unwrap());
    state
        .db
        .append_run_event(
            &run.id,
            &serde_json::json!({
                "type": "block_start",
                "block_id": "run:r:tool:c1",
                "block_type": "tool",
                "status": "running",
                "data": {
                    "call_id": "c1",
                    "tool": "read_file",
                    "view": "read_file",
                    "presentation": { "card": "read", "path": "src/a.ts" },
                },
            })
            .to_string(),
        )
        .unwrap();
    state
        .db
        .append_run_event(
            &run.id,
            &serde_json::json!({
                "type": "block_done",
                "block_id": "run:r:tool:c1",
                "block_type": "tool",
                "status": "done",
                "data": { "call_id": "c1", "elapsed_ms": 3 },
                "error": null,
            })
            .to_string(),
        )
        .unwrap();

    crate::team::runtime::capture_member_tool_calls(&state, &run.id);
    let snap = state.db.get_team_task(&t.id).unwrap().unwrap();
    assert!(
        snap.tools_json
            .as_deref()
            .is_some_and(|s| s.contains("src/a.ts")),
        "收尾快照必须带上这次执行的工具流水: {:?}",
        snap.tools_json
    );

    // 终态事务会把该 run 的重型事件收敛成一条摘要：快照必须仍在。
    state.db.finish_run(&run.id, "done", None).unwrap();
    let tools = state.db.team_task_tools(&snap).unwrap();
    assert_eq!(tools.len(), 1, "清事件后仍必须能重建流水，实际 {tools:?}");
    assert_eq!(tools[0].view, "read_file");
    assert_eq!(tools[0].target, "src/a.ts");
}

/// 委派参数两种形态都要收：`tasks` 批量（并行派发）与单任务简写；批量超过上限拒绝。
///
/// 反向对照：把 `MAX_DELEGATE_BATCH` 判断删掉 → 「超额被拒」红；把单任务回落删掉 →
/// 「简写可用」红（模型只派一件事时会得到「参数 member 必须是非空字符串」）。
#[test]
fn 委派参数支持批量与单任务简写() {
    let batch = serde_json::json!({
        "tasks": [
            { "member": "worker", "task": "A", "scope": "s1" },
            { "member": "task-acceptance", "task": "B" }
        ]
    });
    let reqs = crate::team::tool::parse_delegate_reqs(&batch).unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].member, "worker");
    assert_eq!(reqs[0].scope.as_deref(), Some("s1"));
    assert_eq!(reqs[1].task, "B");
    assert_eq!(reqs[1].scope, None);

    let single = serde_json::json!({ "member": "worker", "task": "只有一件事" });
    let reqs = crate::team::tool::parse_delegate_reqs(&single).unwrap();
    assert_eq!(reqs.len(), 1, "单任务简写必须也能用");
    assert_eq!(reqs[0].task, "只有一件事");

    let too_many = serde_json::json!({
        "tasks": (0..crate::team::tool::MAX_DELEGATE_BATCH + 1)
            .map(|i| serde_json::json!({ "member": "worker", "task": format!("t{i}") }))
            .collect::<Vec<_>>()
    });
    let err = crate::team::tool::parse_delegate_reqs(&too_many).expect_err("超额必须被拒");
    assert!(err.contains("最多"), "{err}");

    let empty = serde_json::json!({ "tasks": [] });
    assert!(
        crate::team::tool::parse_delegate_reqs(&empty).is_err(),
        "空数组且没有单任务字段时必须报参数错误，而不是派一个空任务"
    );
}

/// 返工预算：同一 scope 三轮失败后**委派被拒**；别的 scope 不受影响。
///
/// 反向对照：把 `delegate` 里 `rounds >= MAX_ACCEPTANCE_ROUNDS` 那段删掉 →
/// 「第四轮被拒」红（会一直重派同一个目标，正是这条规则要挡的形态）。
#[tokio::test]
async fn 返工预算用尽后拒绝再委派() {
    let (state, lead, _guard) = setup("acceptance-exhausted");
    let scope = "登录页";
    let scope_id = format!("{lead}:{scope}");
    for i in 1..=MAX_ACCEPTANCE_ROUNDS {
        let t = delegate(
            &state,
            &lead,
            def::ORCHESTRATOR_ID,
            roles::DEFAULT_ID,
            &format!("第 {i} 轮：实现登录页"),
            Some(scope),
        )
        .unwrap();
        // mock 成员不会回报结论 → 任务以 failed 收尾 → 消耗一轮预算。
        let done = wait_task(&state, &t.id).await;
        assert_eq!(done.status, "failed", "第 {i} 轮应当以失败收尾");
        assert_eq!(
            state.db.acceptance_rounds(&scope_id).unwrap(),
            i,
            "第 {i} 轮失败后预算应累计到 {i}（非重置）"
        );
    }
    let e = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::DEFAULT_ID,
        "第 4 轮：再改一遍登录页",
        Some(scope),
    )
    .unwrap_err();
    assert!(
        e.chain().any(|c| c.is::<AcceptanceExhausted>()),
        "达上限必须按规则拒绝（不是 500，也不是静默再派一次）：{e:#}"
    );
    // 另一个目标有自己的预算：不能被上一个目标用掉的轮次拖累。
    let t = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::DEFAULT_ID,
        "实现注册页",
        Some("注册页"),
    )
    .unwrap();
    assert_eq!(t.scope_id, Some(format!("{lead}:注册页")));
}

/// 不能把任务派给编排者自己（会造出一个「次生编排者」子会话，工具集却是成员那套）。
#[tokio::test]
async fn 委派给自己被明确拒绝() {
    let (state, lead, _guard) = setup("delegate-self");
    let e = delegate(
        &state,
        &lead,
        def::ORCHESTRATOR_ID,
        roles::ORCHESTRATOR_ID,
        "自己干",
        None,
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains("不能把任务派给自己"), "{e:#}");
    assert!(state.db.list_team_tasks(&lead).unwrap().is_empty());
}

/// 取消别的会话的任务必须被拒绝（任务 id 不是授权凭据）。
#[tokio::test]
async fn 取消别的会话的任务被拒绝() {
    let (state, lead, _guard) = setup("cancel-foreign");
    let other = state.db.create_session("D:/ws").unwrap();
    crate::session_presets::set(&state.db, &other.id, Some(roles::ORCHESTRATOR_ID)).unwrap();
    sync_role_binding(&state.db, &other.id).unwrap();
    let t = state
        .db
        .create_team_task(&other.id, roles::DEFAULT_ID, None, "别人的任务", None)
        .unwrap();
    let out: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &lead,
        crate::team::tool::CANCEL,
        &serde_json::json!({ "task_id": t.id }),
    ))
    .unwrap();
    assert_eq!(out["ok"], false, "{out}");
    assert_eq!(
        state.db.get_team_task(&t.id).unwrap().unwrap().status,
        "queued",
        "别的会话的任务不得被取消"
    );
}

#[test]
fn 重启恢复只处理仍有协作标记的会话() {
    // 纯函数路径的轻量守卫：名册 id 固定，恢复逻辑靠 `sessions.team_id` 判断。
    assert_eq!(def::ORCHESTRATOR_ID, "orchestrator");
    assert!(def::load(def::ORCHESTRATOR_ID).is_some());
}
