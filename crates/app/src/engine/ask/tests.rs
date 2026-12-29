use super::*;

fn opts(labels: &[&str]) -> serde_json::Value {
    serde_json::json!(labels
        .iter()
        .map(|l| serde_json::json!({"label": l, "description": "说明"}))
        .collect::<Vec<_>>())
}

fn args(questions: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "questions": questions })
}

/// 一个合法问题（单测的最小夹具）。
fn one_question() -> serde_json::Value {
    serde_json::json!({
        "question": "用哪种鉴权？",
        "header": "鉴权",
        "options": opts(&["Cookie", "Bearer"]),
    })
}

fn ctx_with(handle: Option<AskHandle>) -> crate::tools::ToolContext {
    let mut ctx = crate::tools::ToolContext::new(".", false);
    ctx.ask = handle;
    ctx
}

// ------------------------------------------------------------------
// 参数校验
// ------------------------------------------------------------------

#[test]
fn 合法参数被完整解析() {
    let parsed = parse_questions(&args(serde_json::json!([
        {
            "question": "用哪种鉴权？",
            "header": "鉴权",
            "options": [
                {"label": "Cookie", "description": "浏览器自动携带", "preview": "**优点**：无感"},
                {"label": "Bearer", "description": "需要显式带上头"},
            ],
            "multiSelect": false,
        },
        {
            "question": "要开哪些功能？",
            "header": "功能",
            "options": opts(&["搜索", "导出"]),
            "multiSelect": true,
        }
    ])))
    .unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].header, "鉴权");
    assert_eq!(parsed[0].options.len(), 2);
    assert_eq!(
        parsed[0].options[0].preview.as_deref(),
        Some("**优点**：无感")
    );
    assert_eq!(parsed[0].options[1].preview, None);
    assert!(!parsed[0].multi_select);
    assert!(parsed[1].multi_select);
}

#[test]
fn 越界与非法参数被逐条拒绝() {
    // 缺 questions
    assert_eq!(
        parse_questions(&serde_json::json!({})).unwrap_err(),
        AskError::NoQuestions
    );
    // 空数组
    assert_eq!(
        parse_questions(&args(serde_json::json!([]))).unwrap_err(),
        AskError::EmptyQuestions
    );
    // 问题过多
    let many = serde_json::json!((0..MAX_QUESTIONS + 1)
        .map(|i| serde_json::json!({
            "question": format!("问题 {i}？"),
            "header": "h",
            "options": opts(&["A", "B"]),
        }))
        .collect::<Vec<_>>());
    assert_eq!(
        parse_questions(&args(many)).unwrap_err(),
        AskError::TooManyQuestions(MAX_QUESTIONS + 1)
    );
    // 选项过少
    let few = serde_json::json!([{
        "question": "只有一个选项？",
        "header": "h",
        "options": opts(&["A"]),
    }]);
    assert_eq!(
        parse_questions(&args(few)).unwrap_err(),
        AskError::TooFewOptions { index: 0, count: 1 }
    );
    // 选项过多
    let lots = serde_json::json!([{
        "question": "选项太多？",
        "header": "h",
        "options": opts(&["A", "B", "C", "D", "E"]),
    }]);
    assert_eq!(
        parse_questions(&args(lots)).unwrap_err(),
        AskError::TooManyOptions { index: 0, count: 5 }
    );
    // header 超长（按字符计数，不是字节）
    let long_header = serde_json::json!([{
        "question": "问题？",
        "header": "字".repeat(MAX_HEADER_CHARS + 1),
        "options": opts(&["A", "B"]),
    }]);
    assert!(matches!(
        parse_questions(&args(long_header)).unwrap_err(),
        AskError::TooLong {
            field: "header",
            ..
        }
    ));
    // label 超长
    let long_label = serde_json::json!([{
        "question": "问题？",
        "header": "h",
        "options": opts(&[
            &"字".repeat(MAX_LABEL_CHARS + 1),
            "B",
        ]),
    }]);
    assert!(matches!(
        parse_questions(&args(long_label)).unwrap_err(),
        AskError::TooLong {
            field: "options[].label",
            ..
        }
    ));
    // 空字段
    let blank = serde_json::json!([{
        "question": "   ",
        "header": "h",
        "options": opts(&["A", "B"]),
    }]);
    assert_eq!(
        parse_questions(&args(blank)).unwrap_err(),
        AskError::BlankField {
            index: 0,
            field: "question"
        }
    );
}

#[test]
fn 保留标签与重复标签被拒且报错可读() {
    for reserved in RESERVED_LABELS {
        let bad = serde_json::json!([{
            "question": "问题？",
            "header": "h",
            "options": opts(&[reserved, "B"]),
        }]);
        let err = parse_questions(&args(bad)).unwrap_err();
        assert_eq!(
            err,
            AskError::ReservedLabel {
                index: 0,
                label: reserved.to_string()
            }
        );
        let msg = err.message();
        assert!(
            msg.contains(CUSTOM_LABEL),
            "报错必须告诉模型不要写哪一行: {msg}"
        );
        assert!(msg.contains("请"), "报错要给出下一步: {msg}");
    }
    let dup = serde_json::json!([{
        "question": "问题？",
        "header": "h",
        "options": opts(&["A", "A"]),
    }]);
    assert!(parse_questions(&args(dup))
        .unwrap_err()
        .message()
        .contains("无法区分"));
    // 重复问题
    let dup_q = serde_json::json!([one_question(), one_question()]);
    assert!(matches!(
        parse_questions(&args(dup_q)).unwrap_err(),
        AskError::DuplicateQuestion(_)
    ));
}

#[test]
fn 工具定义与常量保持同步() {
    let def = tool_def_def();
    assert_eq!(def.name, TOOL_NAME);
    // 描述的时限必须来自常量（防止改了 ANSWER_TIMEOUT_SECS 而描述仍说谎）
    assert!(
        def.description
            .contains(&format!("{} 分钟", ANSWER_TIMEOUT_SECS / 60)),
        "工具描述必须写明真实时限: {}",
        def.description
    );
    // 真实等待上限是设置项 `ask_timeout_secs`（缺省 30 分钟、钳 10 秒–24 小时，见
    // `setting_ask_timeout`）——描述写「最长 30 分钟」在用户改过设置后就是假话。
    assert!(
        def.description.contains("ask_timeout_secs"),
        "描述必须说明等待上限由设置项决定: {}",
        def.description
    );
    assert!(
        !def.description
            .contains(&format!("最长 {} 分钟", ANSWER_TIMEOUT_SECS / 60)),
        "描述不得把默认值说成「最长」: {}",
        def.description
    );
    // **分档说明必须只讲真实存在的那一档**：跨会话唤醒轮曾把时限钳到 120 秒，
    // 那个子系统已移除；描述里若仍写着「唤醒轮只有 N 秒」，模型会以为存在一个
    // 宿主从不下发的短时限、从而错判「用户只是慢」的边界。
    assert!(
        !def.description.contains("跨会话"),
        "描述里不得再出现已移除的跨会话分档: {}",
        def.description
    );
    // 保留标签也要出现在描述里（模型才会回避它）
    assert!(def.description.contains(CUSTOM_LABEL));
    assert_eq!(
        def.parameters["properties"]["questions"]["maxItems"],
        serde_json::json!(MAX_QUESTIONS)
    );
    assert_eq!(
        def.parameters["properties"]["questions"]["items"]["properties"]["options"]["minItems"],
        serde_json::json!(MIN_OPTIONS)
    );
}

// ------------------------------------------------------------------
// 回答渲染
// ------------------------------------------------------------------

fn questions() -> Vec<AskQuestion> {
    parse_questions(&args(serde_json::json!([
        {"question": "用哪种鉴权？", "header": "鉴权", "options": opts(&["Cookie", "Bearer"])},
        {"question": "要开哪些功能？", "header": "功能", "options": opts(&["搜索", "导出"]), "multiSelect": true},
    ])))
    .unwrap()
}

#[test]
fn 信封含问答对与备注且顺序稳定() {
    let sub = Submission {
        cancelled: false,
        note: " 顺手把文档也更新一下 ".into(),
        // 故意乱序提交：输出必须按问题下标排序
        answers: vec![
            AnswerReq {
                question_index: 1,
                selected: vec!["搜索".into(), "导出".into()],
                custom: String::new(),
            },
            AnswerReq {
                question_index: 0,
                selected: vec!["Cookie".into()],
                custom: String::new(),
            },
        ],
    };
    let text = render_answer(&questions(), &sub).unwrap();
    let first = text.find("用哪种鉴权？").expect("含第一个问题");
    let second = text.find("要开哪些功能？").expect("含第二个问题");
    assert!(first < second, "问题顺序必须按下标: {text}");
    assert!(text.contains("\"用哪种鉴权？\" = \"Cookie\""), "{text}");
    assert!(text.contains("\"搜索、导出\"（多选）"), "{text}");
    assert!(
        text.contains("用户补充说明：顺手把文档也更新一下"),
        "{text}"
    );
    assert!(text.contains("不要再重复提问同一问题"), "{text}");
    assert!(!text.contains("  "), "不得把首尾空白带进正文: {text:?}");
}

#[test]
fn 自行输入优先于勾选且单独提交也算作答() {
    let sub = Submission {
        cancelled: false,
        note: String::new(),
        answers: vec![AnswerReq {
            question_index: 0,
            selected: vec!["Cookie".into()],
            custom: " 用双向 TLS ".into(),
        }],
    };
    let text = render_answer(&questions(), &sub).unwrap();
    assert!(text.contains("\"用双向 TLS\"（自行输入）"), "{text}");
    assert!(!text.contains("Cookie"), "自行输入应优先于勾选: {text}");
    // 只填备注、一个选项都没选：也算作答（否则用户想补充说明时只能写选项）
    let note_only = Submission {
        cancelled: false,
        note: "都行，你决定".into(),
        answers: vec![],
    };
    let text = render_answer(&questions(), &note_only).unwrap();
    assert!(text.contains("（用户未选择任何选项）"), "{text}");
    assert!(text.contains("都行，你决定"), "{text}");
}

#[test]
fn 部分作答必须点名未答的问题() {
    // 用户只答了第 0 题，第 1 题没动。
    let sub = Submission {
        cancelled: false,
        note: String::new(),
        answers: vec![AnswerReq {
            question_index: 0,
            selected: vec!["Cookie".into()],
            custom: String::new(),
        }],
    };
    let text = render_answer(&questions(), &sub).unwrap();
    assert!(text.contains("\"用哪种鉴权？\" = \"Cookie\""), "{text}");
    // 未答的那一条必须**逐字点名**：只写「其余未答」等于抽掉了模型判断的依据。
    assert!(
        text.contains("要开哪些功能？"),
        "未作答的问题必须被点名出来（旧实现静默跳过，模型分不清「用户只想要这一项」\
         与「用户只答了一半」）: {text}"
    );
    assert!(text.contains("未回答的问题"), "{text}");
    assert!(text.contains("共 1 个"), "{text}");
    // 已答的那条不得被误列进未答清单（按文本匹配会踩：两条提问字面可能相同）
    let missing_section = text.split("未回答的问题").nth(1).unwrap_or_default();
    assert!(
        !missing_section.contains("用哪种鉴权？"),
        "已作答的问题不得出现在未答清单里: {text}"
    );
    // 部分作答的默认值必须与「整次落空」不同：整次落空说「按你的判断继续」，
    // 部分落空只能说「按已作答的部分继续」——否则模型会拿 1 个答案去做需要 2 个的决定。
    assert!(text.contains("只按已作答的部分继续"), "{text}");
    assert!(
        !text.contains("不要再重复提问同一问题"),
        "部分作答时不能笼统说「不要重复提问」——未答项恰恰可能是需要问的: {text}"
    );
}

#[test]
fn 全部作答时不出现未答清单() {
    // 反向对照的锚点：把 render_answer 里的 missing 分支删掉，上面那条会红，这条不会。
    let sub = Submission {
        cancelled: false,
        note: String::new(),
        answers: vec![
            AnswerReq {
                question_index: 0,
                selected: vec!["Cookie".into()],
                custom: String::new(),
            },
            AnswerReq {
                question_index: 1,
                selected: vec!["搜索".into()],
                custom: String::new(),
            },
        ],
    };
    let text = render_answer(&questions(), &sub).unwrap();
    assert!(
        !text.contains("未回答的问题"),
        "全部答完不该有未答清单: {text}"
    );
    assert!(text.contains("不要再重复提问同一问题"), "{text}");
}

#[test]
fn 拒绝与空提交收敛为同一句且都给出下一步() {
    let cancelled = Submission {
        cancelled: true,
        note: String::new(),
        answers: vec![],
    };
    let empty = Submission::default();
    let a = render_answer(&questions(), &cancelled).unwrap_err();
    let b = render_answer(&questions(), &empty).unwrap_err();
    assert_eq!(a, b, "两种「没拿到信息」必须给出同一个信号");
    assert!(a.contains("不要重复提问"), "{a}");
    assert!(a.contains("交付说明"), "要给出下一步: {a}");
    // 不可逆动作的拒答默认值必须是「不做」。只写「按你的判断继续」会在
    // 「要不要删掉旧数据」这类问上把「不做」变成「删」——那正是这条默认值存在的理由。
    assert!(
        a.contains("不可逆") && a.contains("不做"),
        "拒答时必须给不可逆动作一个「不做」默认值: {a}"
    );
    // 取消时用户的备注也要带到模型侧
    let with_note = Submission {
        cancelled: true,
        note: "先别动数据库".into(),
        answers: vec![],
    };
    assert!(render_answer(&questions(), &with_note)
        .unwrap_err()
        .contains("先别动数据库"));
}

#[test]
fn 提交校验拦住越界与未知选项() {
    let qs = questions();
    // 越界下标
    let bad_index = Submission {
        answers: vec![AnswerReq {
            question_index: 9,
            selected: vec![],
            custom: "x".into(),
        }],
        ..Default::default()
    };
    assert!(validate_submission(&qs, &bad_index)
        .unwrap_err()
        .contains("超出范围"));
    // 未知选项（前端提交的选项可能已过期）
    let bad_label = Submission {
        answers: vec![AnswerReq {
            question_index: 0,
            selected: vec!["不存在的选项".into()],
            custom: String::new(),
        }],
        ..Default::default()
    };
    assert!(validate_submission(&qs, &bad_label)
        .unwrap_err()
        .contains("没有名为"));
    // 单选问题给了两个选项
    let too_many = Submission {
        answers: vec![AnswerReq {
            question_index: 0,
            selected: vec!["Cookie".into(), "Bearer".into()],
            custom: String::new(),
        }],
        ..Default::default()
    };
    assert!(validate_submission(&qs, &too_many)
        .unwrap_err()
        .contains("是单选"));
    // 合法：多选问题给两个
    let ok = Submission {
        answers: vec![AnswerReq {
            question_index: 1,
            selected: vec!["搜索".into(), "导出".into()],
            custom: String::new(),
        }],
        ..Default::default()
    };
    assert!(validate_submission(&qs, &ok).is_ok());
}

// ------------------------------------------------------------------
// 注册表
// ------------------------------------------------------------------

#[test]
fn 守卫自清理且容量有界() {
    let reg = AskRegistry::new();
    let qs = Arc::new(questions());
    let waiter = reg.begin("call-1", "run-1", Arc::clone(&qs)).unwrap();
    assert_eq!(reg.stats().pending, 1);
    // 同一 call_id 重复登记必须被拒（宿主缺陷的可观测形式）
    assert_eq!(
        reg.begin("call-1", "run-1", Arc::clone(&qs)).unwrap_err(),
        BeginError::AlreadyPending
    );
    // drop 等待端 = 工具被取消/超时 → 条目必须自己消失
    drop(waiter);
    assert_eq!(reg.stats().pending, 0, "守卫必须在 drop 时摘掉条目");
    // 摘掉之后同一 call_id 可以再次登记（不会残留旧条目）
    let _w = reg.begin("call-1", "run-1", Arc::clone(&qs)).unwrap();
    assert_eq!(reg.stats().pending, 1);
}

#[test]
fn 挂起提问按_run_去重上报() {
    let reg = AskRegistry::new();
    let qs = Arc::new(questions());
    let a = reg.begin("c1", "run-a", Arc::clone(&qs)).unwrap();
    let b = reg.begin("c2", "run-a", Arc::clone(&qs)).unwrap();
    let c = reg.begin("c3", "run-b", Arc::clone(&qs)).unwrap();
    let ids = reg.pending_run_ids();
    assert_eq!(ids.len(), 2, "同一 run 的两个提问只报一次");
    assert!(ids.contains("run-a") && ids.contains("run-b"));
    // 同一 run 还有另一条挂起 → 不能提前消失
    drop(a);
    assert!(reg.pending_run_ids().contains("run-a"));
    drop(b);
    assert!(!reg.pending_run_ids().contains("run-a"));
    drop(c);
    assert!(reg.pending_run_ids().is_empty());
}

#[test]
fn 挂起提问正文取第一个问题且随_run_去重() {
    let reg = AskRegistry::new();
    let qs = Arc::new(questions());
    let a = reg.begin("c1", "run-a", Arc::clone(&qs)).unwrap();
    let b = reg.begin("c2", "run-a", Arc::clone(&qs)).unwrap();
    let c = reg.begin("c3", "run-b", Arc::clone(&qs)).unwrap();
    let texts = reg.pending_ask_texts();
    assert_eq!(texts.get("run-a").map(String::as_str), Some("用哪种鉴权？"));
    assert_eq!(texts.get("run-b").map(String::as_str), Some("用哪种鉴权？"));
    assert_eq!(texts.len(), 2);
    drop(a);
    drop(b);
    assert!(!reg.pending_ask_texts().contains_key("run-a"));
    drop(c);
    assert!(reg.pending_ask_texts().is_empty());
}

#[tokio::test]
async fn 达到上限时拒绝新提问而不是驱逐旧的() {
    let reg = AskRegistry::new();
    let qs = Arc::new(questions());
    let mut held = Vec::new();
    for i in 0..MAX_PENDING_ASKS {
        held.push(
            reg.begin(&format!("call-{i}"), "run-1", Arc::clone(&qs))
                .unwrap(),
        );
    }
    assert_eq!(reg.stats().pending, MAX_PENDING_ASKS);
    assert_eq!(
        reg.begin("call-overflow", "run-1", Arc::clone(&qs))
            .unwrap_err(),
        BeginError::Full
    );
    // 溢出时不得动到已挂起的那些：随便挑一条投递，必须还能送达
    let sub = Submission {
        answers: vec![AnswerReq {
            question_index: 0,
            selected: vec!["Cookie".into()],
            custom: String::new(),
        }],
        ..Default::default()
    };
    reg.submit("call-0", "run-1", &sub).unwrap();
    assert_eq!(reg.stats().pending, MAX_PENDING_ASKS - 1);
    assert_eq!(reg.stats().answered_total, 1);
    assert!(reg.begin("call-overflow", "run-1", Arc::clone(&qs)).is_ok());
}

#[tokio::test]
async fn 投递校验与归属检查都在摘除之前() {
    let reg = AskRegistry::new();
    let qs = Arc::new(questions());
    let mut w = reg.begin("c1", "run-1", Arc::clone(&qs)).unwrap();
    // 归属不对：拒绝，且条目仍在（否则正确的那次提交就再也送不到了）
    let ok_sub = Submission {
        answers: vec![AnswerReq {
            question_index: 0,
            selected: vec!["Cookie".into()],
            custom: String::new(),
        }],
        ..Default::default()
    };
    assert_eq!(
        reg.submit("c1", "run-other", &ok_sub).unwrap_err(),
        SubmitError::RunMismatch
    );
    assert_eq!(reg.stats().pending, 1);
    // 载荷非法：拒绝，条目仍在
    let bad = Submission {
        answers: vec![AnswerReq {
            question_index: 0,
            selected: vec!["不存在".into()],
            custom: String::new(),
        }],
        ..Default::default()
    };
    assert!(matches!(
        reg.submit("c1", "run-1", &bad).unwrap_err(),
        SubmitError::Rejected(_)
    ));
    assert_eq!(reg.stats().pending, 1);
    // 正确提交：送达并摘除
    assert!(reg.submit("c1", "run-1", &ok_sub).is_ok());
    assert_eq!(reg.stats().pending, 0);
    assert!(w.rx.try_recv().is_ok(), "等待端必须收到回答");
    // 同一个 call_id 再投一次：已不存在
    assert_eq!(
        reg.submit("c1", "run-1", &ok_sub).unwrap_err(),
        SubmitError::NotFound
    );
}

// ------------------------------------------------------------------
// 执行（含阻塞与超时）
// ------------------------------------------------------------------

#[tokio::test]
async fn 无交互界面时如实拒绝而不是白等() {
    let r = execute(
        ctx_with(None).ask.as_ref(),
        &args(serde_json::json!([one_question()])),
        Duration::from_millis(50),
    )
    .await;
    assert!(!r.ok);
    let msg = r.error.unwrap_or_default();
    assert!(msg.contains("没有交互界面"), "{msg}");
    assert!(msg.contains("交付说明"), "要给出替代做法: {msg}");
}

#[tokio::test]
async fn 参数非法时立即返回错误而不登记等待() {
    let reg = AskRegistry::new();
    let ctx = ctx_with(Some(AskHandle {
        registry: Arc::clone(&reg),
        run_id: "run-1".into(),
        call_id: "c1".into(),
    }));
    let r = execute(
        ctx.ask.as_ref(),
        &serde_json::json!({ "questions": [] }),
        Duration::from_secs(5),
    )
    .await;
    assert!(!r.ok);
    assert!(r.error.unwrap_or_default().contains("questions 不能为空"));
    assert_eq!(reg.stats().pending, 0, "校验失败不得留下挂起条目");
}

#[tokio::test]
async fn 提交后工具返回问答信封() {
    let reg = AskRegistry::new();
    let ctx = ctx_with(Some(AskHandle {
        registry: Arc::clone(&reg),
        run_id: "run-1".into(),
        call_id: "c1".into(),
    }));
    let args = args(serde_json::json!([one_question()]));
    let answer = tokio::spawn(async move {
        // 等工具登记完成再投递（模拟用户点提交）
        for _ in 0..100 {
            if reg.stats().pending == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        reg.submit(
            "c1",
            "run-1",
            &Submission {
                answers: vec![AnswerReq {
                    question_index: 0,
                    selected: vec!["Bearer".into()],
                    custom: String::new(),
                }],
                ..Default::default()
            },
        )
    });
    let r = execute(ctx.ask.as_ref(), &args, Duration::from_secs(5)).await;
    answer.await.unwrap().unwrap();
    assert!(r.ok, "应返回成功: {:?}", r.error);
    let out = r.output.unwrap_or_default();
    assert!(out.contains("\"用哪种鉴权？\" = \"Bearer\""), "{out}");
}

#[tokio::test]
async fn 超时返回可执行的说明且不残留条目() {
    let reg = AskRegistry::new();
    let ctx = ctx_with(Some(AskHandle {
        registry: Arc::clone(&reg),
        run_id: "run-1".into(),
        call_id: "c1".into(),
    }));
    let r = execute(
        ctx.ask.as_ref(),
        &args(serde_json::json!([one_question()])),
        Duration::from_millis(80),
    )
    .await;
    assert!(!r.ok);
    let msg = r.error.unwrap_or_default();
    assert!(msg.contains("超时"), "{msg}");
    assert!(msg.contains("作废"), "{msg}");
    // **报实际生效的时限，不报常量**：这里传的是 80ms，文案必须说 80 毫秒级的话，
    // 而不是常量的「30 分钟」。旧实现写死 `ANSWER_TIMEOUT_SECS / 60`，于是跨会话唤醒轮
    // 里模型读到「30 分钟超时」而实际只等了 2 分钟——它会据此判断「用户只是慢」，
    // 更倾向于等而不是带着假设继续。
    assert!(
        msg.contains("80 毫秒"),
        "时限必须来自实参（80ms），且不得退化成「0 秒」，实际文案: {msg}"
    );
    assert!(
        !msg.contains("30 分钟"),
        "不得报常量的 30 分钟（本次实际只有 80ms）: {msg}"
    );
    assert_eq!(reg.stats().pending, 0, "超时后不得残留挂起条目");
}

#[tokio::test]
async fn 取消即丢弃future时条目随之释放() {
    let reg = AskRegistry::new();
    let ctx = Arc::new(ctx_with(Some(AskHandle {
        registry: Arc::clone(&reg),
        run_id: "run-1".into(),
        call_id: "c1".into(),
    })));
    let args = Arc::new(args(serde_json::json!([one_question()])));
    // agent 循环用 select! 与取消信号竞速：取消即 drop 工具 future。
    // 这里直接模拟那一刻，验证守卫把登记也一起收走（否则就是条目泄漏）。
    let fut = {
        let ctx = Arc::clone(&ctx);
        let args = Arc::clone(&args);
        async move { execute(ctx.ask.as_ref(), &args, Duration::from_secs(30)).await }
    };
    let handle = tokio::spawn(fut);
    for _ in 0..100 {
        if reg.stats().pending == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(reg.stats().pending, 1);
    handle.abort();
    let _ = handle.await;
    for _ in 0..100 {
        if reg.stats().pending == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(reg.stats().pending, 0, "future 被丢弃后条目必须释放");
}
