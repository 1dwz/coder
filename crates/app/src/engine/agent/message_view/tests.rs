//! 呈现意图的判据：工具展示器键（唯一剩下的意图）。
//!
//! 过程叙述折叠与结论回声的用例随后端判据一起删除（2026-11 删 summary 后两者
//! 都不再生效）。这里只剩一条真正会静默失效的行为：工具名必须经与执行期相同的
//! 归一化，否则前端查不到展示器、渲染成一张「未知工具」的裸卡。

use super::*;

/// 一条消息行的最小构造（只有被测判据读的字段有值）。
fn msg(id: i64, role: &str, content: &str) -> Message {
    Message {
        id,
        session_id: "s".into(),
        role: role.into(),
        content: (!content.is_empty()).then(|| content.to_string()),
        tool_calls: None,
        tool_call_id: None,
        tool_name: None,
        tool_args: None,
        tool_result: None,
        prompt_tokens: None,
        completion_tokens: None,
        total_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        superseded_by: None,
        compacted_at: None,
        surface_seq: None,
        images: None,
        kind: None,
        reasoning: None,
        goal_id: None,
        goal_revision: None,
        goal_turn_id: None,
        created_at: "2026-11-22T00:00:00Z".into(),
    }
}

fn tool(id: i64, name: &str) -> Message {
    let mut m = msg(id, "tool", "");
    m.tool_name = Some(name.into());
    m.tool_call_id = Some(format!("c{id}"));
    m.tool_result = Some(r#"{"ok":true,"output":"x"}"#.into());
    m
}

fn view(v: &[Option<RenderIntent>], i: usize) -> Option<&str> {
    v[i].as_ref().and_then(|r| r.view.as_deref())
}

#[test]
fn 工具名经归一化后作为展示器键() {
    let ms = vec![
        msg(1, "user", "开始"),
        tool(2, "read_file"),
        tool(3, "Read-File"),
        tool(4, "mcp__github__search"),
        msg(5, "assistant", "完了"),
    ];
    let v = intents(&ms);
    assert_eq!(view(&v, 1), Some("read_file"));
    assert_eq!(view(&v, 2), Some("read_file"), "容错名必须归一到同一张卡");
    assert_eq!(
        view(&v, 3),
        Some("mcp__github__search"),
        "外部工具名原样保留"
    );
    assert!(v[0].is_none() && v[4].is_none(), "非工具行没有意图");
}

#[test]
fn 成功收尾不再产生任何折叠或回声意图() {
    // 反向对照：删 summary 与折叠/回声判据后，收尾前后交给模型的正文一律是正文。
    let mut fin = tool(2, "finish_task");
    fin.tool_result = Some(
        r#"{"ok":true,"finished":true,"v":4,"status":"done","blocks":[{"t":"md","v":"结论"}]}"#
            .into(),
    );
    let ms = vec![
        msg(1, "user", "开始"),
        msg(3, "assistant", "我这就去改"),
        fin,
        msg(4, "assistant", "收尾之后又说了一句"),
    ];
    let v = intents(&ms);
    assert_eq!(
        view(&v, 2),
        Some("finish_task"),
        "收尾工具行仍要声明展示器键"
    );
    for i in [0usize, 1, 3] {
        assert!(
            v[i].is_none(),
            "第 {i} 行不该再有 render 意图（折叠/回声已删除）"
        );
    }
}

#[test]
fn 意图与入参等长且同序() {
    let ms = vec![
        msg(1, "user", "a"),
        tool(2, "shell"),
        msg(3, "assistant", "b"),
        msg(4, "system", ""),
    ];
    let v = intents(&ms);
    assert_eq!(v.len(), ms.len());
    for (i, slot) in v.iter().enumerate() {
        if slot.is_some() {
            assert_eq!(ms[i].role, "tool", "只有工具行能有意图");
        }
    }
}
