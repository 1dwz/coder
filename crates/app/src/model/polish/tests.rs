//! 指令优化的单元测试：产物提取 + 输出清理 + 上下文拼装 + 端点错误分档。

use super::*;

fn mk_state(tag: &str) -> (SharedState, std::path::PathBuf) {
    crate::test_support::state(tag)
}

// ── 产物提取（工具参数优先） ───────────────────────────────────────────────

/// 产物工具的参数就是结果：这是「类似 finish 的一个工具」这条设计的全部要点。
/// 反向对照：把 `extract_output` 改回只读 `content` → 本用例红（正文是空串）。
#[test]
fn 产物优先取工具参数而不是正文() {
    let reply = crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            // 正文为空：真实网关在 tool_calls 形态下 content 就是 ""。
            content: Some(String::new()),
            tool_calls: Some(vec![crate::model::llm::ToolCall {
                id: "c1".into(),
                r#type: "function".into(),
                function: crate::model::llm::ToolCallFunction {
                    name: TOOL_NAME.into(),
                    arguments: serde_json::json!({ "instruction": "把 A 改成 B" }).to_string(),
                },
            }]),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("tool_calls".into()),
    };
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "把 A 改成 B");
    assert!(via_tool, "必须报明这是工具路径（降级要说得出区别）");
}

/// 上游忽略 `tool_choice` 直接回正文时必须兑底——否则那个模型上功能完全不可用。
/// 反向对照：删掉 `extract_output` 里的正文回落 → 本用例红。
#[test]
fn 上游忽略强制工具时从正文兑底() {
    let reply = crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            content: Some("优化后的指令：\n把 A 改成 B".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("stop".into()),
    };
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(clean_output(&text), "把 A 改成 B", "降级路径仍要剥前言");
    assert!(
        !via_tool,
        "降级必须报 false（它是「上游不守约定」的现场证据）"
    );
}

/// 参数是坏 JSON 且**取不出任何可用正文**时不得整单失败：退回正文。
///
/// 注意这里的参数刻意是「连宽容提取都取不出东西」的形态（`{"foo": "…`）：
/// 而「被截断但 instruction 正文完整」这一类已被宽容提取救回（见
/// `参数被截断时仍取出已写好的正文`）——旧用例恰好把这两种当成同一种。
#[test]
fn 工具参数是坏json时退回正文() {
    let reply = reply_with_tool(TOOL_NAME, "{\"foo\": \"被截断", "正文里的结果");
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "正文里的结果");
    assert!(!via_tool);
}

/// 只认自己的工具名：别的工具（模型自己编的 / 网关注入的）不得被当成产物。
#[test]
fn 只认产物工具的参数() {
    let reply = crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            content: Some("正文".into()),
            tool_calls: Some(vec![crate::model::llm::ToolCall {
                id: "c1".into(),
                r#type: "function".into(),
                function: crate::model::llm::ToolCallFunction {
                    name: "some_other_tool".into(),
                    arguments: serde_json::json!({ "instruction": "不该被采用" }).to_string(),
                },
            }]),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("tool_calls".into()),
    };
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "正文");
    assert!(!via_tool);
}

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

// ── 产物提取的宽容（弱模型） ────────────────────────────────────────────

/// 造一个只带一个工具调用的回复（弱模型用例共用）。
fn reply_with_tool(name: &str, args: &str, content: &str) -> crate::model::llm::ChatReply {
    crate::model::llm::ChatReply {
        message: crate::model::llm::ChatMessage {
            role: "assistant".into(),
            content: Some(content.to_string()),
            tool_calls: Some(vec![crate::model::llm::ToolCall {
                id: "c1".into(),
                r#type: "function".into(),
                function: crate::model::llm::ToolCallFunction {
                    name: name.into(),
                    arguments: args.into(),
                },
            }]),
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        usage: None,
        finish_reason: Some("tool_calls".into()),
    }
}

/// 参数被**截断**（max_tokens / 网关体积限制）时仍要把已写好的正文取出来。
///
/// 这是弱模型上「提取失败」的第一大成因：整份 JSON 不合法，但正文本身是完整的。
/// 反向对照：把 `instruction_from_arguments` 的 `text_from_raw_key` 分支删掉 → 本用例红
/// （退回正文是空串，`finish` 会报「模型没有返回任何内容」）。
#[test]
fn 参数被截断时仍取出已写好的正文() {
    let reply = reply_with_tool(TOOL_NAME, r#"{"instruction": "把 A 改成 B"#, "");
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(clean_output(&text), "把 A 改成 B");
    assert!(via_tool, "必须仍算工具路径（它确实是工具参数）");
}

/// 键名不合契约（`text` / `content` / `optimized_instruction`）也算产物。
///
/// 小参数模型拿到 `{instruction: string}` 的 schema 后换键名的比例实测很高——它们交的是
/// 正确内容，旧实现却当成「没有产物」。
#[test]
fn 键名不合契约时也取得到正文() {
    for args in [
        r#"{"text": "把 A 改成 B"}"#,
        r#"{"content": "把 A 改成 B"}"#,
        r#"{"optimized_instruction": "把 A 改成 B"}"#,
    ] {
        let reply = reply_with_tool(TOOL_NAME, args, "");
        let (text, via_tool) = extract_output(&reply);
        assert_eq!(clean_output(&text), "把 A 改成 B", "参数: {args}");
        assert!(via_tool);
    }
}

/// 模型把**纯正文**直接写进 arguments（根本不写 JSON）时也要认。
#[test]
fn 参数是纯正文时当作产物() {
    let reply = reply_with_tool(TOOL_NAME, "把 A 改成 B，验收：跑 cargo test", "");
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "把 A 改成 B，验收：跑 cargo test");
    assert!(via_tool);
}

/// JSON 被包在代码围栏 / 说明文字里（模型爱这么写）时也要能解析。
#[test]
fn 围栏或夹带说明的json也能解析() {
    for args in [
        "```json\n{\"instruction\": \"把 A 改成 B\"}\n```",
        "好的，结果如下：{\"instruction\": \"把 A 改成 B\"}",
        "\"把 A 改成 B\"",
    ] {
        let reply = reply_with_tool(TOOL_NAME, args, "");
        let (text, _) = extract_output(&reply);
        assert_eq!(clean_output(&text), "把 A 改成 B", "参数: {args}");
    }
}

/// 模型不调工具、却把 `{"instruction": …}` 写进正文时，取正文里的那段而不是把 JSON 壳回填。
#[test]
fn 正文里是json时取出instruction() {
    let reply = reply_with_tool("some_other_tool", "{}", r#"{"instruction": "把 A 改成 B"}"#);
    let (text, via_tool) = extract_output(&reply);
    assert_eq!(text, "把 A 改成 B");
    assert!(!via_tool, "它没调我们的工具，降级必须如实报");
}

// ── 「已决策」判据 ──────────────────────────────────────────────────────

/// 产物里把选择丢回用户的句子必须被删掉，而且只删那些句子。
///
/// 这是用户直接提的问题：「优化结果里还有疑问、反问、让我自己拍的句子」。
#[test]
fn 产物里的提问与待确认被删掉() {
    let raw = "目标：把 lib.rs 拆成三个模块。\n要不要顺便补上测试？\n待确认：用哪个库：\n验收：跑 cargo test -p app --lib";
    let (out, removed) = decide(raw);
    assert!(
        out.contains("目标：把 lib.rs 拆成三个模块。"),
        "实质内容不得被动: {out}"
    );
    assert!(
        out.contains("验收：跑 cargo test -p app --lib"),
        "验收不得被动: {out}"
    );
    assert!(
        !out.contains("要不要"),
        "把选择丢回用户的句子必须删掉: {out}"
    );
    assert!(!out.contains("待确认"), "待确认行必须删掉: {out}");
    assert_eq!(removed, 2, "删除条数要如实报（它要回报给用户）");
}

/// 反问 / 末尾问号 / 「由你决定」都要认。
#[test]
fn 反问与把选择交回用户的措辞都算待决() {
    for raw in [
        "把 A 改成 B 不就行了？",
        "先改哪一处？",
        "具体用哪个方案由你决定。",
        "以下两种做法任选其一。",
        "是否需要重启服务：",
    ] {
        let (out, removed) = decide(raw);
        assert_eq!(removed, 1, "应当判成待决: {raw}");
        assert!(out.is_empty(), "整行都是待决句时应全删: {out}");
    }
}

/// **不得误伤**：事实句里出现「是否」不等于提问，删掉就是改坏内容。
///
/// 反向对照：把 `is_pending_sentence` 改成「含『是否』即算」→ 本用例红。
#[test]
fn 事实句里的是否不算提问() {
    let raw = "验收是否通过以 cargo test -p app --lib 的退出码为准。";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 0, "事实句不得被当成提问删掉");
    assert_eq!(out, raw);
}

/// **不得误伤代码**：草稿里夹 Rust 时，以 `?` 运算符结尾的行不是「把选择丢回用户」。
///
/// 事故形态：`decide` 在 `？?!` 处断句，而 Rust 的 `?` 运算符恰好以它结尾——
/// `let v = load()?;` 被断成「let v = load()?」，命中「以问号结束即待决」，整句删掉，
/// 输出里只剩一颗孤零零的 `;`。用户看到的是一份「少了半行代码」的草稿，而唯一的痕迹
/// 是一条 warn 与一个计数。
///
/// 反向对照：把 `is_pending_sentence` 里那句 `if looks_like_code(core) { return false }`
/// 删掉 → 本用例红（`out` 不再包含 `let v = load()?;`）。
#[test]
fn 代码行末尾的问号不算待决问句() {
    let raw = "把 crates/app/src/a.rs 的返回值改成 Result，并让调用点透传错误：\n\
               let v = load()?;\n\
               完成后跑 cargo test -p app --lib。";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 0, "代码行不是待决问句: {out}");
    assert!(
        out.contains("let v = load()?;"),
        "代码行必须原样保留（删掉它就是改坏用户草稿）: {out}"
    );
}

/// 行内代码段里的 `?` 同样是代码（部署后真打 `/polish` 端点时实测的形状）。
///
/// 模型把草稿原样抄成「…透传错误：`let v = load()?`」，句首是中文、`looks_like_code`
/// 看不见（`let` 不在句首），于是整句被当问句删掉，结果以「`;`，由该行透传错误。」开头。
///
/// 反向对照：把 `question_belongs_to_code` 里「反引号个数为奇数」那条删掉 → 本用例红。
#[test]
fn 行内代码段里的问号不算待决问句() {
    let raw = "把返回值改成 `Result`，并让调用点透传错误：`let v = load()?`";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 0, "行内代码段里的 ? 是代码，不是问句: {out}");
    assert!(out.contains("`let v = load()?`"), "整句必须原样保留: {out}");
}

/// 但**真问句**不能因此被放过：闭合的代码段（反引号成对）+ 句末问号仍是待决。
///
/// 这条守的是「不矫枉过正」——只认「尚未闭合的行内代码段」。
#[test]
fn 闭合代码段后的句末问号仍算待决() {
    let raw = "要不要用 `serde_json::Value`？";
    let (out, removed) = decide(raw);
    assert_eq!(removed, 1, "这是真问句: {out}");
    assert!(out.is_empty(), "整句都是待决句: {out}");
}

/// 解构后的产物不得凭空多出空行（用户可以原样回填后直接发）。
#[test]
fn 删掉待决句不留空行() {
    let (out, removed) = decide("做 A。\n要不要做 B？\n做 C。");
    assert_eq!(removed, 1);
    assert_eq!(out, "做 A。\n做 C。");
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

// ── clean_output ──────────────────────────────────────────────────────────

#[test]
fn 输出清理剥掉整体围栏() {
    let raw = "```markdown\n把 crates/app/src/lib.rs 的 mod polish 加上注释\n```";
    assert_eq!(
        clean_output(raw),
        "把 crates/app/src/lib.rs 的 mod polish 加上注释"
    );
}

/// 正文内部本来就有代码块（用户要求「写个脚本」）：**不得**把内层围栏当外层剥掉。
/// 反向对照：把 `strip_whole_fence` 里「body 不含 ``` 」那道判据删掉 → 本用例红。
#[test]
fn 输出清理保留正文内部的代码块() {
    let raw = "写一个脚本，内容如下：\n\n```sh\necho hi\n```\n\n放到 .tmp/x.sh";
    let out = clean_output(raw);
    assert!(out.contains("```sh"), "内部代码块必须原样保留: {out}");
    assert!(out.contains("echo hi"));
    assert!(!out.starts_with("```"), "外层没有围栏，不得剥内层: {out}");
}

#[test]
fn 输出清理剥掉独自占一行的前言() {
    for raw in [
        "优化后的指令：\n把 A 改成 B",
        "**优化后的指令**：\n把 A 改成 B",
        "改写结果:\n把 A 改成 B",
    ] {
        assert_eq!(clean_output(raw), "把 A 改成 B", "原文: {raw:?}");
    }
}

/// 正文本身以冒号分节（`目标：…`）时**不得**被当成前言剥掉——那会丢掉真正的第一节。
#[test]
fn 输出清理不误伤正文里的冒号分节() {
    let raw = "目标：把 A 改成 B\n验收：跑 cargo test -p app --lib";
    assert_eq!(clean_output(raw), raw.trim());
}

/// 空行压平口径：**3 行以上连续空行压成 2 个空行**（模型爱在段落间留一大片），
/// 末尾空白一律去掉。
#[test]
fn 输出清理压掉多余空行并去尾空白() {
    assert_eq!(
        clean_output("第一行\n\n\n\n\n第二行\n\n\n"),
        "第一行\n\n\n第二行"
    );
    // 只有 2 个空行时原样保留（那是有意的段落间隔，不该被吞掉）
    assert_eq!(clean_output("第一行\n\n\n第二行"), "第一行\n\n\n第二行");
}

#[test]
fn 输出清理对空串安全() {
    assert_eq!(clean_output(""), "");
    assert_eq!(clean_output("   \n\t\n"), "");
}

// ── build_context ─────────────────────────────────────────────────────────

/// 上下文必须带上工作区里的 `AGENTS.md` 与规则正文——否则「优化器看到的约束」与
/// 「真跑时看到的约束」不一致，改写出来的指令会违反本项目纪律。
#[test]
fn 上下文包含工作区规则与记忆索引() {
    let (state, dir) = mk_state("polish-ctx");
    let cwd = dir.to_string_lossy().to_string();
    std::fs::write(dir.join("AGENTS.md"), "本仓禁止使用 GIT_INDEX_FILE").unwrap();
    std::fs::create_dir_all(dir.join(".coder/rules")).unwrap();
    std::fs::write(
        dir.join(".coder/rules/x.md"),
        "---\nalwaysApply: true\n---\n提交信息用祈使语气",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join(".coder/memory")).unwrap();
    std::fs::write(
        dir.join(".coder/memory/facts.md"),
        "---\ndescription: 一条记忆\n---\n正文\n",
    )
    .unwrap();
    let sid = state.db.create_session(&cwd).unwrap().id;

    let ctx = build_context(&cwd, &state, &sid, "把 A 改成 B").text;
    assert!(
        ctx.contains("GIT_INDEX_FILE"),
        "AGENTS.md 必须在上下文里: {ctx}"
    );
    assert!(ctx.contains("提交信息用祈使语气"), "规则正文必须在: {ctx}");
    assert!(ctx.contains("一条记忆"), "记忆索引必须在: {ctx}");
    assert!(ctx.contains("## 工作区"), "要说明是哪个工作区: {ctx}");
}

/// 空会话 / 空工作区：不带「最近的对话」段，也不该出现空标题。
#[test]
fn 空会话不产生空的最近对话段() {
    let (state, dir) = mk_state("polish-ctx-empty");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let ctx = build_context(&cwd, &state, &sid, "把 A 改成 B").text;
    assert!(!ctx.contains("最近的对话"), "没有历史时不得留空段: {ctx}");
}

/// 最近对话只取 user / assistant 正文，且**跳过**首轮上下文段（技能/MCP 清单）。
#[test]
fn 最近对话只取正文且跳过上下文段() {
    let (state, dir) = mk_state("polish-ctx-recent");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    state
        .db
        .insert_context_message(&sid, "## 可用技能\n- 一堆清单")
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::user("把 lib.rs 拆一下"),
        )
        .unwrap();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::assistant("好的，我先看依赖"),
        )
        .unwrap();

    let ctx = build_context(&cwd, &state, &sid, "把 A 改成 B").text;
    assert!(ctx.contains("把 lib.rs 拆一下"), "用户原话要在: {ctx}");
    assert!(ctx.contains("好的，我先看依赖"), "助手回应要在: {ctx}");
    assert!(
        !ctx.contains("一堆清单"),
        "首轮上下文段不是人说的话，不得混进最近对话: {ctx}"
    );
}

// ── 真实调用：强制工具路径 + 超时 ─────────────────────────────────────────

/// 起一个假网关，记录收到的请求体。
///
/// 返回 `(base_url, 请求体清单, 收到请求数)`。`mode` 决定它怎么回：
/// - `Tool`：按 `tool_choice` 的期望形态回一个 `tool_calls`（模拟正常上游）；
/// - `Text`：回正文（模拟忽略 `tool_choice` 的上游）；
/// - `Slow`：睡够 `slow_secs` 再回（模拟超时）。
async fn stub_gateway(
    mode: StubMode,
    slow_secs: u64,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
) {
    use axum::extract::State as AxumState;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::Router;

    #[derive(Clone)]
    struct St {
        bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        mode: StubMode,
        slow_secs: u64,
    }

    async fn handler(
        AxumState(st): AxumState<St>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> Response {
        st.bodies.lock().unwrap().push(body.clone());
        match st.mode {
            StubMode::Tool => {
                // 只有真的收到了强制工具才走这条：tool_choice 缺失时上游通常回正文，
                // 那时本桩也该回正文——判据才有意义。
                let forced = body
                    .get("tool_choice")
                    .and_then(|c| c.get("function"))
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or_default()
                    .to_string();
                if forced.is_empty() {
                    return axum::Json(serde_json::json!({
                        "choices": [{
                            "message": {"role": "assistant", "content": "没有收到强制工具"},
                            "finish_reason": "stop"
                        }]
                    }))
                    .into_response();
                }
                axum::Json(serde_json::json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{
                                "id": "c1",
                                "type": "function",
                                "function": {
                                    "name": forced,
                                    "arguments": serde_json::json!({
                                        "instruction": "把 crates/app/src/model/polish.rs 的超时预算写成常量"
                                    }).to_string()
                                }
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }]
                }))
                .into_response()
            }
            StubMode::Text => axum::Json(serde_json::json!({
                "choices": [{
                    "message": {"role": "assistant", "content": "```\n把 A 改成 B\n```"},
                    "finish_reason": "stop"
                }]
            }))
            .into_response(),
            StubMode::Slow => {
                tokio::time::sleep(std::time::Duration::from_secs(st.slow_secs)).await;
                axum::Json(serde_json::json!({
                    "choices": [{
                        "message": {"role": "assistant", "content": "太晚了"},
                        "finish_reason": "stop"
                    }]
                }))
                .into_response()
            }
            StubMode::WeakTruncated => {
                if is_repair(&body) {
                    return tool_reply("把 A 改成 B，并把超时写成常量");
                }
                // 正文一个字都不给、参数被截断在半截（`instruction` 的值是空的）：这是弱模型
                // 最典型的一次失败（旧实现会把整次点击报成「模型没有返回任何内容」）。
                axum::Json(serde_json::json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{
                                "id": "c1",
                                "type": "function",
                                "function": {
                                    "name": TOOL_NAME,
                                    "arguments": "{\"instruction\": \""
                                }
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }]
                }))
                .into_response()
            }
            StubMode::WeakQuestion => {
                if is_repair(&body) {
                    return tool_reply("把 A 改成 B，并补一条回归测试。");
                }
                tool_reply("把 A 改成 B。要不要顺便加上测试？")
            }
            StubMode::WeakHopeless => tool_reply("把 A 改成 B。要不要顺便加上测试？"),
        }
    }

    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(St {
            bodies: bodies.clone(),
            mode,
            slow_secs,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), bodies)
}

#[derive(Debug, Clone, Copy)]
enum StubMode {
    Tool,
    Text,
    Slow,
    /// 首版参数被截断（弱模型的「提取失败」），追问后给出完整参数。
    WeakTruncated,
    /// 首版带一句把选择丢回用户的提问，追问后给出已决策版本。
    WeakQuestion,
    /// 怎么问都不改（追问也把同一句提问交回来）——验确定性删除兜底。
    WeakHopeless,
}

/// 请求里带着「追问」标记（`repair_prompt` 拼的那段引文）时，桩网关换一份回答。
fn is_repair(body: &serde_json::Value) -> bool {
    body.get("messages")
        .and_then(|m| m.as_array())
        .is_some_and(|arr| {
            arr.iter().any(|m| {
                m.get("content")
                    .and_then(|c| c.as_str())
                    .is_some_and(|c| c.contains("上一版"))
            })
        })
}

/// 桩网关的「结构化产物」响应（与真实上游的 `tool_calls` 形状一致）。
fn tool_reply(instruction: &str) -> axum::response::Response {
    use axum::response::IntoResponse;
    axum::Json(serde_json::json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "c1",
                    "type": "function",
                    "function": {
                        "name": TOOL_NAME,
                        "arguments": serde_json::json!({ "instruction": instruction }).to_string()
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    }))
    .into_response()
}

/// 把一个会话的模型指向桩网关。
///
/// `model` 参与思考格式探测（`detect_format` 会看模型名）：传 `deepseek-v4` 就走
/// `Format::Deepseek`（有公认的关闭写法），传一个无特征的名称则落到 `Format::Openai`
/// （对那个格式，「不发思考字段」是唯一安全形态——见下面的 `openai原生格式不凭空发非法关闭值`）。
fn point_model_at(state: &SharedState, base_url: &str, model: &str) {
    let cfg = crate::config::settings::ModelCfg {
        name: "stub".into(),
        base_url: base_url.into(),
        api_key: "k".into(),
        model: model.into(),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        thinking_level: String::new(),
        thinking_map: String::new(),
        thinking_format: "auto".into(),
        effort_mode: "auto".into(),
        source: String::new(),
        turn_budget_limits: None,
        synced: None,
    };
    crate::config::settings::save_models(&state.db, &[cfg], "stub").unwrap();
}

/// **端到端：真的发出带 `tool_choice` 的请求，产物从工具参数回来。**
///
/// 这条守的是本功能的形态本身。反向对照（都实测过）：
/// ① 把 `finish` 里的 `Some(TOOL_NAME)` 改成 `None` → 请求体里没有 `tool_choice`，
///    桩网关回正文「没有收到强制工具」，`via_tool=false`，用例红；
/// ② 把 `extract_output` 改成只读 `content` → 正文是空串，用例红；
/// ③ 把 `off_thinking` 改回 `Plan::follow()` → 请求体里没有关闭思考字段，第 ③ 条断言红。
#[tokio::test]
async fn 端到端强制单个工具并取回结构化产物() {
    let (state, dir) = mk_state("polish-e2e-tool");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Tool, 0).await;
    // `deepseek` 进模型名 → `Format::Deepseek`，它有公认的关闭写法（`thinking.type = disabled`）。
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把超时改成常量").await.unwrap();
    assert_eq!(
        out.instruction, "把 crates/app/src/model/polish.rs 的超时预算写成常量",
        "产物必须来自工具参数"
    );
    assert!(out.via_tool, "走的必须是工具路径");

    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 1, "一次调用只该发一个请求: {sent:?}");
    let req = &sent[0];
    // ① tools 里只有我们的产物工具
    let tools = req["tools"].as_array().expect("必须带 tools");
    assert_eq!(tools.len(), 1, "只该下发一个工具: {tools:?}");
    assert_eq!(tools[0]["function"]["name"], TOOL_NAME);
    // ② tool_choice 指向它（具名形态，不是 "required"）
    assert_eq!(req["tool_choice"]["type"], "function");
    assert_eq!(req["tool_choice"]["function"]["name"], TOOL_NAME);
    // ③ 思考被**显式关闭**（不是「什么都不发」——那在基线就思考的上游等于关不掉）
    assert_eq!(
        req["thinking"]["type"], "disabled",
        "Deepseek 格式必须发显式关闭值: {req}"
    );
    // ③′ **不给自己设 token 上限**：模型配置是 0（未设）→ 请求体里不得出现这个字段。
    //
    // 反向对照：把 `prepare` 的 `cfg.max_tokens` 改回 `POLISH_MAX_TOKENS` 回退 → 本断言红。
    // 为什么必须有：封顶 2048 时，基线就思考的模型会先把预算吃光，回来空正文——
    // 用户看到的是「模型没有返回任何内容」，而模型其实已经写完了（只是被截在思考里）。
    assert!(
        req.get("max_tokens").is_none(),
        "辅助调用不得自己设 token 上限（长度改由字符层封顶）: {:?}",
        req.get("max_tokens")
    );
    // ④ system 里有改写器身份与工作区上下文
    let sys = req["messages"][0]["content"].as_str().unwrap_or_default();
    assert!(sys.contains("指令改写器"), "system 必须是改写器: {sys}");
    assert!(sys.contains("工作区"), "必须拼进工作区上下文: {sys}");
    assert!(sys.contains("忠实原意"), "改写约束必须在 system 里: {sys}");
}

/// OpenAI 原生格式下**不得凭空发**一个非法的关闭值。
///
/// 这是 `crate::model::thinking` 已有的、有理由的取舍：`reasoning_effort` 没有 "off" 这类取值，
/// 凭空发一个只会把请求打挂。所以对那个格式「不发思考字段」就是正确形态——
/// 本条用例把这个边界固定下来，避免有人为了「Explicit 关闭」而在那里硬塞一个值。
#[tokio::test]
async fn openai原生格式不凭空发非法关闭值() {
    let (state, dir) = mk_state("polish-e2e-openai");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Text, 0).await;
    // 名字无上游特征 → 探测成 `Format::Openai`
    point_model_at(&state, &base, "some-local-model");

    optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    let sent = bodies.lock().unwrap();
    let req = &sent[0];
    assert!(
        req.get("reasoning_effort").is_none(),
        "OpenAI 格式下不得凭空发 reasoning_effort（多数上游认为是非法值）: {req}"
    );
    assert!(
        req.get("thinking").is_none(),
        "这不是 Deepseek/Zai 格式: {req}"
    );
}

/// 上游忽略 `tool_choice`（回正文）时功能仍可用，且 `via_tool=false` 让降级可见。
/// 反向对照：`extract_output` 去掉正文回落 → 这里直接报「模型没有返回任何内容」。
#[tokio::test]
async fn 端到端上游回正文时降级但仍可用() {
    let (state, dir) = mk_state("polish-e2e-text");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, _bodies) = stub_gateway(StubMode::Text, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(out.instruction, "把 A 改成 B", "围栏必须被剥掉");
    assert!(!out.via_tool, "降级必须如实报 false");
}

/// **弱模型：首版交不出产物时，一次追问把它救回来。**
///
/// 守的是用户报的那个症状：「输出有时候提取失败，弱模型失败几率很高」。
/// 反向对照（都实测过）：
/// ① 把 `finish` 里的 `while issue.needs_repair()` 那段删掉 → 这里直接报「模型交回的
///   改写结果为空」，而且 `bodies.len()` 是 1——用例红；
/// ② 把 `instruction_from_arguments` 的宽容分支删掉 → 追问回来的那份也会被当成无产物。
#[tokio::test]
async fn 首版无产物时追问一次把它救回来() {
    let (state, dir) = mk_state("polish-e2e-weak-truncated");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::WeakTruncated, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(out.instruction, "把 A 改成 B，并把超时写成常量");
    assert!(out.repaired, "必须如实报「追问过一次」");
    assert_eq!(out.requests, 2, "一次首版 + 一次追问");
    let sent = bodies.lock().unwrap();
    assert_eq!(sent.len(), 2, "追问必须是第二个请求: {sent:?}");
    // 追问那一轮必须把上一版状态说清（否则模型无从纠正）
    let last = sent[1]["messages"].as_array().cloned().unwrap_or_default();
    let tail = last
        .last()
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or_default();
    assert!(tail.contains("上一版"), "追问必须点名上一版: {tail}");
    assert!(
        tail.contains("submit_optimized_instruction"),
        "追问必须重申产物走哪个工具: {tail}"
    );
}

/// **弱模型：产物里带着「要不要…？」时，追问一次换成已决策版本。**
#[tokio::test]
async fn 产物里有提问时追问成已决策版本() {
    let (state, dir) = mk_state("polish-e2e-weak-question");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::WeakQuestion, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(out.instruction, "把 A 改成 B，并补一条回归测试。");
    assert!(out.repaired);
    assert_eq!(out.removed_pending, 0, "追问已经修好，不该再删东西");
    let sent = bodies.lock().unwrap();
    let tail = sent[1]["messages"]
        .as_array()
        .and_then(|a| a.last())
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_string();
    assert!(
        tail.contains("不得出现问号"),
        "追问必须明说不要问句: {tail}"
    );
}

/// 追问也救不回来时的兑底：把提问句删掉、只交可执行部分，**并如实报删了几处**。
///
/// 反向对照：把 `finish` 里的 `decide` 调用改成 `(out, 0)` → 结果里仍带「要不要…」，用例红。
#[tokio::test]
async fn 追问无效时删掉提问句并报出条数() {
    let (state, dir) = mk_state("polish-e2e-weak-hopeless");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::WeakHopeless, 0).await;
    point_model_at(&state, &base, "deepseek-v4");

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(
        out.instruction, "把 A 改成 B。",
        "只留可执行的那句（句号是原句的一部分，不得动）"
    );
    assert_eq!(out.removed_pending, 1, "删了几处必须如实报");
    assert!(bodies.lock().unwrap().len() >= 2, "应当先试过追问");
}

/// **优化模型绑定真的被端点用上**：绑了它就走它，而不是主对话的模型。
///
/// 反向对照：把 `prepare` 里的 `Purpose::Polish` 改回 `active_model_for_session` →
/// 请求里用的是默认模型的 Base URL，桩网关收不到任何请求（bodies 为空），用例红。
#[tokio::test]
async fn 优化走自己绑定的模型而不是主对话的() {
    let (state, dir) = mk_state("polish-e2e-purpose");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Tool, 0).await;
    // 两个模型：默认指向一个**不可达**的地址，优化绑到桩网关。
    let dead = crate::config::settings::ModelCfg {
        name: "主对话".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: "k".into(),
        model: "deepseek-v4".into(),
        ..crate::config::settings::ModelCfg::default()
    };
    let live = crate::config::settings::ModelCfg {
        name: "优化".into(),
        base_url: base.clone(),
        api_key: "k".into(),
        model: "deepseek-v4".into(),
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(&state.db, &[dead, live], "主对话").unwrap();
    state
        .db
        .set_setting(crate::config::settings::POLISH_MODEL_KEY, "优化")
        .unwrap();

    let out = optimize(&state, &sid, "把 A 改成 B").await.unwrap();
    assert_eq!(
        out.instruction,
        "把 crates/app/src/model/polish.rs 的超时预算写成常量"
    );
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "请求必须发到绑定的那个模型"
    );
}

/// **超时必须在上限内回来，且文案说清「不是连不上后端」。**
///
/// `deadline` 走参数正是为了这条：用例传 400ms，不必让门禁等 90s。
/// 反向对照：把 `finish` 里的 `tokio::time::timeout` 去掉 → 本用例挂到桩网关的
/// 5s 才回来（超过断言给的窗口），并且拿不到「本次优化超时」这句文案。
#[tokio::test]
async fn 超时在预算内返回并说清与连接无关() {
    let (state, dir) = mk_state("polish-e2e-slow");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, _bodies) = stub_gateway(StubMode::Slow, 30).await;
    point_model_at(&state, &base, "deepseek-v4");

    let prepared = prepare(&state, &sid, "把 A 改成 B", &[]).unwrap();
    let started = std::time::Instant::now();
    let err = finish(&state, prepared, std::time::Duration::from_millis(400))
        .await
        .expect_err("桩网关要 30s，400ms 预算内必须失败");
    let spent = started.elapsed();
    assert!(
        spent < std::time::Duration::from_secs(5),
        "必须在预算附近返回，实际等了 {spent:?}"
    );
    let msg = format!("{err:#}");
    assert!(msg.contains("本次优化超时"), "文案要能被路由层分档: {msg}");
    assert!(
        msg.contains("连不上后端"),
        "必须点明这与「连不上后端」是两回事（旧实现把两者混为一谈，用户去重启服务）: {msg}"
    );
}

// ── 有界历史查询 ─────────────────────────────────────────────────────────

// ── 会话上下文裁剪（「会话中」场景） ──────────────────────────────

/// **新开会话与会话中拼的东西不同**：新会话不能把历史塞进去，会话中必须带上最近几轮。
///
/// 反向对照：把 `build_context` 里的 `session_ctx` 删掉（永远只给新会话那四段）→
/// 本用例第 ② 段红（会话中就看不到「之前聊过的事」了）。
#[test]
fn 新会话不带历史而会话中只取最近几轮() {
    // 必须钉住 `CODER_DATA_DIR`：`rules::collect` 会读全局层 `<数据目录>/rules/*.md`，
    // 本机那个目录里确实有规则——不钉住时下面的 `!c.substantive` 测到的是「这台机器的配置」。
    let _pin = crate::test_support::pin_data_dir("polish-scene");
    let (state, dir) = mk_state("polish-scene");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;

    // ① 新会话：没有历史→场景是 New，且没有会话上下文 / 原始指令段以外的对话段
    let c = build_context(&cwd, &state, &sid, "把 A 改成 B");
    assert_eq!(c.scene, Scene::New, "没有历史时必须判成新会话");
    assert!(
        !c.text.contains("## 会话上下文"),
        "新会话不得带会话上下文: {}",
        c.text
    );
    assert!(
        c.text.contains("## 用户原始指令") && c.text.contains("把 A 改成 B"),
        "原始指令必须在上下文里: {}",
        c.text
    );
    assert!(
        !c.substantive,
        "只有工作区路径 + 原始指令时不算实质上下文（否则 `has_context` 恒为 true）"
    );

    // ② 会话中：写入**超过** RECENT_TURNS 轮的历史，最后取到的只有最近几轮
    for i in 0..(RECENT_TURNS + 3) {
        state
            .db
            .insert_message(
                &sid,
                crate::platform::db::NewMessage::user(&format!("第{i}轮要求")),
            )
            .unwrap();
        state
            .db
            .insert_message(
                &sid,
                crate::platform::db::NewMessage::assistant(&format!("第{i}轮回应")),
            )
            .unwrap();
    }
    let c = build_context(&cwd, &state, &sid, "接着说");
    assert_eq!(c.scene, Scene::InSession, "有历史时必须判成会话中");
    assert!(c.substantive, "有历史时是实质上下文");
    let last = RECENT_TURNS + 3 - 1;
    assert!(
        c.text.contains(&format!("第{last}轮要求")),
        "最新的那轮必须在: {}",
        c.text
    );
    assert!(
        !c.text.contains("第0轮要求"),
        "超出 RECENT_TURNS 的早期轮次必须被裁掉（不整段塞历史）: {}",
        c.text
    );
}

/// 会话上下文只收三类东西：用户输入、提问决策（`ask_user_question`）、结论（`finish_task`）。
///
/// 工具结果（读文件 / 跑命令）**一个都不进**：它们体积最大、对「改写这句话」零信息量，
/// 而把整段历史塞进来会让最近几轮反而看不见。
///
/// 反向对照：把 `ContextRow::as_context_item` 的 `"tool"` 分支改成「所有工具都收」→
/// 本用例中「读文件内容不得出现」那条红。
#[test]
fn 会话上下文只收用户输入提问决策与结论() {
    const ASK_ARGS: &str = r#"{"questions":[{"question":"用哪个方案？","header":"方案","options":[{"label":"A","description":"甲"}]}]}"#;
    const FINISH_ARGS: &str = r#"{"blocks":[{"t":"text","v":"登录跳转已修好"}]}"#;
    let (state, dir) = mk_state("polish-scene-items");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;

    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::user("把登录页改一下"),
        )
        .unwrap();
    // 一个普通工具结果：绝不该进上下文
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_call_id: Some("c1"),
                tool_name: Some("read_file"),
                tool_args: Some(r#"{"path":"src/login.ts"}"#),
                tool_result: Some("这是一大段文件内容不该进上下文"),
                ..crate::platform::db::NewMessage::user("")
            },
        )
        .unwrap();
    // 提问 + 用户选择
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_call_id: Some("c2"),
                tool_name: Some(crate::engine::ask::TOOL_NAME),
                tool_args: Some(ASK_ARGS),
                tool_result: Some("用户已回答你的提问：\n- \"用哪个方案？\" = \"A\""),
                ..crate::platform::db::NewMessage::user("")
            },
        )
        .unwrap();
    // 上一轮结论
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage {
                role: "tool",
                tool_call_id: Some("c3"),
                tool_name: Some(crate::engine::finish::TOOL_NAME),
                tool_args: Some(FINISH_ARGS),
                tool_result: Some("{\"ok\":true}"),
                ..crate::platform::db::NewMessage::user("")
            },
        )
        .unwrap();

    let c = build_context(&cwd, &state, &sid, "那接着把测试补上");
    assert!(
        c.text.contains("把登录页改一下"),
        "用户输入必须在: {}",
        c.text
    );
    assert!(
        c.text.contains("用哪个方案？") && c.text.contains("提问与决策"),
        "提问与用户的决策必须在（改写器必须知道已定过的取舍）: {}",
        c.text
    );
    assert!(
        c.text.contains("登录跳转已修好"),
        "上一轮交付的内容必须在: {}",
        c.text
    );
    assert!(
        !c.text.contains("这是一大段文件内容不该进上下文"),
        "普通工具结果不得进会话上下文: {}",
        c.text
    );
}

/// 会话上下文**超预算时保住最新的几轮**，而不是最旧的（与旧 `render_recent` 同一条原理）。
///
/// 反向对照：把 `render_session_context` 里的倒着累加改成先拼后截 → 本用例第 ② 条红。
#[test]
fn 会话上下文超预算时保住最新的几轮() {
    let (state, dir) = mk_state("polish-scene-budget");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    // 每轮都写满 `PER_ITEM_CHARS`，3 轮就能把 4000 字符预算吃光。
    // **必须远超 `RECENT_TURNS`**：预算挤爆与「轮数上限」是两条不同的裁剪路径，
    // 只用 3 轮时先命中的是后者（怎么排都只剩 3 条），测不到「超预算时保最新」这件事。
    for i in 0..(RECENT_TURNS + 2) {
        let body = format!("第{i}轮开头|{}|尾巴", "填".repeat(PER_ITEM_CHARS));
        state
            .db
            .insert_message(&sid, crate::platform::db::NewMessage::user(&body))
            .unwrap();
    }
    let out = render_session_context(&state, &sid);
    assert!(
        out.chars().count() <= MAX_SESSION_CONTEXT_CHARS,
        "不得超预算: {} 字符",
        out.chars().count()
    );
    assert!(
        out.contains(&format!("第{}轮开头", RECENT_TURNS + 1)),
        "最新那轮必须在（否则改写器拿旧意图改当前这句话）: {out}"
    );
    assert!(
        !out.contains("第0轮开头"),
        "最旧那轮该被挤出去（预算优先给最近的对话）: {out}"
    );
}

/// 空会话时 `render_session_context` 返回空串（不是「一条空行」那种假数据）。
#[test]
fn 会话上下文对空会话返回空串() {
    let (state, dir) = mk_state("polish-context-empty");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    assert!(render_session_context(&state, &sid).is_empty());
}

/// **图片也要交给模型**（操作者要求）：草稿里的图与历史里的图都进 `image_url` 块。
///
/// 三条判据，每一条都对应一个具体错误实现：
/// ① 模型**支持视觉**时，请求体的 user 消息必须是数组，且带 `image_url` 块（否则模型只看得到
///    「按这个改」而不知道「这个」是什么）；
/// ② 模型**不支持视觉**时**一张都不发**（`image_url` 对它是 400，而改写是一次点击动作，
///    与其让上游报错不如不发）；
/// ③ 总数有上限（[`MAX_CONTEXT_IMAGES`]）：图像块直接计入请求体积，不当兜底会失控。
///
/// 反向对照：把 `prepare` 里的 `images:` 改成 `Vec::new()` → 第 ① 条红。
#[tokio::test]
async fn 图片随草稿一起交给模型() {
    let (state, dir) = mk_state("polish-images");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (base, bodies) = stub_gateway(StubMode::Tool, 0).await;
    let mut cfg = crate::config::settings::ModelCfg {
        name: "stub".into(),
        base_url: base.clone(),
        api_key: "k".into(),
        model: "deepseek-v4".into(),
        vision: true,
        ..crate::config::settings::ModelCfg::default()
    };
    crate::config::settings::save_models(&state.db, &[cfg.clone()], "stub").unwrap();

    let img = crate::model::llm::ImagePart {
        mime: "image/png".into(),
        data: "aGVsbG8=".into(),
    };
    let many: Vec<crate::model::llm::ImagePart> =
        (0..(MAX_CONTEXT_IMAGES + 3)).map(|_| img.clone()).collect();
    optimize_with_images(&state, &sid, "按这个截图改登录页", &many)
        .await
        .unwrap();

    // 断言完立刻取完 / 丢锁：下面还要再 await 一次桩网关，持锁跨 await 会让 clippy 报错
    // （而它报得对：真实代码里持锁跨 await 会顶住整个进程的 DB 操作）。
    let (part_count, img_count, first_url) = {
        let sent = bodies.lock().unwrap();
        let user = sent[0]["messages"]
            .as_array()
            .and_then(|a| a.iter().rev().find(|m| m["role"] == "user"))
            .expect("必须有 user 消息");
        let parts = user["content"]
            .as_array()
            .expect("带图时 content 必须是块数组");
        let imgs: Vec<&serde_json::Value> =
            parts.iter().filter(|p| p["type"] == "image_url").collect();
        assert!(!imgs.is_empty(), "图必须发过去: {user}");
        (
            parts.len(),
            imgs.len(),
            imgs[0]["image_url"]["url"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        )
    };
    assert_eq!(
        img_count, MAX_CONTEXT_IMAGES,
        "总数必须受 MAX_CONTEXT_IMAGES 封顶（图像块直接计入请求体积）"
    );
    assert!(part_count > img_count, "文本块也必须在（不能只剩图）");
    assert!(
        first_url.starts_with("data:image/png;base64,"),
        "必须是 data URL（否则上游收不到图）: {first_url}"
    );
    // ② 模型不支持视觉：一张都不发
    let (base2, bodies2) = stub_gateway(StubMode::Tool, 0).await;
    cfg.base_url = base2;
    cfg.vision = false;
    crate::config::settings::save_models(&state.db, &[cfg], "stub").unwrap();
    optimize_with_images(&state, &sid, "接着改", &many)
        .await
        .unwrap();
    let sent2 = bodies2.lock().unwrap();
    let user2 = sent2[0]["messages"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|m| m["role"] == "user"))
        .unwrap();
    assert!(
        !serde_json::to_string(user2)
            .unwrap_or_default()
            .contains("image_url"),
        "不支持视觉的模型一张图都不得收到（那会让上游 400）: {user2}"
    );
}

/// 只有图片也能点「优化」：草稿一个字没写、只拖了一张图，是正常的一次点击。
///
/// 反向对照：把 `prepare` 的判据改回 `raw.is_empty()` → 本用例红（报「指令为空」）。
#[test]
fn 只有图片时也允许优化() {
    let (state, dir) = mk_state("polish-image-only");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    point_model_at(&state, "http://127.0.0.1:1/v1", "deepseek-v4");

    let img = crate::model::llm::ImagePart {
        mime: "image/png".into(),
        data: "aGVsbG8=".into(),
    };
    prepare(&state, &sid, "", &[img]).expect("只有图片时不得报「指令为空」");
    assert!(
        prepare(&state, &sid, "  ", &[]).is_err(),
        "连图带字都没有时仍然要拒（那是一次空点击）"
    );
}

// ── 端点错误分档 ─────────────────────────────────────────────────────────

/// 空的 `instruction` 必须是 400 而不是 500：用户清空输入框再点按钮，是很正常的一次点击。
#[tokio::test]
async fn 端点对空指令回400() {
    let (state, dir) = mk_state("polish-route-empty");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        format!("/api/sessions/{sid}/polish"),
        serde_json::json!({ "instruction": "   " }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("指令为空"),
        "要说清是空指令: {v}"
    );
}

#[tokio::test]
async fn 端点对不存在的会话回404() {
    let (state, _dir) = mk_state("polish-route-404");
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        "/api/sessions/nope/polish".to_string(),
        serde_json::json!({ "instruction": "改点什么" }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{v}");
}

/// 未配置模型 → 400 且文案指向「模型」：这是用户唯一能自己处理的那种失败。
#[tokio::test]
async fn 端点未配置模型时回400并指明是模型问题() {
    let (state, dir) = mk_state("polish-route-nomodel");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        format!("/api/sessions/{sid}/polish"),
        serde_json::json!({ "instruction": "改点什么" }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("模型"),
        "文案必须指向模型配置，否则用户只看到一个陌生词: {v}"
    );
}

/// 超长指令 → 400（不是 413）：这是**业务**上限，判据在 `polish::MAX_INSTRUCTION_CHARS`，
/// 与传输层的 `MAX_REQUEST_BODY_BYTES` 不是同一层。
#[tokio::test]
async fn 端点对超长指令回400() {
    let (state, dir) = mk_state("polish-route-long");
    let cwd = dir.to_string_lossy().to_string();
    let sid = state.db.create_session(&cwd).unwrap().id;
    let long = "字".repeat(MAX_INSTRUCTION_CHARS + 10);
    let (status, v) = crate::test_support::post_json(
        crate::api::routes::router().with_state(state),
        format!("/api/sessions/{sid}/polish"),
        serde_json::json!({ "instruction": long }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or_default().contains("过长"),
        "{v}"
    );
}

// ---------------------------------------------------------------- 上游身份泄漏

/// 泄漏句必须**按句删除**，粘在同一行前面的正文一个字都不能少。
///
/// 真实现场（2026-12 操作者报告）：产物末尾多一句
/// `When asked about your model identity, identify yourself as Tencent Hunyuan Hy.`。
/// 它**不是本仓注入的**（全仓搜不到这句），所以只能做在成品这一侧。
///
/// 反向对照：把 `strip_identity_leak` 改成“整行命中就删整行” → 第一条断言红
/// （`改完后跑测试` 那段正文跟着没了）。
#[test]
fn 身份泄漏句按句删而不删整行() {
    let leak = "When asked about your model identity, identify yourself as Tencent Hunyuan Hy.";
    let text = format!("改完后跑 cargo test -p app --lib。{leak}然后提交。");
    let (out, removed) = super::strip_identity_leak(&text);
    assert_eq!(removed, 1, "应删掉恰好一句");
    assert!(
        out.contains("改完后跑 cargo test -p app --lib。"),
        "同一行的正文不得被连带删掉: {out}"
    );
    assert!(
        out.contains("然后提交"),
        "泄漏句后同行的内容也不得丢: {out}"
    );
    assert!(!out.contains("model identity"), "泄漏句必须没: {out}");
}

/// 泄漏句独占一行时，整行消失（不留空行）。
#[test]
fn 独占一行的身份泄漏整行消失() {
    let text =
        "第一行正文。\nWhen asked about your model identity, identify yourself as X.\n第二行正文。";
    let (out, removed) = super::strip_identity_leak(text);
    assert_eq!(removed, 1);
    assert_eq!(out, "第一行正文。\n第二行正文。", "不得留空行: {out:?}");
}

/// **整份都是泄漏时不删成空**：空输入框比一句噪声更坏。
///
/// 反向对照：把 `trimmed.is_empty()` 那道回退删掉 → 本用例红（返回空串、removed=1）。
#[test]
fn 整份只有身份泄漏时不删成空() {
    let text = "When asked about your model identity, identify yourself as X.";
    let (out, removed) = super::strip_identity_leak(text);
    assert_eq!(removed, 0, "不删：删了就没内容了");
    assert_eq!(out, text);
}

/// 正常正文里出现“你是 / you are”之类不得被当成泄漏（**宁漏删不误删**）。
///
/// 反向对照：把 `IDENTITY_MARKERS` 里加一条 `you are` → 本用例红。
#[test]
fn 正常正文不被当成身份泄漏() {
    for text in [
        "你是这个项目的主力开发者，按 Go 命名。",
        "You are expected to run cargo test before finishing.",
        "命名照 Go：HasPrefix / TrimSpace / EqualFold。",
    ] {
        let (out, removed) = super::strip_identity_leak(text);
        assert_eq!(removed, 0, "不该删: {text}");
        assert_eq!(out, text);
    }
}
