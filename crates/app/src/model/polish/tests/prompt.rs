//! 提示词与工具定义（改写约束、思考关闭、system 拼装）的用例。
//!
//! 由 `polish/tests.rs` 按关心点切分而来（只搬位置，断言一行未改）；共用夹具在父模块 `mod.rs`。

use super::*;

/// 产物工具的定义必须：名字唯一、只有一个必填参数、描述里带上改写约束。
/// 少了约束，模型会把「更可执行的指令」写成一篇说明。
#[test]
fn 产物工具的定义是单个必填参数() {
    let def = tool_def();
    assert_eq!(def.r#type, "function");
    assert_eq!(def.function["name"], TOOL_NAME);
    assert_eq!(def.function["parameters"]["required"][0], "instruction");
    assert_eq!(
        def.function["parameters"]["properties"]
            .as_object()
            .expect("必须有 properties")
            .len(),
        1,
        "只该有一个参数（多一个就多一条跑偏的路）"
    );
    let desc = def.function["description"].as_str().unwrap_or_default();
    assert!(desc.contains("忠实原意"), "描述里必须带改写约束: {desc}");
    assert!(desc.contains("标识符"), "必须要求逐字保留路径/命令: {desc}");
}

/// 辅助调用必须**显式关闭**思考，而不是「不发思考字段」。
///
/// `Plan::follow()`（旧实现）在基线就思考的上游上等于关不掉——旧注释自己担心的
/// 「思考挤占输出预算、把正文挤空」正是它防不住的。反向对照：改回 `Plan::follow()` → 红。
#[test]
fn 关闭思考是真的发关闭值而不是跟随上游() {
    use crate::config::settings::ModelCfg;
    let base = ModelCfg {
        name: "m".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "deepseek-v4".into(),
        thinking_level: "max".into(),
        thinking_format: "auto".into(),
        ..ModelCfg::default()
    };
    let plan = off_thinking(&base);
    assert_eq!(
        plan.level,
        Some(crate::model::thinking::Level::Off),
        "必须是显式的 off 等级"
    );
    assert!(
        plan.level.is_some(),
        "必须是带等级的计划（follow 一个键都不写 = 关不掉）"
    );
    // 判据落在**真请求体**上，而不是「计划里有什么」：修前这里断言的是
    // `plan.emits_request_fields()`，它只回答 `level.is_some()`，于是「计划有等级但体里
    // 一个字段都没写」的路径（Openai 格式 + 无 off 值）能静默通过，并连带把 400 误归因。
    let (body, emitted) = crate::model::llm::build_request_with(
        &crate::model::llm::LlmConfig {
            base_url: base.base_url.clone(),
            api_key: "k".into(),
            model: base.model.clone(),
            context_window: 0,
            max_tokens: 0,
            vision: false,
            thinking: plan.clone(),
            session_id: String::new(),
        },
        &[],
        &[],
        false,
        &plan,
        None,
    );
    assert!(emitted, "必须在请求体里真的写关闭字段: {body}");
    assert_eq!(
        body.get("thinking")
            .and_then(|t| t.get("type"))
            .and_then(|t| t.as_str()),
        Some("disabled"),
        "deepseek 格式的关闭形态是 thinking.type=disabled: {body}"
    );
}

/// 提示词本身必须把「已决策」写进去（判据与文案同源：模型看不到约束，后面两道兑底
/// 就只能在成品上砍——那是代价更大的一侧）。
///
/// 反向对照：把 `RULES` 里「必须已决策」那一条删掉 → 本用例红。
#[test]
fn 改写约束里禁止把选择丢回用户() {
    let desc = tool_def().function["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(desc.contains("必须已决策"), "约束必须进工具描述: {desc}");
    assert!(
        !desc.contains("待确认：…"),
        "不得再把「待确认」当写法教给模型"
    );
    assert!(RULES.contains("不写问句"), "必须明写不许问句");
}

/// 改写口径提升（2026-12-28）：提示词必须把「把标准写高 / 身份与情境 / 禁止项 / 自查迭代」
/// 四条高水位要求写进去——只讲「忠实原意 + 已决策 + 标识符」时，产物只是能执行，不是好指令。
///
/// 反向对照（都实测过）：删掉 `RULES` 里「把标准写高」那一条 → 「RULES 必须含「把标准写高」」那条红；
/// 删掉「要求做完自查并迭代」→ 同上红；把 `tool_def()` 描述里的 `{RULES}` 拿掉 →
/// 「高水位要求必须进工具描述」那条红。
#[test]
fn 改写约束要求把标准写高并点名禁止项与自查迭代() {
    for needle in ["把标准写高", "身份与情境", "点名禁止项", "自查并迭代"] {
        assert!(
            RULES.contains(needle),
            "RULES 必须含「{needle}」（四条高水位要求，缺一条就是退回「改通顺」）: {RULES}"
        );
    }
    // 「把做到什么程度写高不算新增需求」必须与「忠实原意」共存：不写这句，模型会拿
    // 「不新增需求」当借口把标准写回最低版本。
    assert!(
        RULES.contains("写高不算新增需求"),
        "必须明确「把标准写高」不违背忠实原意: {RULES}"
    );
    let desc = tool_def().function["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        desc.contains("把标准写高"),
        "高水位要求必须进工具描述（模型真正读到的那份）: {desc}"
    );
    // 改写器自己的身份设定也要带高目标（system 固定部分）：它自己标准低了，产物必然平庸。
    assert!(
        POLISH_SYSTEM.contains("取其上者得乎中"),
        "改写器 system 必须点明高目标: {POLISH_SYSTEM}"
    );
}

/// `system_prompt` 必须**总是**把 `RULES` 带进 system：上下文为空时也不例外。
///
/// 守的失败模式：把 `system_prompt` 改回按上下文明暗分支（空上下文只发 `POLISH_SYSTEM`）。
/// 那个空分支在正常会话里到不了（cwd 非空 ⇒ `context.text` 必含「## 工作区」段），所以这是
/// **防御性不变量**：约束进不进 system 不再取决于上下文空不空，改回分支就变红。
///
/// 反向对照：把 `system_prompt` 改回旧的 `if context.text.is_empty() { POLISH_SYSTEM }` 分支 →
/// 第一条断言红（实测）。
#[test]
fn 上下文为空时system也带改写约束() {
    let sys = system_prompt("");
    assert!(sys.contains("把标准写高"), "空上下文也必须带 RULES: {sys}");
    assert!(sys.contains("指令改写器"), "必须带改写器身份: {sys}");
    assert!(
        !sys.contains("# 工作区上下文"),
        "没有上下文时不得留空标题: {sys}"
    );
    let with = system_prompt("## 工作区\n/tmp/x");
    assert!(
        with.contains("# 工作区上下文") && with.contains("## 工作区\n/tmp/x"),
        "有上下文时必须接上上下文段: {with}"
    );
    assert!(with.contains("把标准写高"), "有上下文时同样带约束: {with}");
}
