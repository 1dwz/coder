//! 呈现意图的判据（逐条对应原先 `frontend/src/features/thread/cut.test.ts` 里
//! 「过程叙述折叠」「结论回声」两组用例——判据搬到服务端，看守也必须跟着搬）。
//!
//! 这些用例的价值不在覆盖率，而在每一条都对应一次真实误判：放宽会误标几十行、
//! 收紧会一条都折不到、把推理轮算进来会产生一列空行。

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
        created_at: "2026-11-22T00:00:00Z".into(),
    }
}

fn assistant(id: i64, content: &str) -> Message {
    msg(id, "assistant", content)
}

fn user(id: i64, content: &str) -> Message {
    msg(id, "user", content)
}

/// 一次成功收尾的工具结果行。
fn finish_ok(id: i64, summary: &str) -> Message {
    let mut m = msg(id, "tool", "");
    m.tool_name = Some(crate::finish::TOOL_NAME.into());
    m.tool_call_id = Some(format!("c{id}"));
    m.tool_result =
        Some(serde_json::json!({"ok": true, "finished": true, "summary": summary}).to_string());
    m
}

/// 一次**失败**的收尾（`ok:false`）：它渲染成普通工具行，没有卡片承载那段文字。
fn finish_fail(id: i64, summary: &str) -> Message {
    let mut m = finish_ok(id, summary);
    m.tool_result =
        Some(serde_json::json!({"ok": false, "finished": true, "summary": summary}).to_string());
    m
}

fn tool(id: i64, name: &str) -> Message {
    let mut m = msg(id, "tool", "");
    m.tool_name = Some(name.into());
    m.tool_call_id = Some(format!("c{id}"));
    m.tool_result = Some(r#"{"ok":true,"output":"x"}"#.into());
    m
}

/// 取第 i 行的 `folded`（没有意图按 false 算）。
fn folded(v: &[Option<RenderIntent>], i: usize) -> bool {
    v[i].as_ref().is_some_and(|r| r.folded)
}

fn echo(v: &[Option<RenderIntent>], i: usize) -> bool {
    v[i].as_ref().is_some_and(|r| r.echo)
}

#[test]
fn 同一回合内成功收尾之前的正文被折_之后的不折() {
    let ms = vec![
        user(1, "开始"),
        assistant(2, "我这就去改"),
        finish_ok(3, "改完了"),
        assistant(4, "收尾之后又说了一句"),
    ];
    let v = intents(&ms);
    assert!(folded(&v, 1), "收尾之前那句交代必须是过程叙述");
    assert!(!folded(&v, 3), "收尾之后的内容不是过程叙述");
}

#[test]
fn 没有成功收尾的回合一条都不折() {
    let ms = vec![
        user(1, "开始"),
        assistant(2, "这段就是内容"),
        tool(3, "read_file"),
    ];
    let v = intents(&ms);
    assert!(!folded(&v, 1), "没有结论卡承载时折叠就是藏内容");
}

#[test]
fn 失败的收尾不折任何东西() {
    let ms = vec![
        user(1, "开始"),
        assistant(2, "我这就去改"),
        finish_fail(3, "没成功"),
    ];
    let v = intents(&ms);
    assert!(!folded(&v, 1));
}

#[test]
fn 跨过工具轮就停() {
    let ms = vec![
        user(1, "开始"),
        assistant(2, "上一次交付的正文"),
        tool(3, "run_command"),
        assistant(4, "本次的过程交代"),
        finish_ok(5, "本次结论"),
    ];
    let v = intents(&ms);
    assert!(folded(&v, 3), "紧邻收尾（未跨工具轮）的那条要折");
    assert!(!folded(&v, 1), "跨过工具轮的那条属于上一次交付");
}

#[test]
fn 多次收尾各自往回走() {
    let ms = vec![
        user(1, "第一件事"),
        assistant(2, "第一件的过程"),
        finish_ok(3, "第一件结论"),
        user(4, "第二件事"),
        assistant(5, "第二件的过程"),
        finish_ok(6, "第二件结论"),
    ];
    let v = intents(&ms);
    assert!(folded(&v, 1));
    assert!(folded(&v, 4));
}

#[test]
fn 跨回合不传染() {
    let ms = vec![
        user(1, "第一件事"),
        assistant(2, "第一件的正文"),
        user(3, "第二件事"),
        assistant(4, "第二件的正文"),
        finish_ok(5, "第二件结论"),
    ];
    let v = intents(&ms);
    assert!(
        !folded(&v, 1),
        "上一回合的最后一条正文不得被下一回合的收尾折掉"
    );
    assert!(folded(&v, 3));
}

#[test]
fn 插入消息与检查点都是回合边界() {
    let mut inserted = user(3, "插入的纠偏");
    inserted.kind = Some(crate::db::INPUT_MESSAGE_KIND.into());
    let mut checkpoint = msg(4, "summary", "压缩摘要");
    checkpoint.role = "summary".into();
    let ms = vec![
        user(1, "开始"),
        assistant(2, "注入前的交代"),
        inserted,
        assistant(5, "注入后的交付"),
        finish_ok(6, "结论"),
        checkpoint,
        assistant(7, "检查点之后的正文"),
        finish_ok(8, "结论二"),
    ];
    let v = intents(&ms);
    assert!(!folded(&v, 1), "回合边界之前的正文不属于后一段");
    assert!(folded(&v, 3));
    assert!(folded(&v, 6));
}

#[test]
fn 只思考无正文的轮次不得被折成空行() {
    let mut reasoning_only = assistant(2, "");
    reasoning_only.reasoning = Some("想了很多".into());
    let ms = vec![
        user(1, "开始"),
        reasoning_only,
        assistant(3, "过程交代"),
        finish_ok(4, "结论"),
    ];
    let v = intents(&ms);
    assert!(!folded(&v, 1), "没有正文时折叠会渲染出一条空摘要");
    assert!(folded(&v, 2));
}

#[test]
fn 结论回声被标记且只标记逐字相同的那一条() {
    let ms = vec![
        user(1, "做个事"),
        assistant(2, "做完了，一句话交代"),
        finish_ok(3, "唯一的结论"),
        assistant(4, "唯一的结论"),
    ];
    let v = intents(&ms);
    assert!(echo(&v, 3), "与卡正文逐字相同的落库回声要藏");
    assert!(!echo(&v, 1));
}

#[test]
fn 收尾之后说了别的话就不藏() {
    let ms = vec![
        user(1, "做个事"),
        finish_ok(2, "结论"),
        assistant(3, "结论之外还补了一句"),
    ];
    let v = intents(&ms);
    assert!(!echo(&v, 1), "收尾行本身不是回声");
    assert!(!echo(&v, 2), "不是逐字相同就不是回声");
}

#[test]
fn 空正文的助手行不打断回声扫描() {
    let ms = vec![
        user(1, "做个事"),
        finish_ok(2, "结论"),
        assistant(3, ""),
        tool(4, "read_file"),
        assistant(5, "结论"),
    ];
    let v = intents(&ms);
    assert!(echo(&v, 4), "中间隔着工具行与空行时仍要认出回声");
    assert!(!echo(&v, 1));
}

#[test]
fn 围栏包裹的卡正文仍能判等() {
    let ms = vec![
        user(1, "做个事"),
        finish_ok(2, "```md\n真正的结论\n```"),
        assistant(3, "真正的结论"),
    ];
    let v = intents(&ms);
    assert!(echo(&v, 2), "卡片渲染的是剥壳后的正文，判等也必须剥壳");
}

#[test]
fn 工具行声明归一化后的展示器键() {
    let ms = vec![
        tool(1, "read_file"),
        tool(2, "Read-File"),
        tool(3, "read_file_tool"),
        tool(4, "mcp__github__search_code"),
        tool(5, "ex__plugin__do_it"),
        tool(6, "finish_task"),
    ];
    let v = intents(&ms);
    let view = |i: usize| v[i].as_ref().and_then(|r| r.view.clone()).unwrap();
    assert_eq!(view(0), "read_file");
    assert_eq!(view(1), "read_file", "模型幻觉出的变体也要归一");
    assert_eq!(view(2), "read_file");
    assert_eq!(view(3), "mcp__github__search_code", "外部工具名原样保留");
    assert_eq!(view(4), "ex__plugin__do_it");
    assert_eq!(view(5), "finish_task");
}

#[test]
fn 非工具行不声明展示器键() {
    let v = intents(&[user(1, "你好"), assistant(2, "在")]);
    assert!(
        v.iter().all(Option::is_none),
        "普通消息不该背一个 render 字段"
    );
}

#[test]
fn 输出与输入等长同序() {
    let ms = vec![
        user(1, "a"),
        assistant(2, "b"),
        finish_ok(3, "c"),
        assistant(4, "d"),
    ];
    assert_eq!(intents(&ms).len(), ms.len());
}

#[test]
fn 全体默认值的意图被整条丢弃() {
    // 有正文、没有收尾、不是工具行：三个键都不成立，序列化时不该出现 `"render": {}`。
    let v = intents(&[assistant(1, "普通正文")]);
    assert!(v[0].is_none());
}
