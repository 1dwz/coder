//! db 测试分片：上下文压缩落库语义：取代、乱序区间、二次压缩、检查点位置。
//!
//! 原 db/tests.rs 按关心点切出的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具跟着用它的用例走。super::super 就是 db（super 是 db::tests 的 mod.rs）。
use super::super::*;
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
