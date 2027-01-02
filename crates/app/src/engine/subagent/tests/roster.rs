//! 名册：服务端算读数、上限裁剪与工具侧折叠。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

#[test]
fn 清单由服务端算且只给终态的结论() {
    let (state, parent, dir) = with_parent("sub-list");
    let (running_child, _running_run) = seed_active_child(&state, &parent, "在跑的");
    let (done_child, done_run) = seed_active_child(&state, &parent, "跑完的");
    state
        .db
        .insert_message(
            &running_child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("过程稿不该被当成结论"),
                ..Default::default()
            },
        )
        .expect("写过程稿失败");
    state
        .db
        .insert_message(
            &done_child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("终态结论"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&done_run, "done", None);

    let v = super::list(&state, &parent).expect("清单读取失败");
    assert_eq!(v["active"], 1, "活跃数必须按 services 端事实算: {v}");
    let rows = v["teammates"].as_array().expect("缺 teammates");
    assert_eq!(rows.len(), 2, "两条都要列出（含在跑的）: {v}");
    let running = rows
        .iter()
        .find(|r| r["session_id"] == running_child.as_str())
        .expect("在跑的那条应在清单里");
    assert_eq!(running["status"], "pending");
    assert!(
        running["summary"].is_null(),
        "还在跑时不得把过程稿当结论: {running}"
    );
    let done = rows
        .iter()
        .find(|r| r["session_id"] == done_child.as_str())
        .expect("跑完的那条应在清单里");
    assert_eq!(done["status"], "done");
    assert_eq!(done["summary"], "终态结论");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 服务端读数

/// 名册上限 16：第 17 个申请被拒，并提示先删除。
#[test]
fn 队友名册上限按总数裁() {
    let (state, parent, dir) = with_parent("team-roster-cap");
    for i in 0..super::MAX_TEAMMATES {
        let out = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
        assert_eq!(out["ok"], true, "第 {i} 个应成功: {out}");
    }
    assert_eq!(
        state.db.count_children(&parent).unwrap(),
        super::MAX_TEAMMATES,
        "夹具没造满名册"
    );
    let out = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    assert_eq!(out["ok"], false, "超过名册上限必须拒绝: {out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap_or_default()
            .contains(&super::MAX_TEAMMATES.to_string()),
        "文案要点出上限: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 名册返回名字、角色与上限；空闲队友的 status 为 null。
#[test]
fn 名册返回名字角色与上限() {
    let (state, parent, dir) = with_parent("team-list");
    let a = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = a["teammate"]["name"].as_str().expect("缺 name");
    let _ = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let v = super::list(&state, &parent).expect("名册读取失败");
    let rows = v["teammates"].as_array().expect("缺 teammates");
    assert_eq!(rows.len(), 2, "{v}");
    assert_eq!(v["active"], 0, "空闲不占活跃数: {v}");
    let coder = rows
        .iter()
        .find(|r| r["name"] == name)
        .expect("缺第一个队友行");
    assert_eq!(coder["role"], "general-purpose");
    assert!(
        coder["status"].is_null(),
        "空闲队友 status 应为 null: {coder}"
    );
    assert_eq!(v["limits"]["max_active"], super::MAX_ACTIVE_TEAMMATES);
    assert_eq!(v["limits"]["max_teammates"], super::MAX_TEAMMATES);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **工具侧名册把结论折成一行短句，而 HTTP 载荷一个字节都不变**。
///
/// 守的失败模式：工具结果与右栏共用一个 `list()` 时，16 个队友 × 4000 字符的结论
/// 会把一次「盘点」变成一次上下文事故；而给 `list()` 自己加默认裁剪，又会静默改掉
/// `GET /api/sessions/:id/subagents` 的载荷（前端读的正是它）。
///
/// 反向对照：把 `list_for_tool` 里的折叠去掉（直接返回 `list`）→ 第一条红线；
/// 把折叠写进 `list` 本身 → 第三条断言红（HTTP 载荷变了）。
#[test]
fn 工具侧名册折成一行而HTTP载荷不变() {
    let (state, parent, dir) = with_parent("sub-tool-list");
    let (child, run_id) = seed_active_child(&state, &parent, "结论很长");
    let long: String = (0..40).map(|i| format!("第{i}行结论\n")).collect();
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some(&long),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);

    let tool = super::list_for_tool(&state, &parent, false).expect("工具侧名册失败");
    let summary = tool["teammates"][0]["summary"]
        .as_str()
        .expect("缺 summary");
    assert!(
        !summary.contains('\n'),
        "工具侧摘要必须是折叠成一行（多行会让每个队友占掉一串行）: {summary:?}"
    );
    assert!(
        summary.chars().count() <= super::report::LIST_SUMMARY_MAX_CHARS + 1,
        "工具侧摘要必须截到 {} 字符（+ 省略号）: {} 字符",
        super::report::LIST_SUMMARY_MAX_CHARS,
        summary.chars().count()
    );

    let http = super::list(&state, &parent).expect("HTTP 名册失败");
    let http_summary = http["teammates"][0]["summary"]
        .as_str()
        .expect("缺 summary");
    assert!(
        http_summary.contains('\n') && http_summary.chars().count() > 100,
        "HTTP 载荷必须原样（折叠写进 `list` 就把前端契约定改掉了）: {:?}",
        http_summary.chars().take(40).collect::<String>()
    );

    let full = super::list_for_tool(&state, &parent, true).expect("工具侧全量名册失败");
    assert_eq!(
        full["teammates"][0]["summary"], http["teammates"][0]["summary"],
        "include_summary=true 时与 HTTP 载荷完全等价"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 名册的工具侧裁剪

/// **名册摘要有且只有一次截断**：正文分支取尾（保留结尾哨兵），不再叠一层 `clip_chars`。
///
/// 守的失败模式：旧实现两分支共用 `.map(clip_chars)`——正文先 `tail_chars` 加上
/// 「…（前段已省略）」前缀（变成 4000+ 字符），再 clip 到 4000 正好把尾巴（含结尾哨兵）切掉。
///
/// 反向对照：把两分支之后的共享 `.map(clip_chars)` 加回来 → 结尾哨兵断言红。
#[test]
fn 名册长结论只截一次不丢尾部哨兵() {
    let (state, parent, dir) = with_parent("sub-roster-long-summary");
    let (child, run_id) = seed_active_child(&state, &parent, "长结论");
    let head = "开头哨兵甲甲甲甲甲";
    let tail = "结尾哨兵乙乙乙乙乙";
    let long = format!("{head}{}{tail}", "丙".repeat(SUMMARY_MAX_CHARS + 100));
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some(&long),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);

    let v = super::list(&state, &parent).expect("清单读取失败");
    let summary = v["teammates"][0]["summary"].as_str().expect("缺 summary");
    assert!(
        summary.contains("前段已省略"),
        "超长正文要标明前段已省略: {summary}"
    );
    assert!(
        summary.ends_with(tail),
        "尾部哨兵必须在（双截断会把它切掉）: {}",
        summary.chars().rev().take(30).collect::<String>()
    );
    assert!(!summary.contains(head), "正文分支取尾，头段应被省略");
    let _ = std::fs::remove_dir_all(&dir);
}
