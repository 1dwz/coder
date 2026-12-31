//! agent 测试分片：live 块 ↔ 历史行：`block_persisted` 的块 id 与落库 id。
//!
//! 原 `agent/tests.rs` 按关心点切出来的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具住父模块（`tests.rs`），这里 `use super::*` 取到它们。
use super::*;

// ---------------------------------------------------------------------------
// live 块 ↔ 历史行：`block_persisted` 的块 id 与落库 id
// ---------------------------------------------------------------------------

/// 护栏：**只空白字符的思考块**也必须被落库声明拎上（否则前端那条空「思考过程」永远摘不掉）。
///
/// 失败模式（2026-12-27 实测）：模型偶发只回 `" "`（单空格）的 `reasoning_content`。
/// `reasoning_text_or_none` 把它归一成 `None` 不落库，而块 id 清单若按「归一后还有没有内容」
/// （`reasoning.is_some()`）来报，这个已经发过 `block_start`/`block_done` 的块就永远没人声明
/// 它落库——前端 live 层留下一条摘不掉的空胶囊，与历史行里的「思考过程」并排出现两遍
/// （操作者截图报「有重复的思考显示」）。
///
/// 判据取结构（`include_str!`）而不是起 stub 流：这里要钉的是「声明时用的标志是哪一个」，
/// 与 `主循环不得设轮次上限` 同一手法。
/// 反向对照：把 `existing(has_text(&message), reasoning_block_emitted)` 改回
/// `reasoning.is_some()` → 本用例红。
#[test]
fn 空白思考块的id也必须被落库声明拎上() {
    let src = include_str!("../stream_round.rs");
    let calls: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| l.contains("block_ids.existing("))
        .collect();
    assert!(
        calls.len() >= 2,
        "两处 `blocks` 构造点都得在（正常收尾 + 断流半截），实际: {calls:?}"
    );
    assert!(
        calls.iter().all(|l| l.contains("reasoning_block_emitted")),
        "落库声明的思考块判据必须是「块开过」，不是「归一后还有内容」: {calls:?}"
    );
    assert!(
        !calls.iter().any(|l| l.contains("reasoning.is_some()")),
        "`reasoning.is_some()` 会漏掉空白思考块（模型只回一个空格时那条空胶囊永远摘不掉）: {calls:?}"
    );
    assert!(
        src.contains("reasoning_block_emitted = true"),
        "标志必须在发出 reasoning 块 `block_start` 的那一处被置位"
    );
}

/// 护栏：一轮的两个块 id 只有**一个**构造点，且「只报真的存在的块」。
///
/// 为什么值得钉死格式：这两个 id 同时用于 `block_start`/`block_delta` 的下发与落库后的
/// `block_persisted` 声明；两处各拼一次字符串，漂移时不会有任何报错——症状是前端永远
/// 留着一个「已落库却还在 live 里」的块，表现为内容重复或顺序错位（操作者报过两次）。
#[test]
fn 本轮与工具块的id只有一个构造点() {
    // `round_block_ids` 住在 `stream_round`（块的下发方），这里只做只读核对。
    use super::stream_round::round_block_ids;

    let ids = round_block_ids("run-1", 7);
    assert_eq!(ids.text, "run:run-1:text:7");
    assert_eq!(ids.reasoning, "run:run-1:reasoning:7");
    // 懒创建：没吐正文/思考的块不许报（报一个不存在的块 = 前端永远摘不掉那一行）
    assert_eq!(ids.existing(true, false), vec![ids.text.clone()]);
    assert_eq!(ids.existing(false, true), vec![ids.reasoning.clone()]);
    assert_eq!(
        ids.existing(true, true),
        vec![ids.text.clone(), ids.reasoning.clone()]
    );
    assert!(ids.existing(false, false).is_empty());
    // 工具块 id 与 `block_start` / `block_done` 同源
    assert_eq!(tool_block_id("run-1", "call-9"), "run:run-1:tool:call-9");
}

/// **块 id 的序号来自轮次序号，不得再跟消息条数挂钩**。
///
/// 失败模式（2026-12 复核）：序号用的是「本轮开始前的 `messages.len()`」。上下文压缩会把
/// `messages` 换成 `[system, 摘要, 保留尾部]`——长度骤降，然后每轮 +2 重新爬升，
/// 必然再次等于压缩前的某个值。那一轮拿到的 id 与旧轮**完全相同**，而前端的判据是
/// 「已有同 id 就复用块」：新正文被追加进上一轮那个已落库、已不在渲染集合里的块，
/// 于是「这一轮正文一个字都不显示」，直到本轮落库重拉才一次性出现（内容是对的，
/// 极易被当成网络慢）。
///
/// 反向对照：把 `stream_round` 里的 `sink.begin_round()` 改回 `messages.len()` → 第二段红。
#[tokio::test]
async fn 块id序号来自轮次序号而不是消息条数() {
    use super::stream_round::round_block_ids;
    let (state, dir) = test_state("block-round-seq");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = state.db.create_run(&sid, "跑两轮", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    // 两轮的序号必须不同（压缩前后消息条数可能一模一样，序号与它无关）
    let n1 = sink.begin_round();
    let a = round_block_ids(sink.run_id(), n1);
    let n2 = sink.begin_round();
    let b = round_block_ids(sink.run_id(), n2);
    assert_eq!(n2, n1 + 1, "同一 entry 内必须严格 +1");
    assert_ne!(
        a.text, b.text,
        "同一 run 的两轮必须拿到不同的块 id（否则前端会合并两轮正文）"
    );
    assert_eq!(a.text, format!("run:{}:text:{n1}", run.id));
    assert_eq!(b.text, format!("run:{}:text:{n2}", run.id));

    // 旁路 sink 必须与主 sink 共用同一个序号流：各一份会产出相同 id（同一类缺陷的另一种入口）
    let bypass = state
        .runs
        .sink_for_run(&run.id)
        .expect("旁路 sink 应当存在");
    let n3 = bypass.begin_round();
    let c = round_block_ids(bypass.run_id(), n3);
    assert_eq!(
        n3,
        n2 + 1,
        "旁路 sink 若自有计数器，就会从自己的初值重新开始并与主 sink 撞 id"
    );
    assert_eq!(c.text, format!("run:{}:text:{n3}", run.id));

    // 结构判据（与 `主循环不得设轮次上限` 同一手法）：块 id 的序号来源不得再是消息条数。
    // 行为侧只能证「计数器在走」，证不了「下发方真的用它」。
    let src = include_str!("../stream_round.rs");
    let call_sites: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("//"))
        .filter(|l| l.contains("round_block_ids("))
        .collect();
    assert!(
        call_sites.iter().any(|l| l.contains("round_seq")),
        "块 id 的序号必须来自 `round_seq`（begin_round），实际调用点: {call_sites:?}"
    );
    assert!(
        !call_sites.iter().any(|l| l.contains("messages.len()")),
        "不得再用消息条数当块序号（压缩会把长度拉低并让 id 重复）: {call_sites:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **entry 重建（进程重启后恢复同一个 run）不得让块 id 序号重新从小到大数**。
///
/// 失败模式（2026-12 复核第二轮）：序号是 entry 私有的计数器。run id 在进程重启后被
/// **复用**（`runner::recover_runs` 用同一个 run id 重新 `spawn_run`），而前端在事件流重放里
/// 仍然记得重启前那些块 id（`block_persisted` 的声明跟着消息一起持久）。计数器从 0 重来
/// → 恢复后第一轮又领到 1 → 前端 `block_start` 的判据是「已有同 id 就复用那块」，
/// 新正文被追加进那个**已落库、已被 `pendingLive` 摘掉**的旧块 → 整轮正文一个字不显示，
/// 直到本轮落库才整段蹦出来（与「压缩把消息条数拉低」完全同一个症状、另一个入口）。
///
/// 反向对照：把 `ensure_active` 里的 `AtomicU64::new(entry_epoch())` 改回 `new(0)`，
/// 本用例红（恢复后首轮序号回到 1，小于重启前用过的 3）。
#[tokio::test]
async fn 恢复同一个run后块id序号不得与重启前撞车() {
    let (state, dir) = test_state("block-round-seq-resume");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = state.db.create_run(&sid, "跑到一半被重启", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");
    let before: Vec<u64> = (0..3).map(|_| sink.begin_round()).collect();
    let last_before = *before.last().unwrap();

    // 模拟「宿主被重启」：entry 随进程一起没了（`finish` 就是它的释放路径），
    // 恢复器再用**同一个 run id** 注册一个新 entry。
    state.runs.finish(&run.id);
    let resumed = state
        .runs
        .ensure_active(&run.id, &sid)
        .expect("恢复后应当能重新注册 entry");
    let n = resumed.begin_round();

    assert!(
        n > last_before,
        "恢复后的块 id 序号（{n}）必须大于重启前用过的最大值（{last_before}）：\
         否则新正文会被前端合并进重启前那个已落库的旧块，整轮不流式"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 护栏（接线）：tool 结果落库后必须广播 `block_persisted`，且 `message_id` **就是**
/// 刚刚落库的那一行。
///
/// 前端只认这条声明来把 live 工具卡换成历史行（`frontend/src/features/chat/Chat.tsx` 的 `live.persisted` 过滤）。
/// 事件没发 → 那张卡在历史行之外再出现一遍（repeat）；`message_id` 不是落库那一条 →
/// 前端匹配不上任何行，同样留一个永不消失的 live 副本。两种都不会有报错。
///
/// 反向对照：把 `tool_results.rs` 里的 `emit_block_persisted(...)` 注释掉，本用例红。
#[tokio::test]
async fn tool结果落库后广播block_persisted且id与落库行一致() {
    let (state, dir) = test_state("block-persisted");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "跑个工具", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let calls = vec![crate::model::llm::ToolCall {
        id: "call-1".into(),
        r#type: "function".into(),
        function: crate::model::llm::ToolCallFunction {
            name: "run_command".into(),
            arguments: r#"{"command":"echo hi"}"#.into(),
        },
    }];
    let results = vec![Some(serde_json::json!({"ok": true, "output": "hi"}))];
    let mut messages: Vec<ChatMessage> = Vec::new();
    let mut msg_ids: Vec<Option<i64>> = Vec::new();
    assert!(
        persist_tool_results(
            &state,
            &sid,
            &sink,
            &calls,
            &results,
            &[7u64],
            &mut messages,
            &mut msg_ids,
            &mut Vec::new()
        ),
        "落库与广播都应成功"
    );

    // 落库的那一行就是这个 id（`msg_ids` 与 DB 行的同一来源）
    let row_id = msg_ids[0].expect("tool 结果必须落库");
    let events = db.list_run_events(&run.id, 0).unwrap();
    let persisted: Vec<serde_json::Value> = events
        .iter()
        .filter_map(|e| serde_json::from_str::<serde_json::Value>(&e.payload).ok())
        .filter(|v| v["type"] == "block_persisted")
        .collect();
    assert_eq!(
        persisted.len(),
        1,
        "每条 tool 结果必须恰好声明一次已落库，实际 {}: {persisted:?}",
        persisted.len()
    );
    assert_eq!(
        persisted[0]["message_id"], row_id,
        "声明里的 message_id 必须就是落库那一行的 id"
    );
    assert_eq!(
        persisted[0]["block_ids"],
        serde_json::json!([tool_block_id(&run.id, "call-1")]),
        "块 id 必须与 block_start/block_done 同源"
    );
    // 顺序：声明必须排在 `block_done` 之后（前端先拿到终态内容，再被告知已成历史行）
    let types: Vec<String> = events
        .iter()
        .filter_map(|e| serde_json::from_str::<serde_json::Value>(&e.payload).ok())
        .filter_map(|v| v["type"].as_str().map(str::to_string))
        .collect();
    let done_at = types
        .iter()
        .position(|t| t == "block_done")
        .expect("应有 block_done");
    let persist_at = types
        .iter()
        .position(|t| t == "block_persisted")
        .expect("应有 block_persisted");
    assert!(
        done_at < persist_at,
        "block_persisted 必须晚于 block_done: {types:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 同批多个工具：**每条工具一结束就广播自己的 block_done**，且它的 `started_at_ms`
/// 在真正开始执行时才取 —— 事件顺序是 `start(A) < done(A) < start(B) < done(B)`。
///
/// 失败模式（2026-12-27 操作者截图）：同批工具共享批次起点，且 BlockDone 拖到整批末
/// 统一广播 —— 快工具（编辑文件）的卡片跟着最慢那条（13.4s 的执行命令）一起停表，
/// 两张卡都显示 13.4s。
///
/// 反向对照：把 BlockStart 改回准备循环里一次广播 / 把 persist 改回整批末统一调用，
/// 「done(A) 必须早于 start(B)」这条断言即红。
#[tokio::test]
async fn 同批工具各自开始与完成_快工具的耗时不被最慢那条拖住() {
    let (state, dir) = test_state("tool-per-call-timing");
    std::fs::write(dir.join("a.txt"), "A").unwrap();
    std::fs::write(dir.join("b.txt"), "B").unwrap();
    let cwd = dir.to_string_lossy().into_owned();
    let db = state.db.clone();
    let sid = db.create_session(&cwd).unwrap().id;
    let run = db.create_run(&sid, "读两个文件", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let call = |id: &str, path: &str| crate::model::llm::ToolCall {
        id: id.into(),
        r#type: "function".into(),
        function: crate::model::llm::ToolCallFunction {
            name: "read_file".into(),
            arguments: format!(r#"{{"path":"{path}"}}"#),
        },
    };
    let calls = vec![call("call_a", "a.txt"), call("call_b", "b.txt")];
    // 不读开发机上的真实 hook 配置（与 hooks 模块自己的用例同一隔离口径）：
    // 本用例验的是工具轮的广播时序，不是 hook。
    let hooks = crate::integrations::hooks::HookSet::load_from(&cwd, Vec::new());
    let mut messages: Vec<ChatMessage> = Vec::new();
    let mut msg_ids: Vec<Option<i64>> = Vec::new();
    assert!(
        crate::engine::agent::tool_round::execute_tool_round(
            &state,
            &sid,
            &cwd,
            &sink,
            &calls,
            false,
            &hooks,
            &mut messages,
            &mut msg_ids,
        )
        .await,
        "工具轮应成功完成"
    );

    let events: Vec<serde_json::Value> = db
        .list_run_events(&run.id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| serde_json::from_str(&e.payload).ok())
        .collect();
    let at = |ty: &str, call_id: &str| -> usize {
        events
            .iter()
            .position(|e| {
                e["type"] == ty && e["block_type"] == "tool" && e["data"]["call_id"] == call_id
            })
            .unwrap_or_else(|| panic!("缺 {ty} {call_id}: {events:?}"))
    };
    let (sa, da, sb, db_at) = (
        at("block_start", "call_a"),
        at("block_done", "call_a"),
        at("block_start", "call_b"),
        at("block_done", "call_b"),
    );
    assert!(
        sa < da && da < sb && sb < db_at,
        "每条工具必须完成后再开始下一条（不得整批先广播 start、再整批广播 done）：\
         start_a={sa} done_a={da} start_b={sb} done_b={db_at}"
    );
    assert!(
        events[sa]["data"]["started_at_ms"].is_number()
            && events[sb]["data"]["started_at_ms"].is_number(),
        "每条工具的 block_start 都要带自己的 started_at_ms（实时计时起点）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **主循环不得引入任何「按轮次数掐断」的上限**。
///
/// 2026-11-24 曾加过 `MAX_ROUNDS=120`（照 goose / OpenHands 的量级），2026-11-26 实测把它
/// 撞上了：一次正常的多文件文档精简跑到第 121 轮被截断成 `error`，`/goal` 因此迁成
/// `blocked`——任务没做完，也没有任何人手动停过。它截断的是「干得慢」，不是「在转圈」。
///
/// 成环的真正判据是**用户可感知的停滞**，不是轮次数：模型完全可以在 300 轮里持续推进
/// 一个多模块重构，而「反复空转」已被空轮追问、`reasoning_only` 追问、流中断续写
/// （`MAX_CONTINUES` / `MAX_REASONING_CONTINUES`）各自有界，
/// 加上取消、`finish_task` 与 `/goal` 的六个状态共同负责停下。
///
/// 用**源码结构判据**而不是行为测试：跑满 120 轮要真起 LLM 上游，而这条判据守的是
/// 「没人把这个常量加回来」。
///
/// 反向对照（2026-11-26 实测）：在 `round_support.rs` 里加回
/// `pub(super) const MAX_ROUNDS: u32 = 120;` → 本用例红并点名它。
#[test]
fn 主循环不得设轮次上限() {
    for (name, src) in [
        ("round_support.rs", include_str!("../round_support.rs")),
        (
            "run_loop.rs + model_sync.rs",
            concat!(
                include_str!("../run_loop.rs"),
                "\n",
                include_str!("../model_sync.rs")
            ),
        ),
    ] {
        // 只认**代码行**：注释里出现 `MAX_ROUNDS` 是在记录这段历史，不是引入上限。
        let offending: Vec<&str> = src
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//"))
            .filter(|l| l.contains("MAX_ROUNDS") || l.contains("rounds_done"))
            .collect();
        assert!(
            offending.is_empty(),
            "{name} 里又出现了按轮次数掐断的形态（2026-11-26 已删除 MAX_ROUNDS）：{offending:?}\n\
             这正是把一次正常长任务截断成 error、进而把 /goal 迁成 blocked 的成因。\
             要止损请用「用户可感知的停滞」判据，不要数轮次。"
        );
    }
}

/// **交付里的「改动」块由宿主按真实工具调用生成**（不再由模型估算）。
///
/// 场景与线上一致：模型先 `write_file` 写一个新文件、改一行、**跑一条命令**，再 `finish_task`，
/// 而它的 `files` 块报了一组估算数字。宿主要做三件事：
/// ① 工具执行处记账（前后对比 → `run_file_edits`）；
/// ② 交付时用权威读数**替换**模型那块（不是并存、也不是忽略）；
/// ③ 落库的 tool 结果就是最终形态（前端结论卡只能读到这一份）。
///
/// **那条 `run_command` 不是为了凑场景**：v12 的交付门禁要求「改过文件就必须真跑过一次」，
/// 否则 `finish_task` 会被直接拒绝、本用例连一张结论卡都拿不到（这正是门禁在工作的证据）。
///
/// 反向对照（三处，各自单独红）：
/// - 去掉 `execute_tool_round` 里的 `file_edits::record` → 报告里没有 files 块（估数字被摘掉）；
/// - 去掉 `attach_files_block` 的调用 → files 块仍是模型的 999；
/// - 把 upsert 改成 `INSERT OR REPLACE` → 两次写同一文件时第二个断言（累加）红。
#[tokio::test]
async fn 交付的改动块由宿主按真实工具调用生成() {
    let (state, dir) = test_state("finish-files-block");
    let stub = stub_llm(vec![
        sse_tool_call_id(
            "call_write",
            "write_file",
            serde_json::json!({"path": "src/new.rs", "content": "fn a() {}\nfn b() {}\n"}),
        ),
        sse_tool_call_id(
            "call_edit",
            "edit_file",
            serde_json::json!({
                "path": "src/new.rs",
                "old_string": "fn b() {}",
                "new_string": "fn b() { /* 改动 */ }"
            }),
        ),
        // 交付门禁的证据：改了文件就必须真跑过一次执行类工具。
        sse_tool_call_id(
            "call_verify",
            "run_command",
            serde_json::json!({"command": "echo verified"}),
        ),
        // 模型自报一组估算数字：必须被宿主的读数整块替换
        sse_tool_call_id(
            "call_finish",
            "finish_task",
            serde_json::json!({
                "status": "done",
                "blocks": [
                    {"t": "text", "v": "写好了"},
                    {"t": "files", "title": "改动", "items": [{"path": "src/new.rs", "add": 999, "del": 999}]}
                ]
            }),
        ),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "新建一个文件再改一行");

    spawn_run(state.clone(), run_id).await.unwrap();

    let msgs = state.db.load_history(&sid).unwrap();
    let finished: Vec<serde_json::Value> = msgs
        .iter()
        .filter(|m| {
            m.role == "tool" && m.tool_name.as_deref() == Some(crate::engine::finish::TOOL_NAME)
        })
        .filter_map(|m| serde_json::from_str::<serde_json::Value>(m.tool_result.as_deref()?).ok())
        .collect();
    assert_eq!(finished.len(), 1, "本次任务应有且只有一张结论卡");
    let blocks = finished[0]["blocks"]
        .as_array()
        .expect("结论卡必须有 blocks");
    let files: Vec<&serde_json::Value> = blocks
        .iter()
        .filter(|b| b["t"].as_str() == Some("files"))
        .collect();
    assert_eq!(files.len(), 1, "files 块必须恰好一块：{blocks:#?}");
    let items = files[0]["items"].as_array().expect("files 块必须有条目");
    assert_eq!(items.len(), 1, "同一个文件只该出现一行：{items:#?}");
    assert_eq!(
        items[0]["path"], "src/new.rs",
        "路径必须是相对工作区的形态：{items:#?}"
    );
    assert_eq!(
        items[0]["add"], 3,
        "新建 2 行 + 就地改 1 行 = 累计新增 3 行（同一文件多次编辑要累加）：{items:#?}"
    );
    assert_eq!(
        items[0]["del"], 1,
        "就地替换掉的那一行必须计为删除：{items:#?}"
    );
    assert_ne!(
        items[0]["add"], 999,
        "模型自报的估算数字必须被宿主读数替换：{items:#?}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 护栏（接线）：进程被杀留下的「有调用无结果」缺口补成占位行之后，必须**同时**补发
/// `block_done` 与 `block_persisted`。
///
/// 为什么：这两条事件本来由 `tool_results.rs` 发，进程被杀时它们一条都没有；而
/// `backfill_dangling_tool_results` 只写库。不补事件时前端从事件流重建的 live 块
/// **永远停在 `running`**——实测一条 8 小时的任务里积了 16 张永远「进行中」的等待卡，
/// 而库里那些调用早已有结果（2026-12 操作者在界面上直接看到这一片）。
///
/// 三步判据缺一不可：
/// 1. 占位行真的落了库（否则事件指不到任何行）；
/// 2. `block_done` 存在且 `block_id` 与 `block_persisted` 同源（漂移时前端匹配不上）；
/// 3. `block_done` 早于 `block_persisted`（先「内容说完」再「已成历史行」）。
///
/// 反向对照：把 `backfill_interrupt_gaps` 里那两行 `emit` 删掉 → 第 2 条断言红。
#[tokio::test]
async fn 中断缺口补写后必须补发live事件() {
    let (state, dir) = test_state("interrupt-gap-events");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "跑个工具", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    // 造缺口：assistant 声明了 call-gap，但没有任何 tool 结果行。
    db.insert_message(
        &sid,
        NewMessage::assistant_calls(
            Some("派发"),
            r#"[{"id":"call-gap","type":"function","function":{"name":"run_command","arguments":"{}"}}]"#,
        ),
    )
    .unwrap();

    backfill_interrupt_gaps(&state, &sid, &sink);

    // ① 占位行落库
    let hist = db.load_history(&sid).unwrap();
    let row = hist
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-gap"))
        .expect("缺口必须被补成一行占位结果");
    assert!(
        row.tool_result
            .as_deref()
            .unwrap_or("")
            .contains(INTERRUPT_REASON),
        "占位正文必须说清是中断，实际: {:?}",
        row.tool_result
    );

    // ② 两条事件都在，且 block_id 同源
    let events: Vec<serde_json::Value> = db
        .list_run_events(&run.id, 0)
        .unwrap()
        .iter()
        .filter_map(|e| serde_json::from_str::<serde_json::Value>(&e.payload).ok())
        .collect();
    let expect_id = serde_json::json!([tool_block_id(&run.id, "call-gap")]);
    let done = events
        .iter()
        .find(|v| v["type"] == "block_done")
        .unwrap_or_else(|| panic!("缺口补写后必须补发 block_done，实际事件: {events:?}"));
    assert_eq!(
        done["block_id"],
        tool_block_id(&run.id, "call-gap"),
        "block_id 必须与前缀同源"
    );
    assert_eq!(done["status"], "error", "中断不是成功：胶囊必须说失败");
    let persisted = events
        .iter()
        .find(|v| v["type"] == "block_persisted")
        .unwrap_or_else(|| panic!("缺口补写后必须补发 block_persisted，实际事件: {events:?}"));
    assert_eq!(
        persisted["block_ids"], expect_id,
        "块 id 必须与 block_done 同源"
    );
    assert_eq!(
        persisted["message_id"],
        row.tool_result.is_some().then_some(row.id).unwrap()
    );

    // ③ 顺序：先 block_done 再 block_persisted
    let types: Vec<&str> = events.iter().filter_map(|v| v["type"].as_str()).collect();
    let done_at = types.iter().position(|t| *t == "block_done").unwrap();
    let persist_at = types.iter().position(|t| *t == "block_persisted").unwrap();
    assert!(
        done_at < persist_at,
        "block_persisted 必须晚于 block_done: {types:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 存量自愈：旧版本补了占位行却没发事件的那批块，必须在下次 run 启动时被补齐。
///
/// 为什么需要这一半：`backfill_interrupt_gaps` 的第一段只在**刚补出新行**时发事件。
/// 而旧版本补的时候没发——那些 run 里的 live 块已经永久停在 `running`，占位行却早在
/// 库里，再跑一次 `backfill` 返回空，于是第一段永远修不到它们（实测一条 8 小时的任务
/// 积了 16 张）。第二段扫事件流，判据是“有 `block_start` 却没有 `block_done`”。
///
/// 三步判据：
/// 1. 缺 `block_done` 的块被补上（且 `block_persisted` 指向库里已有的那一行）；
/// 2. **库里没有结果行的块不被补**——那是真的还在跑，补一个「已中断」会把进行中的调用写成失败；
/// 3. 已有 `block_done` 的块不重复补（幂等）。
///
/// 反向对照：把 `heal_missing_block_done` 的调用删掉 → 第 1 条断言红。
#[tokio::test]
async fn 存量缺block_done的块在下次启动时被补齐() {
    let (state, dir) = test_state("heal-missing-done");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "跑个工具", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    // 旧版本的形状：行早就落了，事件一条没有。
    let ghost_id = tool_block_id(&run.id, "call-ghost");
    let _ = sink.emit(&ChatEvent::BlockStart {
        block_id: ghost_id.clone(),
        block_type: "tool".into(),
        parent_id: None,
        status: "running".into(),
        data: serde_json::json!({ "tool": "run_command" }),
    });
    let row = db
        .insert_message(
            &sid,
            NewMessage::tool_result("call-ghost", "run_command", "{}", r#"{"ok":true}"#),
        )
        .unwrap();
    // 对照：这个块没有任何结果行（真的还在跑），不许被补成“已中断”。
    let live_id = tool_block_id(&run.id, "call-live-now");
    let _ = sink.emit(&ChatEvent::BlockStart {
        block_id: live_id.clone(),
        block_type: "tool".into(),
        parent_id: None,
        status: "running".into(),
        data: serde_json::json!({ "tool": "background_wait" }),
    });
    // 对照：这个块已经有 block_done（正常路径），不许重复补。
    let ok_id = tool_block_id(&run.id, "call-ok");
    let _ = sink.emit(&ChatEvent::BlockStart {
        block_id: ok_id.clone(),
        block_type: "tool".into(),
        parent_id: None,
        status: "running".into(),
        data: serde_json::json!({ "tool": "list_dir" }),
    });
    let _ = sink.emit(&ChatEvent::BlockDone {
        block_id: ok_id.clone(),
        block_type: "tool".into(),
        status: "done".into(),
        data: serde_json::json!({ "tool": "list_dir" }),
        error: None,
    });

    backfill_interrupt_gaps(&state, &sid, &sink);

    let events: Vec<serde_json::Value> = db
        .list_run_events(&run.id, 0)
        .unwrap()
        .iter()
        .filter_map(|e| serde_json::from_str::<serde_json::Value>(&e.payload).ok())
        .collect();
    let done_for = |bid: &str| {
        events
            .iter()
            .filter(|v| v["type"] == "block_done" && v["block_id"] == bid)
            .count()
    };

    // ① 幽灵块被补上，且声明指向库里已有的那一行
    assert_eq!(
        done_for(&ghost_id),
        1,
        "缺 block_done 的存量块必须被补齐: {events:?}"
    );
    let persisted: Vec<&serde_json::Value> = events
        .iter()
        .filter(|v| v["type"] == "block_persisted")
        .collect();
    assert!(
        persisted
            .iter()
            .any(|v| v["message_id"] == row.id && v["block_ids"] == serde_json::json!([ghost_id])),
        "补的声明必须指向库里那一行: {persisted:?}"
    );

    // ② 没有结果行的块不被补（它真的还在跑）
    assert_eq!(done_for(&live_id), 0, "没有结果行的块不许被补成已中断");

    // ③ 已有的不重复补
    assert_eq!(done_for(&ok_id), 1, "已有 block_done 的块不许重复补");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 重启后悬空的思考 / 正文块：进程被杀时正在流的块等不到 `block_done`，重启续跑时
/// 必须由 `heal_missing_block_done` 补齐——否则前端把 `done=false` 的思考块渲染成
/// 计时永不停止的「思考中」卡片（2026-12-31 实测：重启后续跑 15m24s 还在跳）。
///
/// 判据：
/// 1. 缺 `block_done` 的 reasoning 块被补上，且 `data.content` 是已流出增量的全文；
/// 2. `text` 块同理；
/// 3. 已经有 `block_done` 的块不重复补（幂等）。
///
/// 反向对照：把 `heal_missing_block_done` 里非工具块那段（`open_plain` 的扫描与 emit）
/// 删掉 → 第 1 条断言红（`block_done` 不存在）。
#[tokio::test]
async fn 重启后悬空的思考块必须补上block_done() {
    let (state, dir) = test_state("heal-dangling-reasoning");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let run = db.create_run(&sid, "重启中断", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    // 重启前正在流的思考块：block_start + 两个 delta，没有 block_done、没有落库声明。
    let rid = format!("run:{}:reasoning:7", run.id);
    let _ = sink.emit(&ChatEvent::BlockStart {
        block_id: rid.clone(),
        block_type: "reasoning".into(),
        parent_id: None,
        status: "streaming".into(),
        data: serde_json::json!({ "content": "", "started_at_ms": 1 }),
    });
    for piece in ["第一段", "；第二段"] {
        let _ = sink.emit(&ChatEvent::BlockDelta {
            block_id: rid.clone(),
            data: serde_json::json!({ "text": piece }),
        });
    }
    // 对照①：正文块同样悬空（同一判据，一并补）。
    let tid = format!("run:{}:text:7", run.id);
    let _ = sink.emit(&ChatEvent::BlockStart {
        block_id: tid.clone(),
        block_type: "text".into(),
        parent_id: None,
        status: "streaming".into(),
        data: serde_json::json!({ "content": "" }),
    });
    let _ = sink.emit(&ChatEvent::BlockDelta {
        block_id: tid.clone(),
        data: serde_json::json!({ "text": "半截正文" }),
    });
    // 对照②：正常收尾的思考块——已经有 block_done，不许重复补。
    let closed = format!("run:{}:reasoning:8", run.id);
    let _ = sink.emit(&ChatEvent::BlockStart {
        block_id: closed.clone(),
        block_type: "reasoning".into(),
        parent_id: None,
        status: "streaming".into(),
        data: serde_json::json!({ "content": "", "started_at_ms": 2 }),
    });
    let _ = sink.emit(&ChatEvent::BlockDone {
        block_id: closed.clone(),
        block_type: "reasoning".into(),
        status: "done".into(),
        data: serde_json::json!({ "content": "正常收尾" }),
        error: None,
    });

    backfill_interrupt_gaps(&state, &sid, &sink);

    let read_events = || -> Vec<serde_json::Value> {
        db.list_run_events(&run.id, 0)
            .unwrap()
            .iter()
            .filter_map(|e| serde_json::from_str::<serde_json::Value>(&e.payload).ok())
            .collect()
    };
    let events = read_events();
    let done_of = |evs: &[serde_json::Value], bid: &str| {
        evs.iter()
            .filter(|v| v["type"] == "block_done" && v["block_id"] == bid)
            .cloned()
            .collect::<Vec<_>>()
    };

    // ① 悬空的思考块补齐，且 block_type / 全文对得上
    let r = done_of(&events, &rid);
    assert_eq!(
        r.len(),
        1,
        "悬空的 reasoning 块必须补一条 block_done（前端只认它把「思考中」翻成 done）: {events:?}"
    );
    assert_eq!(r[0]["block_type"], "reasoning", "block_type 必须原样");
    assert_eq!(
        r[0]["data"]["content"], "第一段；第二段",
        "补的 content 必须是已流出增量的全文"
    );

    // ② 悬空的正文块同理
    let t = done_of(&events, &tid);
    assert_eq!(
        t.len(),
        1,
        "悬空的 text 块同样必须补 block_done: {events:?}"
    );
    assert_eq!(t[0]["data"]["content"], "半截正文");

    // ③ 已有 block_done 的块不重复补；且再跑一次是幂等的
    assert_eq!(done_of(&events, &closed).len(), 1, "已收尾的块不许重复补");
    backfill_interrupt_gaps(&state, &sid, &sink);
    let again = read_events();
    assert_eq!(done_of(&again, &rid).len(), 1, "重复调用不许补出第二条");
    assert_eq!(done_of(&again, &closed).len(), 1, "重复调用不许补出第二条");

    let _ = std::fs::remove_dir_all(&dir);
}
