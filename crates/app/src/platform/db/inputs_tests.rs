//! **运行中补入输入**（`run_inputs`）的护栏：它的每一次消失都必须有正当理由。
//!
//! 关心点只有一条：**用户在中途敲进去的那句话，最终只会以两种方式消失**——
//! ① 已落成 `messages` 行（人看得见）；② `finish_run` 在终态把未落成的条目先转成
//! `messages` 再回收副本。除此之外任何一条删除语句都是数据丢失。
//!
//! 为什么单独成文件：`db/tests.rs` 已超过 `.coder/rules/测试准入与淘汰.md`
//! 的切分阈值（单文件 > 40 条用例），新护栏不再往里堆。

use super::*;

/// **落消息与回填关联必须一次成立**。
///
/// 反例（修前，2026-12 复核）：`inject_pending_inputs` 分两步——`insert_message` 落消息，
/// 再 `mark_run_input_consumed` 回填 `message_id`。两步之间崩溃留下
/// `consumed=1 且 message_id IS NULL` 的行；而重启恢复的判据正是 `message_id IS NULL`，
/// 于是它被重放一次（用户看到重复气泡）。当时为了消掉重复，恢复路径先删掉
/// `message_id IS NULL` 的行——**那条删除同时命中从没被取过的行**，用户中途敲的纠偏
/// 因此整行消失：不在 `messages`、不在 `run_inputs`、无日志。
///
/// 判据两条方向都要成立（少一条就是假护栏）：
/// - 走 [`Db::insert_message_confirming_input`] 的行，消息与关联**同一次调用都在**，
///   且不再被 `take_pending_run_inputs` 重放（否则重启会重复注入）；
/// - 没走它的行（只写 `run_inputs`、消息还没落）**必须仍被重放**——这是「还没落成消息」
///   的正解，收紧过头会变成新的丢输入路径。
///
/// 反向对照（实测两条，都跑过）：
/// - 删掉事务里的回填 UPDATE → 本用例第一条红（`message_id` 停在 `None`）；
/// - 把 `take_pending_run_inputs` 的判据收紧成只认 `consumed=0` → 第二条红。
///
/// **原子性本身在行为上不可观测**：把注入路径改回「先插消息、再单独回填」两步，
/// 得到的库状态与本用例断言的一模一样（实测本用例仍绿）。那道回归由结构断言
/// [`恢复路径不得删除尚未落成消息的补入输入`] 把守（实测改回两步即红），
/// 不在这里假装能测。
#[test]
fn 补入插入与回填必须同时成立() {
    let dir = std::env::temp_dir().join(format!("coder-test-input-atomic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\input-atomic").unwrap();
    let run = db.create_run(&s.id, "hi", None).unwrap();

    // ① 已落成消息的那条
    let a = db
        .push_run_input(&run.id, "中途纠偏", None, Some("input"))
        .unwrap()
        .expect("run 活跃时必须真的插入");
    assert!(a.message_id.is_none(), "刚入队时还没有关联消息");
    let m = db
        .insert_message_confirming_input(
            &s.id,
            NewMessage {
                kind: Some("input"),
                ..NewMessage::user("中途纠偏")
            },
            a.id,
        )
        .unwrap();

    let rows = db.list_run_inputs(&run.id).unwrap();
    let row = rows.iter().find(|r| r.id == a.id).expect("条目必须还在");
    assert_eq!(
        row.message_id,
        Some(m.id),
        "同一次调用必须把 input ↔ message 关联回填好（分两步就会留下重放窗口）"
    );
    assert!(row.consumed, "回填与消费标记必须一起置位");
    assert!(
        db.take_pending_run_inputs(&run.id).unwrap().is_empty(),
        "已落成消息的输入不得再被重放，否则重启后对话里会重复一条"
    );

    // ② 还没落成消息的那条：必须仍可被恢复路径取到（收紧过头的反向对照）
    let b = db
        .push_run_input(&run.id, "还没注入", None, None)
        .unwrap()
        .expect("run 活跃时必须真的插入");
    let pending = db.take_pending_run_inputs(&run.id).unwrap();
    assert_eq!(pending.len(), 1, "未落成消息的输入必须仍可重放");
    assert_eq!(pending[0].id, b.id);
    assert_eq!(pending[0].content, "还没注入");

    let _ = std::fs::remove_dir_all(&dir);
}

/// **恢复路径不得删除尚未落成消息的补入输入**（结构级断言）。
///
/// 这条守的正是上面那段历史：删除动作在 `run_dispatch`（重启恢复）里，删掉的是
/// 「用户刚敲、还没轮到注入」的行，而它的后果只能在下一次重启时通过「模型无视了我中途
/// 说的话」被人察觉——没有日志、没有错误事件、库里也不留痕。
///
/// 现在正确的形态是**结构上不留删除口**：
/// - `db/inputs.rs` 里不得出现 `DELETE FROM run_inputs`（表的删除只允许在
///   `finish_run` 的「先转消息再回收」事务里，见 `db/runs.rs`）；
/// - 恢复路径（`agent/mod.rs` 的 `run_dispatch`）不得再调用任何「丢弃未确认输入」的函数；
/// - 注入路径（`agent/context_assembly.rs`）不得再走两步写法（`mark_run_input_consumed`），
///   只能走事务化的 `insert_message_confirming_input`。
///
/// 反向对照：在 `inputs.rs` 里加回 `DELETE FROM run_inputs`、或把注入改回两步 → 红。
#[test]
fn 恢复路径不得删除尚未落成消息的补入输入() {
    let inputs_src = include_str!("inputs.rs");
    assert!(
        !inputs_src.contains("DELETE FROM run_inputs"),
        "`db/inputs.rs` 不得删除 `run_inputs` 的行：那里存的是用户中途敲进去、还没轮到注入的正文，\n\
         删掉它既不在 messages、也不在任何日志里（`finish_run` 才是唯一该回收它的地方，\n\
         而它先把条目转成 messages 再删）。"
    );

    let agent_src = include_str!("../../engine/agent/mod.rs");
    assert!(
        !agent_src.contains("discard_unconfirmed_run_inputs"),
        "重启恢复路径不得丢弃「未确认」的补入输入——那个判据（`message_id IS NULL`）无法\n\
         区分「已插消息但没回填」与「用户刚敲、还没轮到注入」。现在两者由事务区分，\n\
         恢复只需 `take_pending_run_inputs` 重放。"
    );

    let ctx_src = include_str!("../../engine/agent/context_assembly.rs");
    assert!(
        ctx_src.contains("insert_message_confirming_input"),
        "注入路径必须走事务化的 `insert_message_confirming_input`，否则崩溃窗口会留下\n\
         `consumed=1 且 message_id IS NULL` 的行。"
    );
    assert!(
        !ctx_src.contains("mark_run_input_consumed("),
        "注入路径不得再分两步先插消息再回填：那正是重放判据失去唯一含义的起点。"
    );
}

/// **任务收尾之后插入的输入，不得变成一条永远没人读的幽灵行**。
///
/// 失败模式（2026-12 复核）：`RunManager::request_input` 是「先看内存 entry 在不在 →
/// 再落库」两段式。两步之间模型可能刚好收尾，而 `finish_run` 会在终态事务里整批删掉
/// 本 run 的 `run_inputs`。插入若发生在那个事务**之后**，这一行就永远没人处理：
/// run 已终态，`take_pending_run_inputs` 再也不会为它跑；`prune_orphan_rows_on`
/// 只管 `messages` / `run_events`，不看 `run_inputs`。而界面上已经显示「已插入」，
/// 用户以为模型读到了，实际那句话既不在历史里也不会再进模型上下文。
///
/// 修法是把「run 仍活跃」写进 INSERT 自己（`INSERT … SELECT … WHERE EXISTS`）：
/// 终态之后提交的插入影响 0 行，调用方据此回「任务已结束」。
///
/// 反向对照：把 `inputs.rs` 里的 `WHERE EXISTS(SELECT 1 FROM runs …)` 删掉（改回
/// 无条件的 `VALUES`），本用例第一条红（插入成功，库里多出一条无主行）。
#[test]
fn 终态之后插入的输入不得留下永久幽灵行() {
    let dir = std::env::temp_dir().join(format!("coder-test-input-ghost-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).unwrap();
    let s = db.create_session(r"D:\tmp\input-ghost").unwrap();
    let run = db.create_run(&s.id, "hi", None).unwrap();

    // 收尾（真实终态：`finish_run` 会在同一事务里删掉本 run 的 run_inputs）
    db.finish_run(&run.id, "done", None).unwrap();

    let got = db
        .push_run_input(&run.id, "任务已经结束了", None, None)
        .expect("这一步不该报错——它应当被夹成「没人接」（None）");
    assert!(
        got.is_none(),
        "run 已终态时必须不插入（否则那一行永远没人消费，也不会有任何回收）"
    );
    assert!(
        db.list_run_inputs(&run.id).unwrap().is_empty(),
        "库里不得留下幽灵行"
    );

    // 反向（假阳性的另一半）：活跃 run 仍然必须能插——否则上面的修法把正常路径也掐断了。
    let run2 = db.create_run(&s.id, "hi2", None).unwrap();
    let ok = db
        .push_run_input(&run2.id, "这一条应当真的插入", None, None)
        .unwrap();
    assert!(ok.is_some(), "活跃 run 的插入不得被误拒");

    let _ = std::fs::remove_dir_all(&dir);
}
