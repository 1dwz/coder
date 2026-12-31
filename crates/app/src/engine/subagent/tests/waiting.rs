//! 有界等待：超时报进展读数而不是失败，终态才交付。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

#[tokio::test]
async fn 等待超时返回进展读数而不是失败() {
    let (state, parent, dir) = with_parent("sub-wait-timeout");
    let (child, run_id) = seed_active_child(&state, &parent, "跑不完的");
    let started = std::time::Instant::now();
    let out = super::wait(
        &state,
        &parent,
        &json!({ "teammate": child, "timeout_secs": 1 }),
    )
    .await;
    let took = started.elapsed();
    assert_eq!(
        out["ok"], true,
        "超时不是失败（与 background_wait 同一语义）: {out}"
    );
    assert_eq!(out["running"], true, "必须报「还在跑」: {out}");
    assert!(
        took >= std::time::Duration::from_secs(1),
        "必须真的等满 1 秒，实际 {took:?}"
    );
    assert!(
        took < std::time::Duration::from_secs(30),
        "等待必须有界，实际 {took:?}"
    );
    // 超时那次**不认领**：结论仍属未交付，回注路径还能用它。
    assert!(
        state.db.claim_subagent_delivery(&run_id, "tool").unwrap(),
        "超时不得提前认领交付权"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 等待

#[tokio::test]
async fn 等到终态就交付并带出结论() {
    let (state, parent, dir) = with_parent("sub-wait-done");
    let (child, run_id) = seed_active_child(&state, &parent, "马上好");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("结论：B 没问题"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);
    let out = super::wait(&state, &parent, &json!({ "teammate": run_id })).await;
    assert_eq!(out["ok"], true, "跑完应交付: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(text.contains("结论：B 没问题"), "要带出结论正文: {text}");
    assert_eq!(out["teammate"]["status"], "done");
    // 再等一次：如实说「已经交付过」，而不是再给一份（否则模型会当成两件事）。
    let again = super::wait(&state, &parent, &json!({ "teammate": child })).await;
    assert_eq!(
        again["already_delivered"], true,
        "二次等待应报已交付: {again}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 只能等本会话派出的子代理() {
    let (state, parent, dir) = with_parent("sub-wait-scope");
    let other = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建另一个会话失败");
    let (child, run_id) = seed_active_child(&state, &other.id, "别人的子代理");
    state.db.finish_run_or_log(&run_id, "done", None);
    let out = super::wait(&state, &parent, &json!({ "teammate": child })).await;
    assert_eq!(out["ok"], false, "跨会话必须看不到: {out}");
    let by_run = super::wait(&state, &parent, &json!({ "teammate": run_id })).await;
    assert_eq!(by_run["ok"], false, "按 run id 同样看不到: {by_run}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 只交结论卡的子代理也把结论带回来() {
    // 真实形态（2026-12 实测）：子代理建完文件直接 `finish_task`，不写 assistant 正文。
    // 此时父代理拿到的必须是**结论卡里的内容**，而不是一句「没有正文结论」——
    // 那份交付物明明就在库里，搬不过去等于让父代理再自己核一遍（实测它真那么做了）。
    let (state, parent, dir) = with_parent("sub-finish-only");
    let (child, run_id) = seed_active_child(&state, &parent, "只交卡");
    let card = json!({
        "status": "done",
        "blocks": [
            { "t": "text", "v": "a.txt 已建好，内容是 hello" },
            { "t": "checks", "items": [{ "label": "read_file", "value": "hello", "ok": true }] },
            { "t": "files", "items": [{ "path": "a.txt", "add": 1, "del": 0 }] },
            // 未知块类型：必须被跳过，而不是让整份结论消失
            { "t": "future_block", "v": "不该出现" }
        ]
    });
    let card_text = card.to_string();
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_name: Some(crate::engine::finish::TOOL_NAME),
                tool_call_id: Some("call-1"),
                tool_result: Some(&card_text),
                ..Default::default()
            },
        )
        .expect("写结论卡失败");
    state.db.finish_run_or_log(&run_id, "done", None);

    let out = super::wait(&state, &parent, &json!({ "teammate": child })).await;
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("a.txt 已建好"),
        "结论卡正文必须被带回来: {text}"
    );
    assert!(
        text.contains("read_file"),
        "验证行要带上（父代理据此判断要不要自己再核一遍）: {text}"
    );
    assert!(
        text.contains("+1"),
        "改动块要带出改了哪个文件多少行: {text}"
    );
    assert!(
        !text.contains("future_block"),
        "未知块类型要被跳过，不得原样漏进交付: {text}"
    );
    // 面板读数同样走这条链：子代理只交结论卡时，右栏也要有结论（不是空白）
    let listed = super::list(&state, &parent).expect("清单读取失败");
    let row = listed["teammates"]
        .as_array()
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or_default();
    assert!(
        row["summary"]
            .as_str()
            .unwrap_or_default()
            .contains("a.txt 已建好"),
        "面板的结论也要来自结论卡: {row}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 任意一个队友

/// 把一个已终态 run 的 `finished_at` 推到 `secs` 秒之后（与 `clock::now_rfc3339()` 同格式）。
///
/// 为什么需要它：`wait_any` 只把「本次等待**开始之后**完成」的终态当新进展
/// （`finished_at >= started_at`）。测试是单线程的——先 `finish_run_or_log` 再 `wait`，
/// 真实时钟下 `finished_at` 必然早于 `started_at`，会被正确跳过。要让「等待期间刚完成」
/// 这一形态稳定成立，只能显式把完成时刻推到未来，不靠时钟竞态的运气。
fn mark_finished_after_now(state: &SharedState, run_id: &str, secs: u64) {
    let at = crate::platform::clock::now_rfc3339_after_secs(secs);
    let n = state
        .db
        .conn
        .lock()
        .expect("db lock")
        .execute(
            "UPDATE runs SET finished_at = ?2 WHERE id = ?1",
            rusqlite::params![run_id, at],
        )
        .expect("改 finished_at 失败");
    assert_eq!(n, 1, "run {run_id} 应存在");
}

/// 不传 `teammate`（= 任意模式）：两个活跃队友里**先到终态的那一个立即返回**，不等另一个。
///
/// 守的失败模式：旧 `wait` 把空 `teammate` 当参数错误（`ok:false`），并行派活后只能逐个
/// 点名等；点名等会被最慢的那个拖住——先跑完的结论明明已经可用。
///
/// 反向对照：删掉 `wait` 入口的 `if target.is_empty() { return wait_any(…) }` → 空
/// `teammate` 落到「没找到队友」报错，第一条断言红；去掉 `mark_finished_after_now`
/// （让 finished_at 早于 started_at）→ 被「调用前已结束不重复返回」判据跳过，退化成
/// 等满 timeout，`teammate.name` 断言红；把 `wait_any` 改成「等全部终态」→「5 秒内返回」
/// 与 `teammate.name` 断言红（另一个还在 pending）。
#[tokio::test]
async fn 不传队友名时先完成的那个立即返回() {
    let (state, parent, dir) = with_parent("sub-wait-any-first");
    let (_child_a, run_a) = seed_active_child(&state, &parent, "还在跑");
    let (child_b, run_b) = seed_active_child(&state, &parent, "先跑完");
    state
        .db
        .insert_message(
            &child_b,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("结论：先完成的那一份"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_b, "done", None);
    // 模拟「等待期间刚完成」：完成时刻晚于 wait_any 开始时刻。
    mark_finished_after_now(&state, &run_b, 5);

    let started = std::time::Instant::now();
    let out = super::wait(&state, &parent, &json!({ "timeout_secs": 30 })).await;
    let took = started.elapsed();
    assert_eq!(out["ok"], true, "先到的终态应直接交付: {out}");
    assert_eq!(out["delivered"], true, "第一次等应真的交付: {out}");
    assert_eq!(
        out["teammate"]["name"], "先跑完",
        "返回的必须是先到终态的那个队友（不是名册里第一个）: {out}"
    );
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("结论：先完成的那一份"),
        "要带出它的结论: {text}"
    );
    let cap = std::time::Duration::from_secs(5);
    assert!(
        took < cap,
        "不得等另一个仍在跑的队友（它没结束），实际 {took:?}"
    );
    // 另一个仍停在 pending：任意模式只交付先到的那一个，不碰别的。
    assert_eq!(
        state.db.get_run(&run_a).unwrap().unwrap().status,
        "pending",
        "另一个队友仍应是 pending（没被顺带结束）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 任意模式遇到「没有活跃队友」时快速返回说明（`ok:false`），不干等一个不存在的终态。
///
/// 守的失败模式：`any` 模式若只按「循环到 deadline」实现，名册为空时会在
/// 白等整整 `WAIT_DEFAULT_SECS` 秒（一整轮 LLM 请求换一句「还在跑」）。
///
/// 反向对照：把 `wait_any` 里 `if active.is_empty()` 的分支删掉 → 「没活跃队友时不得空等」
/// 那条断言红（变成等满走超时）；把提示文案写回「都已结束或已交付」→「空闲」断言红
/// （名册里可能只有从没派过活的空闲队友）。
#[tokio::test]
async fn 任意队友没有活跃队友时快速返回说明() {
    let (state, parent, dir) = with_parent("sub-wait-any-none");
    let started = std::time::Instant::now();
    let out = super::wait(&state, &parent, &json!({})).await;
    assert_eq!(out["ok"], false, "没有队友时应直接说明而不是等: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(text.contains("没有在跑"), "要说明为什么不等: {text}");
    assert!(text.contains("list_teammates"), "要指路看名册: {text}");
    assert!(
        text.contains("空闲"),
        "提示要覆盖从没派过活的空闲队友（不是「都已结束或已交付」）: {text}"
    );
    let cap = std::time::Duration::from_secs(5);
    assert!(started.elapsed() < cap, "没活跃队友时不得空等");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 任意模式超时与单目标同一语义：`ok:true` + `running:true` + 还在跑的队友清单。
///
/// 守的失败模式：把任意模式的超时写成 `ok:false` 会诱导模型反复重试同一个等待；
/// 不给 `teammates` 名单，模型也不知道还有谁在跑（只能再调一次 `list_teammates`）。
///
/// 反向对照：把超时回执里的 `"ok": true` 改成 `false` → 第一条断言红；
/// 把 `teammates` 数组删掉 → 第六条断言红。
#[tokio::test]
async fn 等任意队友超时返回进展读数而不是失败() {
    let (state, parent, dir) = with_parent("sub-wait-any-timeout");
    let _a = seed_active_child(&state, &parent, "跑不完甲");
    let _b = seed_active_child(&state, &parent, "跑不完乙");
    let started = std::time::Instant::now();
    let out = super::wait(
        &state,
        &parent,
        &json!({ "teammate": "any", "timeout_secs": 1 }),
    )
    .await;
    let took = started.elapsed();
    assert_eq!(out["ok"], true, "超时不是失败: {out}");
    assert_eq!(out["running"], true, "必须报「还在跑」: {out}");
    assert_eq!(out["has_result"], false, "超时没有结论: {out}");
    assert_eq!(out["waited_secs"], 1, "{out}");
    let lo = std::time::Duration::from_secs(1);
    let hi = std::time::Duration::from_secs(30);
    assert!(took >= lo && took < hi, "等待必须有界，实际 {took:?}");
    let arr = out["teammates"]
        .as_array()
        .expect("超时回执要带 teammates 数组");
    assert_eq!(arr.len(), 2, "两个活跃队友都要列出来: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(text.contains("这不是失败"), "文案要点明这不是失败: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 已交付终态 / 参数边界

/// 调用前就已结束（已交付）的终态在任意模式里**不重复返回**：`ok:false` 说明、不空等；
/// 而且连 `deliver` 都不调——旧认领键被回收后也不会把旧结论重新认领成一次交付。
///
/// 守的失败模式（评审 P1 复提）：上一版把「已交付的终态」当重读立即返回 → 名册里有任何
/// 历史终态时，any 模式永远返回旧结论、**永不等待仍在跑的队友**；旧认领键过了保留窗口
/// 被回收之后，`deliver` 还会把它重新认领（`delivered:true`）。
///
/// 反向对照：删掉 `wait_any` 里 `finished_at < started_at` 的跳过（把过滤拿掉、直接
/// `deliver`）→ 第一条 `ok == false` 断言红（旧结论被当作本次结果返回）；只把过滤挪到
/// `deliver` 之后（仍先认领）→ 最后一条「旧认领键回收后未被重新认领」断言红。
#[tokio::test]
async fn 调用前已结束的终态在任意模式里不重复返回() {
    let (state, parent, dir) = with_parent("sub-wait-any-stale");
    let (child, run_id) = seed_active_child(&state, &parent, "早就结束");
    state
        .db
        .insert_message(
            &child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("结论：早已交付过的那一份"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_id, "done", None);
    assert!(
        state.db.claim_subagent_delivery(&run_id, "inject").unwrap(),
        "夹具：模拟回注已认领"
    );
    // 这里**不**调 mark_finished_after_now：finished_at 就是 finish 那一刻（早于 wait 开始）。

    let started = std::time::Instant::now();
    let out = super::wait(&state, &parent, &json!({ "timeout_secs": 10 })).await;
    assert_eq!(out["ok"], false, "调用前已结束的终态不重复返回: {out}");
    assert!(
        out.get("already_delivered").is_none(),
        "不得把它当重读返回: {out}"
    );
    let text = out["output"].as_str().unwrap_or_default();
    assert!(text.contains("没有在跑"), "要说明没有在跑的队友: {text}");
    assert!(text.contains("list_teammates"), "并指路看名册: {text}");
    let cap = std::time::Duration::from_secs(5);
    assert!(started.elapsed() < cap, "不得空等 timeout: {out}");

    // 旧认领键被保留窗口回收后，any 模式也不得把它重新认领成一次新交付。
    state
        .db
        .release_subagent_delivery(&run_id)
        .expect("撤销认领失败");
    let again = super::wait(&state, &parent, &json!({ "timeout_secs": 10 })).await;
    assert_eq!(again["ok"], false, "旧认领键回收后仍不重复返回: {again}");
    assert!(
        state.db.claim_subagent_delivery(&run_id, "probe").unwrap(),
        "any 模式不得替已结束的旧结论重新认领（认领键应仍为空，探针才能认领成功）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 走真实链路：队友在**本次等待期间**完成并被 `on_child_finished` 认领回注
/// （`claim(..., "inject")`），`wait_teammate` 不传 teammate 仍**立即返回那一份**
/// （already_delivered:true；默认只回一行摘要与取全文方式，不再重复正文），不等另一个还在跑的；之后另一个在等待期间完成时，
/// 下一次返回它（不是永远返回先完成的）。
///
/// 守的失败模式（评审 P1 前版）：wait_any 对 `already_delivered` 的终态 `continue` 跳过 →
/// 已回注的先完成队友拿不到，退化成等下一个 / 等满 timeout / 最后 ok:false。
/// 本用例把完成时刻推到 `wait_any` 开始之后（`mark_finished_after_now`）——即
/// `finished_at >= started_at` 的那一支——保证判据挡掉的是「调用前已结束」而不是这一支。
///
/// 反向对照：把 `wait_any` 改回「已交付终态直接 continue 跳过」→ 第一条
/// `already_delivered == true` 断言红（会返回 running:true 的超时回执，或另一个队友）。
#[tokio::test]
async fn 回注已认领的终态在任意模式里仍立即返回() {
    let (state, parent, dir) = with_parent("sub-wait-any-injected");
    let (child_a, run_a) = seed_active_child(&state, &parent, "还在跑");
    let (child_b, run_b) = seed_active_child(&state, &parent, "已回注");
    state
        .db
        .insert_message(
            &child_b,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("结论：回注的那一份"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_b, "done", None);
    // 真实链路：`finalize_run → on_child_finished` 先认领（inject）再回注成消息。
    assert!(
        state.db.claim_subagent_delivery(&run_b, "inject").unwrap(),
        "夹具：模拟回注已认领"
    );
    // 等待期间刚完成：完成时刻推到 wait_any 开始之后（不靠时钟竞态运气）。
    mark_finished_after_now(&state, &run_b, 5);

    let started = std::time::Instant::now();
    let out = super::wait(&state, &parent, &json!({ "timeout_secs": 10 })).await;
    let took = started.elapsed();
    assert_eq!(out["ok"], true, "已回注的终态也要立即返回: {out}");
    assert_eq!(out["already_delivered"], true, "那一份已被回注认领: {out}");
    assert_eq!(out["delivered"], false, "不得再记一次交付: {out}");
    assert_eq!(
        out["teammate"]["name"], "已回注",
        "返回的是先完成的那个（不是还在跑的那个）: {out}"
    );
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("结论：回注的那一份"),
        "已交付分支默认仍给一行摘要（正文不再重复）: {text}"
    );
    let cap = std::time::Duration::from_secs(5);
    assert!(
        took < cap,
        "不得跳过它去等另一个（会等满 timeout）: {took:?}"
    );
    assert_eq!(
        state.db.get_run(&run_a).unwrap().unwrap().status,
        "pending",
        "另一个队友仍在跑（没被顺带结束）"
    );

    // 后完成的 A 结束后，下一次任意模式返回 A（不是永远返回 B）。
    state
        .db
        .insert_message(
            &child_a,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("结论：后完成的那一份"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_a, "done", None);
    // A 的完成时刻更晚（模拟它在第二次 wait 期间刚结束），排序时排在 B 前面。
    mark_finished_after_now(&state, &run_a, 30);
    let next = super::wait(&state, &parent, &json!({ "timeout_secs": 10 })).await;
    assert_eq!(
        next["delivered"], true,
        "A 未被认领，应作为新交付返回: {next}"
    );
    assert_eq!(
        next["teammate"]["name"], "还在跑",
        "下一次返回新完成的那个，而不是永远返回先完成的: {next}"
    );
    let next_text = next["output"].as_str().unwrap_or_default();
    assert!(
        next_text.contains("结论：后完成的那一份"),
        "要带出 A 的结论: {next_text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 真有队友叫 `any` 时，`teammate: "any"` 按**点名**等它，不被通配符抢走。
///
/// 守的失败模式（评审 P3-1）：`any` / `*` 在解析真名之前就被当通配符——别名允许 `any`
/// （`*` 不在 `[a-z0-9_-]` 里、不可能是别名），于是一个真叫 `any` 的队友永远等不到，
/// 等的反而是别人。
///
/// 反向对照：把 `wait` 的顺序改回「先判 `any` / `*` → wait_any」→ 会返回已完成的「别的」
/// 而不是还在跑的「any」，`running` 与 `teammate.name` 断言红。
#[tokio::test]
async fn 叫any的队友不被通配符抢走() {
    let (state, parent, dir) = with_parent("sub-wait-any-shadow");
    let (_child_any, _run_any) = seed_active_child(&state, &parent, "any");
    let (child_other, run_other) = seed_active_child(&state, &parent, "别的");
    state
        .db
        .insert_message(
            &child_other,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("结论：别的队友的结论"),
                ..Default::default()
            },
        )
        .expect("写结论失败");
    state.db.finish_run_or_log(&run_other, "done", None);

    let out = super::wait(
        &state,
        &parent,
        &json!({ "teammate": "any", "timeout_secs": 1 }),
    )
    .await;
    assert_eq!(
        out["running"], true,
        "点名的 any 还在跑，不得返回别的队友: {out}"
    );
    assert_eq!(
        out["teammate"]["name"], "any",
        "按真名命中的那个队友: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 空闲（还没派过活）的 `any` 队友也按**点名**处理：返回「还没派过活」而不是被通配符
/// 抢去走 wait_any。
///
/// 守的失败模式（评审 P3-1）：`resolve_target` 对空闲队友返回 `Ok(None)`，旧实现紧接着
/// 就命中 `any` 通配分支——真有队友叫 `any` 且空闲时，回执变成一句「没有在跑的队友」
/// 而不是「它空闲，用 assign_task 派活」。
///
/// 反向对照：把 `wait` 的 `Ok(None)` 分支改回「先判 `any` / `*` → wait_any」→
/// output 变成「没有在跑的队友…」，`还没派过活` 断言红。
#[tokio::test]
async fn 空闲的any队友按点名处理() {
    let (state, parent, dir) = with_parent("sub-wait-any-idle-name");
    let made = super::request(&state, &parent, 0, &json!({ "name": "any" }));
    assert_eq!(made["ok"], true, "夹具：建一个叫 any 的空闲队友: {made}");
    let out = super::wait(
        &state,
        &parent,
        &json!({ "teammate": "any", "timeout_secs": 1 }),
    )
    .await;
    assert_eq!(out["ok"], false, "空闲队友不是可等的终态: {out}");
    let text = out["output"].as_str().unwrap_or_default();
    assert!(
        text.contains("还没派过活"),
        "空闲队友要给空闲说明（不是「没有在跑的队友」）: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `teammate` 不是字符串时必须报错，不得静默当空串去「等任意一个」。
///
/// 守的失败模式（评审 P3-2）：旧代码 `args["teammate"].as_str().unwrap_or_default()` 把
/// 数字 / 布尔 / null 静默变成空串 → 落进 wait_any，模型等错了对象而回执看着正常。
///
/// 反向对照：把入口改回 `as_str().unwrap_or_default()` → 第一条断言红（变成 wait_any 的
/// 名册说明，没有 `teammate 必须是字符串` 这个 error）。
#[tokio::test]
async fn 非字符串的teammate必须报错() {
    let (state, parent, dir) = with_parent("sub-wait-bad-arg");
    let started = std::time::Instant::now();
    for bad in [json!(123), json!(true), json!(null)] {
        let out = super::wait(&state, &parent, &json!({ "teammate": bad })).await;
        assert_eq!(out["ok"], false, "非字符串 teammate 必须拒绝: {out}");
        let err = out["error"].as_str().unwrap_or_default();
        assert!(
            err.contains("teammate 必须是字符串"),
            "要给明确错误（不是静默当空串去 wait_any）: {out}"
        );
    }
    let cap = std::time::Duration::from_secs(5);
    assert!(started.elapsed() < cap, "报错要立即返回，不得进入等待");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 描述与常量

/// `wait_teammate` 的描述必须引导「不依赖就别空等」，且缺省时长与常量一致。
///
/// 守的失败模式（操作者 2026-12 反馈）：描述没写「不依赖就先做别的」，模型一调用
/// `request_teammate` / `assign_task` 就立刻 `wait_teammate` 干等；描述里的秒数与
/// 常量脱钩时模型按错数轮询。`teammate` 若被写成必填，模型就没法用「等任意一个」。
///
/// 反向对照：把描述里「只在后续步骤确实依赖」「不依赖就别空等」「不是失败」任一句删掉
/// → 对应断言红；把 `teammate` 的必填参数改回 `true` → 最后一条断言红。
#[test]
fn 等待工具描述写明先做别的且参数可省() {
    let defs = super::tool_defs();
    let wt = defs
        .iter()
        .find(|d| d.name == WAIT_TOOL)
        .expect("wait_teammate 描述必须存在");
    let desc = &wt.description;
    for mark in ["只在后续步骤确实依赖", "不依赖就别空等", "不是失败"] {
        assert!(
            desc.contains(mark),
            "wait_teammate 描述缺少「{mark}」（模型会干等 / 把超时当失败）: {desc}"
        );
    }
    assert!(
        desc.contains(&WAIT_DEFAULT_SECS.to_string()),
        "描述必须写出缺省等待秒数（常量 {WAIT_DEFAULT_SECS}）: {desc}"
    );
    assert!(
        desc.contains("任意一个"),
        "描述必须写明省略 teammate 时等任意一个: {desc}"
    );
    let params = &wt.parameters;
    let required = params["required"].as_array().cloned().unwrap_or_default();
    assert!(
        !required.iter().any(|v| v.as_str() == Some("teammate")),
        "teammate 必须可选（省略 = 等任意一个）: {params}"
    );
}

/// 等待时长常量不得回到「太短」：缺省至少 5 分钟，上限不低于缺省。
///
/// 守的失败模式（操作者 2026-12 反馈）：等待太短导致模型在同一个任务里反复调用
/// `wait_teammate` 轮询——每次都是一整轮完整 LLM 请求。
///
/// 反向对照：把 `WAIT_DEFAULT_SECS` 改回 120 → 第一条断言红；
/// 把 `WAIT_MAX_SECS` 调成 300 → 第二条断言红。
#[test]
fn 等待时长常量不得回到太短() {
    // 用 const 断言（clippy::assertions_on_constants）：编译期就把这两条钉死。
    const _: () = assert!(WAIT_DEFAULT_SECS >= 300);
    const _: () = assert!(WAIT_MAX_SECS >= WAIT_DEFAULT_SECS);
    // 保留一个运行期探针，避免函数体被视作空壳。
    let d = WAIT_DEFAULT_SECS;
    assert!(
        d >= 300,
        "缺省等待 {WAIT_DEFAULT_SECS}s 太短：模型会反复调用同一个工具轮询"
    );
    let m = WAIT_MAX_SECS;
    assert!(
        m >= d,
        "上限 {WAIT_MAX_SECS}s 不得小于缺省 {WAIT_DEFAULT_SECS}s"
    );
}
