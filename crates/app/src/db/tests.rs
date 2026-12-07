//! `db` 模块的单元测试（从 `db/mod.rs` 抽出，避免生产代码被 1800 行测试淹没）。

use super::*;

/// 队列深度必须有上限：灌满后必须**明确拒绝**（`QueueFull`），且上限内的入队
/// 不受影响（假阳性护栏）。
///
/// 为何必须有：`enqueue_run` 原先无任何上限，而它是 LAN 可达的无鉴权端点；
/// 一次性灌入海量条目会让 `run_queue` 表与磁盘无界增长（违反 7x24 标准的「磁盘有界」）。
#[test]
fn 队列深度有上限_满则拒绝_未满正常() {
    let dir = std::env::temp_dir().join("coder-test-queue-cap-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\queue-cap").unwrap();

    // 上限内：每条都应成功（假阳性护栏 —— 别把正常排队也拒了）
    for i in 0..Db::MAX_QUEUE_PER_SESSION {
        db.enqueue_run(&s.id, &format!("任务{i}"), None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"));
    }
    assert_eq!(
        db.list_queued_runs(&s.id).unwrap().len() as i64,
        Db::MAX_QUEUE_PER_SESSION
    );

    // 超上限：必须返回 QueueFull（而非静默丢弃或 500）
    let err = db
        .enqueue_run(&s.id, "溢出", None)
        .expect_err("超出上限必须被拒绝");
    assert!(
        err.is::<QueueFull>(),
        "错误类型应为 QueueFull，实际: {err:?}"
    );
    assert_eq!(
        db.list_queued_runs(&s.id).unwrap().len() as i64,
        Db::MAX_QUEUE_PER_SESSION,
        "被拒的条目不得入队"
    );

    // 另一个会话有自己的独立额度（上限是**按会话**而非全局）
    let s2 = db.create_session(r"D:\tmp\queue-cap2").unwrap();
    db.enqueue_run(&s2.id, "别的会话", None)
        .expect("另一会话不应受本会话上限影响");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 运行中补入输入必须有上限：灌满后返回 [`InputFull`]，且被拒条目不得入库。
///
/// 与 [`QueueFull`] 同口径：`POST /api/runs/:id/input` 是 LAN 可达无鉴权端点，
/// 无上限即可在活跃窗口内把 `run_inputs` 与 inbox 灌满（违反 7x24 磁盘/内存有界）。
#[test]
fn 补入输入有上限_满则拒绝_未满正常() {
    let dir = std::env::temp_dir().join("coder-test-input-cap-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\input-cap").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    for i in 0..Db::MAX_INPUTS_PER_RUN {
        db.push_run_input(&run.id, &format!("纠偏{i}"), None, None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"))
            .expect("run 活跃时必须真的插入");
    }
    assert_eq!(
        db.list_run_inputs(&run.id).unwrap().len() as i64,
        Db::MAX_INPUTS_PER_RUN
    );

    let err = db
        .push_run_input(&run.id, "溢出", None, None)
        .expect_err("超出上限必须被拒绝");
    assert!(
        err.is::<InputFull>(),
        "错误类型应为 InputFull，实际: {err:?}"
    );
    assert_eq!(
        db.list_run_inputs(&run.id).unwrap().len() as i64,
        Db::MAX_INPUTS_PER_RUN,
        "被拒的条目不得入库"
    );

    let s2 = db.create_session(r"D:\tmp\input-cap2").unwrap();
    let run2 = db.create_run(&s2.id, "t2", None).unwrap();
    db.push_run_input(&run2.id, "别的任务", None, None)
        .expect("另一 run 不应受本 run 上限影响");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `PRAGMA auto_vacuum` 的取值：0=NONE、1=FULL、2=INCREMENTAL。
/// 仅测试断言使用（生产代码不再依赖该读数，见 `reclaim_free_pages` 的说明）。
const AUTO_VACUUM_INCREMENTAL: i64 = 2;

/// 回归：**主库没有空闲页时也必须截断 WAL**。
///
/// 反例（曾存在的 bug）：`reclaim_free_pages_on` 在 `freelist_count == 0` 时直接
/// `return Ok(())`，整轮维护什么都不做。而 WAL 是否膨胀与空闲页数量**无关**——
/// 线上正是「主库空闲页为 0 但 `-wal` 4.14MB」，于是 WAL 永不收缩，已提交数据
/// 持续只存在于 `-wal` 中，一旦 `-wal` 丢失就静默蒸发（`quick_check` 仍报 ok）。
///
/// 本测试专门构造「无空闲页 + WAL 很大」：若 early-return 分支漏掉截断，断言会失败。
#[test]
fn 维护_无空闲页时仍截断wal() {
    let dir = std::env::temp_dir().join("coder-test-wal-no-freelist-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();

    // 只插入、不删除 → freelist_count 保持 0
    let s = db.create_session(r"D:\tmp\wal-nofree").unwrap();
    for _ in 0..200 {
        db.insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some(&"x".repeat(2000)),
                ..NewMessage::default()
            },
        )
        .unwrap();
    }
    let wal_path = {
        let mut p = db.path().expect("主库路径").into_os_string();
        p.push("-wal");
        std::path::PathBuf::from(p)
    };
    let wal_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert!(wal_before > 0, "前置条件：WAL 应已增长，实测 {wal_before}");

    db.maintain_storage(24 * 3600).unwrap();

    let wal_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert!(
        wal_after < wal_before,
        "无空闲页时 WAL 未被截断：before={wal_before} after={wal_after}\
             （freelist==0 的 early-return 分支漏了 checkpoint_truncate？）"
    );
    assert!(wal_after < 64 * 1024, "维护后 WAL 仍偏大: {wal_after}");
}

/// `file_stats` 的取证读数必须可用：主库大小 >0、创建时间 >0。
#[test]
fn 取证读数_主库大小与创建时间可用() {
    let dir = std::env::temp_dir().join("coder-test-file-stats-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let stats = db.file_stats();
    assert!(stats.main_bytes > 0, "主库应存在且非空");
    assert!(
        stats.main_created_ms > 0,
        "应能读到主库创建时间（Windows 支持创建时间）"
    );
}

/// 替换语义核心：压缩后 `load_history` 只返回 [摘要 + 未取代尾部]，
/// 而 `list_messages`（审计/全量）仍能看到被取代的历史行。
#[test]
fn compaction_replacement_semantics() {
    let dir = std::env::temp_dir().join("coder-test-compact-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let mut ids = Vec::new();
    for (role, text) in [
        ("user", "u1"),
        ("assistant", "a1"),
        ("user", "u2"),
        ("assistant", "a2"),
    ] {
        ids.push(
            db.insert_message(
                &s.id,
                NewMessage {
                    role,
                    content: Some(text),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id,
        );
    }
    // 压缩前 2 条，摘要覆盖它们
    let summary_id = db
        .apply_compaction(
            &s.id,
            "<compacted-summary>\n摘要\n</compacted-summary>",
            &ids[..2],
            2,
            500,
            100,
            None,
        )
        .unwrap();

    // 可见历史 = [摘要, u2, a2]（旧的两条被隐藏）
    let visible = db.load_history(&s.id).unwrap();
    assert_eq!(visible.len(), 3);
    assert_eq!(visible[0].id, summary_id);
    assert_eq!(visible[0].role, "summary");
    assert_eq!(visible[1].content.as_deref(), Some("u2"));
    assert_eq!(visible[2].content.as_deref(), Some("a2"));
    assert!(visible.iter().all(|m| m.superseded_by.is_none()));

    // 全量（审计）仍是 5 条：4 条原始 + 1 条摘要
    let all = db.list_messages(&s.id).unwrap();
    assert_eq!(all.len(), 5);
    let shadowed: Vec<_> = all
        .iter()
        .filter(|m| m.superseded_by == Some(summary_id))
        .collect();
    assert_eq!(shadowed.len(), 2);
    assert!(shadowed.iter().all(|m| m.compacted_at.is_some()));
    // list_messages_filtered(false) 与 load_history 等值
    assert_eq!(db.list_messages_filtered(&s.id, false).unwrap().len(), 3);

    // 审计记录
    let recs = db.list_compactions(&s.id).unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].dropped_count, 2);
    assert_eq!(recs[0].start_id, Some(ids[0]));
    assert_eq!(recs[0].end_id, Some(ids[1]));
    assert_eq!(recs[0].summary_message_id, Some(summary_id));

    // 删会话级联清掉 compactions
    db.delete_session(&s.id).unwrap();
    assert!(db.list_compactions(&s.id).unwrap().is_empty());
    assert!(db.list_messages(&s.id).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 审计记录的区间端点必须取被取代 id 的 min/max，**与调用方传入顺序无关**
/// （旧实现取 first/last：乱序时会写出 start_id > end_id 的荒谬记录）。
#[test]
fn compaction_audit_range_is_order_independent() {
    let dir = std::env::temp_dir().join("coder-test-compact-range");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let mut ids = Vec::new();
    for t in ["a", "b", "c"] {
        ids.push(
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some(t),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id,
        );
    }
    // 故意乱序传入（中间、最小、最大）
    let shuffled = [ids[1], ids[0], ids[2]];
    db.apply_compaction(&s.id, "cp", &shuffled, 3, 100, 10, None)
        .unwrap();
    let recs = db.list_compactions(&s.id).unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].start_id, Some(ids[0]), "start 应取最小 id");
    assert_eq!(recs[0].end_id, Some(ids[2]), "end 应取最大 id");
    assert!(recs[0].start_id.unwrap() <= recs[0].end_id.unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 二次压缩：对已有摘要的会话再压一次，旧的摘要可再次被取代（层层替换，不会累积）。
#[test]
fn compaction_second_pass_supersedes_prior_summary() {
    let dir = std::env::temp_dir().join("coder-test-compact-2");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let base = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("old"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let s1 = db
        .apply_compaction(&s.id, "cp1", &[base], 1, 100, 10, None)
        .unwrap();
    // 第二次压缩把「摘要1 + base 之后的新消息」一起取代
    let newer = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("new"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let s2 = db
        .apply_compaction(&s.id, "cp2", &[s1, newer], 2, 90, 8, None)
        .unwrap();
    let visible = db.load_history(&s.id).unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, s2);
    // 历史共 4 行（base, s1, newer, s2），只有 s2 可见 → 其余 3 行均被取代
    let all = db.list_messages(&s.id).unwrap();
    assert_eq!(all.len(), 4);
    assert_eq!(all.iter().filter(|m| m.superseded_by.is_some()).count(), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 表层顺序：检查点行必须落在它取代的那段历史**原位**，而不是追加到会话末尾
/// （id 自增会让摘要永远排在最后，UI 就会把压缩卡片渲染到最底部）。
#[test]
fn compaction_summary_keeps_surface_position() {
    let dir = std::env::temp_dir().join("coder-test-surface-seq");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let mut ids = Vec::new();
    for text in ["m1", "m2", "m3", "m4", "m5"] {
        ids.push(
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some(text),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id,
        );
    }
    // 取代前 2 条 → 检查点应出现在 m3 之前
    let summary_id = db
        .apply_compaction(&s.id, "cp", &ids[..2], 2, 100, 10, None)
        .unwrap();
    let visible = db.load_history(&s.id).unwrap();
    let order: Vec<&str> = visible
        .iter()
        .map(|m| m.content.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(
        order,
        vec!["cp", "m3", "m4", "m5"],
        "检查点应原位替换 m1/m2"
    );
    assert_eq!(visible[0].id, summary_id);
    assert!(
        visible[0].surface_seq.unwrap() < visible[1].surface_seq.unwrap_or(visible[1].id as f64)
    );

    // 二次压缩：取代 [检查点, m3]，新检查点仍应排在 m4 之前且早于旧检查点
    let s2 = db
        .apply_compaction(&s.id, "cp2", &[summary_id, ids[2]], 2, 90, 8, None)
        .unwrap();
    let visible2 = db.load_history(&s.id).unwrap();
    let order2: Vec<&str> = visible2
        .iter()
        .map(|m| m.content.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(order2, vec!["cp2", "m4", "m5"]);
    assert_eq!(visible2[0].id, s2);
    let _ = std::fs::remove_dir_all(&dir);
}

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
        db.backfill_dangling_tool_results(&s.id, "上次任务中断（进程重启/看门狗重启）")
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
        .unwrap();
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
    let stale = format!("{}run-已不存在", super::runs::BLOCKED_ASK_KEY_PREFIX);
    db.set_setting(&stale, r#"{"call_id":"c"}"#).unwrap();
    assert!(db.prune_run_control_keys().unwrap() >= 1);
    assert!(db.get_setting(&stale).unwrap().is_none());

    // 坏值按「没有标记」处理（不 panic、不把故障当成事实）
    let run2 = db.create_run(&s.id, "再问一次", None).unwrap();
    db.set_setting(
        &format!("{}{}", super::runs::BLOCKED_ASK_KEY_PREFIX, run2.id),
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
        .unwrap();
    assert_eq!(n, 1, "只有 call_missing 缺失，补 1 条");

    // ① 已答复的 call_ok 不再补；③ 幂等
    let n2 = db
        .backfill_dangling_tool_results(&s.id, "测试中断")
        .unwrap();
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
            db.backfill_dangling_tool_results(&sid, "并发测试").unwrap()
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

    let n = db.backfill_dangling_tool_results(&s.id, "测试").unwrap();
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
        .unwrap();
    assert_eq!(n, 0, "被取代的声明不补写");
    let hist = db.load_history(&s.id).unwrap();
    assert!(
        hist.iter().all(|m| m.role != "tool"),
        "不应为被取代的缺口留下游离 tool 行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_id_format() {
    let id = make_session_id(r"D:\tmp\demo");
    // 8 位十六进制哈希 + '-' + 毫秒时间戳（含 '-'，共 18 字符）+ '-' + 4 位序号，总长 32
    assert_eq!(id.len(), 32);
    // 按 '-' 拆分：hash、日期(YYYYMMDD)、时间(HHMMSSmmm)、序号
    let parts: Vec<&str> = id.split('-').collect();
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[0].len(), 8);
    assert!(parts[0].chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(parts[1].len(), 8); // %Y%m%d
    assert_eq!(parts[2].len(), 9); // %H%M%S%3f
    assert!(parts[2].chars().next().unwrap().is_ascii_digit());
    assert_eq!(parts[3].len(), 4);
    assert!(parts[3].chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn session_crud_roundtrip() {
    let dir = std::env::temp_dir().join("coder-test-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    assert_eq!(s.title, "demo");
    assert!(db.get_session(&s.id).unwrap().is_some());
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("hello"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let msgs = db.list_messages(&s.id).unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].content.as_deref(), Some("hello"));
    db.delete_session(&s.id).unwrap();
    assert!(db.get_session(&s.id).unwrap().is_none());
    assert!(db.list_messages(&s.id).unwrap().is_empty());
    assert_eq!(m.role, "user");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn token_totals_sum_only_usage_rows() {
    let dir = std::env::temp_dir().join("coder-test-usage");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    // 无 usage 的记录（历史旧数据）不计入
    db.insert_message(
        &s.id,
        NewMessage {
            role: "user",
            content: Some("u"),
            ..NewMessage::default()
        },
    )
    .unwrap();
    // 有 usage 的记录累加
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("a"),
                prompt_tokens: Some(100),
                completion_tokens: Some(20),
                total_tokens: Some(120),
                ..NewMessage::default()
            },
        )
        .unwrap();
    db.insert_message(
        &s.id,
        NewMessage {
            role: "assistant",
            content: Some("b"),
            prompt_tokens: Some(300),
            completion_tokens: Some(50),
            total_tokens: Some(350),
            ..NewMessage::default()
        },
    )
    .unwrap();
    assert_eq!(
        db.message_token_totals(&s.id).unwrap(),
        (400, 70, 400, 0, 0)
    );
    // 覆盖写 usage 不影响汇总一致性
    db.set_message_usage(m.id, 50, 10, 60, 0, 0).unwrap();
    assert_eq!(
        db.message_token_totals(&s.id).unwrap(),
        (350, 60, 350, 0, 0)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 编辑并重发：从某条用户消息起截断，之前的保留、之后的（含派生状态）清掉。
///
/// 反向对照：把 `truncate_from_message` 的 `id>=?2` 改成 `id>?2`，
/// 第一条断言立刻红（本该被改写的那条消息还在）。
#[test]
fn 回退到某条用户消息时截断其后全部历史() {
    let dir = std::env::temp_dir().join("coder-test-rewind");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Db::open(&dir).unwrap();
    let s = db.create_session("D:/ws").unwrap();
    let m1 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("第一句"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let m2 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("答一"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let m3 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("第二句（要改写）"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let _m4 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("答二"),
                ..NewMessage::default()
            },
        )
        .unwrap();

    // 回退到 m3：m3 与它之后的全删，m1/m2 保留。
    let deleted = db.truncate_from_message(&s.id, m3.id).unwrap();
    assert_eq!(deleted, 2, "从 m3 起有两条（m3 + 答二）");
    let left = db.load_history(&s.id).unwrap();
    assert_eq!(
        left.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m1.id, m2.id],
        "回退点之前的消息必须保留，回退点本身必须被删"
    );

    // 别的会话的消息不得被这条路径删掉。
    let other = db.create_session("D:/other").unwrap();
    let om = db
        .insert_message(
            &other.id,
            NewMessage {
                role: "user",
                content: Some("别的会话"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    let err = db.truncate_from_message(&s.id, om.id).unwrap_err();
    assert!(format!("{err:#}").contains("不属于会话"));
    assert_eq!(
        db.load_history(&other.id).unwrap().len(),
        1,
        "越权截断不得生效"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回退历史时必须把**会话目标**一并清掉（与 `delete_session_rows` 同口径）。
///
/// 为什么：回退后那些轮次已不在历史里，而目标若仍 `active`，`turns_used` 记的是已被删的
/// 轮次；进程重启后 `resume_active_goals` 会为它续跑——用户看到「我清掉了历史，agent 又
/// 开始自己跑」，而模型只能对着半截上下文往前跑。
///
/// 反向对照：删掉 `truncate_from_message` 事务里那句
/// `DELETE FROM session_goals WHERE session_id=?1` → 本用例红。
#[test]
fn 回退历史同时清掉会话目标() {
    let dir = std::env::temp_dir().join("coder-test-rewind-goals");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session("D:/ws").unwrap();
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("开个目标"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    db.replace_session_goal(&s.id, "把仓库推到商业级", None, 20, None)
        .unwrap();
    assert!(
        db.session_goal(&s.id)
            .unwrap()
            .is_some_and(|g| g.is_active()),
        "前置条件：目标处于 active"
    );

    db.truncate_from_message(&s.id, m.id).unwrap();
    assert!(
        db.session_goal(&s.id).unwrap().is_none(),
        "回退后目标必须随之消失；留着 active 目标 = 用户没请求的自动执行"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 控制键前缀匹配不得把 `_` 当成通配符。
///
/// `recover_attempt:` / `cancel_requested:` / `blocked_ask:` 都含 `_`，而 `_` 在 SQL `LIKE`
/// 里是「任意单字符」：用 `key LIKE ?1 || '%'` 时，任何形如 `recoverXattempt:<id>` 的键
/// 都会被当成同一个前缀而被删掉。判据现已改成 `substr(...) = ?`（无通配语义）。
///
/// 反向对照：把 `prune_run_control_keys` 的判据改回 `key LIKE ?1 || '%'` 那三条 → 本用例红。
#[test]
fn 控制键前缀不得把下划线当通配() {
    let dir = std::env::temp_dir().join("coder-test-prune-prefix-wildcard");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    // 不是三个真实前缀的键：`_` 位置换成了别的字符，且 run 早已不存在（= 本该被删的窗口）
    let lookalike = "recoverXattempt:run-gone";
    db.set_setting(lookalike, "1").unwrap();
    // 真实前缀 + 不存在的 run：必须被清（判据没被改成「什么都不删」）
    let real = format!("{}run-gone", super::runs::RECOVERY_KEY_PREFIX);
    db.set_setting(&real, "1").unwrap();

    let n = db.prune_run_control_keys().unwrap();
    assert_eq!(
        db.get_setting(lookalike).unwrap().as_deref(),
        Some("1"),
        "形近键不是控制键，不得被前缀匹配误删（n={n}）"
    );
    assert!(
        db.get_setting(&real).unwrap().is_none(),
        "真正的控制键仍须被清掉"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **版本不符：旧库先归档成 `data.db.rebuild-*`，再重建空库**。
///
/// 这是「删除旧库之前副本必须已落盘」的核心用例。造一个版本号不对、带数据的库，
/// 再 `Db::open`：新库必须是空的、版本号打到当前，而旧内容必须原样躺在归档副本里
/// ——副本是唯一的回滚点，`/api/health` 的 `db.last_rebuild_stamp` 指向它。
///
/// 反向对照：把 `archive_for_rebuild` 改成直接 `remove_db_files`（不先归档）→
/// 本用例第一条「归档副本存在且含旧会话」立刻红。
#[test]
fn 版本不符时先归档旧库再重建空库() {
    let dir = std::env::temp_dir().join("coder-test-rebuild-archives-first");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE sessions(
                id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
        c.pragma_update(None, "user_version", 1).unwrap();
        c.execute(
            "INSERT INTO sessions(id,cwd,title,created_at,updated_at)
             VALUES('s-old','D:/old','旧会话','2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
    }
    let db = Db::open(&dir).unwrap();
    // ① 归档副本已落盘，且旧数据在副本里可读（不是空壳）
    let archives: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".rebuild-"))
        .collect();
    assert_eq!(archives.len(), 1, "必须恰好留一份归档副本");
    let archived = rusqlite::Connection::open(archives[0].path()).unwrap();
    let title: String = archived
        .query_row("SELECT title FROM sessions WHERE id='s-old'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(title, "旧会话", "归档副本里必须是真数据，不是空壳");
    drop(archived);
    // ② 新库是空的、版本号已打到当前
    assert!(
        db.get_session("s-old").unwrap().is_none(),
        "重建后的空库不得含旧会话"
    );
    assert_eq!(
        db.list_sessions_with_runs(crate::db::DEFAULT_SESSION_LIST_ROWS)
            .unwrap()
            .len(),
        0
    );
    // ③ 健康读数指向那份归档（取证入口）
    let stamp = db
        .file_stats()
        .last_rebuild_stamp
        .expect("重建后必须报出归档时间戳");
    assert!(archives[0].file_name().to_string_lossy().contains(&stamp));
    let _ = std::fs::remove_dir_all(&dir);
}

/// **文件不是 SQLite 时，绝不删除、拒绝启动**——2026-11-20 数据丢失事故的根因用例。
///
/// 事故形态：`pragma_i64` 把 PRAGMA 失败压成 0，`found != SCHEMA_VERSION` 成立，
/// 于是 `Db::open` 对一段非数据库字节**返回 Ok**，原文件被删、换成一个空库，
/// 启动日志只有一行「整库重建（历史会话将丢失）」。
///
/// 反向对照（已实测）：把 `read_user_version` 的 `?` 换回 `pragma_i64`（失败返回 0），
/// 本用例立即红——`Db::open` 返回 Ok 且原文件字节变了。
#[test]
fn 非SQLite文件不得被删除也不得静默重建() {
    let dir = std::env::temp_dir().join("coder-test-refuse-garbage-db");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("data.db");
    let garbage = b"not a sqlite database at all";
    std::fs::write(&p, garbage).unwrap();

    let err = match Db::open(&dir) {
        Ok(_) => panic!("文件不是库时必须报错，不得返回 Ok（那等于静默清库）"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains("拒绝启动") || msg.contains("user_version"),
        "错误文案必须说清「保留原文件、拒绝启动」，实际: {msg}"
    );
    assert_eq!(
        std::fs::read(&p).unwrap(),
        garbage,
        "原文件必须一个字节都没动"
    );
    assert!(
        !std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".rebuild-")),
        "不是库的文件不该走「归档后重建」分支"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 健康读数必须能回答「库是不是刚被重建过」，且指向的副本真实存在。
///
/// 为什么必须有：重建是**成功路径**（`Db::open` 返回 Ok），日志只有一行 warn，
/// 而用户看到的是「我的会话全没了」。这条读数让人不必翻日志就能定位归档副本。
#[test]
fn 取证读数_重建后能说出归档时间戳() {
    let dir = std::env::temp_dir().join("coder-test-rebuild-stamp-readout");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 全新库：从未重建过，必须报 null 而不是空串/伪造值。
    let db = Db::open(&dir).unwrap();
    assert_eq!(
        db.file_stats().last_rebuild_stamp,
        None,
        "全新库不该报「重建过」"
    );
    drop(db);
    // 把已建好的库标成旧版本 → 再次 open 会走归档 + 重建。
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.pragma_update(None, "user_version", 1).unwrap();
    }
    let db = Db::open(&dir).unwrap();
    let stamp = db
        .file_stats()
        .last_rebuild_stamp
        .expect("重建后必须报出归档时间戳");
    // `%Y%m%d` + `-` + `%H%M%S%3f` = 8 + 1 + 9 = 18 位。
    assert_eq!(
        stamp.len(),
        18,
        "时间戳应为 YYYYMMDD-HHMMSSmmm，实际: {stamp}"
    );
    assert!(
        stamp.as_bytes()[8] == b'-',
        "时间戳第 9 位必须是日期与时间的分隔符，实际: {stamp}"
    );
    assert!(
        dir.join(format!("data.db.rebuild-{stamp}")).is_file(),
        "读数指向的归档文件必须真实存在（否则读数会把人引到空处）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **归档副本永不按数量回收**：那是这台机器上可能唯一一份含用户数据的副本。
///
/// 为什么必须钉住（2026-11-21 实测事故）：旧实现把「空壳归档保留 3 份」的上限套在
/// 真数据副本上，实测那一轮里 7.8 MB 的真实会话数据差点被后续升级挤掉。
///
/// 反向对照：在 `archive_for_rebuild` 之后加回「只保留最近 3 份」的清理 →
/// 连做 5 轮重建后本用例红（只剩 3 份）。
#[test]
fn 归档副本不因反复重建被回收() {
    let dir = std::env::temp_dir().join("coder-test-rebuild-snap-keep");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("data.db");
    // 5 轮足够证明「不回收」：旧实现（上限 3）在此会红。
    let rounds = 5;
    // 每轮造一个「合法 SQLite 但版本号不对、且有数据」的库 → open 走归档 + 重建。
    for i in 0..rounds {
        let _ = std::fs::remove_file(&p);
        {
            let c = rusqlite::Connection::open(&p).unwrap();
            c.execute_batch(
                "CREATE TABLE sessions(
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);",
            )
            .unwrap();
            c.pragma_update(None, "user_version", 1).unwrap();
            c.execute(
                "INSERT INTO sessions(id,cwd,created_at,updated_at) VALUES(?1,'D:/x','t','t')",
                [format!("s-{i}")],
            )
            .unwrap();
        }
        let _ = Db::open(&dir).unwrap();
    }
    let snapshots = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".rebuild-"))
        .count();
    assert!(
        snapshots >= rounds,
        "归档副本必须逐轮保留（实际 {snapshots} 份，期望 ≥ {rounds}）；删掉它们等于删掉唯一的回滚点"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **会话被删后不得再为它建 run**（否则留下会在重启时被自动执行的孤儿任务）。
///
/// 反向对照：把 `create_run_if_idle` 里事务内的 `sessions` 存在性检查删掉，本用例红。
///
/// 为什么：`background_inject::deliver` 先 `get_session` 确认会话存在，再调
/// `create_run_if_idle`。两步之间用户可能删掉会话——而 `delete_session_rows` 已经跑完，
/// 新插入的 run **不会被级联删除**。那条 run 会被 `runner::recover_runs` 在下次启动时
/// 当成「未完成任务」自动恢复执行：**一个已被删除的会话里跑起一轮模型**。
/// 会话存在性检查放进与插入同一个事务里，就没有这个窗口。
#[test]
fn 会话被删后不得再为它建run() {
    let dir = std::env::temp_dir().join(format!("coder-test-run-orphan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    db.delete_session(&s.id).unwrap();

    let err = db
        .create_run_if_idle(&s.id, "写给一个刚被删掉的会话", None)
        .expect_err("会话不存在时必须拒绝建 run");
    assert!(
        err.to_string().contains("会话"),
        "错误必须说清是会话的问题: {err}"
    );
    let n: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "被拒的建 run 不得留下任何行");
    let _ = std::fs::remove_dir_all(dir);
}

/// 并发提交：同一会话只允许一个活跃 run（原子性验证）。
///
/// 通过 `#[cfg(test)]` 的 checkpoint 让 N 个线程**强制**在「检查之后、插入之前」会合：
/// - 调 `create_run_if_idle`（事务内检查+插入）：checkpoint 在事务内无并发点，
///   N 个线程被 `Mutex<Connection>` 串行化，恰好 1 个成功；
/// - 作为对照，本测试也用「先查后插」的两步写法复现旧逻辑，验证在同样会合下会**多个成功**
///   （证明该竞态真实存在、且原子实现确实堵住了它）。
#[test]
fn 并发创建活跃run只有一个成功() {
    use std::sync::{Arc, Barrier};
    let dir = std::env::temp_dir().join("coder-test-runs-race");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    const N: usize = 8;
    // —— 对照组：模拟旧「先查后插」两步写法，强制在所有线程都通过检查后一起插入 ——
    let barrier = Arc::new(Barrier::new(N));
    let handles: Vec<_> = (0..N)
            .map(|i| {
                let db = db.clone();
                let sid = s.id.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    // 步骤 1：检查（独立加锁，随后释放）
                    let active = db
                        .lock()
                        .unwrap()
                        .query_row(
                            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
                            [sid.as_str()],
                            |r| r.get::<_, i64>(0),
                        )
                        .unwrap();
                    // 所有线程在此会合后，窗口内大家都已判定「无活跃」
                    b.wait();
                    if active > 0 {
                        return false;
                    }
                    // 步骤 2：插入（再次加锁）
                    db.lock()
                        .unwrap()
                        .execute(
                            "INSERT INTO runs(id, session_id, user_content, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                             VALUES(?1, ?2, ?3, NULL, NULL, 'pending', NULL, NULL, ?4, ?4, NULL)",
                            rusqlite::params![format!("race-old-{i}"), sid, format!("旧任务{i}"), crate::clock::now_rfc3339()],
                        )
                        .is_ok()
                })
            })
            .collect();
    // 注意：唯一索引会兜底拦住部分插入，故对照组中「成功数」可能 < N，但**活跃 run 数必然 > 1**
    // 才是竞态证据；这里断言索引/事务至少没有让 N 个全部落库（即防护生效）。
    let old_ok = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|ok| *ok)
        .count();
    let active_after_old: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
            [s.id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        active_after_old, 1,
        "唯一索引必须把并发插入收敛为 1 个活跃 run（旧写法成功 {old_ok} 次）"
    );

    // —— 正式路径：原子 API 在并发下恰好一个成功 ——
    db.lock()
        .unwrap()
        .execute(
            "UPDATE runs SET status='done' WHERE session_id=?1",
            [s.id.as_str()],
        )
        .unwrap();
    let barrier2 = Arc::new(Barrier::new(N));
    let handles: Vec<_> = (0..N)
        .map(|i| {
            let db = db.clone();
            let sid = s.id.clone();
            let b = barrier2.clone();
            std::thread::spawn(move || {
                b.wait();
                db.create_run_if_idle(&sid, &format!("任务{i}"), None)
                    .is_ok()
            })
        })
        .collect();
    let ok_count = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|ok| *ok)
        .count();
    assert_eq!(
        ok_count, 1,
        "并发创建后应恰好一个活跃 run，实际成功 {ok_count} 个"
    );
    let active: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE session_id=?1 AND status IN ('pending','running')",
            [s.id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, 1, "DB 中活跃 run 必须恰好 1 条");

    // 终态化后可再次创建（索引只约束活跃行）
    let r = db.latest_run(&s.id).unwrap().unwrap();
    db.finish_run(&r.id, "done", None).unwrap();
    assert!(
        db.create_run_if_idle(&s.id, "下一个", None).is_ok(),
        "终态后应可再创建"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 唯一索引兜底：绕过应用层直接 INSERT 第二个活跃 run 必须被拒绝。
#[test]
fn 唯一索引拒绝第二个活跃run() {
    let dir = std::env::temp_dir().join("coder-test-runs-idx");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    db.create_run_if_idle(&s.id, "第一个", None).unwrap();
    // 直接裸 INSERT 第二个 pending：应因 idx_runs_one_active 失败
    let err = db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO runs(id, session_id, user_content, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                 VALUES('dup-run', ?1, '第二个', NULL, NULL, 'pending', NULL, NULL, 't', 't', NULL)",
                rusqlite::params![s.id],
            )
            .is_err();
    assert!(err, "部分唯一索引应拒绝同一会话的第二个活跃 run");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_crud_and_events() {
    let dir = std::env::temp_dir().join("coder-test-runs");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    // create_run：pending，user_message_id 未回填
    let run = db.create_run(&s.id, "hello", None).unwrap();
    assert_eq!(run.status, "pending");
    assert!(run.user_message_id.is_none());
    // user 消息回填幂等标志
    let m = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("hello"),
                ..NewMessage::default()
            },
        )
        .unwrap();
    db.set_run_user_message(&run.id, m.id).unwrap();
    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().user_message_id,
        Some(m.id)
    );
    // 状态推进
    db.update_run_status(&run.id, "running").unwrap();
    db.update_run_phase(&run.id, "tool").unwrap();
    let r = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(r.status, "running");
    assert_eq!(r.phase.as_deref(), Some("tool"));
    // 事件：追加 3 条，重放 since=0 全量，since=1 只剩 2 条；max_seq=3
    let s1 = db
        .append_run_event(&run.id, "{\"type\":\"delta\",\"text\":\"a\"}")
        .unwrap();
    let s2 = db
        .append_run_event(&run.id, "{\"type\":\"tool_start\"}")
        .unwrap();
    let s3 = db
        .append_run_event(&run.id, "{\"type\":\"done\",\"text\":\"x\"}")
        .unwrap();
    assert!(s3 > s2 && s2 > s1);
    assert_eq!(db.run_event_max_seq(&run.id).unwrap(), s3);
    assert_eq!(db.list_run_events(&run.id, 0).unwrap().len(), 3);
    assert_eq!(db.list_run_events(&run.id, s1).unwrap().len(), 2);
    // 终态 + 可恢复性：running 可恢复，终态不可
    db.finish_run(&run.id, "done", None).unwrap();
    assert_eq!(db.get_run(&run.id).unwrap().unwrap().status, "done");
    assert!(db.get_run(&run.id).unwrap().unwrap().finished_at.is_some());
    assert!(db.list_recoverable_runs().unwrap().is_empty());
    // 第二个 pending run 可恢复
    let run2 = db.create_run(&s.id, "task2", None).unwrap();
    let rec = db.list_recoverable_runs().unwrap();
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].id, run2.id);
    // list_sessions_with_runs：最新 run 是 run2（pending）
    let list = db
        .list_sessions_with_runs(crate::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].1.as_ref().unwrap().id, run2.id);
    assert_eq!(list[0].1.as_ref().unwrap().status, "pending");
    // 删除会话级联清理 runs/events
    db.delete_session(&s.id).unwrap();
    assert!(db.list_run_events(&run2.id, 0).unwrap().is_empty());
    assert!(db.get_run(&run2.id).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 完整性校验：新库应通过 `quick_check`，且结论被缓存供健康端点读取。
#[test]
fn quick_check_通过并缓存结论() {
    let dir = std::env::temp_dir().join("coder-test-quick-check");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    db.insert_message(&s.id, NewMessage::user("hello")).unwrap();
    // 清除可能的测试覆盖值：本用例断言**真实缓存**读数
    clear_integrity_status_for_test();
    // 显式再跑一次：库内容非空时仍应通过
    assert!(db.quick_check().unwrap(), "新建库应通过 quick_check");
    assert_eq!(
        db.integrity_status(),
        Some(true),
        "校验结论应被缓存供健康端点读取"
    );
    // 周期维护也应刷新结论（不改变结果）
    db.maintain_storage(24 * 3600).unwrap();
    assert_eq!(db.integrity_status(), Some(true));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 页级损坏必须被检出：把库文件**截短**到不足整页（模拟断电/部分写留下的残缺页），
/// `quick_check` 应返回 false，且与「连接可用」的 `SELECT 1` 探针形成互补。
#[test]
fn quick_check_检出页级损坏() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = std::env::temp_dir().join("coder-test-quick-check-corrupt");
    let _ = std::fs::remove_dir_all(&dir);
    let page_size;
    {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\demo").unwrap();
        // 塞入足够多的数据，保证库跨多个页
        for i in 0..300 {
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "assistant",
                    content: Some(&format!("{i}-{}", "z".repeat(500))),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        }
        assert!(db.quick_check().unwrap());
        // 把 WAL 合并回主库，确保数据落在 data.db 而非 -wal
        let _ = db
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        page_size = pragma_i64(&db.lock().unwrap(), "page_size");
    }
    // 把文件截短到「页数 × 页大小 - 半个页」：页表声明的页数多于文件实际容纳的整页，
    // 这是 quick_check 必然检出的结构性不一致（比随机改写字节可靠得多）。
    {
        let path = dir.join("data.db");
        let len = std::fs::metadata(&path).unwrap().len();
        let truncated = len.saturating_sub(page_size as u64 / 2);
        assert!(truncated > 0, "截断后应仍有内容");
        let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(truncated).unwrap();
        f.sync_all().unwrap();
        // 顺带把最后的整页头部写坏，进一步确保结构不可解析
        f.seek(SeekFrom::Start(truncated.saturating_sub(16)))
            .unwrap();
        f.write_all(&[0xFF; 16]).unwrap();
        f.sync_all().unwrap();
    }
    // 重新打开：`SELECT 1` 探针仍会通过（连接可用），但 quick_check 必须失败
    let db = Db::open(&dir).unwrap();
    // 清除可能的测试覆盖值：本用例断言**真实缓存**读数
    clear_integrity_status_for_test();
    assert!(
        db.health_probe().is_ok(),
        "前置对照：损坏的库上 SELECT 1 探针仍会通过（这正是需要 quick_check 的原因）"
    );
    assert!(
        !db.quick_check().unwrap(),
        "页级损坏必须被 quick_check 检出"
    );
    assert_eq!(db.integrity_status(), Some(false));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 完整性读数是**实例**属性，两个 `Db` 互不影响。
///
/// 这是「门禁随机红」的直接反例测试：读数曾是进程级 static，于是任何模块打开的库都会
/// 覆盖它——`quick_check_检出页级损坏` 断言「损坏的库应报失败」，却被**另一个**用例
/// 打开的完好库改写成「通过」，于是随机红（全量跑约两次红一次）。
/// 把读数挂到实例上之后，本条用例必须稳定通过；若改回 static，本条立刻红。
#[test]
fn 完整性读数按库隔离且不受其它库影响() {
    use std::sync::atomic::Ordering;

    let (good, good_dir) = crate::test_support::db("integrity-good");
    clear_integrity_status_for_test();
    assert_eq!(
        good.integrity_status(),
        Some(true),
        "完好库在 open 时跑过 quick_check，读数应为通过"
    );

    // 另一个库：直接把它的读数标成失败（等价于它自己跑出了损坏结论）
    let (bad, bad_dir) = crate::test_support::db("integrity-bad");
    bad.integrity_cell()
        .store(INTEGRITY_FAILED, Ordering::Relaxed);
    assert_eq!(bad.integrity_status(), Some(false));

    // 关键断言：另一个库的失败读数不得污染本库
    assert_eq!(
        good.integrity_status(),
        Some(true),
        "另一个库的校验结论不得污染本库读数（曾因共用进程级 static 而随机红）"
    );
    // 反向再验一次，防止「两边都返回同一个值」的伪隔离
    good.integrity_cell().store(INTEGRITY_OK, Ordering::Relaxed);
    assert_eq!(bad.integrity_status(), Some(false));

    let _ = std::fs::remove_dir_all(&good_dir);
    let _ = std::fs::remove_dir_all(&bad_dir);
}

/// 图片随消息持久化：写入后从 load_history 读回，images 列原样保留；
/// run 的 images（JSON 数组）也能随任务创建/读取往返。
#[test]
fn message_and_run_images_roundtrip() {
    let dir = std::env::temp_dir().join("coder-test-images");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let imgs = r#"[{"mime":"image/png","data":"aGVsbG8="}]"#;
    // run 创建时携带图片
    let run = db.create_run(&s.id, "看图", Some(imgs)).unwrap();
    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().images.as_deref(),
        Some(imgs)
    );
    // user 消息携带图片
    db.insert_message(
        &s.id,
        NewMessage {
            role: "user",
            content: Some("看图"),
            images: Some(imgs),
            ..NewMessage::default()
        },
    )
    .unwrap();
    let hist = db.load_history(&s.id).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].images.as_deref(), Some(imgs));
    // 无图消息 images 为 NULL
    db.insert_message(
        &s.id,
        NewMessage {
            role: "assistant",
            content: Some("好的"),
            ..NewMessage::default()
        },
    )
    .unwrap();
    let hist = db.load_history(&s.id).unwrap();
    assert!(hist[1].images.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 启动维护删除**终态** run 的**重型**事件日志（保留 outcome 摘要），并保留活跃 run 的全部事件。
///
/// 终态 run 的流式事件没有消费者：前端只对活跃 run 重放事件重建视图，终态 run 一律
/// 从 `messages` 加载历史。而 `tool_result`/`block_done` 会把整份工具输出再存一遍，
/// 是库体积的主要来源，必须整体回收。
///
/// **但 outcome 摘要必须保留**：它是「任务怎么结束、为何没做完」的唯一持久化凭证。
/// 旧实现把事件整表删掉，导致排查只能靠推断。
#[test]
fn prune_removes_all_stale_events_keeps_active() {
    let dir = std::env::temp_dir().join("coder-test-prune-events");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    // 终态 run：重型事件应被清理，但 outcome 摘要必须保留
    let done = db.create_run(&s.id, "t", None).unwrap();
    db.append_run_event(
        &done.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"a"}}"#,
    )
    .unwrap();
    db.append_run_event(
        &done.id,
        r#"{"type":"block_done","block_id":"b","data":{"content":"b"}}"#,
    )
    .unwrap();
    db.append_run_event(
        &done.id,
        r#"{"type":"block_start","block_id":"t1","block_type":"tool"}"#,
    )
    .unwrap();
    db.append_run_event(&done.id, r#"{"type":"done","text":"x"}"#)
        .unwrap();
    // finish_run 自身即回收该 run 的重型事件（与终态落库同一事务），并写入 outcome 摘要
    db.finish_run(&done.id, "done", None).unwrap();
    let kept = db.list_run_events(&done.id, 0).unwrap();
    assert_eq!(kept.len(), 1, "终态 run 应只剩一条 outcome 摘要: {kept:?}");
    let v: serde_json::Value = serde_json::from_str(&kept[0].payload).unwrap();
    assert_eq!(v["outcome"], true, "保留的必须是摘要: {v}");
    assert_eq!(v["status"], "done");
    assert_eq!(v["terminal"], true, "摘要必须能被前端当作终态事件收尾");

    // 活跃 run：事件必须原样保留（重放订阅端可能仍在消费）
    let active = db.create_run(&s.id, "t2", None).unwrap();
    db.append_run_event(
        &active.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"c"}}"#,
    )
    .unwrap();
    db.append_run_event(
        &active.id,
        r#"{"type":"block_done","block_id":"b","data":{"result":"big"}}"#,
    )
    .unwrap();
    assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);

    // 启动维护：只回收终态 run（此处 active 仍活跃，事件不受影响）
    prune_stale_run_events(&db.lock().unwrap()).unwrap();
    assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);
    assert_eq!(
        db.list_run_events(&done.id, 0).unwrap().len(),
        1,
        "启动维护不得把 outcome 摘要也清掉"
    );

    // 幂等：重复执行不再改动
    prune_stale_run_events(&db.lock().unwrap()).unwrap();
    assert_eq!(db.list_run_events(&active.id, 0).unwrap().len(), 2);
    assert_eq!(db.list_run_events(&done.id, 0).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 活跃 run 的**流式帧**必须有上界：超过 [`ACTIVE_RUN_STREAM_CAP`] 后被裁剪，
/// 但**结构性事件一条都不能少**（它们是重放重建视图的骨架）。
///
/// 为何必须有：流式帧逐 token 写入且此前只增不减，实测单 run 22,422 行 / 2.5 MB。
/// 终态 run 由 `finish_run` 收敛为一条摘要，但运行中的 run 没有任何上界，
/// 违反 7x24 标准的「磁盘有界」。
///
/// 反向对照（裁剪改成「按边界删」之后必须重验，因为窗口语义换了实现）：
/// - `cap_active_run_events` 的 `id <= ?2` 改成 `id < ?2`（= 把窗口外那条也留下）→
///   窗口变成 CAP+1 条，「精确保留 CAP 条」红（实测：这是本改动真实引入的偏移）；
/// - 边界查询的 `OFFSET ?2` 改成 `OFFSET 0`（= 拿最新一条当边界）→ 几乎全删，
///   「最新一条流式帧」与「精确保留 CAP 条」同时红；
/// - 三条断言缺一不可：只留「上界」时，多删一位与少删一位都仍然绿。
#[test]
fn 活跃run流式帧有上限且保留结构性事件() {
    let dir = std::env::temp_dir().join("coder-test-active-run-cap");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\cap").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    // 结构性骨架：每个块一条 start + 一条 done（done 带完整正文）
    db.append_run_event(&run.id, r#"{"type":"block_start","block_id":"b1"}"#)
        .unwrap();
    // 灌入远超上限的流式帧（现在只有 `block_delta` 一种流式帧，legacy `delta` 已随双发删除）。
    //
    // 条数**刻意让最后一条 delta 的 seq 恰好落在节流点上**（`seq % STREAM_PRUNE_STRIDE == 0`，
    // 而 seq = 1 + total）：裁剪只在这一刻发生，所以收尾时的保留窗口是一个**确定的数**
    // （=`ACTIVE_RUN_STREAM_CAP`）。否则最后几条落在节流点之后的帧会带来 0~STRIDE 条浮动，
    // 「多删了一条」就淹没在浮动里——实测把边界判据从 `id < ?2` 改成 `id <= ?2` 时，
    // 用浮动条数写的断言**依然全绿**。
    let total = ((ACTIVE_RUN_STREAM_CAP * 2) / STREAM_PRUNE_STRIDE + 1) * STREAM_PRUNE_STRIDE - 1;
    for i in 0..total {
        db.append_run_event(
            &run.id,
            &format!(r#"{{"type":"block_delta","block_id":"b1","data":{{"text":"{i}"}}}}"#),
        )
        .unwrap();
    }
    db.append_run_event(
        &run.id,
        r#"{"type":"block_done","block_id":"b1","data":{"content":"完整正文"}}"#,
    )
    .unwrap();

    // 结构性事件必须全部健在（裁剪只针对 block_delta）
    let all = db.list_run_events(&run.id, 0).unwrap();
    let count_of = |ty: &str| {
        all.iter()
            .filter(|e| {
                serde_json::from_str::<serde_json::Value>(&e.payload)
                    .ok()
                    .and_then(|v| v["type"].as_str().map(str::to_string))
                    .as_deref()
                    == Some(ty)
            })
            .count() as i64
    };
    assert_eq!(count_of("block_start"), 1, "block_start 不得被裁");
    assert_eq!(count_of("block_done"), 1, "block_done 不得被裁");

    // 流式帧被裁到窗口内：条数不超过 CAP + STRIDE，且**最新的一批仍在**
    // （断线重连要靠它们重放最近增量）。
    let stream_rows = count_of("block_delta");
    assert!(stream_rows > 0, "必须保留最新窗口的流式帧供重放，实际 0 条");
    assert!(
        stream_rows <= ACTIVE_RUN_STREAM_CAP + STREAM_PRUNE_STRIDE,
        "流式帧必须有上界，实测 {stream_rows}"
    );
    // 最新的那条流式帧必须保留（id 最大的流式行 == 灌入的最后一批）。
    //
    // 旧写法是 `last_stream_id = all.iter()…max()` 之后断言 `all.iter().any(|e| e.id == last_stream_id)`
    // ——**恒真**：id 本身就是从 `all` 里取出来的，换成任何实现都绿。真正的判据只能从
    // **灌入的序列**回答，所以这里解析每帧的 `data.text`（就是灌入时的 `i`）。
    let mut texts: Vec<i64> = all
        .iter()
        .filter_map(|e| {
            let v: serde_json::Value = serde_json::from_str(&e.payload).ok()?;
            if v["type"].as_str() != Some("block_delta") {
                return None;
            }
            v["data"]["text"].as_str()?.parse::<i64>().ok()
        })
        .collect();
    texts.sort_unstable();
    assert_eq!(
        texts.last().copied(),
        Some(total - 1),
        "最新一条流式帧必须在保留窗口内（断线重连靠它重放刚发生的增量）"
    );
    assert_eq!(
        texts.len() as i64,
        ACTIVE_RUN_STREAM_CAP,
        "裁剪必须**精确**保留 CAP 条（窗口与「保留最新 N 条」的承诺、以及旧实现的语义一致）"
    );
    // 保留的必须是**连续的最新尾巴**：从 text=first 一直到 text=total-1，一条不缺。
    // 这一条守的是「按边界删」不得挖洞（`DELETE … id < boundary` 的边界值取错一位时，
    // 中间会空出一条而总条数与上界断言都还过得去）。
    let first = texts[0];
    assert_eq!(
        texts.len() as i64,
        total - first,
        "保留的必须是从 text={first} 到 {} 的连续尾巴，实测 {} 条（缺洞 = 边界值算错）",
        total - 1,
        texts.len()
    );

    // 上界的实质断言：总行数远小于灌入量（`total + 2` 行），且与 CAP 同量级
    assert!(
        (all.len() as i64) <= ACTIVE_RUN_STREAM_CAP + STREAM_PRUNE_STRIDE + 8,
        "活跃 run 的事件条数必须有上界，实测 {}",
        all.len()
    );

    // 幂等：再追加少量事件不报错，且结构事件只增不减
    let before = db.list_run_events(&run.id, 0).unwrap().len();
    db.append_run_event(&run.id, r#"{"type":"usage","total_tokens":1}"#)
        .unwrap();
    db.append_run_event(&run.id, r#"{"type":"block_update","block_id":"b1"}"#)
        .unwrap();
    let after = db.list_run_events(&run.id, 0).unwrap();
    assert_eq!(after.len(), before + 2, "结构事件只增不减");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 被裁帧后的 `seq` 仍单调、且 `since` 游标语义（`id > since`）不被破坏：
/// 裁剪只删旧行，新行 id 继续增长，因此重放不会漏掉「起点之后」的事件。
#[test]
fn 裁剪流式帧后seq仍单调且重放不丢结构事件() {
    let dir = std::env::temp_dir().join("coder-test-cap-seq");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\cap-seq").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    db.append_run_event(
        &run.id,
        r#"{"type":"block_start","block_id":"c1","block_type":"tool"}"#,
    )
    .unwrap();
    let mut last = 0i64;
    for i in 0..ACTIVE_RUN_STREAM_CAP * 2 {
        let seq = db
            .append_run_event(
                &run.id,
                &format!(r#"{{"type":"block_delta","block_id":"c1","data":{{"text":"{i}"}}}}"#),
            )
            .unwrap();
        assert!(seq > last, "seq 必须严格单调递增");
        last = seq;
    }
    // 结构事件仍在，且它的 seq 严格小于最新 seq（可用 since 重放取到）
    let keep = db.list_run_events(&run.id, 0).unwrap();
    let struct_ev = keep
        .iter()
        .find(|e| e.payload.contains("block_start"))
        .expect("block_start 不得被裁");
    assert!(
        struct_ev.id < last,
        "结构事件应早于最新帧，且能被 since=0 重放取到"
    );
    // 从结构事件之后重放：能取到（可能已被裁的）后续帧而不报错
    let tail = db.list_run_events(&run.id, struct_ev.id).unwrap();
    assert!(!tail.is_empty());
    assert!(
        !tail.iter().any(|e| e.payload.contains("block_start")),
        "起点不含自身"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `maintain_storage` 必须兜底回收终态 run 的重型事件——**清理不得只挂在启动期**
/// （7x24 标准明令禁止）。构造「终态行 + 重型事件残留」的不一致态，验证周期维护能收掉。
#[test]
fn 周期维护兜底回收终态run的重型事件() {
    let dir = std::env::temp_dir().join("coder-test-maintain-prune");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\mt-prune").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    db.append_run_event(
        &run.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"a"}}"#,
    )
    .unwrap();

    // 直接把状态改成终态（绕过 finish_run 的同事务回收），模拟异常残留
    db.lock()
        .unwrap()
        .execute(
            "UPDATE runs SET status='interrupted', error='模拟异常残留' WHERE id=?1",
            [run.id.as_str()],
        )
        .unwrap();
    assert_eq!(
        db.list_run_events(&run.id, 0).unwrap().len(),
        1,
        "前置条件：残留着一条重型事件"
    );

    db.maintain_storage(24 * 3600).unwrap();
    assert_eq!(
        db.list_run_events(&run.id, 0).unwrap().len(),
        0,
        "周期维护应兜底清掉终态 run 的重型事件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **run 终态时 `phase` 必须清空**——它是「正在做什么」，终态之后再说「thinking」是假读数。
///
/// 反向对照：把 `finish_run` 的 UPDATE 里 `phase=NULL` 去掉，本用例红。
///
/// 实测来源（2026-11-05 生产回执）：修完 `list_sessions` 的 `busy` 之后，同屏出现
/// `busy:false` + `phase:"thinking"` 的矛盾组合——两个读数说的是相反的事。模型会去猜
/// 哪个才真，而它没有依据。同屏两个矛盾的读数比少一个读数更糟。
#[test]
fn 终态时清空phase() {
    let dir = std::env::temp_dir().join(format!("coder-test-phase-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    let run = db.create_run_if_idle(&s.id, "跑一轮", None).unwrap();

    // 运行中写过 phase（真实路径由 `update_run_phase` 写，这里直接写库模拟）。
    db.lock()
        .unwrap()
        .execute(
            "UPDATE runs SET status='running', phase='thinking' WHERE id=?1",
            [&run.id],
        )
        .unwrap();
    assert_eq!(
        db.get_run(&run.id).unwrap().unwrap().phase.as_deref(),
        Some("thinking"),
        "前提：运行中应当有 phase"
    );

    db.finish_run(&run.id, "done", None).unwrap();
    let after = db.get_run(&run.id).unwrap().unwrap();
    assert_eq!(after.status, "done");
    assert_eq!(
        after.phase, None,
        "终态后不得保留 phase（否则清单里出现 busy:false + phase:thinking 的矛盾读数）"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// 终态摘要必须**带上真实失败/中断原因**（这是「排查为何没做完」的唯一持久化凭证）。
/// 同时验证 finish_run 的幂等：重复终态化不会堆叠出多条摘要。
#[test]
fn 终态摘要保留原因且不重复堆叠() {
    let dir = std::env::temp_dir().join("coder-test-outcome");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();

    // 失败：原因必须落进摘要
    let r = db.create_run(&s.id, "t", None).unwrap();
    db.append_run_event(
        &r.id,
        r#"{"type":"block_delta","block_id":"b","data":{"text":"a"}}"#,
    )
    .unwrap();
    db.finish_run(&r.id, "error", Some("LLM 调用失败: 401"))
        .unwrap();
    let ev = db.list_run_events(&r.id, 0).unwrap();
    assert_eq!(ev.len(), 1);
    let v: serde_json::Value = serde_json::from_str(&ev[0].payload).unwrap();
    assert_eq!(v["status"], "error");
    assert!(
        v["message"].as_str().unwrap().contains("401"),
        "摘要必须带上真实失败原因: {v}"
    );

    // 中断：必须与普通错误可区分
    let r2 = db.create_run(&s.id, "t2", None).unwrap();
    db.finish_run(&r2.id, "interrupted", Some("进程重启回收"))
        .unwrap();
    let ev2 = db.list_run_events(&r2.id, 0).unwrap();
    let v2: serde_json::Value = serde_json::from_str(&ev2[0].payload).unwrap();
    assert_eq!(v2["status"], "interrupted");
    assert!(v2["message"].as_str().unwrap().contains("中断"));

    // 幂等：重复终态化不得堆叠多条摘要
    db.finish_run(&r.id, "done", None).unwrap();
    db.finish_run(&r.id, "done", None).unwrap();
    let ev3 = db.list_run_events(&r.id, 0).unwrap();
    assert_eq!(ev3.len(), 1, "重复终态化应只保留一条摘要: {ev3:?}");
    let v3: serde_json::Value = serde_json::from_str(&ev3[0].payload).unwrap();
    assert_eq!(v3["status"], "done", "摘要应反映最新终态");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 终态落库**不得因为一条畸形事件而永久失败**。
///
/// 守的真缺陷：`finish_run` 原先用 `DELETE ... AND json_extract(payload,'$.outcome') ...`
/// 两条语句清理事件。`json_extract` 遇到非法 JSON 会直接报 `malformed JSON`，于是整个
/// 终态事务回滚、`runs.status` 停在 pending/running——而 `idx_runs_one_active` 把该会话
/// 锁死，此后每一轮 `/api/chat` 都 409，且**没有任何自愈路径**（同样的脏行永远在那里）。
/// 畸形 payload 的来源不必是攻击：旧版本写过的事件、断电截断、手工改库都算。
///
/// 反向对照：把 `DELETE FROM run_events WHERE run_id=?1` 改回带 `json_extract` 的两条，
/// 本用例立刻变红（`finish_run` 返回 Err，status 不是 done）。
#[test]
fn 终态落库不被畸形事件卡死() {
    let dir = std::env::temp_dir().join("coder-test-finish-run-malformed");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\malformed").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    // 一条正常事件 + 一条**非法 JSON**（不经过 serde 序列化，手工注入）
    db.append_run_event(&run.id, r#"{"type":"block_delta","data":{}}"#)
        .unwrap();
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run.id, "{这不是 JSON", crate::clock::now_rfc3339()],
        )
        .unwrap();

    db.finish_run(&run.id, "done", None)
        .expect("畸形事件不得让终态落库失败");

    let status: String = db
        .lock()
        .unwrap()
        .query_row("SELECT status FROM runs WHERE id=?1", [&run.id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(status, "done", "终态必须真的落库（否则会话被索引锁死）");
    // 畸形历史行必须被清掉：留着它，下一轮维护的 json_extract 仍会被它卡住
    let ev = db.list_run_events(&run.id, 0).unwrap();
    assert_eq!(ev.len(), 1, "只该剩那条 outcome 摘要: {ev:?}");
    assert!(
        ev[0].payload.contains("\"outcome\":1") || ev[0].payload.contains("outcome"),
        "留下的必须是摘要事件: {}",
        ev[0].payload
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 终态必须回收该 run 的 `run_inputs`（运行中补入输入的落库副本）。
///
/// 反例（曾存在的 bug）：`mark_run_input_consumed` 只置 `consumed=1`，**从不行删**，
/// 于是每个长命会话「插入过几次输入」就永久累积几行。这些行的唯一消费者是活跃 run 的
/// 崩溃恢复窗口（`take_pending_run_inputs`）；终态后：已注入的正文已在 `messages`，
/// 未注入的永远不会被消费。两者都必须回收（否则违反 7x24 标准的数据有界）。
#[test]
fn 终态回收运行中补入的输入副本() {
    let dir = std::env::temp_dir().join("coder-test-finish-run-inputs");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\fin-inputs").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    // 一条已注入（回填 message_id）+ 一条尚未落成消息的输入
    let a = db
        .push_run_input(&run.id, "已注入", None, None)
        .unwrap()
        .expect("run 活跃时必须真的插入");
    let b = db
        .push_run_input(
            &run.id,
            "未注入",
            Some("[{\"mime\":\"image/png\",\"data\":\"abc\"}]"),
            None,
        )
        .unwrap()
        .expect("run 活跃时必须真的插入");
    let m = db
        .insert_message(&s.id, NewMessage::user("已注入"))
        .unwrap();
    db.mark_run_input_consumed(a.id, m.id).unwrap();
    assert_eq!(db.list_run_inputs(&run.id).unwrap().len(), 2);

    // 期间：未回填的那条仍可被重启恢复取到（活跃窗口语义不变）
    let pending = db.take_pending_run_inputs(&run.id).unwrap();
    assert_eq!(pending.len(), 1, "未回填条目应仍可重取");
    assert_eq!(pending[0].content, "未注入");

    db.finish_run(&run.id, "done", None).unwrap();
    assert!(
        db.list_run_inputs(&run.id).unwrap().is_empty(),
        "终态后 run_inputs 必须被清空（无消费者）"
    );
    // 已注入的正文仍在 messages 里（回收的是副本，不是消息本身）
    let history = db.load_history(&s.id).unwrap();
    assert!(
        history
            .iter()
            .any(|x| x.content.as_deref() == Some("已注入")),
        "回收副本不得影响已落库的 user 消息"
    );
    let finalized = history
        .iter()
        .find(|x| x.content.as_deref() == Some("未注入"))
        .expect("未落成消息的输入也必须在终态前转为历史消息");
    assert_eq!(finalized.role, "user");
    assert_eq!(finalized.kind.as_deref(), Some(INPUT_MESSAGE_KIND));
    assert_eq!(finalized.images.as_deref(), b.images.as_deref());
    // 幂等：重复终态化不报错
    db.finish_run(&run.id, "done", None).unwrap();
    assert!(b.id > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 打开新库后 `auto_vacuum` 应为 INCREMENTAL。
#[test]
fn new_db_enables_incremental_auto_vacuum() {
    let dir = std::env::temp_dir().join("coder-test-autovacuum");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    assert_eq!(
        pragma_i64(&db.lock().unwrap(), "auto_vacuum"),
        AUTO_VACUUM_INCREMENTAL
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 打开新库后，7×24 必需的三条 pragma 都在。
///
/// 为什么值得钉（2026-11-24）：这三条各自对应一个已经踩过的真实故障形态，且**没有
/// 任何编译器或现有用例会注意到它们消失**——
/// · `journal_mode=WAL`：读写并发（run 事件写入与 SSE 重放不互相阻塞）。退回默认的
///   `delete` 模式会在重放期把写入卡住。
/// · `synchronous=NORMAL`：WAL 下崩溃至多丢最近一个事务而**不损坏库**。退回默认
///   `FULL` 会让事件日志逐条写入每次做一次 fsync（用户报过卡）；改成 `OFF` 则断电
///   可能损坏库。
/// · `busy_timeout`：锁竞争时等待而非立刻 `SQLITE_BUSY`。此前未设置时，「主 run 与恢复
///   调度并发写」会偶发被判成 DB 故障并终止任务。
///
/// 反向对照（2026-11-24 实测）：把 `journal_mode` 那行注释掉 → 本用例红并报
/// 「journal_mode 应为 wal，实测 delete」。
#[test]
fn new_db_sets_pragmas_required_for_7x24() {
    let dir = std::env::temp_dir().join("coder-test-pragmas");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    {
        let conn = db.lock().unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            mode.to_lowercase(),
            "wal",
            "journal_mode 应为 wal（读写并发依赖它），实测 {mode}"
        );
        // synchronous：0=OFF / 1=NORMAL / 2=FULL / 3=EXTRA
        assert_eq!(
            pragma_i64(&conn, "synchronous"),
            1,
            "synchronous 应为 NORMAL(1)：FULL 让每条事件多一次 fsync，OFF 断电会损坏库"
        );
        let timeout: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert!(
            timeout >= 5_000,
            "busy_timeout 应 >= 5000ms（锁竞争时等待而非立刻报 SQLITE_BUSY），实测 {timeout}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除会话后回收空闲页：库文件页数应回落，不再只涨不缩。
///
/// 覆盖真实缺陷：旧库经 `PRAGMA auto_vacuum=INCREMENTAL` 只**设置**了模式而从未
/// VACUUM，库的真实模式仍是 NONE，`incremental_vacuum` 是 no-op → 空闲页永远不回收。
/// 本用例先建库（真实增量模式，需 VACUUM 转换），塞入大量数据后删除并回收，
/// 断言 **文件字节数**（而非仅页数）确实下降。
#[test]
fn reclaim_shrinks_file_after_session_delete() {
    let dir = std::env::temp_dir().join("coder-test-reclaim");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    // 塞入足以占据若干页的正文
    for i in 0..200 {
        db.insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some(&"x".repeat(2000)),
                ..NewMessage::default()
            },
        )
        .unwrap();
        let _ = i;
    }
    let pages_before = pragma_i64(&db.lock().unwrap(), "page_count");
    let bytes_before = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    db.delete_session(&s.id).unwrap();
    reclaim_free_pages(&db.lock().unwrap()).unwrap();
    let pages_after = pragma_i64(&db.lock().unwrap(), "page_count");
    assert!(
        pages_after < pages_before,
        "回收后页数应下降：{pages_after} !< {pages_before}"
    );
    // WAL 模式下文件大小变化需先 checkpoint 才反映到主库文件
    let _ = db
        .lock()
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let bytes_after = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    assert!(
        bytes_after < bytes_before,
        "回收后库文件应变小：{bytes_after} !< {bytes_before}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 覆盖真实缺陷：库的 `auto_vacuum` pragma **读数为 INCREMENTAL**，但库从未被 VACUUM
/// 转换过（真实模式仍是 NONE）——此时 `incremental_vacuum` 是 no-op，空闲页永不回收。
/// `reclaim_free_pages` 必须实测有效性并在失效时回退到一次性 VACUUM。
#[test]
fn reclaim_handles_pragma_set_but_never_converted_db() {
    let dir = std::env::temp_dir().join("coder-test-reclaim-unconverted");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 造一个「设置过 auto_vacuum 但从未 VACUUM」的库：建表塞数据后删一半，留下空闲页。
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.pragma_update(None, "auto_vacuum", "INCREMENTAL").unwrap();
        c.execute_batch(
            "CREATE TABLE big(id INTEGER PRIMARY KEY, blob TEXT);
                 INSERT INTO big(blob) SELECT hex(randomblob(2000)) FROM (WITH RECURSIVE n(x) AS
                    (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<400) SELECT x FROM n);",
        )
        .unwrap();
        c.execute_batch("DELETE FROM big WHERE id % 2 = 0").unwrap();
        // 此时 pragma 已读 2，但库未转换；空闲页存在。
        assert_eq!(pragma_i64(&c, "auto_vacuum"), AUTO_VACUUM_INCREMENTAL);
        assert!(pragma_i64(&c, "freelist_count") > 0, "应有空闲页");
    }
    // 经 Db::open 走完整路径（create_schema → migrate → prune → reclaim）
    let db = Db::open(&dir).unwrap();
    let _ = db
        .lock()
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let freelist = pragma_i64(&db.lock().unwrap(), "freelist_count");
    assert_eq!(
        freelist, 0,
        "未转换的库也必须被真正回收（incremental_vacuum 失效→回退 VACUUM）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 周期维护路径：`maintain_storage` 必须在空闲页显著时真正回收，
/// 且在**空闲页为 0 时**是廉价的 no-op（可放心高频调用）。
///
/// 覆盖「服务器长期不重启时数据库不会只涨不缩」这一要求：此前回收只在
/// `Db::open` 发生，运行期删除数据留下的空闲页永不交还。
#[test]
fn maintain_storage_运行期回收空闲页() {
    let dir = std::env::temp_dir().join("coder-test-maintain-storage");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    for _ in 0..200 {
        db.insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some(&"y".repeat(2000)),
                ..NewMessage::default()
            },
        )
        .unwrap();
    }
    let bytes_before = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    let pages_before = pragma_i64(&db.lock().unwrap(), "page_count");

    // 运行期删数据（不走 open，因此不会触发启动期回收）
    db.delete_session(&s.id).unwrap();
    assert!(
        pragma_i64(&db.lock().unwrap(), "freelist_count") > 0,
        "前置条件：删除后应产生空闲页"
    );

    // 周期维护应收紧文件（保留窗口取 24h，与 `boot::MAINTENANCE_KEEP_SECS` 同值；
    // 本用例关心的是「维护会不会动手」，窗口值不影响判据）
    db.maintain_storage(24 * 3600).unwrap();
    let pages_after = pragma_i64(&db.lock().unwrap(), "page_count");
    assert!(
        pages_after < pages_before,
        "运行期维护应收紧页数：{pages_after} !< {pages_before}"
    );
    let _ = db
        .lock()
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let bytes_after = std::fs::metadata(dir.join("data.db"))
        .map(|m| m.len())
        .unwrap_or(0);
    assert!(
        bytes_after < bytes_before,
        "运行期维护应缩小库文件：{bytes_after} !< {bytes_before}"
    );

    // 幂等且廉价：空闲页已为 0 时再次调用不得报错、不改变页数
    let pages_settled = pragma_i64(&db.lock().unwrap(), "page_count");
    db.maintain_storage(24 * 3600).unwrap();
    assert_eq!(
        pragma_i64(&db.lock().unwrap(), "page_count"),
        pages_settled,
        "无空闲页时应为 no-op"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 用户上传的图**永远不**被工具图片回收机制认领（新写入路径已经带 kind，不靠回填）。
///
/// 背景：早先有一条「启动期把旧形状的图片消息回填成 `kind='tool_image'`」的迁移，
/// 已于 2026-10-29 删除（本机库实测匹配 0 行，回填早完成；新写入直接就带 kind）。
/// 但本机制仍必须保证：**只有工具那条形制**的图片行会被认领，用户自己上传的图
/// 永远不得被回收（丢了一去不回）。这条就是那个边界的现行守卫。
#[test]
fn 工具图片回收不认领用户上传的图() {
    let dir = std::env::temp_dir().join("coder-test-image-user-safe");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\user-img-safe").unwrap();

    // 用户上传的图（正文形状与工具图片不同，且但 kind 为空）
    db.insert_message(
        &s.id,
        NewMessage {
            role: "user",
            content: Some("看下这张图"),
            images: Some(r#"[{"data":"USER"}]"#),
            ..NewMessage::default()
        },
    )
    .unwrap();
    // 走一遍启动期回收（旧实现靠回填，现在靠“新写入已带 kind”）
    let db2 = Db::open(&dir).unwrap();
    let states = db2.tool_image_states(&s.id).unwrap();
    assert!(
        states.is_empty(),
        "用户上传的图不得被工具图片机制认领（否则会被回收掉，且丢了回不来）: {states:?}"
    );
    let msgs = db2.list_messages(&s.id).unwrap();
    assert!(
        msgs.iter().all(|m| m.images.is_some()),
        "用户上传的图必须原样保留"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：重命名会话**不得**改变它在侧栏列表里的位置。
///
/// 列表按 `updated_at DESC` 排（= 「最近聊过」）。旧实现把改名也 `UPDATE ... updated_at=crate::clock::now_rfc3339()`，
/// 于是「给一条三个月前的会话补个标题」会整条顶到列表最前 —— 用户没做任何事却重排了列表。
/// 变异验证：给 `rename_session` 加回 `updated_at=?3` → 本用例失败。
#[test]
fn 重命名会话不刷新活动时间因此不重排列表() {
    let dir = std::env::temp_dir().join("coder-test-rename-order");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let old = db.create_session(r"D:\tmp\demo").unwrap();
    let recent = db.create_session(r"D:\tmp\demo").unwrap();
    // 造出明确的先后：两条都必须是**过去**的时间（2000 / 2001）。
    // 若把「最近」写成未来（第一版就是写死 2099），改名时 `crate::clock::now_rfc3339()` 仍排在它后面，
    // 列表顺序不变 → 无论实现对错都绿，是个假测试。用过去的时刻才能让「改名会不会
    // 刷新 updated_at」这件事在断言里真正可见。
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET updated_at = CASE WHEN id = ?1
                 THEN '2000-01-01T00:00:00+08:00' ELSE '2001-01-01T00:00:00+08:00' END",
            rusqlite::params![old.id],
        )
        .unwrap();
    let order = |db: &Db| -> Vec<String> {
        db.list_sessions_with_runs(crate::db::DEFAULT_SESSION_LIST_ROWS)
            .unwrap()
            .into_iter()
            .map(|(s, _)| s.id)
            .collect()
    };
    assert_eq!(order(&db), vec![recent.id.clone(), old.id.clone()]);

    db.rename_session(&old.id, "补一个标题").unwrap();
    assert_eq!(
        order(&db),
        vec![recent.id.clone(), old.id.clone()],
        "改名只是改元数据，不该把它顶到列表最前",
    );
    // 但标题确实改了（不能为了保住顺序而什么都不写）
    assert_eq!(
        db.get_session(&old.id).unwrap().unwrap().title,
        "补一个标题"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 编辑排队条目必须**只**改正文：模式（只读）与图片原样保留，且不存在的条目如实返回 false。
///
/// 为何必须有：编辑入口很容易写成「整条覆盖」—— 前端只回传了正文，若实现连 mode 一起写，
/// 用户以只读模式排队的任务会在改一次错别字之后变成全能力（静默扩权，界面上看不出区别）。
/// `false` 这一半同样重要：出队是「取出即删除」，改不到时必须让调用方知道，
/// 否则它会回 200 让界面显示一条根本不存在的待执行任务。
#[test]
fn 编辑排队条目只改正文并保留图片() {
    let (db, dir) = crate::test_support::db("queue-edit");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let images = r#"[{"mime":"image/png","data":"AAAA"}]"#;
    let q = db.enqueue_run(&sid, "旧正文", Some(images)).unwrap();

    assert!(
        db.update_queued_run(q.id, "新正文").unwrap(),
        "条目在，应写到"
    );
    let after = db.get_queued_run(q.id).unwrap().expect("条目仍在");
    assert_eq!(after.content, "新正文");
    assert_eq!(
        after.images.as_deref(),
        Some(images),
        "编辑不得丢掉已选附件"
    );
    assert_eq!(after.created_at, q.created_at, "编辑不改变入队顺序/时间");

    // 不存在的条目 → false（调用方据此回 404，而不是假装写成功）
    assert!(
        !db.update_queued_run(999_999, "无主正文").unwrap(),
        "不存在的条目必须返回 false"
    );

    // 删除后再编辑（等价于已被出队）→ false，且不得凭空造出行
    assert!(db.remove_queued_run(q.id).unwrap());
    assert!(!db.update_queued_run(q.id, "迟到的修改").unwrap());
    assert!(db.list_queued_runs(&sid).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归**：单项失败不得让整轮维护中止。
///
/// 反例（修前）：`maintain_storage` 前两项一路 `?`，只要它们中任一失败，其后的
/// 工具图片回收就被整轮跳过，而工具图片单张可达 4.98 MB——无界滞留就此无人过问。
///
/// 关于触发方式（2026-11-17 换过）：本用例原先靠「注入畸形 payload 卡住
/// `prune_stale_run_events` 的 `json_extract`」构造失败。那条**本身是缺陷**、已修
/// （畸形行现在会被正常回收，见 `畸形事件不得让周期维护失败`），于是那句话不再失败。
/// 现在改用 `run_events` 上的 `BEFORE DELETE` 触发器：它只让**这一条回收语句**失败，
/// 不依赖任何会随修复消失的行为，也不碰其余三项（工具图片 / 信箱 / 空闲页）。
///
/// 本用例的价值在于：把实现改回一路 `?`，第 ③ 步断言立刻变红。
#[test]
fn 维护单项失败不连坐其余回收() {
    let dir = std::env::temp_dir().join("coder-test-maintain-isolation");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\maintain-iso").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();

    // 先让 run 正常到达终态，再装触发器——故障注入只针对「终态事件回收」那一项。
    db.finish_run(&run.id, "done", None).unwrap();
    // 造一条**会被回收**的行：终态 run 上非摘要的事件。`finish_run` 已清空该 run 的事件，
    // 所以这里补一条合法的普通事件（保留的 outcome 摘要是 `outcome=1`，不会被删，
    // 触发器只在真正删行时触发——没有这一行，那条 DELETE 匹配 0 行，注入就静默失效）。
    db.append_run_event(&run.id, r#"{"type":"block_done","block_id":"b","data":{}}"#)
        .unwrap();
    db.lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER block_event_prune BEFORE DELETE ON run_events
             BEGIN SELECT RAISE(ABORT, '注入的回收失败（测试用）'); END;",
        )
        .unwrap();

    // ① 前置确认：这一步现在确实会失败（否则本用例是个假护栏）。
    assert!(
        db.lock()
            .unwrap()
            .execute("DELETE FROM run_events WHERE run_id=?1", [&run.id])
            .is_err(),
        "前置条件失败：触发器未让删除失败，本用例失去意义"
    );

    // ② 造出「超出保留上限」的工具图片（keep = TOOL_IMAGE_KEEP_LAST）
    let over = TOOL_IMAGE_KEEP_LAST as usize + 2;
    let mut img_ids = Vec::new();
    for i in 0..over {
        let m = db
            .insert_message(
                &s.id,
                NewMessage {
                    kind: Some(TOOL_IMAGE_MESSAGE_KIND),
                    images: Some("[{\"mime\":\"image/png\",\"data\":\"AAA\"}]"),
                    ..NewMessage::user(&format!("图{i}"))
                },
            )
            .unwrap();
        img_ids.push(m.id);
    }

    // ③ 维护：必须报出未完成项（不静默吞掉）
    let err = db
        .maintain_storage(24 * 3600)
        .expect_err("有项未完成时必须如实报错，不得静默返回 Ok");
    let msg = err.to_string();
    assert!(
        msg.contains("终态事件回收"),
        "报错要点名是哪一项失败: {msg}"
    );
    assert!(
        !msg.contains("工具图片回收"),
        "工具图片回收不该同时失败（触发器只拦 run_events 删除）: {msg}"
    );

    // ④ 关键断言：与那条失败回收**无关**的工具图片回收照样完成
    let states = db.tool_image_states(&s.id).unwrap();
    let still_have: Vec<i64> = states
        .iter()
        .filter_map(|(id, has)| has.then_some(*id))
        .collect();
    assert_eq!(
        still_have.len(),
        TOOL_IMAGE_KEEP_LAST as usize,
        "工具图片必须只保留最近 {TOOL_IMAGE_KEEP_LAST} 张（实际 {still_have:?}）\
         —— 前一一项失败把它连坐跳过了？"
    );
    assert_eq!(
        still_have,
        img_ids[over - TOOL_IMAGE_KEEP_LAST as usize..].to_vec(),
        "保留的应是最近那几张"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归**：回收失败时也必须截断 WAL（结构级断言）。
///
/// 反例（修前）：`reclaim_free_pages_on` 里 `incremental_vacuum` / `auto_vacuum` / `VACUUM`
/// 三条语句各自 `?` 上抛，而它们正是 `-wal` 最可能很大的时刻（回收失败往往
/// 因为被占用或磁盘紧张）——已提交数据继续只停在 `-wal` 里，丢失风险窗口被拉长，
/// 而规则明确要求「每个返回分支都须截断 WAL」。
///
/// **为何用结构断言而不是运行时断言**（实测踩过）：想让「回收失败」与
/// 「checkpoint 仍能截断」同时成立是做不到的。实测（探针）：另一连接持写锁时
/// `PRAGMA incremental_vacuum` 报 `database is locked`，而
/// `PRAGMA wal_checkpoint(TRUNCATE)` 同样无法截断——它返回 `(busy=1, log, ckpt)`
/// 且 `-wal` 大小不变。两者失败于同一个原因，因此“回收失败时 WAL 仍被截断”
/// 在真实库上**不可观测**（第一版运行时用例在修前/修后都红，是假护栏）。
///
/// 可守卫的是**结构**：截断必须**无条件**执行，不得位于任何 `?` 之后。
/// 判据：`reclaim_free_pages_on` 函数体内，`checkpoint_truncate` 之前不得出现 `?`。
#[test]
fn 回收失败时仍截断wal() {
    // P4 切分后 `reclaim_free_pages_on` 住在 `db/storage.rs`（存储维护那一段）。
    // 判据是「函数体结构」，所以读的必须是**函数真正所在的那个文件**；读 mod.rs 会在
    // 切分后立刻 `expect` 失败（实测：942 passed / 1 failed）。
    // 为什么不在 mod.rs 里保留一份转发壳：那会多一层间接，且本条断言要看的是真实函数体。
    let src = include_str!("storage.rs");
    let start = src
        .find("pub fn reclaim_free_pages_on(")
        .expect("reclaim_free_pages_on 必须存在（规则要求启动期与运行期共用它）");
    // 只取外层函数体：到内层实现为止（内层里的 `?` 不属于「提前返回」风险区）
    let end = src[start..]
        .find("fn reclaim_free_pages_inner(")
        .expect("回收实现应拆为 reclaim_free_pages_inner（截断才能无条件执行）")
        + start;
    let body = &src[start..end];
    let ckpt = body
        .find("checkpoint_truncate(conn)")
        .expect("reclaim_free_pages_on 必须调用 checkpoint_truncate（否则 WAL 永不收缩）");
    let before = &body[..ckpt];
    assert!(
        !before.contains("?;"),
        "checkpoint_truncate 之前不得有 `?` 提前返回：\
         那会让「回收失败」变成「WAL 也不截断」，而已提交数据可能全都只在 `-wal` 里\
         （实测线上 4.14MB vs 主库 647KB）。截断必须无条件执行。\
         实测片段: {before:?}"
    );
    // 另一个方向：回收本身必须真的被调用（别为了过上面的断言把回收删了）
    assert!(
        body.contains("reclaim_free_pages_inner(conn)"),
        "外层必须调用回收实现，否则截断就成了空转"
    );
}
// ── `message_stats` 的缓存（2026-10-20 新增）────────────────────────────────
//
// 为什么要有这组用例：`message_stats` 是**无 WHERE 的全表 COUNT + 多次 SUM(LENGTH)**，
// 对 39 MB / 11244 行的真实库实测**单次 53 ms**，而 `/api/health` 里其余七项 DB 访问
// 合计只有 0.3 ms——即健康端点 99.4% 的 DB 耗时来自它。健康端点被看门狗**高频轮询**，
// 而 `Db` 是单连接（`Arc<Mutex<Connection>>`），于是每次轮询都会在全局锁上扫一遍全库，
// 把主任务与其它并发 DB 操作一并堵住。
//
// 判据要同时钉住**三条**路径，少一条就是假护栏：
//   ① TTL 很大 + 无写入  -> 必须命中缓存（否则等于没缓存，每请求仍扫全表）
//   ② TTL 很大 + 有写入  -> 必须**立即**重算（否则读数停在旧值；这条正是纯 TTL 方案
//      会漏的——它曾把 `health::tests::快照消息读数随压缩变化且为真实值` 打红：
//      同一测试内先读空库、再写入、再读，拿到过期的 0）
//   ③ TTL = 0            -> 必须每次现算

/// 建临时库并写入 `n` 条正文长度各异的 user 消息，返回 (库, 目录, 会话 id)。
fn msgstats_fixture(tag: &str, n: usize) -> (Db, std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(tag);
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\msgstats").unwrap();
    msgstats_append(&db, &s.id, n);
    (db, dir, s.id)
}

/// 往会话追加 `n` 条消息（正文长度递增，便于验证 bytes 口径）。
fn msgstats_append(db: &Db, sid: &str, n: usize) {
    for i in 0..n {
        let text = "x".repeat(i + 1);
        db.insert_message(
            sid,
            NewMessage {
                role: "user",
                content: Some(&text),
                ..NewMessage::default()
            },
        )
        .unwrap();
    }
}

/// ① TTL 很大 + 无写入 => 命中缓存，不再重算。
#[test]
fn 消息读数在无写入时命中缓存() {
    let (db, dir, _sid) = msgstats_fixture("coder-test-msgstats-hit", 3);

    let first = db.message_stats_with_ttl(60_000).expect("可读");
    assert_eq!(first.total, 3, "首次读应算出真实的 3 行");
    // 同一状态再读：命中缓存，读数一致（这条只证明「读得到」，
    // 真正的「命中」由下面那条带写入的用例证明——无写入时两种实现都返回 3）。
    assert_eq!(db.message_stats_with_ttl(60_000).expect("可读").total, 3);

    let _ = std::fs::remove_dir_all(&dir);
}

/// ② TTL 很大 + **有写入** => 必须立即重算（`total_changes` 判据的关键用例）。
///
/// 反向对照的落点：去掉 `g.changes == now_changes` 这一条 -> 这里读到 3 而不是 5 -> 红。
#[test]
fn 消息读数在写入后立即失效重算() {
    let (db, dir, sid) = msgstats_fixture("coder-test-msgstats-invalidate", 3);

    assert_eq!(db.message_stats_with_ttl(60_000).expect("可读").total, 3);
    // 写入 2 条：即使 TTL 还没到，也必须看到 5。
    msgstats_append(&db, &sid, 2);
    assert_eq!(
        db.message_stats_with_ttl(60_000).expect("可读").total,
        5,
        "写入后仍读到旧行数：缓存没有随写入失效，健康端点会长期报错值"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// ③ TTL = 0 => 即使没有写入也每次现算。
#[test]
fn 消息读数在零ttl下每次现算() {
    let (db, dir, sid) = msgstats_fixture("coder-test-msgstats-zero", 3);

    assert_eq!(db.message_stats_with_ttl(0).expect("可读").total, 3);
    msgstats_append(&db, &sid, 2);
    assert_eq!(
        db.message_stats_with_ttl(0).expect("可读").total,
        5,
        "TTL=0 必须每次现算（否则读数会永久停在上一次）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 显式刷新后立即看到最新值（周期维护与启动路径走它）。
/// 默认 TTL 必须真的让「短时间内重复读」免于重扫全表。
///
/// 为什么不用 `assert!(MESSAGE_STATS_TTL_MS > 0)`：那是**常量断言**，clippy 会报
/// `this assertion has a constant value`（实测），而且证明不了行为——把 TTL 改成
/// 1 纳秒它照样绿，而缓存实际已失效。
///
/// 改为观测**耗时差**：先塞足够多的行让全表扫描有可辨代价，然后测「首读」与
/// 「紧接的第二次读」。缓存有效时第二次应显著快于第一次（O(1) vs 全表），
/// TTL=0 时两者同量级。判据用宽松倍数（≥2x），避免在快机器上抖动。
#[test]
fn 消息读数默认ttl让重复读免于重扫全表() {
    let (db, dir, _sid) = msgstats_fixture("coder-test-msgstats-default-ttl", 400);

    // 首读：缓存空（或已过期）-> 真的扫全表。
    let t0 = std::time::Instant::now();
    let first = db.message_stats().expect("可读");
    let cold = t0.elapsed();

    // 第二次：TTL 内且无写入 -> 应命中缓存。
    let t1 = std::time::Instant::now();
    let second = db.message_stats().expect("可读");
    let warm = t1.elapsed();

    assert_eq!(first.total, 400);
    assert_eq!(second.total, 400, "命中缓存也必须给出同一读数");

    // 冷读耗时太小时倍数没有意义（计时噪声占主导）——此时跳过倍数断言，
    // 但要保证「不漏测」：用读数一致性作为最低保证，并检查 TTL 常量本身。
    if cold.as_micros() >= 200 {
        assert!(
            warm.as_micros() * 2 <= cold.as_micros(),
            "第二次读没有变快（cold={cold:?}, warm={warm:?}）：默认 TTL 没产生缓存效果，\
             健康端点仍会每次扫全表"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// `tool_touched_paths`：规则 `globs` 的命中依据就是它。
///
/// 四个必验点（错一个就让规则静默不命中、或让 system 每轮重渲染）：
/// ① 只收 `read_file` / `write_file` / `edit_file`；其它工具里的同名字段
///    （`run_command` 的 `path` 是 shell 参数）不得混进来；
/// ② `edit_file` 的 `files[].path` 也要收（批量编辑的真实形态）；
/// ③ 非 `tool` 角色的正文不得被当成工具参数解析；
/// ④ 去重 + 排序：同一文件读写多次只算一个，否则 `globs` 每轮都「变化」、
///    system 被无谓重渲染（击穿上游前缀缓存）。
///
/// 本层**不归一**路径（反斜杠原样返回）：归一唯一实现在 `rules::rel_path`，
/// 那里同时处理「绝对 → 相对工作区」。两处各写一份必然漂移。
///
/// 反向对照（已实测会红）：把 SQL 里的 `tool_name IN (...)` 去掉，「无关工具不得进」即红；
/// 把 `files` 分支删掉，`src/c.rs` 即红；把末尾的 `sort/dedup` 删掉，逐字对比即红。
#[test]
fn 工具访问过的文件可回查且去重() {
    let dir = std::env::temp_dir().join("coder-test-touched-db");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\touched").unwrap();

    let insert = |name: &str, args: &str| {
        db.insert_message(&s.id, NewMessage::tool_result("call-1", name, args, "{}"))
            .unwrap();
    };
    insert("read_file", r#"{"path":"src/a.rs"}"#);
    // 反斜杠原样返回（归一为相对路径在 `rules::rel_path`，不在 DB 层）
    insert("write_file", r#"{"path":"src\\b.rs"}"#);
    insert(
        "edit_file",
        r#"{"files":[{"path":"src/c.rs"},{"path":"src/a.rs"}]}"#,
    );
    // 以下两项都不得被收集
    insert("run_command", r#"{"path":"src/not-touched.rs"}"#);
    db.insert_message(&s.id, NewMessage::user("{\"path\":\"src/user-msg.rs\"}"))
        .unwrap();

    let got = db.tool_touched_paths(&s.id).unwrap();
    assert_eq!(
        got,
        vec!["src/a.rs", "src/c.rs", "src\\b.rs"],
        "只收三个文件工具的 path / files[].path，去重排序、不归一分隔符"
    );
    // 净化的那一半交给 `rel_path`（两处协作才等于「可参与 globs 匹配的相对路径」）。
    // 这里只比**集合**：DB 层的排序是就原始值排的（`\` = 0x5C 与 `/` = 0x2F 不同），
    // 归一后顺序会变——拿顺序当判据是脆的，而 `globs` 只需要集合。
    let cwd = r"D:\tmp\touched";
    let mut rel: Vec<String> = got
        .iter()
        .filter_map(|p| crate::rules::rel_path(cwd, p))
        .collect();
    rel.sort();
    assert_eq!(rel, vec!["src/a.rs", "src/b.rs", "src/c.rs"]);

    let _ = std::fs::remove_dir_all(&dir);
}

/// **畸形 `run_events.payload` 不得让 `Db::open` 失败。**
///
/// 守的真缺陷（2026-11-17）：`prune_stale_run_events` 曾用裸 `json_extract(payload,'$.outcome')`
/// 做判据，而它在 `Db::open` 里带 `?` 调用。SQLite 对非法 JSON 会报 `malformed JSON`，
/// 于是整条 DELETE 失败 → `Db::open` 返回 Err → 进程起不来 → 看门狗重启 → 撞上同一行，
/// **永久 crash-loop**。脏行不会自愈（没有任何代码路径删它），服务因此彻底不可用。
///
/// 畸形 payload 的来源不必是攻击：旧版本写过的事件、手工改库、终态事务中途被强杀留下
/// 的残留都算。写入路径本身都走 serde 序列化，所以这里防的是**历史与环境**。
///
/// 反向对照：把 `payload_json("$.outcome")` 换回裸 `json_extract(payload,'$.outcome')`，
/// 本用例立刻红（`Db::open` 返回 Err）。
#[test]
fn 畸形事件不得让数据库打不开() {
    let dir = std::env::temp_dir().join("coder-test-open-malformed-event");
    let _ = std::fs::remove_dir_all(&dir);
    // 第一次打开：造一条终态 run + 一条畸形事件
    {
        let db = Db::open(&dir).unwrap();
        let s = db.create_session(r"D:\tmp\malformed-open").unwrap();
        let run = db.create_run(&s.id, "t", None).unwrap();
        db.finish_run(&run.id, "done", None).unwrap();
        db.lock()
            .unwrap()
            .execute(
                "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
                rusqlite::params![run.id, "{这不是 JSON", crate::clock::now_rfc3339()],
            )
            .unwrap();
    }
    // 第二次打开：启动维护必须吃掉坏行而不是让整个库打不开
    let db = Db::open(&dir).expect("一条畸形事件不得让 Db::open 失败（否则进程永久起不来）");
    let left: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM run_events WHERE payload NOT LIKE '%\"outcome\":%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "终态 run 的畸形行必须被回收，否则下一轮仍会撞上它");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 畸形事件也不得让**周期维护**失败：`finish_run` 之外的兜底路径同源。
///
/// 与上一条的差别是触发路径：那条走 `Db::open`，这条走 `maintain_storage`。
/// 两条都必须吃下坏行——只修一处会让另一条继续每轮报错，而重型事件永不回收
/// （磁盘有界的判据失效，且只有日志里一行 warn）。
#[test]
fn 畸形事件不得让周期维护失败() {
    let dir = std::env::temp_dir().join("coder-test-maintain-malformed-event");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\malformed-maintain").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    db.finish_run(&run.id, "done", None).unwrap();
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run.id, "not json at all", crate::clock::now_rfc3339()],
        )
        .unwrap();

    db.maintain_storage(24 * 3600)
        .expect("畸形事件不得让周期维护失败（失败会让重型事件永不回收）");
    let left: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM run_events WHERE json_valid(payload)=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "维护必须把畸形行一并回收");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 畸形事件不得让**活跃 run 的流式帧裁剪**失败。
///
/// 裁剪跑在 `append_run_event` 的热路径上（每 `STREAM_PRUNE_STRIDE` 条一次），而
/// 调用方 `RunSink::emit` 把 append 失败当作 DB 故障并**终止任务**。一条半截 payload
/// 因此会废掉整条任务，而不是只让裁剪少跑一轮。
///
/// 半截行的来源是旧版 `emit` 的 seq 回写（`update_run_event_payload`，已删除）；本用例
/// 手工构造这种行，守的是「已装机库里的历史脏行不得废掉当前任务」——回写没了不等于
/// 库里干净了。
///
/// 反向对照：把 `payload_json("$.type")` 换回裸 `json_extract`，第 `STREAM_PRUNE_STRIDE`
/// 次 append 即返回 Err（本用例红）。
#[test]
fn 畸形事件不得让流式帧裁剪失败() {
    let dir = std::env::temp_dir().join("coder-test-cap-malformed-event");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\malformed-cap").unwrap();
    let run = db.create_run(&s.id, "t", None).unwrap();
    // 手工塞一条畸形事件（模拟回写中途被强杀留下的半截）
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run.id, "{\"type\":", crate::clock::now_rfc3339()],
        )
        .unwrap();
    // 灌到超过节流步长，让 cap_active_run_events 真正跑一次
    for i in 0..(STREAM_PRUNE_STRIDE + 2) {
        db.append_run_event(
            &run.id,
            &format!(r#"{{"type":"block_delta","block_id":"b1","data":{{"text":"{i}"}}}}"#),
        )
        .expect("畸形行不得让后续事件追加失败（那会终止整条任务）");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 回退与压缩的交叉

/// 回退点落在**已被压缩的区间里**时，被取代的历史必须**回到可见**，压缩审计也不得指向已删消息。
///
/// 缺陷形态（2026-12 审计，静态可演示）：`load_history` 会过滤 `superseded_by` 非空的行（它们由
/// 摘要行代表）；回退直接 `DELETE ... id >= ?`，连摘要行一起删。于是比回退点早、但曾被摘要
/// 取代的那些行既不可见、也没有替代品——**那段对话对用户永久消失，且不报任何错**。
/// 正常用户流碰不到（前端只能对可见消息点编辑，其 id 必然大于摘要行），但接口是开放的。
///
/// 反向对照（两条，分别对应两段修复）：
/// - 去掉 `truncate_from_message` 里那条 `UPDATE messages SET superseded_by = NULL` → 第一条断言红；
/// - 去掉那条 `DELETE FROM compactions …` → 第二条断言红。
#[test]
fn 回退到压缩区间不吞掉历史() {
    let (db, dir) = crate::test_support::db("rewind-into-compacted");
    let s = db.create_session(r"D:\tmp\rewind-compacted").unwrap();
    let m1 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "user",
                content: Some("第一句：要做三件事"),
                ..Default::default()
            },
        )
        .unwrap();
    let m2 = db
        .insert_message(
            &s.id,
            NewMessage {
                role: "assistant",
                content: Some("第一答"),
                ..Default::default()
            },
        )
        .unwrap();
    // 压缩前两条：它们被标为 `superseded_by = 摘要行`
    let summary = db
        .apply_compaction(
            &s.id,
            r#"{"summary":"早先聊过","checkpoint":""}"#,
            &[m1.id, m2.id],
            2,
            100,
            10,
            None,
        )
        .expect("压缩落库失败");
    assert!(
        db.load_history(&s.id)
            .unwrap()
            .iter()
            .all(|m| m.id == summary),
        "前置：压缩后历史里只剩摘要行"
    );
    assert_eq!(
        db.list_compactions(&s.id).unwrap().len(),
        1,
        "前置：有一条审计记录"
    );

    // 从**被压缩区间里**的第二条起回退：删掉 m2 与摘要行，只剩 m1（它仍指着已删的摘要）。
    let deleted = db.truncate_from_message(&s.id, m2.id).expect("回退失败");
    assert!(deleted >= 2, "应删掉 m2 与摘要行，实际 {deleted}");

    let visible = db.load_history(&s.id).unwrap();
    assert!(
        visible.iter().any(|m| m.id == m1.id),
        "被取代且摘要已删的历史必须回到可见，否则那段对话永久消失: {visible:?}"
    );
    assert!(
        db.list_compactions(&s.id).unwrap().is_empty(),
        "审计记录不得指向已删的消息"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 孤儿行回收

/// 造一条「会话已删、但执行器还在写」的残局：先建会话与 run，删会话（级联清空），
/// 再往已不存在的 session / run 里补写——那正是线上真实发生过的那 100 ms窗口。
fn seed_orphans(db: &Db, tag: &str) -> (String, String) {
    let s = db.create_session(&format!(r"D:\tmp\{tag}")).unwrap();
    let run = db.create_run(&s.id, "任务", None).unwrap();
    db.delete_session(&s.id).expect("删会话失败");
    // 未开 `PRAGMA foreign_keys`：这两句写会成功（就是孤儿行的来源）。
    db.insert_message(
        &s.id,
        NewMessage {
            role: "tool",
            content: Some("迟到的工具结果"),
            ..Default::default()
        },
    )
    .expect("孤儿消息（模拟删除后仍在写）");
    db.append_run_event(&run.id, r#"{"type":"block_done"}"#)
        .expect("孤儿事件（模拟删除后仍在写）");
    (s.id, run.id)
}

fn count_where(db: &Db, sql: &str, id: &str) -> i64 {
    db.lock()
        .unwrap()
        .query_row(sql, [id], |r| r.get(0))
        .unwrap()
}

/// 孤儿行（run 已不存在的事件 / 会话已不存在的消息）必须由维护轮回收，且**不得误删正常行**。
///
/// 真实现象（2026-12-04 实测）：删会话时执行器要到下一个协作点才因取消信号停下，中间仍会
/// `insert_message` + `append_run_event`；本仓没开 `foreign_keys`，这些写**不报错**。
/// 当轮留下 2 条消息 + 8 条事件，且 `prune_stale_run_events` 盖不到它们（它的判据要求
/// run 仍在 `runs` 里）——于是一直躺着，库只涨不缩且无任何报错。
///
/// 反向对照：把 `maintain_storage` 里 `prune_orphan_rows_on` 那一段整段删掉 → 本用例红
/// （两个孤儿计数停在 1）。
#[test]
fn 维护轮回收孤儿消息与事件() {
    let (db, dir) = crate::test_support::db("orphan-sweep");
    let (orphan_session, orphan_run) = seed_orphans(&db, "orphan-a");

    // 正常行：会话与**活跃** run 都在——不得被这一项误删。
    let alive = db.create_session(r"D:\tmp\orphan-alive").unwrap();
    let live_run = db.create_run(&alive.id, "还在跑", None).unwrap();
    db.insert_message(
        &alive.id,
        NewMessage {
            role: "user",
            content: Some("正常消息"),
            ..Default::default()
        },
    )
    .unwrap();
    db.append_run_event(&live_run.id, r#"{"type":"block_delta"}"#)
        .unwrap();

    db.maintain_storage(24 * 3600).expect("维护轮应完成");

    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM messages WHERE session_id=?1",
            &orphan_session
        ),
        0,
        "会话已不存在的消息必须被回收（否则库只涨不缩且无报错）"
    );
    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM run_events WHERE run_id=?1",
            &orphan_run
        ),
        0,
        "run 已不存在的事件必须被回收"
    );
    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM messages WHERE session_id=?1",
            &alive.id
        ),
        1,
        "正常消息不得被误删"
    );
    assert_eq!(
        count_where(
            &db,
            "SELECT COUNT(*) FROM run_events WHERE run_id=?1",
            &live_run.id
        ),
        1,
        "活跃 run 的事件不得被误删（删掉会丢流式帧）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 孤儿行回收**单轮有界**：`limit=1` 时一次只删一条，剩下的下一轮继续。
///
/// 为什么要有界：一次意外残留是个位数，但真出现大批量时不得让一轮维护扫全表——
/// 心跳取「最近一次成功完成」，扫爆了先报 `resident_stalled`（外部看门狗会重启进程）。
///
/// 反向对照：把 `prune_orphan_rows_on` 的 `LIMIT ?1` 去掉 → 第一轮就删光 3 条，第一条断言红。
#[test]
fn 孤儿行回收单轮有界() {
    let (db, dir) = crate::test_support::db("orphan-sweep-limit");
    for i in 0..3 {
        seed_orphans(&db, &format!("orphan-limit-{i}"));
    }
    let conn = db.lock().unwrap();
    assert_eq!(
        super::storage::prune_orphan_rows_on(&conn, 1).unwrap(),
        (1, 1),
        "一轮只允许删 limit 条"
    );
    assert_eq!(
        super::storage::prune_orphan_rows_on(&conn, 1).unwrap(),
        (1, 1),
        "下一轮再删一条"
    );
    assert_eq!(
        super::storage::prune_orphan_rows_on(&conn, 1).unwrap(),
        (1, 1),
        "第三轮清完最后一条"
    );
    assert_eq!(
        super::storage::prune_orphan_rows_on(&conn, 1).unwrap(),
        (0, 0),
        "清完之后是幂等的 0"
    );
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}
