//! db 测试分片：消息行与工具调用缺口：构造列、思考回传、图片回收、挂起提问、中断缺口。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
/// 重复 open 幂等：同一库连开两次不报错，历史与列都可读写。
#[test]
fn repeated_open_is_idempotent() {
    let dir = std::env::temp_dir().join("coder-test-migrate-idem");
    let _ = std::fs::remove_dir_all(&dir);
    let s_id;
    {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        s_id = s.id.clone();
        db.insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("x"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    }
    // 第二次 open：schema 已匹配，不得重建、也不得丢数据。
    let db = Db::open(&dir).unwrap();
    let msgs = db.list_messages(&s_id).unwrap();
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].superseded_by.is_none());
    assert_eq!(db.list_compactions(&s_id).unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `insert_context_message` 的 `kind` 标记必须与内容**同时**落库。
///
/// 旧实现分两步（先 INSERT、再 UPDATE 打 kind），第二步失败会留下
/// 「内容已在、标记丢失」的行，下次启动重复注入上下文段。
#[test]
fn 上下文段一次性写入kind标记() {
    let dir = std::env::temp_dir().join("coder-test-context-kind");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\ctx").unwrap();

    let m = db.insert_context_message(&s.id, "技能清单...").unwrap();
    assert_eq!(m.kind.as_deref(), Some(CONTEXT_MESSAGE_KIND));
    assert!(db.has_context_message(&s.id).unwrap());

    // 普通消息不得被计为上下文段
    db.insert_message(&s.id, NewMessage::user("普通问题"))
        .unwrap();
    let all = db.list_messages(&s.id).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all.iter().filter(|m| m.kind.is_some()).count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 一行「构造 + 落库」的形态齐全：图片、tool_calls、tool 结果各自落到正确列。
#[test]
fn 消息构造函数写入对应列() {
    let dir = std::env::temp_dir().join("coder-test-newmessage");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\nm").unwrap();

    let calls = r#"[{"id":"c1","type":"function"}]"#;
    let a = db
        .insert_message(&s.id, NewMessage::assistant_calls(Some("想一下"), calls))
        .unwrap();
    assert_eq!(a.role, "assistant");
    assert_eq!(a.content.as_deref(), Some("想一下"));
    assert_eq!(a.tool_calls.as_deref(), Some(calls));

    let tr = db
        .insert_message(
            &s.id,
            NewMessage::tool_result("c1", "read_file", r#"{"path":"a"}"#, "文件内容"),
        )
        .unwrap();
    assert_eq!(tr.role, "tool");
    assert_eq!(tr.tool_call_id.as_deref(), Some("c1"));
    assert_eq!(tr.tool_name.as_deref(), Some("read_file"));
    assert_eq!(tr.tool_result.as_deref(), Some("文件内容"));
    assert!(tr.content.is_none(), "tool 消息正文应为 NULL");

    let imgs = r#"[{"mime":"image/png","data":"AA=="}]"#;
    let u = db
        .insert_message(&s.id, NewMessage::user("看图").with_images(Some(imgs)))
        .unwrap();
    assert_eq!(u.images.as_deref(), Some(imgs));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 思考过程必须能落库并原样读回——这是「刷新后思考过程消失」那个 bug 的护栏。
///
/// 缺陷形态：思考块在流式期只经 SSE 事件下发，`messages` 表**没有** `reasoning` 列，
/// 于是刷新后前端按 `messages` 重建历史时整段思考永久消失。它不会让任何既有用例变红
/// （正文和工具结果都照旧正确），只有用户回看时才发现。
///
/// 同时钉住两条归一：
/// - 空白思考存成 `None`（否则前端渲染一个空的「思考过程」折叠块，点开什么都没有）；
/// - 没思考的普通消息读回仍是 `None`，与旧数据同形。
#[test]
fn 思考过程能落库并原样读回() {
    let (db, dir) = crate::test_support::db("reasoning-roundtrip");
    let s = db.create_session("D:/ws").unwrap();

    // ① 带思考与正文：两者都要读回，且正文不被思考污染。
    let with_reasoning = db
        .insert_message(
            &s.id,
            NewMessage::assistant("最终答案").with_reasoning(Some("先想 A，再想 B")),
        )
        .unwrap();
    assert_eq!(
        with_reasoning.reasoning.as_deref(),
        Some("先想 A，再想 B"),
        "insert 的返回值必须带上 reasoning（调用方据此判断是否落库成功）"
    );
    assert_eq!(with_reasoning.content.as_deref(), Some("最终答案"));

    // ② **从库里读回**（而不只是看 insert 的返回值）：这才是刷新后走的路径。
    let loaded = db.list_messages(&s.id).unwrap();
    let row = loaded.iter().find(|m| m.id == with_reasoning.id).unwrap();
    assert_eq!(
        row.reasoning.as_deref(),
        Some("先想 A，再想 B"),
        "刷新后按 messages 表重建历史时必须能拿到思考原文"
    );
    assert_eq!(row.content.as_deref(), Some("最终答案"));

    // ③ 只思考、没有正文（推理模型把预算花在思考上）也要能落库：
    //    正文为 NULL、思考非空。这正是旧实现里「思考永久丢失」最严重的情形。
    let reasoning_only = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: None,
                ..NewMessage::default()
            }
            .with_reasoning(Some("只有思考")),
        )
        .unwrap();
    let loaded = db.list_messages(&s.id).unwrap();
    let row = loaded.iter().find(|m| m.id == reasoning_only.id).unwrap();
    assert_eq!(row.reasoning.as_deref(), Some("只有思考"));
    assert!(row.content.is_none(), "无正文时必须存 NULL 而不是空串");

    // ④ 空白思考归一为 None：不落一个「空折叠块」。
    for blank in ["", "   ", "\n\t "] {
        let m = db
            .insert_message(
                &s.id,
                NewMessage::assistant("正文").with_reasoning(Some(blank)),
            )
            .unwrap();
        assert!(
            m.reasoning.is_none(),
            "空白思考 {blank:?} 必须归一为 None，否则前端会渲染空的思考折叠块"
        );
    }

    // ⑤ 完全没思考的普通消息：读回仍是 None（与旧库数据同形）。
    let plain = db
        .insert_message(&s.id, NewMessage::assistant("没思考"))
        .unwrap();
    assert!(plain.reasoning.is_none());
    let loaded = db.list_messages(&s.id).unwrap();
    let row = loaded.iter().find(|m| m.id == plain.id).unwrap();
    assert!(row.reasoning.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 一条工具图片消息（`kind='tool_image'`）。
fn tool_image<'a>(text: &'a str, b64: &'a str) -> NewMessage<'a> {
    NewMessage {
        role: "user",
        content: Some(text),
        images: Some(b64),
        kind: Some(TOOL_IMAGE_MESSAGE_KIND),
        ..NewMessage::default()
    }
}

/// 工具图片只保留最近 `TOOL_IMAGE_KEEP_LAST` 张，更早的回收 base64。
///
/// 钉的是实测缺陷：一个会话里两次全屏截图 就往 `messages.images` 写了
/// 9.97 MB（单张约 4.98 MB），而历史重建会把这些 base64 **逐条重新发给模型**。
#[test]
fn 工具图片超出保留上限时回收更早的base64() {
    let dir = std::env::temp_dir().join("coder-test-image-prune");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\image-prune").unwrap();

    let n = TOOL_IMAGE_KEEP_LAST + 2;
    for i in 0..n {
        let text = format!("[工具 read_file 返回图片，以下为图片内容] #{i}");
        let b64 = format!(r#"[{{"data":"IMG{i}"}}]"#);
        db.insert_message(&s.id, tool_image(&text, &b64)).unwrap();
    }

    let reclaimed = db.prune_tool_images(&s.id).unwrap();
    assert_eq!(reclaimed, 2, "只应回收最旧的两张，实际 {reclaimed}");

    let msgs = db.list_messages(&s.id).unwrap();
    let images: Vec<&Message> = msgs
        .iter()
        .filter(|m| m.kind.as_deref() == Some(TOOL_IMAGE_MESSAGE_KIND))
        .collect();
    assert_eq!(images.len(), n as usize);
    let keep_from = images.len() - TOOL_IMAGE_KEEP_LAST as usize;
    for (i, m) in images.iter().enumerate() {
        let c = m.content.clone().unwrap_or_default();
        if i < keep_from {
            assert!(
                m.images.as_ref().filter(|s| !s.is_empty()).is_none(),
                "第 {i} 张是最旧的，必须清掉 base64（否则库与请求体都在为它付钱）"
            );
            assert!(c.contains("已回收"), "正文要说明图片为什么没了: {c}");
            assert!(c.contains(&format!("#{i}")), "原始说明不得丢失: {c}");
        } else {
            assert!(
                m.images.is_some(),
                "最新 {TOOL_IMAGE_KEEP_LAST} 张必须保留图片"
            );
            assert!(!c.contains("已回收"), "保留下来的行不得被改写正文: {c}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// **用户上传的图**不在回收范围内（重拍不回来），且回收必须幂等、不得跨会话。
#[test]
fn 回收只碰工具图片_用户上传的图与别的会话都不动() {
    let dir = std::env::temp_dir().join("coder-test-image-prune-scope");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\scope-a").unwrap();
    let other = db.create_session(r"D:\tmp\scope-b").unwrap();

    db.insert_message(
        &s.id,
        NewMessage::user("这是我截的报错图")
            .with_images(Some(r#"[{"mime":"image/png","data":"USER1"}]"#)),
    )
    .unwrap();
    for i in 0..TOOL_IMAGE_KEEP_LAST + 3 {
        db.insert_message(
            &s.id,
            tool_image(&format!("图 {i}"), &format!(r#"[{{"data":"A{i}"}}]"#)),
        )
        .unwrap();
    }
    // 另一个会话只放一张，也必须是工具图片（否则它不该被本会话的上限波及）
    db.insert_message(&other.id, tool_image("别会话的图", r#"[{"data":"B0"}]"#))
        .unwrap();

    let first = db.prune_tool_images(&s.id).unwrap();
    assert_eq!(first, 3, "本会话超出的三张应被回收");
    let a = db.list_messages(&s.id).unwrap();
    let user_row = a
        .iter()
        .find(|m| m.content.as_deref() == Some("这是我截的报错图"))
        .expect("用户上传的那条");
    assert_eq!(
        user_row.images.as_deref(),
        Some(r#"[{"mime":"image/png","data":"USER1"}]"#),
        "用户上传的图没有 kind，绝不能被工具图片的上限波及"
    );
    assert!(
        db.list_messages(&other.id)
            .unwrap()
            .iter()
            .any(|m| m.images.is_some()),
        "按会话分窗：别的会话只有 1 张，未超上限"
    );
    assert_eq!(
        db.prune_tool_images(&s.id).unwrap(),
        0,
        "第二次不得再改动任何行（否则会重复追加回收说明）"
    );
    assert_eq!(db.prune_tool_images(&other.id).unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 会话仍有活跃任务时，未返回的 tool 是进行中，不是中断。
///
/// 反例（2026-09-21 实测）：进程一直活着，一个长工具跑了十几分钟尚未返回，
/// `GET /messages` 把进行中的调用写成「进程重启/看门狗重启」。随后真结果入库变成
/// 同一 call_id 两行，自愈留下假失败、丢掉真结果——用户看到的就是「任务中断了」。
#[test]
fn 活跃会话不把进行中的工具调用写成中断() {
    let dir = std::env::temp_dir().join("coder-test-backfill-active");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\backfill-active").unwrap();
    let run = db.create_run(&s.id, "进行中", None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();
    assert!(
        db.session_has_active_run(&s.id).unwrap(),
        "running 必须算活跃"
    );

    let calls_json =
        r#"[{"id":"call_live","type":"function","function":{"name":"list_dir","arguments":"{}"}}]"#;
    db.insert_message(&s.id, NewMessage::assistant_calls(Some("派发"), calls_json))
        .unwrap();

    // 生产路径：活跃时跳过 backfill（本测试钉住闸门本身 + 跳过的效果）
    if !db.session_has_active_run(&s.id).unwrap() {
        let _ = db
            .backfill_dangling_tool_results(&s.id, "上次任务中断（进程重启/看门狗重启）")
            .unwrap();
    }
    let hist = db.load_history(&s.id).unwrap();
    assert!(
        hist.iter().all(|m| m.role != "tool"),
        "活跃会话不得给进行中的调用写中断占位: {hist:?}"
    );

    // 终态后才允许补
    db.finish_run(&run.id, "error", Some("真的中断了")).unwrap();
    assert!(!db.session_has_active_run(&s.id).unwrap());
    let n = db
        .backfill_dangling_tool_results(&s.id, "上次任务中断（进程重启/看门狗重启）")
        .unwrap()
        .len();
    assert_eq!(n, 1, "终态后才补占位");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 覆盖已有 tool 结果：把误标的中断占位换成恢复出的真实正文。
#[test]
fn 覆盖误标的中断占位为真实结果() {
    let dir = std::env::temp_dir().join("coder-test-update-tool-result");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\upd-tool").unwrap();
    db.insert_message(
        &s.id,
        NewMessage::tool_result(
            "call_x",
            "list_dir",
            "{}",
            r#"{"ok":false,"error":"工具结果缺失：上次任务中断"}"#,
        ),
    )
    .unwrap();
    assert!(db
        .update_tool_result_text(&s.id, "call_x", r#"{"ok":true,"results":[]}"#)
        .unwrap());
    let hist = db.load_history(&s.id).unwrap();
    assert_eq!(
        hist[0].tool_result.as_deref(),
        Some(r#"{"ok":true,"results":[]}"#)
    );
    assert!(
        !db.update_tool_result_text(&s.id, "no-such", "{}").unwrap(),
        "找不到对应行不得插入"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏（2026-11-27）**：悬空调用查询必须给出「谁在等」，且**已答复的调用不得出现**
/// ——重启恢复靠它区分「提问还没答」与「提问早就答了」。
///
/// 反向对照：去掉 `scan_dangling_calls` 里的 `!answered.contains(cid)` 过滤 → 已答复的
/// `call_done` 会冒出来，本用例红。
#[test]
fn 悬空工具调用只报真的缺结果的() {
    let dir = std::env::temp_dir().join("coder-test-dangling-calls");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\dangling").unwrap();

    let calls_json = r#"[{"id":"call_done","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a.txt\"}"}},
                        {"id":"call_ask","type":"function","function":{"name":"ask_user_question","arguments":"{\"questions\":[]}"}}]"#;
    let assistant = db
        .insert_message(&s.id, NewMessage::assistant_calls(Some("执行"), calls_json))
        .unwrap();
    // 只答复了第一个：第二个（提问）仍在等。
    db.insert_message(
        &s.id,
        NewMessage::tool_result("call_done", "read_file", "{}", "内容"),
    )
    .unwrap();

    let dangling = db.dangling_tool_calls(&s.id).unwrap();
    assert_eq!(dangling.len(), 1, "只有提问还悬空: {dangling:?}");
    assert_eq!(dangling[0].call_id, "call_ask");
    assert_eq!(dangling[0].tool_name, "ask_user_question");
    assert_eq!(
        dangling[0].assistant_row_id, assistant.id,
        "必须给出声明它的那一行（同一轮补齐按它定位）"
    );
    assert!(
        dangling[0].args.contains("questions"),
        "原始参数必须原样带出来（问题清单的唯一来源）: {}",
        dangling[0].args
    );

    // 答复之后不再悬空
    db.insert_message(
        &s.id,
        NewMessage::tool_result("call_ask", "ask_user_question", "{}", "回答"),
    )
    .unwrap();
    assert!(
        db.dangling_tool_calls(&s.id).unwrap().is_empty(),
        "已答复即不再悬空"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **同一轮补齐必须按声明顺序落座**：提问落真实结果，同轮其它调用补占位。
///
/// 顺序不能漂的理由见 `agent::tool_results` 的注释（模型读到的结果顺序必须与它声明的
/// 调用顺序一致）。提问恰好排在其它调用**之前**时，这条最容易坏。
///
/// 反向对照：把 `settle_dangling_round` 的 `anchor = new_id` 改回 `anchor = assistant_row_id`
/// → 第二行与第一行挤向同一中值，`load_history` 里的顺序断言红。
#[test]
fn 同轮补齐按声明顺序落座() {
    let dir = std::env::temp_dir().join("coder-test-settle-round");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\settle").unwrap();

    let calls_json = r#"[{"id":"call_ask","type":"function","function":{"name":"ask_user_question","arguments":"{}"}},
                        {"id":"call_cmd","type":"function","function":{"name":"run_command","arguments":"{\"command\":\"dir\"}"}}]"#;
    let assistant = db
        .insert_message(
            &s.id,
            NewMessage::assistant_calls(Some("先问再跑"), calls_json),
        )
        .unwrap();

    let row = db
        .settle_dangling_round(&s.id, assistant.id, "call_ask", "用户已回答", "测试中断")
        .unwrap()
        .expect("提问那条必须落成真实结果行");
    assert!(row > 0);

    let hist = db.load_history(&s.id).unwrap();
    let tools: Vec<(&str, &str)> = hist
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| {
            (
                m.tool_call_id.as_deref().unwrap_or(""),
                m.tool_result.as_deref().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(tools.len(), 2, "两个调用都要有结果: {tools:?}");
    assert_eq!(tools[0].0, "call_ask", "顺序必须与声明一致: {tools:?}");
    assert_eq!(tools[0].1, "用户已回答", "提问落真实结果，不是占位");
    assert_eq!(tools[1].0, "call_cmd");
    assert!(
        tools[1].1.contains("工具结果缺失"),
        "同轮未执行的那条按中断补占位: {}",
        tools[1].1
    );
    // 幂等：再调一次没有悬空调用可补
    assert_eq!(
        db.settle_dangling_round(&s.id, assistant.id, "call_ask", "重复", "测试中断")
            .unwrap(),
        None
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 挂起提问标记：可读回、终态与周期维护都会清理（7x24：settings 不得无界增长）。
#[test]
fn 挂起提问标记读写与清理() {
    let dir = std::env::temp_dir().join("coder-test-blocked-ask");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\blocked-ask").unwrap();
    let run = db.create_run(&s.id, "问一下", None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();

    let marker = BlockedAsk {
        call_id: "call_ask".into(),
        deadline_unix: 1_800,
    };
    db.set_blocked_ask(&run.id, &marker).unwrap();
    assert_eq!(db.blocked_ask(&run.id).unwrap(), Some(marker));

    // 终态事务里精确删除
    db.finish_run(&run.id, "done", None).unwrap();
    assert!(
        db.blocked_ask(&run.id).unwrap().is_none(),
        "终态必须删掉挂起提问标记"
    );

    // 周期维护兜底：不属于活跃 run 的残留键也要清
    let stale = format!(
        "{}run-已不存在",
        crate::platform::db::runs::BLOCKED_ASK_KEY_PREFIX
    );
    db.set_setting(&stale, r#"{"call_id":"c"}"#).unwrap();
    assert!(db.prune_run_control_keys().unwrap() >= 1);
    assert!(db.get_setting(&stale).unwrap().is_none());

    // 坏值按「没有标记」处理（不 panic、不把故障当成事实）
    let run2 = db.create_run(&s.id, "再问一次", None).unwrap();
    db.set_setting(
        &format!(
            "{}{}",
            crate::platform::db::runs::BLOCKED_ASK_KEY_PREFIX,
            run2.id
        ),
        "{坏",
    )
    .unwrap();
    assert_eq!(db.blocked_ask(&run2.id).unwrap(), None);

    let _ = std::fs::remove_dir_all(&dir);
}

///
/// 中断缺口落盘：assistant 声明了工具调用但没有对应结果时，补写占位 tool 行。
///
/// 覆盖 2026-09-16 引入的 `backfill_dangling_tool_results`：
/// ① 已答复的 call_id 不重复补；② 缺失的 call_id 补一条显式占位结果；
/// ③ 幂等（重复调用不再插）；④ 占位行锚定在声明它的 assistant 之后（surface_seq 中值）；
/// ⑤ 已被压缩取代（superseded）的声明不补写——那段历史不再进上下文，补只会制造游离 tool 行；
/// ⑥ `tool_calls` 是非法 JSON 时跳过该行不阻断其余补写。
#[test]
fn 中断缺口落盘_只补缺失且幂等在assistant之后() {
    let dir = std::env::temp_dir().join("coder-test-backfill-dangling");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\backfill").unwrap();

    // assistant 声明 call_ok（已有结果）+ call_missing（缺失）+ call_bad（非法 JSON 行）
    let calls_json = r#"[{"id":"call_ok","type":"function","function":{"name":"read_file","arguments":"{}"}},
                              {"id":"call_missing","type":"function","function":{"name":"run_command","arguments":"{}"}}]"#;
    let a = db
        .insert_message(&s.id, NewMessage::assistant_calls(Some("执行"), calls_json))
        .unwrap();
    let _ = db
        .insert_message(
            &s.id,
            NewMessage::tool_result("call_ok", "read_file", "{}", "内容"),
        )
        .unwrap();
    // 非法 JSON 的 assistant：声明解析失败应跳过，不影响上面正常缺失的补写
    let _ = db
        .insert_message(&s.id, NewMessage::assistant_calls(Some("x"), "not-json"))
        .unwrap();

    let n = db
        .backfill_dangling_tool_results(&s.id, "测试中断")
        .unwrap()
        .len();
    assert_eq!(n, 1, "只有 call_missing 缺失，补 1 条");

    // ① 已答复的 call_ok 不再补；③ 幂等
    let n2 = db
        .backfill_dangling_tool_results(&s.id, "测试中断")
        .unwrap()
        .len();
    assert_eq!(n2, 0, "幂等：已补过的缺口不再重复插入");

    let hist = db.load_history(&s.id).unwrap();
    let tools: Vec<_> = hist
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| {
            (
                m.tool_call_id.as_deref().unwrap_or(""),
                m.tool_result.as_deref().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(tools.len(), 2, "call_ok 原结果 + call_missing 占位，各一条");
    let placeholder = tools
        .iter()
        .find(|(cid, _)| *cid == "call_missing")
        .expect("补写的占位必须存在");
    assert!(
        placeholder.1.contains("工具结果缺失") && placeholder.1.contains("call_missing"),
        "占位结果应说明缺失，实际: {}",
        placeholder.1
    );
    // ④ 占位行锚定在声明它的 assistant 之后：load_history 表层顺序里
    // assistant 必在占位 tool 之前。
    let asst_pos = hist.iter().position(|m| m.id == a.id).unwrap();
    let placeholder_pos = hist
        .iter()
        .position(|m| m.tool_call_id.as_deref() == Some("call_missing"))
        .unwrap();
    assert!(
        asst_pos < placeholder_pos,
        "占位结果应排在声明它的 assistant 之后"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 并发调用不得重复插入占位行。
///
/// 护栏针对早期草稿的真实缺陷：「先持锁扫描、释放后逐条插入」下，两个并发调用会
/// 各自扫出同一缺口、各自插一遍。现扫描与插入同处一个事务，第二个调用看到已补写的
/// 行而自然幂等。本测试多线程并发 8 次调用，断言同一 call_id 只有一行占位。
#[test]
fn 中断缺口_并发调用不重复插入() {
    let dir = std::env::temp_dir().join("coder-test-backfill-concurrent");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\backfill-concurrent").unwrap();

    let calls_json = r#"[{"id":"call_c","type":"function","function":{"name":"run_command","arguments":"{\"cmd\":\"ls\"}"}}]"#;
    db.insert_message(&s.id, NewMessage::assistant_calls(Some("跑"), calls_json))
        .unwrap();

    let mut handles = Vec::new();
    for _ in 0..8 {
        let db = db.clone();
        let sid = s.id.clone();
        handles.push(std::thread::spawn(move || {
            db.backfill_dangling_tool_results(&sid, "并发测试")
                .unwrap()
                .len()
        }));
    }
    let total: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(total, 1, "8 个并发调用合起来只应补 1 条");

    let hist = db.load_history(&s.id).unwrap();
    let placeholders: Vec<_> = hist
        .iter()
        .filter(|m| m.tool_call_id.as_deref() == Some("call_c"))
        .collect();
    assert_eq!(placeholders.len(), 1, "同一 call_id 只能有一行占位");
    // 参数原样带入（供前端回放命令摘要）
    assert_eq!(
        placeholders[0].tool_args.as_deref(),
        Some(r#"{"cmd":"ls"}"#),
        "占位行应带上原始参数"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 同一条 assistant 声明多个缺失调用时，多条占位按**声明顺序**严格递增落座，
/// 且都排在该 assistant 之后。
#[test]
fn 中断缺口_多个缺失按声明顺序落座() {
    let dir = std::env::temp_dir().join("coder-test-backfill-order");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\backfill-order").unwrap();

    let calls_json = r#"[{"id":"c1","type":"function","function":{"name":"a","arguments":"{}"}},
                              {"id":"c2","type":"function","function":{"name":"b","arguments":"{}"}},
                              {"id":"c3","type":"function","function":{"name":"c","arguments":"{}"}}]"#;
    let a = db
        .insert_message(&s.id, NewMessage::assistant_calls(None, calls_json))
        .unwrap();

    let n = db
        .backfill_dangling_tool_results(&s.id, "测试")
        .unwrap()
        .len();
    assert_eq!(n, 3);

    let hist = db.load_history(&s.id).unwrap();
    let idx = |cid: &str| {
        hist.iter()
            .position(|m| m.tool_call_id.as_deref() == Some(cid))
            .unwrap()
    };
    let asst = hist.iter().position(|m| m.id == a.id).unwrap();
    assert!(
        asst < idx("c1") && idx("c1") < idx("c2") && idx("c2") < idx("c3"),
        "三条占位应按 c1<c2<c3 顺序排在 assistant 之后"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 已被压缩取代（superseded_by 非空）的缺口不补写：
/// 那段历史不再进上下文，补写只会制造游离 tool 行（被 heal 删除）。
#[test]
fn 中断缺口_被压缩取代的声明不补写() {
    let dir = std::env::temp_dir().join("coder-test-backfill-superseded");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\backfill-superseded").unwrap();

    let calls_json =
        r#"[{"id":"call_s","type":"function","function":{"name":"read_file","arguments":"{}"}}]"#;
    let a = db
        .insert_message(&s.id, NewMessage::assistant_calls(Some("旧"), calls_json))
        .unwrap();
    // 模拟压缩取代：把该 assistant 标记为 superseded（压缩摘要落库路径同款语义）
    let conn = db.lock().unwrap();
    conn.execute(
        "UPDATE messages SET superseded_by=999999 WHERE id=?1",
        rusqlite::params![a.id],
    )
    .unwrap();
    drop(conn);

    let n = db
        .backfill_dangling_tool_results(&s.id, "测试中断")
        .unwrap()
        .len();
    assert_eq!(n, 0, "被取代的声明不补写");
    let hist = db.load_history(&s.id).unwrap();
    assert!(
        hist.iter().all(|m| m.role != "tool"),
        "不应为被取代的缺口留下游离 tool 行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 目标轮消息的三列 goal 上下文要真的落库并逐字读回；普通消息（未调 `with_goal`）三列是 NULL。
///
/// 守的失败模式：`insert_message_on` 的 INSERT 列清单与 `MESSAGE_COLUMNS` /
/// `row_to_message` 下标不同步——SQLite 不做类型校验，错位只会表现为「字段串了」的脏数据，
/// 不报错（`goal_revision` 是 `INTEGER`，串到 `goal_turn_id` 会读成空）。
///
/// 反向对照：把 INSERT 里 `goal_revision` 与 `goal_turn_id` 的绑定调个位置，或把
/// `row_to_message` 的下标 22/23 对调 → 第二组断言红。
#[test]
fn 消息的goal上下文三列往返一致() {
    let dir = std::env::temp_dir().join("coder-test-goal-context-columns");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\goal-context").unwrap();

    // 普通消息：默认构造器给 `goal: None`，三列落 NULL（非目标轮）
    let plain = db
        .insert_message(&s.id, NewMessage::user("普通消息"))
        .unwrap();
    assert!(
        plain.goal_id.is_none() && plain.goal_revision.is_none() && plain.goal_turn_id.is_none(),
        "非目标轮的三列必须是 NULL"
    );

    // 目标轮消息：三列全部写入并由 `list_messages`（row_to_message）读回
    let msg = db
        .insert_message(
            &s.id,
            NewMessage::user("目标轮的消息").with_goal(Some(GoalContext {
                goal_id: "goal-1",
                revision: 3,
                turn_id: "run-7",
            })),
        )
        .unwrap();
    assert_eq!(msg.goal_id.as_deref(), Some("goal-1"));
    assert_eq!(msg.goal_revision, Some(3));
    assert_eq!(msg.goal_turn_id.as_deref(), Some("run-7"));

    let rows = db.list_messages(&s.id).unwrap();
    let reloaded = rows.iter().find(|m| m.id == msg.id).unwrap();
    assert_eq!(reloaded.goal_id.as_deref(), Some("goal-1"), "读回串列");
    assert_eq!(
        reloaded.goal_revision,
        Some(3),
        "goal_revision 是 INTEGER，读回值必须一致"
    );
    assert_eq!(reloaded.goal_turn_id.as_deref(), Some("run-7"));
    let reloaded_plain = rows.iter().find(|m| m.id == plain.id).unwrap();
    assert!(
        reloaded_plain.goal_id.is_none()
            && reloaded_plain.goal_revision.is_none()
            && reloaded_plain.goal_turn_id.is_none(),
        "普通消息读回后三列仍为 NULL"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
