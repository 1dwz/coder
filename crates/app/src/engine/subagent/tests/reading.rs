//! 过程读数：只读、只给本轮、按尾部行数裁剪。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

// ---------------------------------------------------------------- 过程读数

/// 造一条工具调用消息的 `tool_calls` 原文。
fn calls_json(name: &str, args: &str) -> String {
    json!([{
        "id": "call-1",
        "type": "function",
        "function": { "name": name, "arguments": args }
    }])
    .to_string()
}

/// **过程读数把四种消息渲染成四行**，且只读（不动交付记账）。
///
/// 守的失败模式（真实缺口）：父代理只有「结论」一层，无法分辨结论里的数字是跑出来的
/// 还是估出来的，只能自己重跑一遍——那等于白派一个队友。
///
/// 反向对照：把 `render_message` 里任意一个分支删掉（如 `"tool"` 分支）→ 对应断言行消失，
/// 本用例红。
#[test]
fn 过程读数渲染指令工具调用与工具结果() {
    let (state, parent, dir) = with_parent("sub-transcript-render");
    let (child, run_id) = seed_active_child(&state, &parent, "有过程的");
    let user = state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "user",
                content: Some("第一件事：把 A 修好\n并跑测试"),
                ..Default::default()
            },
        )
        .expect("写指令失败");
    state
        .db
        .lock()
        .expect("取库锁失败")
        .execute(
            "UPDATE runs SET user_message_id=?2 WHERE id=?1",
            rusqlite::params![run_id, user.id],
        )
        .expect("回填 user_message_id 失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                tool_calls: Some(&calls_json(
                    "run_command",
                    "{\"command\":\"cargo test -p app\"}",
                )),
                ..Default::default()
            },
        )
        .expect("写调用失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_call_id: Some("call-1"),
                tool_name: Some("run_command"),
                tool_args: Some("{\"command\":\"cargo test -p app\"}"),
                tool_result: Some("test result: ok. 1195 passed; 0 failed"),
                ..Default::default()
            },
        )
        .expect("写结果失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("A 修好了，测试全绿"),
                ..Default::default()
            },
        )
        .expect("写正文失败");

    let before = state
        .db
        .claim_subagent_delivery(&run_id, "probe")
        .expect("探针认领失败");
    assert!(before, "夹具里这一轮应尚未交付（否则只读判据无从验证）");
    // 把刚才那枚探针撤掉，回到「未交付」状态后再读一次过程。
    state
        .db
        .release_subagent_delivery(&run_id)
        .expect("撤销探针认领失败");

    let out = super::transcript(&state, &parent, &json!({ "teammate": child }));
    assert_eq!(out["ok"], true, "读过程应成功: {out}");
    assert_eq!(out["has_result"], true, "有过程时 has_result 为真: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("[队友过程]"),
        "首行必须自证来源与身份: {text}"
    );
    assert!(
        text.contains("▶ 指令: 第一件事：把 A 修好 并跑测试"),
        "指令行必须折叠成一行（换行会让「每行一条消息」错位）: {text}"
    );
    assert!(text.contains("→ run_command"), "工具调用必须占一行: {text}");
    assert!(
        text.contains("← run_command: test result: ok. 1195 passed"),
        "工具结果必须带工具名与回显（父代理据此判断数字是测出来的）: {text}"
    );
    assert!(text.contains("💬 A 修好了，测试全绿"), "正文行: {text}");
    assert_eq!(out["teammate"]["run_id"], run_id.as_str());
    assert_eq!(out["teammate"]["session_id"], child.as_str());

    // **只读**：这次读不得认领交付——读完之后这一轮**仍未交付**，wait / 回注还能取走它。
    // 反向对照：在 `transcript` 里加一次 `claim_subagent_delivery` → 本断言红
    // （同时 exactly-once 会被悄悄吃掉一次交付，结论就此永久丢）。
    assert!(
        state.db.claim_subagent_delivery(&run_id, "probe").unwrap(),
        "读过程不得认领交付（认领了就等于这一轮已交付，结论会被永久丢掉）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **过程读数只给这一轮**：起点 = `runs.user_message_id`，终点 = 下一个 run 的指令。
///
/// 守的失败模式：不设窗口时，续接过的队友会把它**所有轮次**一起吐出来，父代理读到的
/// 「它做了什么」混着上一轮的旧结论——那正是「数字是不是这一轮测的」判错的地方。
///
/// 反向对照：把 `db::run_transcript_rows` 里 `nxt` 那段 `AND … m.id < (SELECT umid FROM nxt)`
/// 删掉 → 第二轮的消息出现在第一轮的读数里，第二条 `!contains` 断言红。
#[tokio::test]
async fn 过程读数只给本轮消息() {
    let (state, parent, dir) = with_parent("sub-transcript-window");
    let (child, run1) = seed_active_child(&state, &parent, "续接过两轮");
    let u1 = state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "user",
                content: Some("第一件事"),
                ..Default::default()
            },
        )
        .expect("写第一轮指令失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("第一轮结论"),
                ..Default::default()
            },
        )
        .expect("写第一轮结论失败");
    state
        .db
        .lock()
        .expect("取库锁失败")
        .execute(
            "UPDATE runs SET user_message_id=?2 WHERE id=?1",
            rusqlite::params![run1, u1.id],
        )
        .expect("回填第一轮 user_message_id 失败");
    state.db.finish_run_or_log(&run1, "done", None);

    let run2 = state
        .runs
        .create_with_images(&child, "第二件事", None)
        .expect("建第二轮失败");
    let u2 = state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "user",
                content: Some("第二件事"),
                ..Default::default()
            },
        )
        .expect("写第二轮指令失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("第二轮结论"),
                ..Default::default()
            },
        )
        .expect("写第二轮结论失败");
    state
        .db
        .lock()
        .expect("取库锁失败")
        .execute(
            "UPDATE runs SET user_message_id=?2 WHERE id=?1",
            rusqlite::params![run2.id, u2.id],
        )
        .expect("回填第二轮 user_message_id 失败");

    let first = super::transcript(
        &state,
        &parent,
        &json!({ "teammate": child, "run_id": run1 }),
    );
    let text = first["output"].as_str().unwrap_or_default();
    assert!(text.contains("第一件事"), "本轮指令必须在: {text}");
    assert!(text.contains("第一轮结论"), "本轮正文必须在: {text}");
    assert!(
        !text.contains("第二件事") && !text.contains("第二轮结论"),
        "下一轮的消息一个字都不许串进来: {text}"
    );

    // 缺省读最新一轮：应看到第二轮、看不到第一轮。
    let latest = super::transcript(&state, &parent, &json!({ "teammate": child }));
    let latest_text = latest["output"].as_str().unwrap_or_default();
    assert!(
        latest_text.contains("第二件事"),
        "缺省就是最新一轮: {latest_text}"
    );
    assert!(
        !latest_text.contains("第一轮结论"),
        "最新一轮不得带上一轮的内容: {latest_text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **过程读数有界**：尾部 `max_lines` 条 + 超出时如实标 `truncated`。
///
/// 反向对照：把 `run_transcript_rows` 的 `LIMIT ?3` 去掉（或用 `take(max_lines)` 之前
/// 不传 `max_lines + 1`）→ 第二条断言拿不到 `truncated: true`，本用例红。
#[test]
fn 过程读数按尾部行数裁剪并标记截断() {
    let (state, parent, dir) = with_parent("sub-transcript-limit");
    let (child, _run_id) = seed_active_child(&state, &parent, "很长的一轮");
    for i in 0..30 {
        state
            .db
            .insert_message(
                &child,
                crate::platform::db::NewMessage {
                    role: "assistant",
                    content: Some(&format!("第{i}步")),
                    ..Default::default()
                },
            )
            .expect("写正文失败");
    }
    let out = super::transcript(
        &state,
        &parent,
        &json!({ "teammate": child, "max_lines": "10" }),
    );
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["lines"], 10, "max_lines 必须夹住行数: {out}");
    assert_eq!(out["truncated"], true, "还有更早的消息时必须标截断: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("更早的消息已省略"),
        "要写明为什么少了: {text}"
    );
    assert!(
        text.contains("第29步"),
        "取的是尾部（最后一步必须在）: {text}"
    );
    assert!(!text.contains("第0步"), "头部应被裁掉: {text}");

    // 行数不足时不许标 truncated（否则模型会以为还有一段没读到）。
    let all = super::transcript(
        &state,
        &parent,
        &json!({ "teammate": child, "max_lines": 40 }),
    );
    assert_eq!(all["truncated"], false, "行数够时不标截断: {all}");
    assert_eq!(all["lines"], 30, "全部 30 条都该在: {all}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **窗口里一条消息都没有时**（run 存在、消息还没落库）：如实给 0 行。
///
/// 守的失败模式：把「空窗口」报成「找不到队友」，或塞一条占位行冒充过程——前者让模型去
/// 核对名字（名字是对的），后者让它把占位内容当成真的发生过。这也是 `lines:0` /
/// `truncated:false` 两个读数的边界形态：**一条都没给 ≠ 被裁了**。
///
/// 反向对照：把 `lines.is_empty()` 那段（写入「没有任何可读的消息」）删掉 →
/// 第二条断言红。
#[test]
fn 过程读数对空窗口如实给零行() {
    let (state, parent, dir) = with_parent("sub-transcript-empty-window");
    let (child, run_id) = seed_active_child(&state, &parent, "还没有消息的一轮");
    let out = super::transcript(&state, &parent, &json!({ "teammate": child }));
    assert_eq!(out["ok"], true, "空窗口不是错误（更不是找不到）: {out}");
    assert_eq!(
        out["has_result"], false,
        "一行都没给就没有可交付内容: {out}"
    );
    assert_eq!(out["lines"], 0, "{out}");
    assert_eq!(out["truncated"], false, "一条都没给不等于「被裁了」: {out}");
    assert!(
        out["output"]
            .as_str()
            .unwrap_or_default()
            .contains("没有任何可读的消息"),
        "要写清为什么是空的: {out}"
    );
    assert_eq!(out["teammate"]["run_id"], run_id.as_str(), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **下一轮的 `user_message_id` 为 NULL 时，上界不许消失**。
///
/// 守的失败模式（持久形态）：回填 `runs.user_message_id` 失败只 `warn`，之后永久 NULL。
/// 终点判据若只认这个字段，`(SELECT umid FROM nxt) IS NULL` 会让上界变成「无上界」——
/// 下一轮的消息整段落进上一轮的读数里，父代理读到「它做了什么」混着下一轮的结论。
/// 起点侧本来就有 `created_at` 兜底，终点侧此前没有：两侧口径必须对称。
///
/// 反向对照：把上界改回 `((SELECT umid FROM nxt) IS NULL OR m.id < (SELECT umid FROM nxt))`
/// → 第二轮的消息出现，第二条 `!contains` 断言红。
#[test]
fn 过程读数在下一轮指令未回填时也不串味() {
    let (state, parent, dir) = with_parent("sub-transcript-null-umid");
    let (child, run1) = seed_active_child(&state, &parent, "回填过的一轮");
    let u1 = state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "user",
                content: Some("第一件事"),
                ..Default::default()
            },
        )
        .expect("写第一轮指令失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("第一轮结论"),
                ..Default::default()
            },
        )
        .expect("写第一轮结论失败");
    state
        .db
        .lock()
        .expect("取库锁失败")
        .execute(
            "UPDATE runs SET user_message_id=?2 WHERE id=?1",
            rusqlite::params![run1, u1.id],
        )
        .expect("回填第一轮 user_message_id 失败");
    state.db.finish_run_or_log(&run1, "done", None);

    // 第二轮：**故意不回填** `user_message_id`（模拟回填失败之后的持久形态）。
    let run2 = state
        .runs
        .create_with_images(&child, "第二件事", None)
        .expect("建第二轮失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "user",
                content: Some("第二件事"),
                ..Default::default()
            },
        )
        .expect("写第二轮指令失败");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("第二轮结论"),
                ..Default::default()
            },
        )
        .expect("写第二轮结论失败");
    let umid: Option<String> = state
        .db
        .lock()
        .expect("取库锁失败")
        .query_row(
            "SELECT user_message_id FROM runs WHERE id=?1",
            rusqlite::params![run2.id],
            |r| r.get(0),
        )
        .expect("读第二轮 user_message_id 失败");
    assert!(
        umid.is_none(),
        "夹具没造出「下一轮指令未回填」的形态，后面的断言就是空转"
    );

    let first = super::transcript(
        &state,
        &parent,
        &json!({ "teammate": child, "run_id": run1 }),
    );
    let text = first["output"].as_str().unwrap_or_default();
    assert!(text.contains("第一件事"), "本轮指令必须在: {text}");
    assert!(text.contains("第一轮结论"), "本轮正文必须在: {text}");
    assert!(
        !text.contains("第二件事") && !text.contains("第二轮结论"),
        "上界不许因为下一轮指令为 NULL 而消失: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **过程读数只认本会话的队友**：别人的队友读不到（名字 / 会话 id / run id 都试一遍）。
///
/// 反向对照：把 `resolve_target` 里的父会话校验删掉 → 三条 `ok:false` 断言全红。
#[test]
fn 过程读数看不到别的会话的队友() {
    let (state, parent, dir) = with_parent("sub-transcript-scope");
    let other = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建另一个会话失败");
    let (child, run_id) = seed_active_child(&state, &other.id, "别人的队友");
    for target in [child.as_str(), run_id.as_str()] {
        let out = super::transcript(&state, &parent, &json!({ "teammate": target }));
        assert_eq!(out["ok"], false, "跨会话必须看不到: {out}");
        assert!(
            out["error"]
                .as_str()
                .unwrap_or_default()
                .contains("没找到队友"),
            "错误文案要说清是「找不到」而不是别的原因: {out}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 空闲队友（还没有任何一轮）也要能区分「读不到」与「没内容」。
#[test]
fn 过程读数对空闲队友报没内容而不是找不到() {
    let (state, parent, dir) = with_parent("sub-transcript-idle");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let out = super::transcript(&state, &parent, &json!({ "teammate": name }));
    assert_eq!(out["ok"], true, "空闲不是错误: {out}");
    assert_eq!(
        out["has_result"], false,
        "没有过程就该 has_result=false: {out}"
    );
    assert_eq!(out["lines"], 0, "{out}");
    assert!(
        out["output"]
            .as_str()
            .unwrap_or_default()
            .contains("还没派过活"),
        "要说明为什么没有: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
