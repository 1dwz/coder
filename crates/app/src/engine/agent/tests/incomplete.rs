//! agent 测试分片：端到端：真实 `run_chat` + 假上游，验证「输出不完整」被补救。
//!
//! 原 `agent/tests.rs` 按关心点切出来的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具住父模块（`tests.rs`），这里 `use super::*` 取到它们。
use super::*;

// ---------------------------------------------------------------------------
// 端到端：真实 `run_chat` + 假上游，验证「输出不完整」被补救
// ---------------------------------------------------------------------------
//
// 这两条对应用户报的两类故障，钉的是**任务最终交付了什么**而不是某个内部函数：
// 假上游在 SSE 上做手脚（断开 / 只给思考），真跑 `spawn_run` 走完整链路。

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

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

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

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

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

/// **两档续写配额必须独立**：`reasoning_only`（模型只想不写）不得蚕食
/// 截断/断流（环境没送完）的恢复预算。
///
/// 实测依据（生产日志）：同一 run 里连续两次 `reasoning_only` 就把共用的计数器打到
/// 2/2 耗尽；此后真出现一次截断便只能失败退出——而那次截断本来只需一次续写就能救回来。
/// 两类故障性质不同：前者是**行为**（正文一个字没产生），后者是**环境**（输出是好的、
/// 只是没送完）。这与「截断/断流」和「只想不写」拆成两档预算的理由同构。
///
/// 用例设计要点（决定它能不能区分两种实现）：
/// 先用 `MAX_REASONING_CONTINUES` 次「只想不写」把**推理档**配额耗尽，再让上游返回一次
/// **截断**（`finish_reason=length`，带半截正文），最后给一条正常完成。
///
/// - 配额独立（本修复）：截断走自己那一档（2 次里用 1 次），续写成功 → 最终 `done`；
/// - 配额共用（修复前）：推理档已把 2 次用光，截断直接判 `exhausted` → `error`。
///
/// 反向对照实测：把 `run_loop.rs` 里那对 `(used, max)` 三元表达式改回
/// 「无条件用 `continues_used` / `MAX_CONTINUES`」，本用例即红。
#[tokio::test]
async fn 只想不写不消耗截断续写的配额() {
    let (state, dir) = test_state("reasoning-quota-separate");

    // 1) 先把「只想不写」的配额打光
    let mut script: Vec<String> = (0..MAX_REASONING_CONTINUES)
        .map(|_| sse_reasoning_only("我还在想……"))
        .collect();
    // 2) 再来一次**截断**：半截正文 + finish_reason=length（不带工具调用）
    script.push(sse_truncated("半截正文，写到一半被 max_tokens 切断"));
    // 3) 最后正常收尾
    script.push(sse_finish_task(Some("完整结论。"), "完整结论。"));
    // 4) 兜底：若实现算错、还会再问，这里给一条正文，避免测试挂死
    script.push(sse_text("兜底正文。"));

    let stub = stub_llm(script).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "一个问题");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(
        after.status, "done",
        "推理档配额耗尽后，一次截断仍应被救回来（说明两档配额独立）；\
         若这里是 error，说明 reasoning_only 蚕食了截断续写的预算: {after:?}"
    );

    // 截断轮已经流式交付过的半截正文必须落库。
    //
    // 判据落在**落库**上而不是 Done 事件上：终态 run 的重型事件被 `finish_run` 清掉，
    // 前端刷新只从 messages 加载——只活在事件里的前半段等于没交付（用户看到的就是
    // 「回答从中途开始」）。`finish_task` 的收尾分支曾经直接 `return`，`carry` 作为
    // 循环局部变量当场销毁，这条路径上没有任何取证点。
    //
    // 反向对照：把 `run_loop.rs` 收尾分支里的 `std::mem::take(&mut carry)` / `persist_carry`
    // 去掉，本断言红——截断轮的 assistant 行是 `msg_ids.push(None)`（不入库），于是
    // 无工具调用的 assistant 集合里没有那半截正文。
    //
    // 2026-11 删 summary 后与旧口径的唯一差别：`carry` 作为**自己的一条 assistant 行**
    // 落库，结论只在 `finish_task.blocks` 里；不再要求两者拼成同一串正文。
    let msgs = state.db.list_messages(&after.session_id).unwrap();
    let plain: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
        .filter_map(|m| m.content.as_deref())
        .collect();
    assert!(
        plain.iter().any(|c| c.contains("半截正文")),
        "截断轮交付过的半截正文必须落库（carry 未被消费）：{plain:?}"
    );
    // **次序**：更早的半截正文必须排在本轮 `finish_task` 工具行**之前**。
    //
    // carry 行是收尾分支**新插入**的（id 最大），若按自增 id 排序会落到末尾，F5 之后
    // 用户读到的顺序是「本轮正文 → 结论卡 → 更早的半截」，与流式期相反（7x24 标准：
    // 流式期渲染顺序必须与 F5 后的 DB 重建一致）。
    //
    // 反向对照：把 `persist_carry` 的 `before` 传 `None`（退回按 id 追加），本断言即红。
    let pos_carry = msgs.iter().position(|m| {
        m.role == "assistant" && m.content.as_deref().is_some_and(|c| c.contains("半截正文"))
    });
    let pos_finish = msgs
        .iter()
        .position(|m| m.role == "tool" && m.tool_name.as_deref() == Some("finish_task"));
    assert!(
        pos_carry.is_some() && pos_finish.is_some(),
        "两行都该在：carry={pos_carry:?} finish={pos_finish:?}"
    );
    assert!(
        pos_carry.unwrap() < pos_finish.unwrap(),
        "更早的半截正文必须排在结论卡之前（当前 carry={:?} finish={:?}）",
        pos_carry.unwrap(),
        pos_finish.unwrap()
    );
    let finished: Vec<serde_json::Value> = msgs
        .iter()
        .filter(|m| m.role == "tool" && m.tool_name.as_deref() == Some("finish_task"))
        .filter_map(|m| serde_json::from_str::<serde_json::Value>(m.tool_result.as_deref()?).ok())
        .collect();
    assert!(
        finished
            .iter()
            .any(|v| v["blocks"].as_array().is_some_and(|bs| bs
                .iter()
                .any(|b| b["v"].as_str().is_some_and(|s| s.contains("完整结论"))))),
        "最终结论必须在 finish_task.blocks 里：{finished:?}"
    );
    // 请求数上界：初次 + 推理追问 {MAX_REASONING_CONTINUES} 次 + 截断续写 1 次 + 正常收尾。
    // 上限留一点余量给 finish 追问，但必须**严格小于**「共用配额」下的次数，
    // 否则本断言区分不出两种实现。
    let reqs = stub.requests().len();
    let independent_max = 1 + MAX_REASONING_CONTINUES as usize + MAX_CONTINUES as usize + 2;
    assert!(
        reqs <= independent_max,
        "追问次数应在「两档独立」的预算内（≤ {independent_max}），实际 {reqs}"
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

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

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
    // 上界按**推理档**的预算算：初次 + `MAX_REASONING_CONTINUES` 次追问 + 一点收尾余量。
    // 不能再用 `MAX_CONTINUES`——那是「截断/断流」那一档，本场景根本走不到它
    // （两档已独立，见 `只想不写不消耗截断续写的配额`）。用错常量会让这条断言
    // 在「推理档上限被调大」时假绿。
    let bounded_max = 1 + MAX_REASONING_CONTINUES as usize + 2;
    assert!(
        reqs <= bounded_max,
        "追问次数必须有界（≤ {bounded_max}，含初次与收尾）: {reqs} 次请求"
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

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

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

/// **摘要调用也不自己设 token 上限**（与 `title` / `polish` 同一口径，2026-11-30 操作者要求）。
///
/// 反向对照：把 `compact_with_llm` 里那句 `cfg.max_tokens` 封顶加回去（或改回回退到常量）
/// → 本用例红（请求体里会出现 `max_tokens`）。
///
/// 旧口径恰好相反：前三轮修的都是「0.min(8192) == 0 等于没封顶」，于是给摘要调用硬填 8192。
/// 实测的代价是：摘要被截断 → `finish_reason=length` → `compact_with_llm` 报错 → 整次压缩作废
/// 并降级到硬裁剪。而封顶要防的「摘要撑破窗口」另有一道闸：折叠后的长度仍受原对话本身的
/// 预算约束（`CompactionConfig`），摘要永远比原文短。
///
/// **`finish_reason == "length"` 的 fail-closed 保留**：本地不发 `max_tokens` 了，但上游自己
/// 也有默认上限，被它截断的半截摘要仍然不能当检查点用。
#[tokio::test]
async fn 摘要调用不自己设max_tokens上限() {
    let (state, dir, stub, sid, _ids) = compactable_session("mc-summary-maxtokens").await;
    let out = crate::engine::agent::manual_compact(&state, &sid)
        .await
        .unwrap();
    assert!(out.compacted, "前提：这次压缩真的走到了摘要调用: {out:?}");

    let reqs = stub.requests();
    assert!(!reqs.is_empty(), "摘要调用必须真的发出请求");
    assert!(
        reqs[0].get("max_tokens").is_none(),
        "摘要调用不得自己设 token 上限（模型未设 = 不写该字段）: {:?}",
        reqs[0].get("max_tokens")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 手动压缩真的落库_可见历史变短而原文仍在库里() {
    let (state, dir, stub, sid, ids) = compactable_session("mc-real").await;

    let out = crate::engine::agent::manual_compact(&state, &sid)
        .await
        .unwrap();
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
    // ⑥ 闸门释放：否则这个会话以后的消息会永远等在「正在压缩」上
    assert!(
        !state.compacting.is_compacting(&sid),
        "成功路径也必须释放压缩闸门"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn 有任务在跑时拒绝压缩且一条都不改库() {
    let (state, dir, stub, sid, _) = compactable_session("mc-active").await;
    // 只在库里造 pending run：判据是 DB 而非内存注册表（LAN 上别的设备提交也算）
    state.db.create_run(&sid, "正在跑的任务", None).unwrap();

    let before = state.db.list_messages(&sid).unwrap();
    let err = crate::engine::agent::manual_compact(&state, &sid)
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
    assert!(
        !state.compacting.is_compacting(&sid),
        "被拒的压缩不得把会话留在「正在压缩」（否则这个会话以后的消息会永远等下去）"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **压缩进行中不推进排队任务**：压缩落库前的活跃复检要求会话空闲，此刻从队列出队建出的
/// run 会把那次压缩打断。闸门放开（压缩结束）后才放行。
///
/// 反向对照：把 `promote_queued_run` 开头那段 `is_compacting` 早退删掉 → 第一条断言红
/// （压缩进行中就出队，还建出了一条 run）。
#[tokio::test]
async fn 压缩进行中不推进排队任务() {
    let (state, dir, _stub, sid, _) = compactable_session("mc-gate-queue").await;
    state.db.enqueue_run(&sid, "排着的任务", None).unwrap();

    let guard = state.compacting.try_enter(&sid).expect("进入压缩闸门");
    assert!(
        !crate::engine::agent::promote_queued_run(&state, &sid),
        "压缩进行中不得出队（出队建出的 run 会把压缩打断）"
    );
    assert_eq!(
        state.db.list_queued_runs(&sid).unwrap().len(),
        1,
        "被挡住的条目必须原样留在队列里"
    );
    drop(guard);
    assert!(
        crate::engine::agent::promote_queued_run(&state, &sid),
        "压缩结束后应能正常出队"
    );
    if let Some(rid) = state.runs.active_run_for_session(&sid) {
        state.runs.request_cancel(&rid);
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 手动压缩**结束即释放闸门并推进队列**：被闸门挡住的排队任务在压完之后必须真的开跑，
/// 否则它只能等周期维护兜底——「压完就该继续」的承诺当场落空。
///
/// 反向对照：把 `compact_session_within` 里的 `drop(guard)` 或下面的 `settle_after_run`
/// 删掉 → 第二条或第三条断言红。
#[tokio::test]
async fn 手动压缩结束时释放闸门并推进排队任务() {
    let (state, dir, _stub, sid, _) = compactable_session("mc-gate-settle").await;
    state
        .db
        .enqueue_run(&sid, "压缩结束后该自动开始的任务", None)
        .unwrap();

    let out = crate::engine::agent::manual_compact(&state, &sid)
        .await
        .unwrap();
    assert!(out.compacted, "前提：这次压缩真的压成了: {out:?}");
    assert!(
        !state.compacting.is_compacting(&sid),
        "压缩结束后必须释放闸门（不释放的话，这个会话以后的消息会永远等下去）"
    );
    assert!(
        state.db.list_queued_runs(&sid).unwrap().is_empty(),
        "压缩期间被挡住的排队任务应在压缩结束时出队"
    );
    assert!(
        state.db.session_has_active_run(&sid).unwrap(),
        "出队必须真的建出 run（队列变空不等于任务跑了）"
    );
    if let Some(rid) = state.runs.active_run_for_session(&sid) {
        state.runs.request_cancel(&rid);
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 同一会话不并发压两份：第二次点击**直接拒**（否则两份摘要各自落库，同一区间被压两遍），
/// 且被拒那次不得白烧一次摘要请求。
///
/// 反向对照：把 `compact_session_within` 的 `try_enter(..)` 判据去掉（重复进入也被接受）→
/// 本用例红（第二次不会回错，会真的去发摘要）。
#[tokio::test]
async fn 同一会话不会同时压两份() {
    let (state, dir, stub, sid, _) = compactable_session("mc-gate-single").await;
    let guard = state.compacting.try_enter(&sid).expect("进入压缩闸门");

    let err = crate::engine::agent::manual_compact(&state, &sid)
        .await
        .expect_err("同一会话的第二次压缩必须被拒");
    assert!(
        err.to_string().contains("正在压缩"),
        "拒因要能直接给用户看: {err}"
    );
    assert!(
        stub.requests().is_empty(),
        "被拒时不得发出摘要请求（白烧 token 且要等一轮）"
    );

    drop(guard);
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
    let err = crate::engine::agent::manual_compact(&state, &sid)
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
    assert!(
        !state.compacting.is_compacting(&sid),
        "错误路径也必须释放压缩闸门"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **超时必须自己收场，而且收场时一条都不改库**（2026-11-22 用户实测缺陷）。
///
/// 现场：前端 `api.compactNow` 当时没传 `timeoutMs`，落回 20s 默认值；而这个会话
/// （485k token）的摘要调用本身就要 **19.1s**（日志 `elapsed_ms=19108`），
/// 再加重建 400 条历史与装配工具——先到期的必然是浏览器。用户看到
/// 「请求超时：服务在期限内没有响应（它可能正忙，或上游模型太慢）」，
/// 而服务一直在正常摘要；那次压缩整份作废（`compactions` 里没有对应行）。
///
/// 修法两侧各有一次：前端显式传 `COMPACT_TIMEOUT_MS`（> 后端时限），
/// 后端给整笔摘要调用包一层硬墙（本用例守的就是它）。只修前端是不够的——
/// 没有硬墙时，一次上游抖动会让请求吊在 300s 单请求上限 × 重试阶梯上，
/// 客户端等多久都可能被拖死；只修后端也不行（浏览器 20s 就先放弃了，
/// 那条 504 永远发不出去）。
///
/// 反向对照（2026-11-22 实测）：注释掉包住 `compact_with_llm` 的 `tokio::time::timeout`
/// → 本用例**挂死**（闸门永不放行），跑的人当场看得见；把 `deadline` 换成常量
/// `COMPACT_DEADLINE_SECS` → 「实际却等了 …——硬墙没生效」变红（传进去的 300ms 被无视）；
/// 把 bail 文案里的「本次压缩超时」改掉 → 第一条断言红（并连带 `routes/settings.rs`
/// 那条 504 映射一起失配）。
#[tokio::test]
async fn 摘要调用超时时报错且一条都不改库() {
    let (state, dir) = test_state("mc-timeout");
    let cwd = dir.to_string_lossy().into_owned();
    // 闸门 0 许可：每个请求都挂住、永不应答 → 只有硬墙能收场。
    // 这比「桩慢 2s」更确定：不靠时序竞态，也不给用例留一个「有时超时有时不超时」。
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(vec![sse_text("这份摘要永远不会到达")], Some(gate), false).await;
    point_at_stub_window(&state, &stub, 100_000);
    let (sid, _) = session_with_long_history(&state, &cwd, 12, 4000);

    let before = state.db.list_messages(&sid).unwrap();
    let started = std::time::Instant::now();
    let err = crate::engine::agent::manual_compact_within(
        &state,
        &sid,
        std::time::Duration::from_millis(300),
    )
    .await
    .expect_err("上游挂住时必须由后端硬墙收场，不能一直等下去");
    let took = started.elapsed();

    assert!(
        err.to_string().contains("本次压缩超时"),
        "原因必须说清是超时（路由层按这个子串映射 504，改文案会一起坏）: {err}"
    );
    assert!(
        took < std::time::Duration::from_secs(3),
        "传进去的时限是 300ms，实际却等了 {took:?}——硬墙没生效"
    );

    // 库必须完好：超时 = 什么都没发生，不是「压了一半」。
    let after = state.db.list_messages(&sid).unwrap();
    assert_eq!(after.len(), before.len(), "超时不得增删任何消息行");
    assert!(
        !after.iter().any(|m| m.superseded_by.is_some()),
        "超时后任何一行都不得被标记取代——用户会以为历史被吞了"
    );
    assert!(
        !after.iter().any(|m| m.role == "summary"),
        "超时不得留下半截摘要行"
    );
    assert_eq!(state.db.list_compactions(&sid).unwrap().len(), 0);
    assert!(
        !state.compacting.is_compacting(&sid),
        "超时路径也必须释放压缩闸门（否则该会话以后的消息永远等不到）"
    );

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

    let out = crate::engine::agent::manual_compact(&state, &sid)
        .await
        .unwrap();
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

    let out = crate::engine::agent::manual_compact(&state, &sid)
        .await
        .unwrap();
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
    let err = crate::engine::agent::manual_compact(&state, "no-such-session")
        .await
        .expect_err("不存在的会话必须报错");
    assert!(err.to_string().contains("会话不存在"));
    let err = crate::engine::agent::manual_compact_preview(&state, "no-such-session")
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
    let v = crate::engine::agent::manual_compact_preview(&state, &sid)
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
    state.db.create_run(&sid, "在跑", None).unwrap();
    let v = crate::engine::agent::manual_compact_preview(&state, &sid)
        .await
        .unwrap();
    assert_eq!(v["active_run"].as_bool(), Some(true));

    // 未配置窗口（0）：必须报 0 而不猜一个，且永不得报「已到阈值」
    point_at_stub_window(&state, &stub, 0);
    let v = crate::engine::agent::manual_compact_preview(&state, &sid)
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
    crate::config::settings::save_models(&state.db, &[], "").unwrap();
    let v = crate::engine::agent::manual_compact_preview(&state, &sid)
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
    crate::config::settings::save_models(&state.db, &[], "").unwrap();

    let err = crate::engine::agent::manual_compact(&state, &sid)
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

    let out = crate::engine::agent::manual_compact(&state, &sid)
        .await
        .unwrap();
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
/// 前端 `frontend/src/api/sse.ts` 里消费的是字面量 `'context_injected'`，
/// 所以这里断言的是**后端真的产出那个字符串**。
#[test]
fn 上下文注入事件的线上名字是前端在听的那个() {
    let v = serde_json::to_value(&crate::contracts::event::ChatEvent::ContextInjected {
        session_id: "s1".into(),
        message_id: Some(7),
    })
    .unwrap();
    assert_eq!(v["type"], "context_injected", "前端按这个字面量分支: {v}");
    assert_eq!(v["session_id"], "s1");
    assert_eq!(v["message_id"], 7);

    // 压缩事件同理（两条都要重拉消息列表，前端各有一个分支）
    let c = serde_json::to_value(&crate::contracts::event::ChatEvent::Compacted {
        dropped_count: 3,
        tokens_before: 100,
        tokens_after: 40,
        summary_id: Some(9),
    })
    .unwrap();
    assert_eq!(c["type"], "compacted", "{c}");
}
