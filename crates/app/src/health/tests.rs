//! `health` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

#[test]
fn uptime_未记录时为0_记录后非负() {
    // 不依赖全局初值（其他测试可能已记录），只验证 mark_start 后读数单调合理
    assert!(START_SECS.load(Ordering::Relaxed) > 0 || uptime_secs() == 0);
    mark_start();
    assert!(
        START_SECS.load(Ordering::Relaxed) > 0,
        "mark_start 后起始时刻应被记录"
    );
    // mark_start 幂等：重复调用不改变已记录的起点
    let first = START_SECS.load(Ordering::Relaxed);
    mark_start();
    assert_eq!(START_SECS.load(Ordering::Relaxed), first);
    // 刚启动时 uptime 应为很小的值（不设上界，只保证不发散）
    assert!(uptime_secs() < 60, "刚启动 uptime 不应很大");
}

#[test]
fn ensure_started_幂等不panic() {
    ensure_started();
    ensure_started();
}

/// 健康快照必须暴露子代理的**全局并发读数**（7x24 有界性的可观测面）。
///
/// 为什么必须有：`MAX_CONCURRENCY` 只约束**单批次**，N 个任务各派一批就是 5×N 个并发，
/// 而在这之前 `/api/health` 里一个数都看不到 —— 「全进程跑着 60 个子代理」与
/// 「一个都没跑」长得完全一样。这条断言把读数变成契约的一部分：
/// 删掉 `subagents` 段、或改成返回 null，都会让它红。
///
/// 判据写成「字段存在 + 类型正确 + 与闸门同源」三者，缺一即可能假绿：
/// 只断言「不是 undefined」会放行返回 null 的实现。
#[tokio::test]
async fn 快照暴露子代理全局并发读数() {
    let (state, dir) = tmp_state("coder-health-subagents");
    let snap = snapshot(&state).await;
    let sub = &snap["subagents"];
    assert!(sub.is_object(), "必须有 subagents 段: {snap}");
    // 与闸门同源：三读数逐一对上，而不是各写一份
    let (limit, in_use, waiting) = crate::subagent::global_gate_stats();
    assert_eq!(sub["limit"], limit, "limit 必须取自闸门实际生效值");
    assert_eq!(sub["in_use"], in_use, "in_use 必须取自闸门");
    assert_eq!(sub["waiting"], waiting, "waiting 必须取自闸门");
    assert_eq!(
        sub["per_batch_limit"],
        crate::subagent::MAX_CONCURRENCY,
        "单批上限必须一并报出，否则看不出「单批有界、全进程无界」这个区别"
    );
    // 类型契约：三项都是**数字**，不是 null、不是字符串。
    // 不在此断言「等于 0」——闸门是进程级单例，并行用例会让它非零（实测过）。
    for key in ["limit", "in_use", "waiting", "per_batch_limit"] {
        assert!(
            sub[key].is_u64(),
            "{key} 必须是真实数字读数（读不到 ≠ 0，但这两项恒可读，不得返回 null）: {}",
            sub[key]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子代理读数是**容量信号**，不参与 `status` 判定（排队中不等于故障）。
///
/// 判法必须是**行为**的：真造出负载（占满全局槽并压出等待者），再断言
/// `status` 与 `degraded_because` 与空闲基线**逐字相同**。
/// 只静态检查「判据码里没有 subagent 字样」是弱判据——实现改成别的码名就漏过去了。
///
/// 反向对照：把 `waiting > 0`（或 `in_use > limit`）接进 `reasons` → 本用例红。
#[tokio::test]
async fn 子代理排队不参与健康降级() {
    let (state, dir) = tmp_state("coder-health-subagents-ok");
    // 基线：空闲态。
    //
    // **不能断言 `in_use == 0`**：闸门是进程级单例，同进程里其它并行用例会经
    // `execute()` 摸到它。这里只要求在**无负载**时「基线本身健康」，这样下面
    // 「加了负载 status 也不变」才是有效断言。
    let before = snapshot(&state).await;
    assert_eq!(
        before["status"], "ok",
        "基线本身不健康时，「不改 status」这条断言是空的"
    );

    // 造负载：上限压到 1、占住唯一的槽、再起一个必然排队的等待者。
    // 守卫 Drop 时释放槽位并恢复原上限（闸门是进程级单例）。
    let load = crate::subagent::occupy_gate_for_test().await;
    let during = snapshot(&state).await;
    // 读数确实随负载变化（不是恒 0 的摆设）。用 `>=` 而非精确值：
    // 单例上还可能有别的用例在跑，精确值会假红。
    assert!(
        during["subagents"]["in_use"].as_u64().unwrap_or(0) >= 1,
        "占用应如实反映：造负载后必须看到 >=1，实际 {}",
        during["subagents"]["in_use"]
    );
    assert!(
        during["subagents"]["waiting"].as_u64().unwrap_or(0) >= 1,
        "排队深度应如实反映：造负载后必须看到 >=1，实际 {}",
        during["subagents"]["waiting"]
    );

    // 关键：有占用、有等待，status 与判据都必须原样不动
    assert_eq!(during["status"], before["status"], "忙态不是故障");
    assert_eq!(
        during["degraded_because"], before["degraded_because"],
        "子代理读数只作容量信号，不得进入降级判据"
    );

    drop(load);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 完整性读数缓存是**进程级全局**（生产中一进程一库）。三个相关测试都会改动它，
/// 并行运行时会互相干扰，故用一把锁串行化。用 tokio 的异步锁：测试体跨 `await`，
/// 标准库锁的 guard 跨 await 会被 clippy 判定为隐患。
static INTEGRITY_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 构建一个最小 SharedState（共享临时库），供快照测试使用。
/// `plugins_json` 为 `Some` 时写入该目录的 `plugins.json`（用于验证插件指标为真实读数）。
fn tmp_state_with(name: &str, plugins_json: Option<&str>) -> (SharedState, std::path::PathBuf) {
    let dir = crate::test_support::fresh_temp_dir(name);
    if let Some(text) = plugins_json {
        std::fs::write(dir.join("plugins.json"), text).unwrap();
    }
    (crate::test_support::state_with_dir(&dir), dir)
}

fn tmp_state(name: &str) -> (SharedState, std::path::PathBuf) {
    tmp_state_with(name, None)
}

/// 健康快照必须暴露完整性读数，且「校验通过」不得降级。
#[tokio::test]
async fn 快照暴露完整性读数且通过时不降级() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-integrity-ok");
    crate::db::clear_integrity_status_for_test(); // 清除覆盖，回落真实缓存（新库已通过校验）
    assert!(state.db.quick_check().unwrap(), "新库应通过完整性校验");
    let snap = snapshot(&state).await;
    assert_eq!(snap["status"], "ok");
    assert_eq!(snap["db"]["ok"], true);
    assert_eq!(
        snap["db"]["integrity_ok"], true,
        "通过的校验必须暴露为 true"
    );
    // 插件指标必须是真实读数（未配置任何插件 → total 恰为 0，不得是缺失/null）
    assert_eq!(snap["plugins"]["total"], 0, "未配置插件时 total 为真实值 0");
    assert_eq!(snap["plugins"]["connected"], 0);
    assert_eq!(snap["plugins"]["idle"], 0);
    assert_eq!(snap["plugins"]["failed"], 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `messages` 读数必须是**真实值**且随压缩正确变化：压缩只标记 `superseded_by`、
/// 不删行，因此 `total` 增加（多出摘要行）而 `superseded` 也增加，`bytes` 包含新旧内容。
///
/// 这是「历史只增不减」风险的观测点：物理占用会因回收而回落，只有本读数能反映它。
#[tokio::test]
async fn 快照消息读数随压缩变化且为真实值() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-messages");
    crate::db::clear_integrity_status_for_test();
    let s = state.db.create_session(r"D:\tmp\health-msgs").unwrap();

    // 空会话：真实值应为 0（不得是缺失/null）
    let snap0 = snapshot(&state).await;
    assert_eq!(snap0["messages"]["total"], 0, "空库 total 应为真实值 0");
    assert_eq!(snap0["messages"]["superseded"], 0);
    assert_eq!(snap0["messages"]["bytes"], 0);

    // 插入 4 条并压缩前 2 条：total 4+1=5，superseded=2，bytes>0
    let mut ids = Vec::new();
    for text in ["u1", "a1", "u2", "a2"] {
        ids.push(
            state
                .db
                .insert_message(&s.id, crate::db::NewMessage::user(text))
                .unwrap()
                .id,
        );
    }
    state
        .db
        .apply_compaction(&s.id, "摘要正文", &ids[..2], 2, 100, 10)
        .unwrap();

    let snap = snapshot(&state).await;
    assert_eq!(snap["messages"]["total"], 5, "4 条原文 + 1 条摘要");
    assert_eq!(snap["messages"]["superseded"], 2, "被取代的行数");
    assert!(
        snap["messages"]["bytes"].as_i64().unwrap() > 0,
        "bytes 应统计正文与工具结果: {snap}"
    );
    // 容量趋势信号不得影响健康判定
    assert_eq!(snap["status"], "ok", "仅容量趋势不应降级");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 插件的 `total` 必须是配置条目数的真实读数（而非恒定 0 / 缺失字段）。
#[tokio::test]
async fn 快照插件total为真实配置条目数() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state_with(
        "coder-health-plugins-total",
        Some(
            r#"{ "plugins": [
                { "name": "a", "url": "http://127.0.0.1:1" },
                { "name": "b", "url": "http://127.0.0.1:1", "enabled": false }
            ] }"#,
        ),
    );
    crate::db::clear_integrity_status_for_test();
    let snap = snapshot(&state).await;
    assert_eq!(
        snap["plugins"]["total"], 2,
        "total 应反映配置条目数（含 disabled）: {snap}"
    );
    // 尚未连接：启用的条目为 idle，禁用条目只计入 total
    assert_eq!(snap["plugins"]["idle"], 1);
    assert_eq!(snap["plugins"]["failed"], 0);
    assert_eq!(snap["status"], "ok", "无失败插件时不应降级");
    let _ = std::fs::remove_dir_all(&dir);
}

/// MCP 连接失败必须使健康判定降级——与插件失败同一语义，外部 watchdog 据此重启/告警。
/// idle/lazy 未连不算 failed：只写配置、尚未 connect 时不得误判。
#[tokio::test]
async fn mcp失败时快照降级() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let dir = crate::test_support::fresh_temp_dir("coder-health-mcp-degraded");
    std::fs::write(
        dir.join("mcp.json"),
        r#"{ "mcpServers": {
            "zzz-bad": { "url": "http://127.0.0.1:1" },
            "aaa-bad": { "url": "http://127.0.0.1:2" }
        } }"#,
    )
    .unwrap();
    let state = crate::test_support::state_with_dir(&dir);
    assert!(state.db.health_probe().is_ok());
    crate::db::clear_integrity_status_for_test();

    let before = snapshot(&state).await;
    assert_eq!(before["status"], "ok", "连接前不应降级: {before}");
    assert_eq!(before["mcp"]["total"], 2);
    assert_eq!(before["mcp"]["failed"], 0);

    state.mcp.connect_eager().await;
    let after = snapshot(&state).await;
    assert_eq!(
        after["status"], "degraded",
        "MCP 失败必须降级（路由据此返回 503）: {after}"
    );
    assert_eq!(
        after["degraded_because"],
        serde_json::json!(["mcp_failed"]),
        "降级必须说清是哪条判据触发的：DB 探针失败与外部 MCP 没连上该做的事完全不同: {after}"
    );
    assert!(
        after["mcp"]["failed"].as_u64().unwrap() >= 1,
        "failed 为真实读数: {after}"
    );
    assert_eq!(after["mcp"]["total"], 2);
    assert_eq!(after["db"]["ok"], true, "降级只因 MCP 失败");

    // 「哪一个失败了」必须写在读数里：只有计数时，多个 server 里坏的是哪一个得去翻启动日志，
    // 而这条读数存在的意义就是让人不必去翻日志。顺序稳定，便于逐次比对。
    let names: Vec<&str> = after["mcp"]["failed_detail"]
        .as_array()
        .unwrap_or_else(|| panic!("failed_detail 应为数组: {after}"))
        .iter()
        .map(|v| v["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        vec!["aaa-bad", "zzz-bad"],
        "失败条目要按名称点名: {after}"
    );
    for row in after["mcp"]["failed_detail"].as_array().unwrap() {
        assert!(
            !row["error"].as_str().unwrap_or_default().is_empty(),
            "点名还要带上原因，只有名字等于没报: {row}"
        );
    }
    assert_eq!(
        after["mcp"]["failed_detail"].as_array().unwrap().len(),
        after["mcp"]["failed"].as_u64().unwrap() as usize,
        "名字数与 failed 计数必须同源，否则读数自相矛盾"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 失败详情的两个上限：条目数与原因长度。
///
/// `/api/health` 被看门狗高频轮询，而失败原因可能是整段 stderr；不设限等于让一条报错
/// 撑大每一次读数。截断必须留 `…`，不能看起来像「原因就这么短」。
#[test]
fn 失败详情按条目数与原因长度设限() {
    let long = "错误细节".repeat(200); // 800 个字符，远超上限
    let v = failed_detail(vec![("svc".into(), long.clone())]);
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    let reason = arr[0]["error"].as_str().unwrap();
    assert!(
        reason.chars().count() <= FAILED_REASON_MAX_CHARS + 1,
        "原因必须被截断，实际 {} 字符",
        reason.chars().count()
    );
    assert!(reason.ends_with('…'), "截断必须留下标记: {reason}");
    assert!(
        long.chars().count() > FAILED_REASON_MAX_CHARS,
        "用例本身要能失败：构造的字符串必须真的超限"
    );

    // 未超限的原因不得被改动（也不得加省略号）
    let v = failed_detail(vec![("svc".into(), "端口被占用".into())]);
    assert_eq!(v[0]["error"], "端口被占用");

    // 条目数上限：25 个只留 20 个，且顺序按名称稳定
    let many: Vec<(String, String)> = (0..25).map(|i| (format!("s{i:02}"), "x".into())).collect();
    let v = failed_detail(many);
    assert_eq!(v.as_array().unwrap().len(), FAILED_DETAIL_MAX);
    assert_eq!(v[0]["name"], "s00");
    assert_eq!(
        v[FAILED_DETAIL_MAX - 1]["name"],
        format!("s{:02}", FAILED_DETAIL_MAX - 1)
    );

    // 空集合序列化成 []，不是 null（前端据此区分「没有失败」与「读不到」）
    assert_eq!(failed_detail(Vec::new()), serde_json::json!([]));
}

/// 插件连接失败必须使健康判定降级——外部 watchdog 据此重启/告警。
/// 同时验证 `plugins.failed` 与 `total` 为真实读数。
#[tokio::test]
async fn 插件失败时快照降级() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state_with(
        "coder-health-plugins-degraded",
        Some(r#"{ "plugins": [ { "name": "bad", "url": "http://127.0.0.1:1" } ] }"#),
    );
    // DB 侧必须正常，否则无法证明降级源于插件失败
    assert!(state.db.health_probe().is_ok());
    crate::db::clear_integrity_status_for_test();
    // 连接前：idle，不降级
    let before = snapshot(&state).await;
    assert_eq!(before["status"], "ok", "连接前不应降级: {before}");
    assert_eq!(before["plugins"]["total"], 1);
    assert_eq!(before["plugins"]["failed"], 0);

    // 端口 1 必然连不上 → failed
    state.plugins.connect_eager().await;
    let after = snapshot(&state).await;
    assert_eq!(
        after["status"], "degraded",
        "插件失败必须降级（路由据此返回 503）: {after}"
    );
    assert_eq!(after["plugins"]["failed"], 1, "failed 为真实读数");
    assert_eq!(after["plugins"]["total"], 1);
    assert_eq!(after["plugins"]["idle"], 0);
    assert_eq!(after["db"]["ok"], true, "降级只因插件失败");
    assert_eq!(
        after["degraded_because"],
        serde_json::json!(["plugins_failed"]),
        "判据码要指名道姓，别把插件失败混报成 MCP 失败: {after}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 完整性校验失败必须使健康判定降级——外部 watchdog 据此重启/告警。
/// 直接置缓存为失败态（`quick_check` 的检测能力已由 db 模块的单测覆盖）。
#[tokio::test]
async fn 完整性失败时快照降级() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-integrity-bad");
    // 先确保探针本身正常（避免把「连接失败」误当成本用例要验的「完整性失败」）
    assert!(state.db.health_probe().is_ok());

    crate::db::set_integrity_status_for_test(Some(false));
    let snap = snapshot(&state).await;
    assert_eq!(
        snap["status"], "degraded",
        "完整性失败必须降级（路由据此返回 503）"
    );
    assert_eq!(snap["db"]["integrity_ok"], false);
    assert_eq!(snap["db"]["ok"], true, "探针仍正常，降级只因完整性失败");
    assert_eq!(snap["plugins"]["total"], 0, "插件指标为真实读数");
    assert_eq!(
        snap["degraded_because"],
        serde_json::json!(["integrity_check_failed"]),
        "完整性失败要与探针失败分开报: {snap}"
    );

    // 复原：清除覆盖，避免污染同进程其它测试的读数
    crate::db::clear_integrity_status_for_test();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 正常时必须明确回答「没有任何判据触发」，而不是缺字段——前端据此区分「健康」与「旧服务」。
#[tokio::test]
async fn 健康时降级判据清单为空数组() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-ok-reasons");
    assert!(state.db.health_probe().is_ok());
    crate::db::clear_integrity_status_for_test();
    let snap = snapshot(&state).await;
    assert_eq!(snap["status"], "ok", "{snap}");
    assert_eq!(
        snap["degraded_because"].as_array().map(|a| a.len()),
        Some(0),
        "ok 时也要给出空的判据数组: {snap}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 「未知」不等于「坏」：完整性读数缺失（null）时不得降级。
#[tokio::test]
async fn 完整性未知时不降级() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-integrity-unknown");
    crate::db::set_integrity_status_for_test(None); // 强制未知读数
    let snap = snapshot(&state).await;
    assert_eq!(snap["status"], "ok", "未知读数不应误判为降级");
    assert!(snap["db"]["integrity_ok"].is_null(), "未知应序列化为 null");
    assert_eq!(snap["plugins"]["total"], 0, "插件指标为真实读数");
    crate::db::clear_integrity_status_for_test(); // 清除覆盖，避免污染同进程其它测试
    let _ = std::fs::remove_dir_all(&dir);
}

/// 快照规模必须进健康读数：预算淘汰是**静默**的，只有这里能区分「这个库从没改过文件」
/// 与「能撤销的镜像已经被预算清空了」。同一教训来自 `messages.images_bytes`——
/// 不可观测的目录增长等于没有回收。
#[tokio::test]
async fn 健康读数暴露文件快照的真实规模() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-snapshots");
    crate::db::clear_integrity_status_for_test();

    let snap0 = snapshot(&state).await;
    assert_eq!(
        snap0["snapshots"]["count"], 0,
        "空库应是真实值 0，不得是 null"
    );
    assert_eq!(snap0["snapshots"]["bytes"], 0);

    let s = state.db.create_session(dir.to_str().unwrap()).unwrap();
    let run = state.db.create_run(&s.id, "t", None, None).unwrap();
    let cwd = dir.join("ws");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("a.txt"), "原始内容").unwrap();
    crate::snapshots::before_write(
        &state.db,
        &dir,
        &run.id,
        &s.id,
        &cwd,
        "write_file",
        &serde_json::json!({"path": "a.txt", "content": "改后"}),
    );

    let snap = snapshot(&state).await;
    assert_eq!(snap["snapshots"]["count"], 1);
    assert_eq!(
        snap["snapshots"]["bytes"], 12,
        "字节数是**原文件**的实际字节数（4 个汉字 = 12 字节），与改后的内容无关"
    );

    // 撤销之后读数归零：读数跟着登记走，不留幽灵占用。
    let _ = crate::snapshots::undo(&state.db, &run.id);
    let snap2 = snapshot(&state).await;
    assert_eq!(snap2["snapshots"]["count"], 0);
    assert_eq!(snap2["snapshots"]["bytes"], 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 「最近一次 LLM 调用」必须出现在健康读数里，但**不参与** `status` 判定。
/// 为什么值得单独钉：这条读数只会被下一次成功盖掉，不会自己消失 —— 拿它判 degraded
/// 会让体检页在上游早已恢复之后仍长期报红。而它也不该只躺在日志里：今天两次上游抖动
/// 都是靠「跑一个任务、然后失败」才发现的。
#[tokio::test]
async fn 最近一次LLM调用进读数但不影响status() {
    let (state, _dir) = tmp_state("health_llm_last_call");
    let _rec = crate::llm::llm_record_lock().await;
    // 先留一条**成功**读数再取基线：若把实现改成「失败就降级」，下面 before/after
    // 才会真的分开（基线若取自「上一条别的用例留下的失败读数」，两边都是 degraded，
    // 这条断言就成了永真的假护栏）。
    crate::llm::record_llm_call(crate::llm::CallMode::Chat, "m-health-warm", true, 1, None);
    let before = snapshot(&state).await;
    crate::llm::record_llm_call(
        crate::llm::CallMode::Chat,
        "m-health",
        false,
        2,
        Some(&crate::llm::LlmError::Server {
            retry_after: None,
            detail: "上游抖动".into(),
        }),
    );
    let after = snapshot(&state).await;
    let last = &after["llm"]["last_call"];
    assert_eq!(last["model"], "m-health");
    assert_eq!(last["mode"], "chat", "模式要能区分非流式整次调用与流式建立");
    assert_eq!(last["ok"], false);
    assert_eq!(last["attempts"], 2);
    assert!(
        last["error"]
            .as_str()
            .is_some_and(|e| e.contains("上游抖动")),
        "读数必须能回答「为什么」：{last}"
    );
    let age = after["llm"]["age_secs"].as_u64();
    assert!(
        age.is_some_and(|a| a < 5),
        "刚发生的调用年龄应接近 0：{age:?}"
    );
    // 关键：多了一条失败读数，status 与判据都必须原样不动
    assert_eq!(
        before["status"], "ok",
        "基线本身不健康时，「不改 status」这条断言是空的"
    );
    assert_eq!(after["status"], before["status"]);
    assert_eq!(after["degraded_because"], before["degraded_because"]);
}

/// 常驻任务读数：空注册表是真读数（不得缺字段），且不误判降级。
#[tokio::test]
async fn 常驻任务读数为真实值且空时不降级() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-residents-empty");
    crate::db::clear_integrity_status_for_test();
    let snap = snapshot(&state).await;
    assert_eq!(
        snap["residents"]["total"], 0,
        "未注册任何常驻任务时 total 是真实值 0（不得缺失/null）: {snap}"
    );
    assert_eq!(snap["residents"]["omitted"], 0);
    assert_eq!(snap["residents"]["list"], serde_json::json!([]));
    assert_eq!(snap["status"], "ok", "没有常驻任务不是降级理由: {snap}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **核心护栏**：常驻任务停摆必须使健康判定降级并给出判据码。
///
/// 为何单独钉：这四个循环一旦静默死掉，服务仍在响应 HTTP、`uptime_secs` 照样增长，
/// 磁盘却不再被回收、配置改了也不再生效 —— 只看 status/rss 完全看不出来。
/// 外部 watchdog「该不该重启这个进程」的判断恰好取决于这条读数。
///
/// 反向对照：把 `resident_stalled` 从 `reasons` 里拿掉 → 本用例变红。
#[tokio::test]
async fn 常驻任务停摆时快照降级() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-residents-stalled");
    crate::db::clear_integrity_status_for_test();
    assert!(state.db.health_probe().is_ok());

    // 注册两个任务：一个正常，一个停摆（把心跳推到 3 倍间隔之外）
    let ok = state.residents.register("ok_task", 60);
    let stalled = state.residents.register("stalled_task", 1);
    ok.complete(&state.residents);

    let before = snapshot(&state).await;
    assert_eq!(before["status"], "ok", "刚注册不应降级: {before}");
    assert_eq!(before["residents"]["total"], 2);
    assert_eq!(before["residents"]["omitted"], 0);

    // 制造停摆：直接调 panic 记账不能推进心跳，但更直接的是让时间过去。
    // 用间隔 1 秒 + 真实等待会拖慢用例，因此改用「记录一次 panic 且不完成轮次」
    // 之外的路径：注册时把间隔设为 0 秒，阈值 = 3 * max(interval,?) … 不可行。
    // 因此这里用测试专用的时钟推进：直接把 last_tick 往回拨。
    assert_eq!(stalled.name(), "stalled_task");
    state
        .residents
        .backdate_for_test("stalled_task", 1 + crate::resident::STALL_TICK_MULTIPLE);

    let after = snapshot(&state).await;
    let list = after["residents"]["list"].as_array().unwrap();
    let by = |n: &str| list.iter().find(|r| r["name"] == n).unwrap().clone();
    assert_eq!(
        by("stalled_task")["stalled"],
        true,
        "心跳过期必须报 stalled: {after}"
    );
    assert_eq!(by("ok_task")["stalled"], false, "另一个任务不受影响");
    assert_eq!(
        after["status"], "degraded",
        "停摆必须降级（否则 watchdog 看不出后台已经死了）: {after}"
    );
    assert_eq!(
        after["degraded_because"],
        serde_json::json!(["resident_stalled"]),
        "必须是这条判据，不能与 DB/MCP 失败混报: {after}"
    );
    assert_eq!(after["db"]["ok"], true, "除停摆外一切正常");

    // 自愈后恢复：完成一轮即回到 ok（否则重启判定会永久卡在红）
    stalled.complete(&state.residents);
    let healed = snapshot(&state).await;
    assert_eq!(healed["status"], "ok", "推进心跳后必须恢复: {healed}");
    assert_eq!(healed["degraded_because"], serde_json::json!([]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// panic 次数与原因要进读数：只有 `stalled` 时无法区分「任务跑得慢」与
/// 「它每轮都在 panic」（后者需要看代码，前者只需等下一轮）。
#[tokio::test]
async fn 常驻任务panic记账进读数() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-residents-panic");
    crate::db::clear_integrity_status_for_test();
    let h = state.residents.register("flaky", 3600);
    h.record_panic(&state.residents, "人为注入的原因");
    let snap = snapshot(&state).await;
    let list = snap["residents"]["list"].as_array().unwrap();
    assert_eq!(list[0]["panics"], 1);
    assert_eq!(list[0]["last_panic"], "人为注入的原因");
    assert_eq!(
        list[0]["interval_secs"], 3600,
        "间隔要跟着报出来，否则 age 无法判读"
    );
    // 单次 panic 不该立刻降级（已被自愈接住，下一轮若成功就恢复正常）
    assert_eq!(list[0]["stalled"], false);
    assert_eq!(snap["status"], "ok", "{snap}");
    let _ = std::fs::remove_dir_all(&dir);
}
