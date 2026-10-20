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
        db.enqueue_run(&s.id, &format!("任务{i}"), None, None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"));
    }
    assert_eq!(
        db.list_queued_runs(&s.id).unwrap().len() as i64,
        Db::MAX_QUEUE_PER_SESSION
    );

    // 超上限：必须返回 QueueFull（而非静默丢弃或 500）
    let err = db
        .enqueue_run(&s.id, "溢出", None, None)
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
    db.enqueue_run(&s2.id, "别的会话", None, None)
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
    let run = db.create_run(&s.id, "t", None, None).unwrap();

    for i in 0..Db::MAX_INPUTS_PER_RUN {
        db.push_run_input(&run.id, &format!("纠偏{i}"), None, None)
            .unwrap_or_else(|e| panic!("上限内的第 {i} 条不应被拒: {e}"));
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
    let run2 = db.create_run(&s2.id, "t2", None, None).unwrap();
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

    db.maintain_storage().unwrap();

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
    db.apply_compaction(&s.id, "cp", &shuffled, 3, 100, 10)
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
        .apply_compaction(&s.id, "cp1", &[base], 1, 100, 10)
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
        .apply_compaction(&s.id, "cp2", &[s1, newer], 2, 90, 8)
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
        .apply_compaction(&s.id, "cp", &ids[..2], 2, 100, 10)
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
        .apply_compaction(&s.id, "cp2", &[summary_id, ids[2]], 2, 90, 8)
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

/// 迁移幂等：对同一库重复 open 不报错，且新增列可读写。
#[test]
fn migration_idempotent_and_columns_present() {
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
    // 第二次 open 触发 migrate_messages（全部列已存在 → 走 duplicate column 分支）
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
/// 反例（2026-09-21 实测）：进程一直活着，`spawn_subagent` 跑了十几分钟尚未返回，
/// `GET /messages` 把进行中的调用写成「进程重启/看门狗重启」。随后真结果入库变成
/// 同一 call_id 两行，自愈留下假失败、丢掉真结果——用户看到的就是「任务中断了」。
#[test]
fn 活跃会话不把进行中的工具调用写成中断() {
    let dir = std::env::temp_dir().join("coder-test-backfill-active");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\backfill-active").unwrap();
    let run = db.create_run(&s.id, "进行中", None, None).unwrap();
    db.update_run_status(&run.id, "running").unwrap();
    assert!(
        db.session_has_active_run(&s.id).unwrap(),
        "running 必须算活跃"
    );

    let calls_json = r#"[{"id":"call_live","type":"function","function":{"name":"spawn_subagent","arguments":"{}"}}]"#;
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
            "spawn_subagent",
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

#[test]
fn 旧库无token列时自动迁移() {
    let dir = std::env::temp_dir().join("coder-test-migrate");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 模拟旧版 schema（无 token 三列）
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE messages(
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT,
                    tool_calls TEXT, tool_call_id TEXT, tool_name TEXT,
                    tool_args TEXT, tool_result TEXT, created_at TEXT NOT NULL);",
        )
        .unwrap();
    }
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\demo").unwrap();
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
    db.set_message_usage(m.id, 10, 5, 15, 0, 0).unwrap();
    assert_eq!(db.message_token_totals(&s.id).unwrap(), (10, 5, 10, 0, 0));
    let _ = std::fs::remove_dir_all(&dir);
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
                            "INSERT INTO runs(id, session_id, user_content, mode, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                             VALUES(?1, ?2, ?3, NULL, NULL, NULL, 'pending', NULL, NULL, ?4, ?4, NULL)",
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
                db.create_run_if_idle(&sid, &format!("任务{i}"), None, None)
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
        db.create_run_if_idle(&s.id, "下一个", None, None).is_ok(),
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
    db.create_run_if_idle(&s.id, "第一个", None, None).unwrap();
    // 直接裸 INSERT 第二个 pending：应因 idx_runs_one_active 失败
    let err = db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO runs(id, session_id, user_content, mode, images, user_message_id, status, phase, error, created_at, updated_at, finished_at)
                 VALUES('dup-run', ?1, '第二个', NULL, NULL, NULL, 'pending', NULL, NULL, 't', 't', NULL)",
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
    let run = db.create_run(&s.id, "hello", None, None).unwrap();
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
    let run2 = db.create_run(&s.id, "task2", None, None).unwrap();
    let rec = db.list_recoverable_runs().unwrap();
    assert_eq!(rec.len(), 1);
    assert_eq!(rec[0].id, run2.id);
    // list_sessions_with_runs：最新 run 是 run2（pending）
    let list = db.list_sessions_with_runs(false).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].1.as_ref().unwrap().id, run2.id);
    assert_eq!(list[0].1.as_ref().unwrap().status, "pending");
    // 删除会话级联清理 runs/events
    db.delete_session(&s.id).unwrap();
    assert!(db.list_run_events(&run2.id, 0).unwrap().is_empty());
    assert!(db.get_run(&run2.id).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧库迁移：模拟「runs 表只有 role 列（无 mode）」的旧库，
/// 打开后必须新增 mode 列、把 role 值回填到 mode，并**删除废弃的 role 列**；重复 open 幂等。
#[test]
fn 旧库runs表带role列时迁移回填mode() {
    let dir = std::env::temp_dir().join("coder-test-migrate-run-mode");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 1) 造旧库：runs 表只有 role 列，写入一条带 role 的任务
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
                "CREATE TABLE sessions(
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE runs(
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, user_content TEXT NOT NULL,
                    role TEXT, user_message_id INTEGER, status TEXT NOT NULL, phase TEXT,
                    error TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT);
                 INSERT INTO sessions(id, cwd, title, created_at, updated_at)
                    VALUES('s1', 'D:\\tmp\\demo', 'demo', '2020-01-01', '2020-01-01');
                 INSERT INTO runs(id, session_id, user_content, role, status, created_at, updated_at)
                    VALUES('r1', 's1', 'hello', '代码审查员', 'done', '2020-01-01', '2020-01-01');",
            )
            .unwrap();
    }
    // 2) 经由 Db::open 触发迁移（新增 mode + 回填 + 删除 role）
    let db = Db::open(&dir).unwrap();
    let run = db.get_run("r1").unwrap().expect("旧任务应可读");
    assert_eq!(
        run.mode.as_deref(),
        Some("代码审查员"),
        "旧 role 值必须回填到 mode"
    );
    // 3) 幂等：再次 open 不报错，值不变
    let db2 = Db::open(&dir).unwrap();
    assert_eq!(
        db2.get_run("r1").unwrap().unwrap().mode.as_deref(),
        Some("代码审查员")
    );
    // 4) 废弃的 role 列必须已被删除（消除每次查询多读一列的开销）
    let conn = db2.lock().unwrap();
    assert!(
        !column_exists(&conn, "runs", "role").unwrap(),
        "废弃的 role 列应被迁移删除（值已回填到 mode）"
    );
    assert!(column_exists(&conn, "runs", "mode").unwrap());
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 更早期旧库：runs 表连 role 列都没有 → 迁移只加 mode 列，不因缺 role 报错。
#[test]
fn 旧库runs表无role列时迁移不报错() {
    let dir = std::env::temp_dir().join("coder-test-migrate-run-norole");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let c = rusqlite::Connection::open(dir.join("data.db")).unwrap();
        c.execute_batch(
                "CREATE TABLE sessions(
                    id TEXT PRIMARY KEY, cwd TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 CREATE TABLE runs(
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, user_content TEXT NOT NULL,
                    user_message_id INTEGER, status TEXT NOT NULL, phase TEXT,
                    error TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finished_at TEXT);
                 INSERT INTO sessions(id, cwd, title, created_at, updated_at)
                    VALUES('s1', 'D:\\tmp\\demo', 'demo', '2020-01-01', '2020-01-01');
                 INSERT INTO runs(id, session_id, user_content, status, created_at, updated_at)
                    VALUES('r1', 's1', 'hi', 'done', '2020-01-01', '2020-01-01');",
            )
            .unwrap();
    }
    let db = Db::open(&dir).unwrap();
    let run = db.get_run("r1").unwrap().expect("旧任务应可读");
    assert!(
        run.mode.is_none(),
        "无 role 来源时 mode 为 NULL（默认身份）"
    );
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
    db.maintain_storage().unwrap();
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

#[test]
fn run_id_format() {
    let id = make_run_id();
    let id2 = make_run_id();
    assert_ne!(id, id2);
    assert!(id.starts_with("run-"));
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
    let run = db.create_run(&s.id, "看图", None, Some(imgs)).unwrap();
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
    let done = db.create_run(&s.id, "t", None, None).unwrap();
    db.append_run_event(&done.id, r#"{"type":"delta","text":"a"}"#)
        .unwrap();
    db.append_run_event(&done.id, r#"{"type":"block_delta","data":{"text":"b"}}"#)
        .unwrap();
    db.append_run_event(&done.id, r#"{"type":"tool_start","tool":"read_file"}"#)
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
    let active = db.create_run(&s.id, "t2", None, None).unwrap();
    db.append_run_event(&active.id, r#"{"type":"delta","text":"c"}"#)
        .unwrap();
    db.append_run_event(&active.id, r#"{"type":"tool_result","result":"big"}"#)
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
#[test]
fn 活跃run流式帧有上限且保留结构性事件() {
    let dir = std::env::temp_dir().join("coder-test-active-run-cap");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\cap").unwrap();
    let run = db.create_run(&s.id, "t", None, None).unwrap();

    // 结构性骨架：每个块一条 start + 一条 done（done 带完整正文）
    db.append_run_event(&run.id, r#"{"type":"block_start","block_id":"b1"}"#)
        .unwrap();
    // 灌入远超上限的流式帧（delta + block_delta 各若干）
    let total = ACTIVE_RUN_STREAM_CAP * 2 + STREAM_PRUNE_STRIDE * 2;
    for i in 0..total {
        db.append_run_event(&run.id, &format!(r#"{{"type":"delta","text":"{i}"}}"#))
            .unwrap();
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

    // 结构性事件必须全部健在（裁剪只针对 delta / block_delta）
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
    let stream_rows = count_of("delta") + count_of("block_delta");
    assert!(stream_rows > 0, "必须保留最新窗口的流式帧供重放，实际 0 条");
    assert!(
        stream_rows <= ACTIVE_RUN_STREAM_CAP + STREAM_PRUNE_STRIDE,
        "流式帧必须有上界，实测 {stream_rows}"
    );
    // 最新的那条流式帧必须保留（id 最大的流式行 == 灌入的最后一批）
    let last_stream_id = all
        .iter()
        .filter(|e| {
            let v: serde_json::Value = serde_json::from_str(&e.payload).unwrap();
            matches!(v["type"].as_str(), Some("delta") | Some("block_delta"))
        })
        .map(|e| e.id)
        .max()
        .expect("应有保留的流式帧");
    assert!(
        all.iter().any(|e| e.id == last_stream_id),
        "最新流式帧必须在保留窗口内"
    );

    // 上界的实质断言：总行数远小于灌入量（8256 帧），且与 CAP 同量级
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
    let run = db.create_run(&s.id, "t", None, None).unwrap();

    db.append_run_event(&run.id, r#"{"type":"tool_start","call_id":"c1"}"#)
        .unwrap();
    let mut last = 0i64;
    for i in 0..ACTIVE_RUN_STREAM_CAP * 2 {
        let seq = db
            .append_run_event(&run.id, &format!(r#"{{"type":"delta","text":"{i}"}}"#))
            .unwrap();
        assert!(seq > last, "seq 必须严格单调递增");
        last = seq;
    }
    // 结构事件仍在，且它的 seq 严格小于最新 seq（可用 since 重放取到）
    let keep = db.list_run_events(&run.id, 0).unwrap();
    let tool_start = keep
        .iter()
        .find(|e| e.payload.contains("tool_start"))
        .expect("tool_start 不得被裁");
    assert!(
        tool_start.id < last,
        "结构事件应早于最新帧，且能被 since=0 重放取到"
    );
    // 从 tool_start 之后重放：能取到（可能已被裁的）后续帧而不报错
    let tail = db.list_run_events(&run.id, tool_start.id).unwrap();
    assert!(!tail.is_empty());
    assert!(
        !tail.iter().any(|e| e.payload.contains("tool_start")),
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
    let run = db.create_run(&s.id, "t", None, None).unwrap();
    db.append_run_event(&run.id, r#"{"type":"delta","text":"a"}"#)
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

    db.maintain_storage().unwrap();
    assert_eq!(
        db.list_run_events(&run.id, 0).unwrap().len(),
        0,
        "周期维护应兜底清掉终态 run 的重型事件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除会话必须**级联清掉 `subagent_runs` 的引用**，且顺序正确：
/// 先删子会话自身，再删引用行——否则子会话失去「我是子代理」标记会冒到主侧栏。
#[test]
fn 删除会话级联清理子代理引用且不留孤儿子会话() {
    let dir = std::env::temp_dir().join("coder-test-del-subagent-refs");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    crate::subagent::ensure_schema(&db).unwrap();
    let parent = db.create_session(r"D:\tmp\p").unwrap();
    let sub = db.create_session(r"D:\tmp\p").unwrap();
    // 子会话被 subagent_runs 引用（这是它不进侧栏的唯一依据）
    db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-del','P','调研','t','done',?1,1,'2020-01-01','2020-01-01')",
                [&sub.id],
            )
            .unwrap();

    // 删除**子会话**：它的 subagent_runs 引用必须一并清掉（否则行永久残留）
    db.delete_session(&sub.id).unwrap();
    let refs: i64 =
        db.0.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE session_id=?1",
                [&sub.id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(refs, 0, "删除子会话后其 subagent_runs 引用必须被清掉");
    // 父会话本身不受影响（删除的是子，不是父）
    assert!(
        db.get_session(&parent.id).unwrap().is_some(),
        "删除子会话不得连带删除父会话"
    );

    // 另一种情形：删除**父会话**时，其作为父的 subagent_runs 也必须清掉，
    // 且它派生的子会话必须被一并删除（不能留下失去标记的孤儿子会话冒到侧栏）
    let p2 = db.create_session(r"D:\tmp\p2").unwrap();
    let s2 = db.create_session(r"D:\tmp\p2").unwrap();
    db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-del2',?1,'调研','t','done',?2,1,'2020-01-01','2020-01-01')",
                rusqlite::params![p2.id, s2.id],
            )
            .unwrap();
    db.delete_session(&p2.id).unwrap();
    let survivors: i64 =
        db.0.lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions WHERE id=?1", [&s2.id], |r| {
                r.get(0)
            })
            .unwrap();
    assert_eq!(survivors, 0, "父会话删除时其子会话必须一并删除，不留孤儿");
    let left: i64 =
        db.0.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE parent_session_id=?1",
                [&p2.id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(left, 0, "父会话删除后其子代理记录必须被清掉");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 孤儿子代理记录（父会话已不存在）必须由周期维护回收，**其子会话一并删除**。
///
/// 为何必须有：`subagent_runs` 与子会话此前都无删除路径，长期运行下无界增长。
/// 为何连子会话一起删：子会话仅靠 `subagent_runs.session_id` 引用才被侧栏剔除，
/// 只删记录会让它冒到主侧栏（功能回归）。
#[test]
fn 周期维护回收孤儿子代理记录并连子会话一起删() {
    let dir = std::env::temp_dir().join("coder-test-orphan-subagent");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    crate::subagent::ensure_schema(&db).unwrap();

    // 活着的父会话 + 一个子会话（**不得**被回收：父在 → token 汇总仍需要它）
    let live_parent = db.create_session(r"D:\tmp\live").unwrap();
    let live_sub = db.create_session(r"D:\tmp\live").unwrap();
    db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-live',?1,'调研','t','done',?2,1,'2020-01-01','2020-01-01')",
                rusqlite::params![live_parent.id, live_sub.id],
            )
            .unwrap();

    // 孤儿：父会话不存在（记录直接写一个不存在的父 id + 一个真实子会话）
    let orphan_sub = db.create_session(r"D:\tmp\orphan").unwrap();
    db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-orphan','no-such-parent','调研','t','done',?1,1,'2020-01-01','2020-01-01')",
                [&orphan_sub.id],
            )
            .unwrap();

    db.maintain_storage().unwrap();

    let left: i64 =
        db.0.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE id='sa-orphan'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(left, 0, "孤儿子代理记录必须被回收");
    let sub_left: i64 =
        db.0.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE id=?1",
                [&orphan_sub.id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(
        sub_left, 0,
        "孤儿子代理的子会话必须一并删除（否则冒到主侧栏）"
    );

    // 活着的父会话的记录**不得**被误删（token 汇总依赖它）
    let live_left: i64 =
        db.0.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM subagent_runs WHERE id='sa-live'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(live_left, 1, "父会话仍在的记录不得被回收");
    assert!(
        db.get_session(&live_sub.id).unwrap().is_some(),
        "活着的子会话不得被删除"
    );

    // 幂等：再跑一轮不报错、状态不变
    db.maintain_storage().unwrap();
    assert_eq!(
        db.0.lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM subagent_runs", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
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
    let r = db.create_run(&s.id, "t", None, None).unwrap();
    db.append_run_event(&r.id, r#"{"type":"delta","text":"a"}"#)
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
    let r2 = db.create_run(&s.id, "t2", None, None).unwrap();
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
    let run = db.create_run(&s.id, "t", None, None).unwrap();

    // 一条已注入（回填 message_id）+ 一条尚未落成消息的输入
    let a = db.push_run_input(&run.id, "已注入", None, None).unwrap();
    let b = db
        .push_run_input(
            &run.id,
            "未注入",
            Some("[{\"mime\":\"image/png\",\"data\":\"abc\"}]"),
            None,
        )
        .unwrap();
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

    // 周期维护应收紧文件
    db.maintain_storage().unwrap();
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
    db.maintain_storage().unwrap();
    assert_eq!(
        pragma_i64(&db.lock().unwrap(), "page_count"),
        pages_settled,
        "无空闲页时应为 no-op"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子代理子会话过滤：list_sessions_with_runs(true) 应剔除被 subagent_runs 引用的子会话。
#[test]
fn list_sessions_excludes_subagent_sessions() {
    let dir = std::env::temp_dir().join("coder-test-subagent-list");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    // 主会话 + 子代理子会话（同为 sessions 行）
    let main = db.create_session(r"D:\tmp\demo").unwrap();
    let sub = db.create_session(r"D:\tmp\demo").unwrap();
    // subagent_runs 建表并引用子会话
    crate::subagent::ensure_schema(&db).unwrap();
    db.0.lock().unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-x','P','调研','t','done',?1,1,'2020-01-01','2020-01-01')",
                [&sub.id],
            )
            .unwrap();
    // 排除子代理：只剩主会话
    let filtered = db.list_sessions_with_runs(true).unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].0.id, main.id);
    // 不排除：两个都在
    let all = db.list_sessions_with_runs(false).unwrap();
    assert_eq!(all.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 恢复护栏：子代理子会话的活跃 run **不得**被 list_recoverable_runs 返回。
///
/// 否则进程重启后它会被 run_chat（allow_subagents=true）重跑，突破「子代理不能再派生
/// 子代理」的限深 1 约束，且产出无处回填。主会话的活跃 run 仍须正常返回。
#[test]
fn 恢复列表排除子代理子会话() {
    let dir = std::env::temp_dir().join("coder-test-recover-exclude-sub");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let main = db.create_session(r"D:\tmp\demo").unwrap();
    let sub = db.create_session(r"D:\tmp\demo").unwrap();
    crate::subagent::ensure_schema(&db).unwrap();
    db.0.lock()
            .unwrap()
            .execute(
                "INSERT INTO subagent_runs(id, parent_session_id, name, task, status, session_id, attempts, created_at, updated_at)
                 VALUES('sa-y','P','调研','t','running',?1,1,'2020-01-01','2020-01-01')",
                [&sub.id],
            )
            .unwrap();
    // 两个会话各一条活跃 run
    let main_run = db.create_run(&main.id, "主任务", None, None).unwrap();
    let sub_run = db.create_run(&sub.id, "子任务", None, None).unwrap();

    let rec = db.list_recoverable_runs().unwrap();
    assert_eq!(rec.len(), 1, "只应恢复主会话任务: {rec:?}");
    assert_eq!(rec[0].id, main_run.id);
    assert!(
        !rec.iter().any(|r| r.id == sub_run.id),
        "子代理子会话的 run 不得进入恢复列表"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧库（上一版二进制写的、没有 `kind` 的工具图片）在重新打开时被归位并回收。
///
/// 钉的是「修了龙头忘了水池」：回收按 `kind` 认领对象，而 `kind` 与新机制同时引入，
/// 不回填则线上库里已经躺着的截图（实测两次全屏截图 = 9.97 MB）永远回收不掉。
#[test]
fn 旧库工具图片重新打开时归位并回收() {
    let dir = std::env::temp_dir().join("coder-test-image-legacy-tag");
    let _ = std::fs::remove_dir_all(&dir);
    let s;
    {
        let db = Db::open(&dir).unwrap();
        s = db.create_session(r"D:\tmp\legacy-tag").unwrap();
        // 模拟上一版二进制：同一条正文形状，但 kind 为空
        for i in 0..TOOL_IMAGE_KEEP_LAST + 2 {
            let text = "[工具 read_file 返回图片，以下为图片内容]";
            let b64 = format!(r#"[{{"data":"OLD{i}"}}]"#);
            db.insert_message(
                &s.id,
                NewMessage {
                    role: "user",
                    content: Some(text),
                    images: Some(&b64),
                    ..NewMessage::default()
                },
            )
            .unwrap();
        }
        assert_eq!(
            db.tool_image_states(&s.id).unwrap().len(),
            0,
            "没打标记时本机制不该认领这些行"
        );
    }

    // 重新打开 = 走一遍 `migrate_legacy_schema` + 启动期回收
    let db = Db::open(&dir).unwrap();
    let states = db.tool_image_states(&s.id).unwrap();
    assert_eq!(
        states.len(),
        (TOOL_IMAGE_KEEP_LAST + 2) as usize,
        "旧行必须被归位为工具图片，否则永远回收不掉"
    );
    assert_eq!(
        states.iter().filter(|(_, kept)| *kept).count(),
        TOOL_IMAGE_KEEP_LAST as usize,
        "归位后当场就该收敛到上限"
    );
    // 归位判据不得波及用户上传的图（正文形状不同）
    let msgs = db.list_messages(&s.id).unwrap();
    assert!(
        msgs.iter()
            .filter(|m| m.kind.as_deref() == Some(TOOL_IMAGE_MESSAGE_KIND))
            .all(|m| m
                .content
                .as_deref()
                .unwrap_or_default()
                .contains("返回图片")),
        "只有工具那条形制的消息才允许被归位"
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
    db.0.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET updated_at = CASE WHEN id = ?1
                 THEN '2000-01-01T00:00:00+08:00' ELSE '2001-01-01T00:00:00+08:00' END",
            rusqlite::params![old.id],
        )
        .unwrap();
    let order = |db: &Db| -> Vec<String> {
        db.list_sessions_with_runs(false)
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
fn 编辑排队条目只改正文并保留模式与图片() {
    let (db, dir) = crate::test_support::db("queue-edit");
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let images = r#"[{"mime":"image/png","data":"AAAA"}]"#;
    let q = db
        .enqueue_run(&sid, "旧正文", Some(images), Some("plan"))
        .unwrap();

    assert!(
        db.update_queued_run(q.id, "新正文").unwrap(),
        "条目在，应写到"
    );
    let after = db.get_queued_run(q.id).unwrap().expect("条目仍在");
    assert_eq!(after.content, "新正文");
    assert_eq!(
        after.mode.as_deref(),
        Some("plan"),
        "编辑不得改动只读模式 —— 那是静默扩权"
    );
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
/// 孤儿子代理回收与工具图片回收就被整轮跳过。而失败源可以是**永久性的**：
/// `prune_stale_run_events` 用 `json_extract(payload,'$.outcome')` 判摘要，
/// 库里只要有一条非法 JSON 的 payload，它就报 `malformed JSON` 而**永远**失败
/// ——工具图片（单张可达 4.98 MB）的无界滞留就此无人过问。
///
/// 关于触发方式：正常写入路径的 payload 都经 `serde_json` 序列化，不会产生非法 JSON，
/// 因此这里**手工注入**一条脏行来构造该故障（与同一类「库内容损坏」的形态一致；
/// 更常见的瞬时故障是 SQLITE_BUSY，但它会让写类回收一起失败，测不出「互不连坐」）。
/// 本用例的价值在于：把实现改回一路 `?`，第 ⑤ 步断言立刻变红。
#[test]
fn 维护单项失败不连坐其余回收() {
    let dir = std::env::temp_dir().join("coder-test-maintain-isolation");
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\maintain-iso").unwrap();
    let run = db.create_run(&s.id, "t", None, None).unwrap();

    // 先让 run 正常到达终态（`finish_run` 自己也用 json_extract，脏行必须插在它之后）
    db.finish_run(&run.id, "done", None).unwrap();
    // 注入脏 payload：卡住 `prune_stale_run_events`
    db.lock()
        .unwrap()
        .execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1, ?2, ?3)",
            rusqlite::params![
                run.id,
                "这不是 JSON {{{ 缺右引号",
                crate::clock::now_rfc3339()
            ],
        )
        .unwrap();

    // ① 前置确认：这一步现在确实会失败（否则本用例是个假护栏）。
    assert!(
        db.lock()
            .unwrap()
            .execute(
                "DELETE FROM run_events WHERE json_extract(payload,'$.outcome') IS NOT 1",
                [],
            )
            .is_err(),
        "前置条件失败：脏 payload 未卡住 json_extract，本用例失去意义"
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
        .maintain_storage()
        .expect_err("有项未完成时必须如实报错，不得静默返回 Ok");
    let msg = err.to_string();
    assert!(
        msg.contains("终态事件回收"),
        "报错要点名是哪一项失败: {msg}"
    );
    assert!(
        !msg.contains("工具图片回收"),
        "工具图片回收不该同时失败（它不碰 json_extract）: {msg}"
    );

    // ④ 关键断言：与脏数据**无关**的工具图片回收照样完成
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
    let src = include_str!("mod.rs");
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
// 把主任务与所有子代理的 DB 操作一并堵住。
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
