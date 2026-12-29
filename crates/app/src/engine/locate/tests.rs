//! `locate_code` 的服务端校验器单测（`validate_hits` —— 纯函数，不碰库/模型）。
//!
//! 守的失败模式：**小模型会编行号**。它抄来的 `start/end/anchor` 只要与服务端真实文件对不上，
//! 就必须被丢掉并计入 `rejected`——否则主模型会照着假坐标去 `read_file`，白跑一轮。

use super::*;

fn tmp_dir(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "coder-locate-{name}-{}-{}",
        std::process::id(),
        std::thread::current()
            .name()
            .unwrap_or("t")
            .replace("::", "-")
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn 校验器_接受真实命中并拒绝编造的行号与锚文() {
    let dir = tmp_dir("validate");
    std::fs::write(
        dir.join("a.rs"),
        "line one\nfn target() {\n    body();\n}\n",
    )
    .unwrap();

    let root = json!({
        "summary": "ok",
        "hits": [
            // ① 合法：2..4，anchor 是区间里的真实行
            {"path": "a.rs", "start": 2, "end": 4, "symbol": "target", "why": "定义", "anchor": "fn target() {"},
            // ② 行号越界
            {"path": "a.rs", "start": 2, "end": 99, "anchor": "fn target() {"},
            // ③ 文件不存在
            {"path": "nope.rs", "start": 1, "end": 1, "anchor": "x"},
            // ④ anchor 不在区间里（编的）
            {"path": "a.rs", "start": 1, "end": 1, "anchor": "fn target() {"},
            // ⑤ 路径上跳（范围外）
            {"path": "../a.rs", "start": 2, "end": 2, "anchor": "fn target() {"},
            // ⑥ 没给 anchor
            {"path": "a.rs", "start": 2, "end": 2}
        ]
    });
    let (hits, rejected) = validate_hits(dir.to_str().unwrap(), &root, 5);
    assert_eq!(hits.len(), 1, "只有第一条是真实的: {hits:?}");
    assert_eq!(rejected, 5, "其余五条全被丢");
    assert_eq!(hits[0]["symbol"], "target");
    assert_eq!(hits[0]["path"], "a.rs");
    // 反向对照：把 anchor 校验去掉，第 ④ 条也会通过（hits.len()==2）→ 本断言红。

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 校验器_可选symbol对不上就置空不丢条_且同文件重叠区间合并() {
    let dir = tmp_dir("merge");
    std::fs::write(dir.join("b.rs"), "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n").unwrap();

    let root = json!({
        "hits": [
            {"path": "b.rs", "start": 2, "end": 3, "symbol": "不存在的名字", "why": "甲", "anchor": "b"},
            {"path": "b.rs", "start": 3, "end": 6, "why": "乙", "anchor": "c"}
        ]
    });
    let (hits, rejected) = validate_hits(dir.to_str().unwrap(), &root, 5);
    assert_eq!(rejected, 0);
    assert_eq!(hits.len(), 1, "两个重叠区间合并成一条: {hits:?}");
    assert_eq!(hits[0]["start"], 2);
    assert_eq!(hits[0]["end"], 6, "合并取并集");
    assert!(
        hits[0]["symbol"].is_null(),
        "对不上的 symbol 置 null 而不是丢条"
    );

    // limit 截断：合并后超限只留前 limit 条
    let (hits, _) = validate_hits(dir.to_str().unwrap(), &root, 1);
    assert_eq!(hits.len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 从文本里抠json_容忍围栏与前后噪音() {
    let v = extract_json("```json\n{\"summary\":\"s\",\"hits\":[]}\n```");
    assert_eq!(v.unwrap()["summary"], "s");
    let v = extract_json("前头有字 {\"summary\":\"s\",\"hits\":[]} 后头有字");
    assert_eq!(v.unwrap()["summary"], "s");
    assert!(extract_json("完全不是 JSON").is_none());
}

/// 定位子会话**最小化**：工具集只剩四件、system 不走六段模板；主会话不受影响。
///
/// 守的失败模式（v1 实测）：子会话继承了主会话那 ~33 K token 的六段指令系统与整套工具
/// schema，首轮 input_tokens 33.4 K——「最小 agent」名不副实。
///
/// 另守「各段之和 = system 字符数」在最小 system 上同样成立：`minimal_system` 曾只统计
/// `role` + `env` 两段正文、漏掉中间那两个 `\n`，读数比全文少 2（反向对照已实测红）。
#[tokio::test]
async fn 定位子会话_工具集裁为最小集且system不走六段模板() {
    let _pin = crate::test_support::pin_data_dir("locate-min");
    let (state, dir) = crate::test_support::state("locate-minimal");
    let cwd = dir.to_str().unwrap().to_string();
    let normal = state.db.create_session(&cwd).unwrap();
    let (defs, _s, _c) =
        crate::engine::agent::build_tool_defs(&state, &cwd, Some(&normal.id)).await;
    assert!(
        defs.iter().any(|d| d.name == "write_file"),
        "主会话仍应有写工具（不受最小集影响）"
    );

    let child = state
        .db
        .create_subagent_session(&normal.id, &cwd, "locate render_for_prompt")
        .unwrap();
    assert!(is_locate_session(&state.db, &child.id), "title 前缀认人");
    let (defs, _s, _c) = crate::engine::agent::build_tool_defs(&state, &cwd, Some(&child.id)).await;
    let mut names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    names.sort_unstable();
    let mut want = CHILD_TOOLS.to_vec();
    want.sort_unstable();
    assert_eq!(names, want, "定位子会话只该拿到最小工具集");

    let (sys, ctx, stats) =
        crate::engine::agent::build_system_prompt(&cwd, &state, Some(&child.id), None, &[]).await;
    assert!(sys.contains(MINIMAL_SYSTEM), "最小 system 必须在最前");
    assert!(sys.chars().count() < 2000, "应远小于主会话的 ~70K 字符");
    assert!(!sys.contains("<base>"), "不走六段模板");
    assert!(ctx.is_empty());
    // 体积读数的不变量对定位子会话同样成立：各段之和必须等于 system 的字符数。
    // 反向对照：把 `minimal_system` 里 env 那两个分隔符字符去掉 → 这里差 2 红。
    assert_eq!(
        stats.iter().map(|s| s.chars).sum::<usize>(),
        sys.chars().count(),
        "定位子会话的各段之和必须等于 system 字符数（{stats:?}）"
    );
    // `build_system_text`（轮边界规则变化重渲染 / 模型热切换的整份重渲染兜底）必须同判据，
    // 否则一次 rules_changed 就会把最小 system 换回 70 K 六段模板。
    let text = crate::engine::agent::build_system_text(
        &state.db,
        &state,
        &cwd,
        Some(&child.id),
        None,
        &[],
    )
    .await;
    assert_eq!(
        text, sys,
        "build_system_text 与 build_system_prompt 的最小 system 同源"
    );

    let (full, _, _) =
        crate::engine::agent::build_system_prompt(&cwd, &state, Some(&normal.id), None, &[]).await;
    assert!(
        full.chars().count() > sys.chars().count(),
        "主会话仍是全量 system"
    );
}
