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
    crate::platform::db::clear_integrity_status_for_test(); // 清除覆盖，回落真实缓存（新库已通过校验）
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
    crate::platform::db::clear_integrity_status_for_test();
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
                .insert_message(&s.id, crate::platform::db::NewMessage::user(text))
                .unwrap()
                .id,
        );
    }
    state
        .db
        .apply_compaction(&s.id, "摘要正文", &ids[..2], 2, 100, 10, None)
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
    crate::platform::db::clear_integrity_status_for_test();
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

/// MCP 连接失败**不**改变 `status`，但失败条目必须被点名。
/// idle/lazy 未连也不算 failed：只写配置、尚未 connect 时不得误判。
///
/// 为何不降级（2026-12 修正，推翻原用例的旧断言）：`status` 与 HTTP 503 是**同一件事**，
/// 回答的是「该不该重启这个进程」。MCP server 是本进程起的外部程序，它连不上时进程本身
/// （HTTP / DB / SSE / 任务）全正常，重启进程既修不好它、又会打断在跑的任务。
/// 本机真实死局：一个 `lazy` server 被按需连接过一次、握手失败，此后无任何自动重试
/// （`ensure_eager_connected` 只重试 eager），界面顶部「后端降级：mcp_failed」挂了 95 分钟。
///
/// 反向对照：把 `reasons.push("mcp_failed")` 加回 `snapshot` → 本次 `status == "ok"`
/// 与 `degraded_because == []` 两条断言立刻变红（实测）。
#[tokio::test]
async fn mcp失败不改状态但点名() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let dir = crate::test_support::fresh_temp_dir("coder-health-mcp-failed");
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
    crate::platform::db::clear_integrity_status_for_test();

    let before = snapshot(&state).await;
    assert_eq!(before["status"], "ok", "连接前不应降级: {before}");
    assert_eq!(before["mcp"]["total"], 2);
    assert_eq!(before["mcp"]["failed"], 0);

    state.mcp.connect_eager().await;
    let after = snapshot(&state).await;
    assert_eq!(
        after["status"], "ok",
        "外部 MCP 连不上不是「进程不可用」：拿 503 判重启对它既无益又打断在跑的任务: {after}"
    );
    assert_eq!(
        after["degraded_because"],
        serde_json::json!([]),
        "`status: ok` 与空判据数组必须同源（否则「为什么降级」与「降级了没」互相矛盾）: {after}"
    );
    assert!(
        after["mcp"]["failed"].as_u64().unwrap() >= 1,
        "failed 为真实读数: {after}"
    );
    assert_eq!(after["mcp"]["total"], 2);
    assert_eq!(
        after["db"]["ok"], true,
        "DB 读数仍正常：外部能力与进程可用性是两件事"
    );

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

/// 插件连接失败同样不改 `status`（与 MCP 同一口径：外部能力缺失 ≠ 进程不可用），
/// 但 `plugins.failed` / `total` 必须是真实读数。
#[tokio::test]
async fn 插件失败不改状态但读数真实() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state_with(
        "coder-health-plugins-degraded",
        Some(r#"{ "plugins": [ { "name": "bad", "url": "http://127.0.0.1:1" } ] }"#),
    );
    // DB 侧必须正常，否则无法证明降级源于插件失败
    assert!(state.db.health_probe().is_ok());
    crate::platform::db::clear_integrity_status_for_test();
    // 连接前：idle，不降级
    let before = snapshot(&state).await;
    assert_eq!(before["status"], "ok", "连接前不应降级: {before}");
    assert_eq!(before["plugins"]["total"], 1);
    assert_eq!(before["plugins"]["failed"], 0);

    // 端口 1 必然连不上 → failed
    state.plugins.connect_eager().await;
    let after = snapshot(&state).await;
    assert_eq!(
        after["status"], "ok",
        "插件连不上是外部能力缺失，不是进程不可用: {after}"
    );
    assert_eq!(
        after["degraded_because"],
        serde_json::json!([]),
        "ok 时判据数组必须为空: {after}"
    );
    assert_eq!(after["plugins"]["failed"], 1, "failed 为真实读数");
    assert_eq!(after["plugins"]["total"], 1);
    assert_eq!(after["plugins"]["idle"], 0);
    assert_eq!(after["db"]["ok"], true, "一切读数正常，只是插件连不上");
    // 失败仍必须点名（从 `status` 里拿掉后，这是唯一看得见它的地方）
    let names: Vec<&str> = after["plugins"]["failed_detail"]
        .as_array()
        .expect("failed_detail 应为数组")
        .iter()
        .map(|v| v["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(names, vec!["bad"], "失败条目要被点名: {after}");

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

    crate::platform::db::set_integrity_status_for_test(Some(false));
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
    crate::platform::db::clear_integrity_status_for_test();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **`db_probe_failed` 是唯一此前没有任何用例覆盖的降级判据**（2026-10-28 实测：
/// 该字符串在 `crates/app/src` 下只出现在实现与文档注释里，0 处断言）。
///
/// 为什么它必须被守：`/api/health` 的 `status` 是**外部看门狗决定要不要重启
/// 这个进程的唯一输入**。连接已不可用而端点仍回 `ok`，就是「活着但不可用」——
/// 7x24 标准里明确禁止的形态，而且它**不会让任何其它用例变红**：
/// 其它用例都跑在健康库上。
///
/// 造故障的手段是**毒化连接锁**（在另一线程持锁时 panic）：随后所有
/// `Db::lock()` 都返回 `Err`，于是 `health_probe` 失败、`db_ok = false`。
/// 这用的是**生产的 `lock()` 路径**，没有引入测试专用后门
/// （对比 `integrity` 用的是一个 `#[cfg(test)]` 覆盖值）。
#[tokio::test]
async fn 连接锁中毒时健康端点必须降级并点名探针失败() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-db-probe-failed");
    crate::platform::db::clear_integrity_status_for_test();

    // 前置：健康时必须 ok，否则下面的降级断言可能因别的原因成立（假绿）。
    let before = snapshot(&state).await;
    assert_eq!(before["status"], "ok", "前置：健康库应为 ok: {before}");
    assert_eq!(before["db"]["ok"], true, "前置：探针应通过: {before}");

    // 毒化：在另一线程持锁后 panic，标准库把该 Mutex 标记为 poisoned。
    let raw = state.db.conn.clone();
    let t = std::thread::spawn(move || {
        let _g = raw.lock().unwrap();
        panic!("故意 panic 以毒化连接锁");
    });
    // 必须等它真的 panic 完（join 返回 Err 就是中毒已发生），
    // 否则下一行 `health_probe` 可能抢在中毒之前执行，用例变成偶发绿。
    assert!(t.join().is_err(), "占锁线程应当 panic，否则锁没被毒化");
    assert!(
        state.db.health_probe().is_err(),
        "毒化后探针必须失败——否则本用例根本没造出 db_ok = false 的现场"
    );

    let after = snapshot(&state).await;
    assert_eq!(
        after["status"], "degraded",
        "DB 探针失败必须降级（路由据此返回 503）——否则看门狗看到 ok，永远不会重启这个已经连不上库的进程: {after}"
    );
    assert_eq!(after["db"]["ok"], false, "探针读数必须是 false: {after}");
    assert_eq!(
        after["degraded_because"],
        serde_json::json!(["db_probe_failed"]),
        "降级必须说清触发的判据码——「连不上库」与「MCP 没连上」该做的事完全不同: {after}"
    );

    // 读不到库时那些派生读数必须诚实：`wal_dominant` 依赖 db_ok，
    // 探针失败时不得声称「WAL 主导」（那是基于读不到的数值下的结论）。
    assert_eq!(
        after["db"]["wal_dominant"], false,
        "探针失败时不得凭读不到的字节数下 wal_dominant 结论: {after}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 正常时必须明确回答「没有任何判据触发」，而不是缺字段——前端据此区分「健康」与「旧服务」。
#[tokio::test]
async fn 健康时降级判据清单为空数组() {
    let _guard = INTEGRITY_TEST_LOCK.lock().await;
    let (state, dir) = tmp_state("coder-health-ok-reasons");
    assert!(state.db.health_probe().is_ok());
    crate::platform::db::clear_integrity_status_for_test();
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
    crate::platform::db::set_integrity_status_for_test(None); // 强制未知读数
    let snap = snapshot(&state).await;
    assert_eq!(snap["status"], "ok", "未知读数不应误判为降级");
    assert!(snap["db"]["integrity_ok"].is_null(), "未知应序列化为 null");
    assert_eq!(snap["plugins"]["total"], 0, "插件指标为真实读数");
    crate::platform::db::clear_integrity_status_for_test(); // 清除覆盖，避免污染同进程其它测试
    let _ = std::fs::remove_dir_all(&dir);
}

/// 「最近一次 LLM 调用」必须出现在健康读数里，但**不参与** `status` 判定。
/// 为什么值得单独钉：这条读数只会被下一次成功盖掉，不会自己消失 —— 拿它判 degraded
/// 会让体检页在上游早已恢复之后仍长期报红。而它也不该只躺在日志里：今天两次上游抖动
/// 都是靠「跑一个任务、然后失败」才发现的。
#[tokio::test]
async fn 最近一次LLM调用进读数但不影响status() {
    let (state, _dir) = tmp_state("health_llm_last_call");
    let _rec = crate::model::llm::llm_record_lock().await;
    // 先留一条**成功**读数再取基线：若把实现改成「失败就降级」，下面 before/after
    // 才会真的分开（基线若取自「上一条别的用例留下的失败读数」，两边都是 degraded，
    // 这条断言就成了永真的假护栏）。
    crate::model::llm::record_llm_call(
        crate::model::llm::CallMode::Chat,
        "m-health-warm",
        true,
        1,
        None,
    );
    let before = snapshot(&state).await;
    crate::model::llm::record_llm_call(
        crate::model::llm::CallMode::Chat,
        "m-health",
        false,
        2,
        Some(&crate::model::llm::LlmError::Server {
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
    crate::platform::db::clear_integrity_status_for_test();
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
    crate::platform::db::clear_integrity_status_for_test();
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
    state.residents.backdate_for_test(
        "stalled_task",
        1 + crate::platform::resident::STALL_TICK_MULTIPLE,
    );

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
    crate::platform::db::clear_integrity_status_for_test();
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

/// **日志落盘降级必须进读数，但不得进 `status`**。
///
/// 反例（修前，2026-12 复核）：快照里没有任何「日志还在不在写」的读数，而写文件失败会
/// 静默降级为「只进 stdout」——看门狗拉起的进程 stdout 无处可去，等于降级期间所有日志
/// 全丢，且外部无从得知。有了这个分区，「日志里查不到原因」与「事故没日志」才分得开。
///
/// 为什么在**已知降级**的状态下判，而不是在干净环境里比一次读数：干净环境里
/// `disk_ok` 恒为 true，把实现写死成 `true` 也能通过（那是一条测不出缺陷的断言）。
/// 这里先用 `degrade_for_test` 真的把读数压成降级，再要快照如实报出来。
///
/// 反向对照：把 `logging.disk_ok` 折进 `degraded_because`（`reasons.push("logging_degraded")`）
/// → 本用例后半段红。
///
/// 用同步 `#[test]` + 自建运行时而不是 `#[tokio::test]`：降级读数住**进程级原子量**，
/// 必须全程持 `sink_test_lock`（`std::sync::Mutex`）才能避免与其他用例互相清读数，
/// 而持着同步锁跨 `.await` 既不 Send 也会触发 clippy 的 `await_holding_lock`。
#[test]
fn 日志落盘降级时读数如实报出且状态不变() {
    let _g = crate::platform::logging::sink_test_lock();
    crate::platform::logging::reset_sink_for_test();
    crate::platform::logging::degrade_for_test();
    let (state, dir) = tmp_state("coder-health-logging-sink");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("建测试运行时");
    // `snapshot` 还会读进程级完整性覆盖；兄弟用例会临时把它设成 false，
    // 与 `sink_test_lock` 一起持住才能让两条读数都稳定。
    let _ig = rt.block_on(INTEGRITY_TEST_LOCK.lock());
    let snap = rt.block_on(snapshot(&state));

    let lg = &snap["logging"];
    assert_eq!(
        lg["disk_ok"], false,
        "已降级就必须报 false，不得缺失后接默认值: {lg}"
    );
    assert!(
        lg["degraded_since_ms"].is_number(),
        "降级起点必须报出来（否则无法判断「丢了多久的日志」）: {lg}"
    );
    assert_eq!(
        lg["retry_after_secs"].as_u64(),
        Some(crate::platform::logging::REOPEN_AFTER_SECS),
        "重试间隔必须与常量同源（两处各写一个数字必然分叉）"
    );
    assert!(
        lg["failed_writes"].is_u64() && lg["reopens"].is_u64(),
        "两个单调计数必须报出（`reopens` 是「自愈真的发生过」的唯一证据）: {lg}"
    );
    // 与实现逐字段同源（干净环境下这一条才拦得住「health 里写死默认值」）
    let live = crate::platform::logging::disk_sink();
    assert_eq!(lg["failed_writes"].as_u64(), Some(live.failed_writes));
    assert_eq!(lg["reopens"].as_u64(), Some(live.reopens));

    assert!(
        !snap["degraded_because"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str() == Some("logging_degraded")),
        "日志是辅助设施：丢了日志进程仍然可用，不得进 status（否则一次文件被占用就全网 503）"
    );
    assert_eq!(snap["status"], "ok", "{snap}");

    crate::platform::logging::reset_sink_for_test();
    let _ = std::fs::remove_dir_all(&dir);
}
