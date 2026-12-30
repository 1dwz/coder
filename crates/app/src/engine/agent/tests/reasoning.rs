//! agent 测试分片：端到端：DeepSeek 思考模式要求历史回传思考。
//!
//! 原 `agent/tests.rs` 按关心点切出来的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具住父模块（`tests.rs`），这里 `use super::*` 取到它们。
use super::*;

// ---------------------------------------------------------------------------
// 端到端：DeepSeek 思考模式要求历史回传思考
// ---------------------------------------------------------------------------

/// **历史回传思考**：模型先思考再调工具，工具跑完后下一轮请求必须把那一轮的
/// `reasoning_content` 原样送回，否则 DeepSeek 思考模式直接 400，任务以 error 收场。
///
/// 真事故（2026-11-06，`run-20261106-154932208-0003`）：用户问「rust 有原生 gui 方案吗」，
/// 模型给了 3616 字思考 + `run_command` + MCP 搜索，两个工具都成功了，然后第二轮请求
/// 400「The `reasoning_content` in the thinking mode must be passed back to the API」。
/// 当时的「去掉思考参数重试」救不了——缺的是**历史字段**，不是请求参数。
///
/// 假上游按真实规则判（`stub_llm_strict_reasoning`），因此这条用例断言的是
/// 「任务真的能跑完」，不是某个实现细节。
///
/// 反向对照：把 `replay_history` / `run_loop` 里给 `ChatMessage.reasoning` 赋值的那几行
/// 改回 `None`，本用例立即红（第二轮的请求会被假上游 400）。
#[tokio::test]
async fn deepseek思考模式下历史思考必须回传否则任务被400() {
    let (state, dir) = test_state("deepseek-reasoning-replay");
    let stub = stub_llm_strict_reasoning(vec![
        sse_tool_call_with_reasoning(
            "call_1",
            "list_dir",
            serde_json::json!({}),
            "先看看工作区里有什么，再决定查什么资料。",
        ),
        sse_finish_task(Some("答案。"), "答案。"),
    ])
    .await;
    point_at_stub_deepseek(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "rust 有原生 gui 方案吗？");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 2, "一轮工具 + 一轮收尾: {}", reqs.len());
    // 第二次请求里那条 assistant(tool_calls) 必须带着第一轮的思考原文。
    //
    // 断言按 **call_id** 定位而不是「第一条带 tool_calls 的 assistant」：
    // 首轮还会注入一对本地构造的 `workspace_files` 工具对（它本来就没有思考，
    // 拿到的是空格占位），按位置取会取到它而不是模型那一条。
    let second = &reqs[1]["messages"];
    let with_calls = second
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m.get("tool_calls")
                .and_then(|c| c.as_array())
                .is_some_and(|a| a.iter().any(|c| c["id"] == "call_1"))
        })
        .unwrap_or_else(|| panic!("第二轮请求里必须有上轮的 assistant(call_1): {second}"));
    assert_eq!(
        with_calls["reasoning_content"], "先看看工作区里有什么，再决定查什么资料。",
        "历史思考必须原样回传（缺了它上游整份请求 400）: {with_calls}"
    );

    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(
        after.status, "done",
        "思考回传齐备时任务应当正常完成: {after:?}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **落库的思考同样要能在重启后回传**：历史重建（`replay_history`）必须把
/// `messages.reasoning` 带回 `ChatMessage`，否则刷新/重启后第一轮请求就 400。
///
/// 这条与上一条覆盖的是**不同来源**：上一条的思考来自本轮内存里的 assistant 消息，
/// 这条来自 DB 重建（用户点「继续」、进程重启续跑都会走它）。
///
/// 反向对照：把 `replay_history` 里 `reasoning: m.reasoning.clone()` 改回 `None`，本用例红。
#[tokio::test]
async fn 重启后由库重建的历史也必须回传思考() {
    let (state, dir) = test_state("deepseek-reasoning-replay-db");
    let stub = stub_llm_strict_reasoning(vec![
        sse_tool_call_with_reasoning(
            "call_1",
            "list_dir",
            serde_json::json!({}),
            "库里的思考也要活下来。",
        ),
        sse_finish_task(Some("第一轮完成。"), "第一轮完成。"),
        // 第二轮（新 run）：历史全部来自 DB
        sse_finish_task(Some("第二轮完成。"), "第二轮完成。"),
    ])
    .await;
    point_at_stub_deepseek(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "第一问");

    spawn_run(state.clone(), run_id).await.unwrap();
    assert_eq!(stub.requests().len(), 2, "第一轮：工具 + 收尾");

    // 模拟「用户再发一条」：新 run 的历史完全由 `load_history` 重建
    let second_run = state.db.create_run(&sid, "第二问", None).unwrap();
    spawn_run(state.clone(), second_run.id.clone())
        .await
        .unwrap();

    let reqs = stub.requests();
    let third = &reqs[2]["messages"];
    let with_calls = third
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m.get("tool_calls")
                .and_then(|c| c.as_array())
                .is_some_and(|a| a.iter().any(|c| c["id"] == "call_1"))
        })
        .unwrap_or_else(|| panic!("重建后的历史里必须有 assistant(call_1): {third}"));
    assert_eq!(
        with_calls["reasoning_content"], "库里的思考也要活下来。",
        "DB 重建的思考必须回传（`replay_history` 漏了它）: {with_calls}"
    );

    let after = state.db.get_run(&second_run.id).unwrap().unwrap();
    assert_eq!(after.status, "done", "{after:?}");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **手动压缩：读库失败不得被压成「这个会话是空的」。**
///
/// 反例（2026-11-17 修）：`rebuild_visible` 用
/// `state.db.load_history(session_id).unwrap_or_default()`。读库失败 → 空历史 →
/// `compact_session` 判 `messages.len() <= 1` → 回「这个会话还没有可压缩的对话内容」；
/// `preview` 更是据此显示「无需压缩」。一次读库故障被说成「你的会话是空的」，
/// 用户要么以为历史没了，要么看到「不用压」而上下文其实早已涨满（下一次请求上游 400）。
///
/// **为什么用静态判据而不是行为用例**：要让 `load_history` 失败只能毒化连接锁，
/// 而毒化之后 `compact_session` 里后续的每一次库操作都会一起失败——行为上测不出
/// 「把读失败误报成空会话」这个具体形态（会先撞别的错误）。仓里
/// `一次性注入判据读失败按已注入处理` 出于同一理由也是静态判据，
/// 见 `.coder/memory/验证方法与工作区卫生.md` 里「用毒化锁造读失败」那一类假绿形态。
///
/// **判据必须先剥注释再按语句判**（本轮踩到过假绿）：第一版直接对原文找
/// `"load_history(session_id).unwrap_or_default()"` 这个精确拼接，而真实代码是
/// `.load_history(session_id)` 与 `.unwrap_or_default()` 分两行写的——于是把实现
/// 改回旧写法，用例**仍然全绿**。现在剥掉 `//` 注释、折叠空白后按
/// 「读完历史后紧跟 `unwrap_or_default`」这个结构判。
///
/// 反向对照：把 `rebuild_visible` 里的读历史改回 `.unwrap_or_default()`，本用例红。
#[test]
fn 手动压缩的读库失败不得被压成空会话() {
    let raw = include_str!("../manual_compaction.rs");
    // 剥注释 + 折叠空白：判据看的是**代码**，而文档注释里逐字引用了旧写法（含
    // `unwrap_or_default()`），不剥就会把「解释缺陷的注释」当成缺陷本身。
    let code: String = raw
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    let code: String = code.split_whitespace().collect::<Vec<_>>().join(" ");

    let at = code
        .find("async fn rebuild_visible(")
        .expect("rebuild_visible 必须存在（改名前先改本判据）");
    // 只看函数体前 1500 个字符：读历史那一句在很前面，而函数体后半是逐条转换。
    let head: String = code[at..].chars().take(1500).collect();
    let pos = head
        .find("load_history(session_id)")
        .unwrap_or_else(|| panic!("判据失联：找不到 load_history 调用，改名后本用例已失效"));
    // 读完历史之后紧接的那一小段里不得出现 `unwrap_or_default`：
    // 无论写成一行还是分两行，折叠空白后都会连在一起。
    let after: String = head[pos..].chars().take(80).collect();
    assert!(
        !after.contains("unwrap_or_default"),
        "读库失败被压成空历史 = 把宿主故障说成「会话是空的」。         必须把 Err 上抛给调用方（返回 500），见该函数的文档。
片段:
{after}"
    );
    // 另一侧：两处调用点（`compact_locked` 与 `preview`）必须真的消费 Result（`?`），
    // 否则上抛等于没接。
    //
    // 按「调用 → 其后的 `.await?`」取证，而不是匹配整句字面量：参数写法随签名变
    // （`&session.cwd` 与 `cwd`），但 `?` 这条不变量不变——钉整句会让一次
    // **无害**的签名重构（把 `&Session` 换成 `cwd: &str`）误红。
    let calls: Vec<usize> = code
        .match_indices("rebuild_visible(state,")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        calls.len(),
        2,
        "rebuild_visible 必须恰好两处调用（compact_locked 与 preview）——改结构先改本判据"
    );
    for i in calls {
        let tail: String = code[i..].chars().take(200).collect();
        assert!(
            tail.contains(".await?"),
            "调用点没用 `?` 上抛——读库失败仍会被静默忽略: {tail}"
        );
    }
}

/// **压缩的等长校验必须在落库之前**（2026-11-17）。
///
/// `commit_compaction` 会把被压缩的行标 superseded——那是**已经发生**的库改动。
/// 若等长检查排在它之后且失败，库里是压缩态、内存仍是旧序列，两者分叉；
/// 下一轮会拿旧 `msg_ids` 去对应新的库内容。
///
/// 同时不许退回 `debug_assert_eq!`：它在 release 构建里被编译掉，而这里错位的后果是
/// `shadowed_ids` 把**别的行**标成 superseded —— 丢用户历史且无从恢复。
///
/// 静态判据（行为上很难造出不等长——`rebuild_ids_after_compaction` 逐条 `push` 恒等长，
/// 这正是它是「纵深防御」的原因）：在 `apply_compaction` 函数体里，
/// 等长检查的位置必须**早于** `commit_compaction(` 调用，且不得出现 `debug_assert_eq!`。
#[test]
fn 压缩等长校验必须在落库之前且不得是debug断言() {
    let src = include_str!("../compaction.rs");
    let start = src
        .find("pub(super) fn apply_compaction(")
        .expect("apply_compaction 必须存在（改名前先改本判据）");
    // 取到下一个顶层函数为止（本文件里是 `checkpoint_envelope`）
    let end = src[start..]
        .find("pub(super) fn checkpoint_envelope(")
        .map(|i| start + i)
        .unwrap_or(src.len());
    // **先剥注释再判**：本函数体里有一句文档注释逐字提到 `debug_assert_eq!`
    // （解释为什么不用它），不剥会把「解释缺陷的注释」当成缺陷本身。
    // 这个坑本轮已经踩过两次（门禁 ⑪ 与手动压缩护栏）。
    let body: String = src[start..end]
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    let body = body.as_str();

    let check = body
        .find("probe.len() != res.messages.len()")
        .unwrap_or_else(|| panic!("找不到等长校验（判据已失联，或校验被删）:\n{body}"));
    let commit = body
        // 只认函数名：参数表变了（2026-12 加了 `own_run`）不该让这条护栏失联，
        // 它守的是「先后顺序」，不是签名。
        .find("commit_compaction(")
        .expect("找不到 commit_compaction 调用");
    assert!(
        check < commit,
        "等长校验必须排在 commit_compaction **之前**——否则库里已压缩而内存未压缩，两者分叉"
    );
    assert!(
        !body.contains("debug_assert_eq!"),
        "不得用 debug_assert_eq!：它在 release 构建里被编译掉，而这条守的是「别把错误行标成 superseded」"
    );

    // 同族的第二处：`apply_hard_trim` 也已落库（`apply_compaction`），所以它**不能**早退
    // ——只能报警并按已落库的结果复位。判据：那里同样不得有 `debug_assert`，
    // 且必须有显式的 `new_ids.len() != trimmed.len()` 分支。
    let h_start = src
        .find("pub(super) fn apply_hard_trim(")
        .expect("apply_hard_trim 必须存在");
    let h_end = src[h_start..]
        .find(
            "
/// ",
        )
        .map(|i| h_start + i)
        .unwrap_or(src.len());
    let h_body: String = src[h_start..h_end]
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    assert!(
        !h_body.contains("debug_assert_eq!"),
        "apply_hard_trim 不得用 debug_assert_eq!（release 下被编译掉，而它守的是「别把错误行标成 superseded」）"
    );
    assert!(
        h_body.contains("new_ids.len() != trimmed.len()"),
        "apply_hard_trim 必须有显式的等长检查（报警并按已落库的结果复位）"
    );
}

/// **落库失败不得继续应用内存**（2026-12 对抗审查第十五轮 P2，不变量 3/4）。
///
/// 守的失败模式：旧写法 `commit_compaction` 失败时只是把 `summary_id` 置 `None`，
/// 然后照样 `*messages = res.messages.clone()`。于是内存是压缩后、库里是压缩前——
/// 下一次 run 从库重建时历史「又全回来了」，模型看到的内容与上一轮不一致，
/// 而日志里只有一行 error。压缩本身没生效，用户却已经付出了丢上下文的代价。
///
/// 静态判据（行为上很难造出「库写不进去但内存可改」的稳定状态）：在
/// `apply_compaction` 函数体里，`commit_compaction(` 之后第一次出现
/// `*messages =` 之前，必须已经出现过 `return false;`——也就是落库失败那条分支
/// 必须早退，而不是继续走到内存赋值。
///
/// 反向对照：把 `Err(e) => { ... return false; }` 改回 `None`（不早退）→ 本用例红。
#[test]
fn 压缩落库失败不得继续应用内存() {
    let src = include_str!("../compaction.rs");
    let start = src
        .find("pub(super) fn apply_compaction(")
        .expect("apply_compaction 必须存在（改名前先改本判据）");
    let end = src[start..]
        .find("pub(super) fn checkpoint_envelope(")
        .map(|i| start + i)
        .unwrap_or(src.len());
    // 先剥注释：本函数里有一条注释逐字解释「旧写法落库失败仍接着改 messages」，
    // 不剥会把解释缺陷的注释当成缺陷本身（本轮已踩过两次同类坑）。
    let body: String = src[start..end]
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");

    let commit = body
        .find("commit_compaction(")
        .expect("找不到 commit_compaction 调用");
    let after = &body[commit..];
    let assign = after
        .find("*messages =")
        .expect("找不到内存赋值 `*messages =`（判据已失联）");
    let early_return = after.find("return false;").unwrap_or_else(|| {
        panic!(
            "落库失败分支必须 `return false;` 早退——否则库未压缩而内存已压缩，两者分叉:\n{after}"
        )
    });
    assert!(
        early_return < assign,
        "落库失败的早退必须排在 `*messages =` **之前**：晚于它就等于已经应用了内存"
    );
}
