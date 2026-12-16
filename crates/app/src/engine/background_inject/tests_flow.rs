//! 后台任务**回注**的端到端契约（跨 db / runs / agent 三层）。
//
//! 为什么必须在集成层验证：`background_inject::deliver` 的两条分支（并入活跃 run /
//! 空闲时开新轮）各自依赖不同的子系统，单元测试只能证明「调用了」，证明不了
//! 「会话里真的多了那条消息、真的开了新 run」——而后者才是用户能观察到的事实。

use crate::engine::background_inject::{deliver, render_finish_text, BACKGROUND_TASK_MESSAGE_KIND};
use crate::tools::tasks::TaskFinish;

fn finish_for(session: &str, status: &'static str, code: Option<i32>) -> TaskFinish {
    TaskFinish {
        id: "t900-0001".into(),
        command: "echo BG-RESULT".into(),
        status,
        exit_code: code,
        duration_ms: Some(250),
        timeout: 600,
        stdout_tail: "BG-RESULT".into(),
        stderr_tail: String::new(),
        output_truncated: false,
        session_id: Some(session.to_string()),
        run_id: None,
    }
}

/// 会话**空闲**时：结果必须落成 `kind='background_task'` 的消息，并自动开新 run。
///
/// 这条覆盖 spec 的 US1 主场景（用户「等结果」的痛点）。
#[tokio::test]
async fn 空闲会话投递后落消息并开新轮() {
    let (state, dir) = crate::test_support::state("bginject-idle");
    let s = state.db.create_session(&dir.to_string_lossy()).unwrap();

    deliver(&state, finish_for(&s.id, "completed", Some(0)));

    // ① 消息已落库，且带正确的 kind（不是 input）
    let msgs = state.db.list_messages(&s.id).unwrap();
    let injected = msgs
        .iter()
        .find(|m| m.kind.as_deref() == Some(BACKGROUND_TASK_MESSAGE_KIND))
        .unwrap_or_else(|| {
            panic!(
                "应有一条 kind={} 的消息；实际 kinds={:?}",
                BACKGROUND_TASK_MESSAGE_KIND,
                msgs.iter().map(|m| m.kind.clone()).collect::<Vec<_>>()
            )
        });
    let body = injected.content.clone().unwrap_or_default();
    assert!(body.contains("BG-RESULT"), "正文须含任务输出: {body}");
    assert!(body.contains("completed"), "正文须含状态: {body}");

    // ② 自动开了新 run（空闲会话必须自己开轮，否则没人消费这条消息）
    let run = state
        .db
        .latest_run(&s.id)
        .unwrap()
        .expect("空闲会话投递后应新起一轮");
    assert!(
        run.user_content.contains("BG-RESULT"),
        "新 run 的输入应是这条结果: {}",
        run.user_content
    );
    // 状态不断言 `running`：测试环境没有可用的 LLM 配置，`spawn_run` 会走到
    // mock/error 分支（那是 agent 层的行为，不是本模块的契约）。这里只钉住
    // 「run 已建成且内容正确」——那是回注路径负责的部分。
    // 回填必须真实生效，否则 run_exec 会再插一条同内容的普通 user 消息（历史里两条）。
    assert_eq!(
        run.user_message_id,
        Some(injected.id),
        "user_message_id 必须回填到那条 kind=background_task 的消息上"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话**有活跃 run** 时：结果并入该轮（走 `request_input`），**不另开一轮**。
///
/// 反向判据：若实现改成「总是开新轮」，这里会因为出现两个活跃 run 而红
/// （`idx_runs_one_active` 也会拒）。
#[tokio::test]
async fn 活跃会话投递并入而不新开() {
    let (state, dir) = crate::test_support::state("bginject-active");
    let s = state.db.create_session(&dir.to_string_lossy()).unwrap();
    // 造一个活跃 run（不真跑 agent：只需要 entry 在 `runs.active` 里）
    let run = state.db.create_run(&s.id, "先干点别的", None).unwrap();
    let _sink = state
        .runs
        .ensure_active(&run.id, &s.id)
        .expect("注册活跃 entry");

    deliver(&state, finish_for(&s.id, "failed", Some(1)));

    // ① 没有新 run：会话仍然只有最初那一个（并入路径不得新开）
    let latest = state.db.latest_run(&s.id).unwrap().expect("应仍有 run");
    assert_eq!(
        latest.id, run.id,
        "并入路径不得新建 run（latest 变成了 {}）",
        latest.id
    );

    // ② 结果进了该 run 的待注入队列（轮边界会落成 kind=background_task 的消息）
    let pending = state.db.list_pending_run_inputs_for_session(&s.id).unwrap();
    assert_eq!(pending.len(), 1, "应有一条待注入输入");
    assert_eq!(
        pending[0].kind.as_deref(),
        Some(BACKGROUND_TASK_MESSAGE_KIND),
        "kind 必须随输入落库（否则前台会当成用户纠偏）"
    );
    assert!(
        pending[0].content.contains("failed"),
        "正文须如实含失败状态"
    );

    state.runs.finish(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 失败态**不得**被写成成功（spec 的验收场景 4）。
#[test]
fn 失败态如实呈现() {
    let f = finish_for("s-1", "failed", Some(3));
    let t = render_finish_text(&f);
    assert!(t.contains("failed"), "{t}");
    assert!(t.contains("退出码 3"), "{t}");
    assert!(!t.contains("completed"), "不得出现 completed: {t}");
}

/// 会话不存在时**安静失败**：不报错、不建会话、不建 run（spec FR-006）。
#[test]
fn 会话不存在时安静失败() {
    let (state, dir) = crate::test_support::state("bginject-gone");
    let before_sessions = state
        .db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap()
        .len();
    deliver(&state, finish_for("s-does-not-exist", "completed", Some(0)));
    let after_sessions = state
        .db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap()
        .len();
    assert_eq!(before_sessions, after_sessions, "不得凭空建会话");
    let _ = std::fs::remove_dir_all(&dir);
}
