//! 团队运行时的判定口径（委派 → 成员子会话 → 回报 → 完成 / 没回报 → failed）。
//!
//! 成员 run 走真实的 `spawn_run`（测试环境的 `state()` 已登记回调）；未配置 LLM 时它走
//! mock 分支，**不会调 `team_report`**——正好覆盖「成员结束却没回报 → failed 并回注队长」这条路径。

use super::*;
use crate::team::def::{Member, Team};

/// 返回 `(state, 队长会话 id, 数据目录 guard)`：**调用方必须持有 guard 到用例结束**
/// （`pin_data_dir` 是进程级环境变量锁，Drop 才释放；`mem::forget` 会让其余用例全部卡死）。
fn setup(tag: &str) -> (SharedState, String, crate::paths::EnvGuard) {
    let guard = crate::test_support::pin_data_dir(&format!("team-rt-{tag}"));
    crate::models::seed_preset("主控", "主控", "<!-- desc: 队长 -->\n你是主控").unwrap();
    crate::models::seed_preset(
        "编程专家",
        "编程专家",
        "<!-- desc: 写代码 -->\n你是编程专家",
    )
    .unwrap();
    crate::team::def::save(
        "开发队",
        &Team {
            lead: "主控".into(),
            description: String::new(),
            members: vec![
                Member {
                    id: "主控".into(),
                    role: String::new(),
                    instructions: "先设计再实现".into(),
                },
                Member {
                    id: "编程专家".into(),
                    role: "写代码".into(),
                    instructions: String::new(),
                },
            ],
        },
    )
    .unwrap();
    let (state, _dir) = crate::test_support::state(&format!("team-rt-{tag}"));
    let lead = state.db.create_session("D:/ws").unwrap();
    (state, lead.id, guard)
}

/// 委派：建任务 → 建成员子会话（不进侧栏）→ 立刻启动成员 run → 成员 mock 结束没回报 →
/// 任务 failed 并回注队长。
///
/// 反向对照：把 `finalize_run` 里的 `on_member_run_finished` 调用删掉 → 「任务最终 failed」红。
#[tokio::test]
async fn 委派后成员子会话执行且没回报则标失败() {
    let (state, lead, _guard) = setup("delegate");
    state
        .db
        .set_session_team(&lead, None, Some("开发队"))
        .unwrap();

    let t = delegate(
        &state,
        &lead,
        "开发队",
        "编程专家",
        "实现登录页，验收：能输入账号密码",
    )
    .unwrap();
    assert_eq!(t.status, crate::db::TEAM_TASK_QUEUED);
    let members = state.db.list_member_sessions(&lead).unwrap();
    assert_eq!(members.len(), 1, "一个成员一条子会话");
    assert_eq!(members[0].title, "编程专家");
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
    let t0 = std::time::Instant::now();
    loop {
        let st = state.db.get_team_task(&t.id).unwrap().unwrap().status;
        if matches!(st.as_str(), "completed" | "failed") {
            break;
        }
        if t0.elapsed() > std::time::Duration::from_secs(8) {
            let m = state
                .db
                .list_member_sessions(&lead)
                .unwrap()
                .first()
                .cloned();
            let latest = m
                .as_ref()
                .and_then(|m| state.db.latest_run(&m.id).unwrap())
                .map(|r| format!("{}:{}", r.id, r.status));
            panic!("等待超时：成员 run 结束；task={st}；active_count={}；latest_run={latest:?}; active_for_member={:?}",
                state.runs.active_count(),
                m.as_ref().and_then(|m| state.runs.active_run_for_session(&m.id)));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let t = state.db.get_team_task(&t.id).unwrap().unwrap();
    assert_eq!(
        t.status, "failed",
        "mock 成员不会 team_report → 必须 failed，不得 completed"
    );
    assert!(t.error.as_deref().unwrap().contains("没有用 team_report"));
}

/// 成员回报：只有 `team_report` 能让任务 completed；结论回注到队长的活跃 run（没有活跃 run 则只落表）。
#[tokio::test]
async fn 成员回报才完成且回注队长() {
    let (state, lead, _guard) = setup("report");
    state
        .db
        .set_session_team(&lead, None, Some("开发队"))
        .unwrap();
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some("开发队"))
        .unwrap();
    state.db.rename_session(&member.id, "编程专家").unwrap();

    let t = state
        .db
        .create_team_task(&lead, "编程专家", Some(&member.id), "写登录页")
        .unwrap();
    // 成员冒充队长的工具 → 拒绝
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_delegate_task",
        &serde_json::json!({"member": "编程专家", "task": "x"}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "成员不得委派");
    // 队长冒充成员回报 → 拒绝
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &lead,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "x"}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "队长不得 team_report");
    // 成员回报别人的任务 → 拒绝
    let other = state
        .db
        .create_team_task(&lead, "主控", None, "别的")
        .unwrap();
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_report",
        &serde_json::json!({"task_id": other.id, "status": "done", "result": "x"}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false);
    // 成员回报空结论 → 拒绝
    let denied: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "  "}),
    ))
    .unwrap();
    assert_eq!(denied["ok"], false, "空结论不得完成");
    // 正常回报
    let ok: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state, &member.id, "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "登录页已实现：src/login.tsx"}),
    ))
    .unwrap();
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["status"], "completed");
    assert_eq!(
        state.db.get_team_task(&t.id).unwrap().unwrap().status,
        "completed"
    );
    // 再回报一次 → 已终态，拒绝
    let again: serde_json::Value = serde_json::from_str(&crate::team::tool::execute(
        &state,
        &member.id,
        "team_report",
        &serde_json::json!({"task_id": t.id, "status": "done", "result": "再来"}),
    ))
    .unwrap();
    assert_eq!(again["ok"], false);
}

/// 委派给不存在的成员 / 角色目录不存在的成员 → 明确拒绝，不建任务。
#[tokio::test]
async fn 委派校验成员与角色目录() {
    let (state, lead, _guard) = setup("bad-member");
    state
        .db
        .set_session_team(&lead, None, Some("开发队"))
        .unwrap();
    let e = delegate(&state, &lead, "开发队", "不存在的人", "x").unwrap_err();
    assert!(format!("{e:#}").contains("没有成员"));
    crate::team::def::save(
        " ghost队 ",
        &Team {
            lead: "幽灵角色".into(),
            description: String::new(),
            members: vec![Member {
                id: "幽灵角色".into(),
                role: String::new(),
                instructions: String::new(),
            }],
        },
    )
    .unwrap();
    let e = delegate(&state, &lead, "ghost队", "幽灵角色", "x").unwrap_err();
    assert!(format!("{e:#}").contains("角色目录不存在"));
    assert!(
        state.db.list_team_tasks(&lead).unwrap().is_empty(),
        "拒绝时不留任务"
    );
}

/// 绑定三分：无绑定行跟全局默认；空串 = 明确单 agent；某个 id = 用它。首条消息快照幂等。
#[tokio::test]
async fn 会话绑定三分且首条消息快照() {
    let (state, lead, _guard) = setup("bind");
    // 没有全局默认 → 单 agent
    assert_eq!(effective_team(&state.db, &lead), None);
    select_team(&state, None, "开发队").unwrap();
    assert_eq!(
        effective_team(&state.db, &lead),
        Some("开发队".into()),
        "无绑定行 → 跟全局"
    );
    bind_on_first_message(&state.db, &lead);
    assert_eq!(
        state
            .db
            .get_session(&lead)
            .unwrap()
            .unwrap()
            .team_id
            .as_deref(),
        Some("开发队")
    );
    // 幂等：再绑一次不改
    select_team(&state, None, "").unwrap();
    bind_on_first_message(&state.db, &lead);
    assert_eq!(
        effective_team(&state.db, &lead),
        Some("开发队".into()),
        "已有绑定行就不动"
    );
    // 已开始的会话不许切
    state
        .db
        .insert_message(&lead, crate::db::NewMessage::user("开始"))
        .unwrap();
    assert!(
        select_team(&state, Some(&lead), "开发队").is_err(),
        "已开始 → Err（调用方 409）"
    );
    // 全局切到单 agent 后，新会话拿到空串绑定 = 明确单 agent
    select_team(&state, None, "").unwrap();
    let fresh = state.db.create_session("D:/ws").unwrap();
    bind_on_first_message(&state.db, &fresh.id);
    assert_eq!(effective_team(&state.db, &fresh.id), None);
    assert!(
        session_map_has(&state.db, &fresh.id),
        "空串也是一条绑定（明确选了单 agent）"
    );
    // 团队被删 → 回落单 agent，不报错
    select_team(&state, None, "开发队").unwrap();
    crate::team::def::remove("开发队").unwrap();
    assert_eq!(effective_team(&state.db, &lead), None);
    assert!(
        select_team(&state, None, "开发队").is_err(),
        "切到不存在的团队必须 Err"
    );
}

fn session_map_has(db: &crate::db::Db, sid: &str) -> bool {
    crate::settings::kv::map_load(db, SESSION_KEY)
        .unwrap()
        .contains_key(sid)
}

/// `identity::load` 按团队装配：队长拿队长角色 + 协作纪律 + 工作流；成员拿成员角色 + 任务书；
/// 非团队会话不受影响。
#[tokio::test]
async fn 身份装配按团队叠加() {
    let (state, lead, _guard) = setup("identity");
    state
        .db
        .set_session_team(&lead, None, Some("开发队"))
        .unwrap();
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&lead));
    assert!(
        ov.role.as_deref().unwrap().contains("你是主控"),
        "队长身份 = 队长角色"
    );
    let append = ov.append.unwrap();
    assert!(
        append.contains("<team>") && append.contains("负责人"),
        "队长拿到协作纪律"
    );
    assert!(append.contains("写代码"), "名册含成员的生效职责");
    assert!(append.contains("先设计再实现"), "队长拿到工作流（任务书）");

    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some("开发队"))
        .unwrap();
    state.db.rename_session(&member.id, "编程专家").unwrap();
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&member.id));
    assert!(
        ov.role.as_deref().unwrap().contains("你是编程专家"),
        "成员身份 = 成员角色"
    );
    let append = ov.append.unwrap();
    assert!(
        append.contains("一名**成员**") && append.contains("team_report"),
        "成员拿到回报纪律"
    );

    let plain = state.db.create_session("D:/ws").unwrap();
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&plain.id));
    assert!(
        ov.role.is_none() && ov.append.is_none(),
        "非团队会话不叠团队段"
    );
}

/// 工具下发：队长 5 个（无 team_report）、成员 4 个（无 delegate/cancel）、非团队 0 个。
#[tokio::test]
async fn 工具下发按身份裁剪() {
    let (state, lead, _guard) = setup("tools");
    state
        .db
        .set_session_team(&lead, None, Some("开发队"))
        .unwrap();
    let member = state.db.create_session("D:/ws").unwrap();
    state
        .db
        .set_session_team(&member.id, Some(&lead), Some("开发队"))
        .unwrap();
    let plain = state.db.create_session("D:/ws").unwrap();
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
            "team_list_members",
            "team_wait_tasks"
        ]
    );
    assert_eq!(
        names(&member.id),
        vec![
            "team_get_task",
            "team_list_members",
            "team_report",
            "team_wait_tasks"
        ]
    );
    assert!(names(&plain.id).is_empty());
}

/// **先选团队、还没开口**：选完就要在 `sessions.team_id` 上兑现，预览与工具下发都看得到团队。
///
/// 这是 2026-11-26 真机冒烟抓到的 bug：旧实现只写 settings 绑定，而 `bind_on_first_message` 幂等
/// （已有绑定行就不动）→ 那条绑定永远不会被兑现成 `team_id`，队长第一轮就按普通角色跑。
///
/// 反向对照：把 `select_team` 里的 `set_session_team(sid, None, team_col)` 删掉 → 本用例红。
#[tokio::test]
async fn 先选团队未开口也立即兑现() {
    let (state, lead, _guard) = setup("select-before-say");
    select_team(&state, Some(&lead), "开发队").unwrap();
    // 全局默认预设**压不过**团队层（真机上全局默认是「自主交付助手」，曾让 source 报错）。
    crate::models::select(&state.db, "编程专家").unwrap();
    let row = state.db.get_session(&lead).unwrap().unwrap();
    assert_eq!(
        row.team_id.as_deref(),
        Some("开发队"),
        "选完就要写进 sessions.team_id"
    );
    let ov = crate::identity::load(&state.db, "D:/ws", Some(&lead));
    assert!(
        ov.role.as_deref().unwrap().contains("你是主控"),
        "预览已按队长身份装配"
    );
    assert!(ov.append.unwrap().contains("<team>"));
    // 正文是队长的，`role_source` 就必须说队长——2026-11-26 真机冒烟抓到它报的是全局默认预设。
    assert_eq!(
        crate::identity::role_source(&state.db, "D:/ws", Some(&lead)).label(),
        format!("Models/主控/{}", crate::models::SYSTEM_FILE),
        "role_source 必须与实际下发的正文一致"
    );
    let mut defs = Vec::new();
    crate::team::tool::append_team_defs(&mut defs, &state.db, Some(&lead));
    assert!(
        defs.iter().any(|d| d.name == "team_delegate_task"),
        "工具已下发"
    );
    // 切回单 agent 也要把列清掉
    select_team(&state, Some(&lead), "").unwrap();
    assert_ne!(
        crate::identity::role_source(&state.db, "D:/ws", Some(&lead)).label(),
        format!("Models/主控/{}", crate::models::SYSTEM_FILE),
        "切回单 agent 后 role_source 不再报队长"
    );
    assert!(state
        .db
        .get_session(&lead)
        .unwrap()
        .unwrap()
        .team_id
        .is_none());
    assert!(crate::identity::load(&state.db, "D:/ws", Some(&lead))
        .append
        .is_none());
    let mut defs = Vec::new();
    crate::team::tool::append_team_defs(&mut defs, &state.db, Some(&lead));
    assert!(defs.is_empty());
}
