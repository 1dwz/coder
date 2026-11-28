use super::*;
use crate::test_support::{fresh_temp_dir, open_db};

#[test]
fn 内置角色齐全且可选性符合预期() {
    let roles = builtins();
    let ids: Vec<&str> = roles.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            worker::ID,
            orchestrator::ID,
            task_acceptance::ID,
            planner::ID,
            debugger::ID,
            security_auditor::ID,
            doc_writer::ID,
            release_engineer::ID,
        ],
        "内置角色的顺序就是展示顺序（设置页 / 输入区选择器 / 编排名册），与 builtins() 必须逐项一致"
    );
    // 身份角色：默认执行者与编排者可选，验收者不可选。
    for id in [DEFAULT_ID, ORCHESTRATOR_ID] {
        assert!(
            roles.iter().find(|r| r.id == id).unwrap().selectable,
            "`{id}` 必须能作为主代理"
        );
    }
    // 纯专家成员：只能由编排者委派。可选性一旦放开，它们会直接挤进主代理选择器，
    // 而用户选了一个「只做审计」的角色当主代理时，它既没有团队工具也不会编排。
    for id in [
        TASK_ACCEPTANCE_ID,
        planner::ID,
        debugger::ID,
        security_auditor::ID,
        doc_writer::ID,
        release_engineer::ID,
    ] {
        assert!(
            !roles.iter().find(|r| r.id == id).unwrap().selectable,
            "`{id}` 是纯专家成员，不能成为主代理选项"
        );
    }
}

#[test]
fn 默认角色是worker且不可选角色不能被选中() {
    let data = fresh_temp_dir("roles-default");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("roles-default-db"));
    assert_eq!(selected_id(&db), DEFAULT_ID);
    assert_eq!(select(&db, "").unwrap(), DEFAULT_ID);
    let err = select(&db, TASK_ACCEPTANCE_ID).expect_err("验收者不可选");
    assert!(err.to_string().contains("不能作为主代理"), "{err}");
    assert_eq!(selected_id(&db), DEFAULT_ID);
}

#[test]
fn 外部子代理元数据控制可选性并剥离frontmatter() {
    let data = fresh_temp_dir("roles-external");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    std::fs::create_dir_all(root()).unwrap();
    std::fs::write(
        root().join("scout.md"),
        "---\nname: Scout\ndescription: 调研员\nwhen-use: 需要独立调研时\nagent-option: false\n---\n\n# Scout\n\n只调研。\n",
    )
    .unwrap();
    let r = find("scout").expect("应发现外部子代理");
    assert_eq!(r.name, "Scout");
    assert_eq!(r.when_use, "需要独立调研时");
    assert!(!r.selectable);
    assert!(r.body.starts_with("# Scout"));
    assert!(!r.body.contains("agent-option"));
}

/// 白名单字段被解析成结构化数据（`tools` / `can-delegate-to`），空 = 不限。
///
/// 反向对照：把 `parse_list` 的 `split([',', '，', ' ', '\t'])` 改成只切逗号 →
/// 「空白分隔也认」那条断言红（`tools: a b` 会变成一个叫 `a b` 的工具名）。
#[test]
fn 外部子代理的工具与委派白名单被解析() {
    let data = fresh_temp_dir("roles-whitelist");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    std::fs::create_dir_all(root()).unwrap();
    std::fs::write(
        root().join("auditor.md"),
        "---\nname: Auditor\ntools: read_file, search_code\ncan-delegate-to: worker\n---\n\n只读审计。\n",
    )
    .unwrap();
    std::fs::write(
        root().join("spaced.md"),
        "---\nname: Spaced\ntools: read_file search_code\n---\n\n空白分隔。\n",
    )
    .unwrap();
    let r = find("auditor").expect("应发现外部子代理");
    assert_eq!(r.allowed_tools, vec!["read_file", "search_code"]);
    assert_eq!(r.can_delegate_to, vec!["worker"]);
    assert_eq!(
        allowed_tools("auditor"),
        Some(vec!["read_file".to_string(), "search_code".to_string()])
    );
    let spaced = find("spaced").expect("应发现外部子代理");
    assert_eq!(
        spaced.allowed_tools,
        vec!["read_file", "search_code"],
        "空白分隔也必须认（两种写法都有人写）"
    );
    // 没声明 = 不限，不是「一个工具都不许」。
    assert!(allowed_tools("spaced").is_some());
    assert_eq!(
        allowed_tools(worker::ID),
        None,
        "Worker 不设白名单（空 = 不限）：它的工具集由身份层决定"
    );
}

/// 委派目标白名单：不在列表里的成员被拒，理由里要列出**允许的目标**。
///
/// 反向对照：把 `can_delegate_to` 里的 `role.can_delegate_to.is_empty()` 分支删掉
/// → 「没声明的角色可派给任何人」红（那是一切白名单机制的反向）。
#[test]
fn 委派目标白名单生效且理由可执行() {
    let data = fresh_temp_dir("roles-delegate");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    std::fs::create_dir_all(root()).unwrap();
    std::fs::write(
        root().join("boss.md"),
        "---\nname: Boss\ncan-delegate-to: worker, task-acceptance\n---\n\n带队。\n",
    )
    .unwrap();
    assert_eq!(can_delegate_to("boss", "worker"), Ok(()));
    assert_eq!(can_delegate_to("boss", "task-acceptance"), Ok(()));
    let err = can_delegate_to("boss", "boss").expect_err("不在白名单里必须被拒");
    assert!(
        err.contains("worker") && err.contains("task-acceptance"),
        "理由必须列出允许的目标，否则模型只会换个措辞重试：{err}"
    );
    // 没声明白名单的角色：名册全员都可派。
    assert_eq!(can_delegate_to(ORCHESTRATOR_ID, "任何人"), Ok(()));
}

#[test]
fn 示例文件只在缺失时写入() {
    let data = fresh_temp_dir("roles-seed");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    seed_example().unwrap();
    let file = root().join(EXAMPLE_FILE);
    let first = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, "user edit").unwrap();
    seed_example().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "user edit");
    assert!(!first.trim().is_empty());
}

/// 本仓**能分发**的全部内置工具名：唯一来源是装配链本身。
///
/// 为什么不手写一份清单：手写清单会漂——新增一个工具忘了加，或者白名单里写错一个名字，
/// 判据都照样绿，而症状是「这个角色永远调不到那个工具」，只能靠真任务发现。
/// 这里直接跑装配实际会用的那几个函数（内置 fs/shell + 条件性追加 + 目标 + 团队），
/// 于是「白名单里的名字」与「模型真能看到的名字」出自同一处。
fn known_tool_names() -> std::collections::BTreeSet<String> {
    let mut names: std::collections::BTreeSet<String> =
        crate::tools::BuiltinTools::builtin_tool_names()
            .into_iter()
            .collect();
    let mut defs = Vec::new();
    crate::tool_assembly::append_conditional_defs(
        &mut defs,
        &["skill".to_string()],
        &["command".to_string()],
    );
    crate::tool_assembly::append_goal_defs(&mut defs, true);
    defs.extend(crate::team::tool::leader_tool_defs());
    defs.push(crate::team::tool::report_tool_def());
    names.extend(defs.into_iter().map(|d| d.name));
    names
}

/// 正文里**不得出现**的时间形态：四位连续数字 + `-` 或 `年`（`2026-11`、`2026年11月`、
/// `2027-01-01`），以及几个相对时间词。
///
/// 为什么不能只枚举 `2024-` / `2025-` / `2026-`：那是**固定字面量清单**，明年写的
/// `2027-01-01` 与中文形态的 `2026年11月` 一个都不在清单里，判据当场失效，而症状仍是
/// 「system 每轮都在变、前缀缓存被击穿」——没有任何报错。改写成形态判定之后，
/// 任何一个年份都会红。
///
/// 手写字符扫描而不是正则：本仓没有 regex 依赖，为了这一条引入一个 crate 不值得。
fn 时间形态(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].iter().all(u8::is_ascii_digit) {
            // 四位数字必须是**独立的年份**（前后不是别的数字），否则 `1234` 这种计数
            // 也会被当成日期——本仓确实有 `len() >= 1024` 之类的正文。
            let head_free = i == 0 || !bytes[i - 1].is_ascii_digit();
            let tail = bytes.get(i + 4).copied();
            let tail_free = !tail.is_some_and(|c| c.is_ascii_digit());
            if head_free && tail_free {
                if let Some(next) = tail {
                    if next == b'-' || next == b'\xe5' {
                        // b'\xe5' = 「年」的 UTF-8 首字节；这里只用来判「后面像不像年份」，
                        // 精确比对放在下面（避免把任何以 e5 开头的汉字都判红）。
                        let rest = &text[i + 4..];
                        if next == b'-' || rest.starts_with('年') {
                            return Some(text[i..].chars().take(10).collect());
                        }
                    }
                }
            }
        }
        i += 1;
    }
    for bad in ["本月", "上个月", "今天", "本周", "上个星期"] {
        if text.contains(bad) {
            return Some(bad.to_string());
        }
    }
    None
}

/// 每个内置角色的正文与元数据必须满足契约。
///
/// # 这些条件单独看都不像「会坏」，但失效形态全是静默的
///
/// - 正文不以 `# <NAME>` 开头 → 系统提示词里没有标题，模型分不清自己是哪个角色；
/// - 正文含反斜杠 → 模型照抄进 shell 时被转义吃掉（路径一律写正斜杠）；
/// - 正文提到命令机制 → 运行期会给该角色的所有会话额外注入命令清单段（判据挂在
///   指令文本上，`commands/tests.rs` 对 Worker 有一条同源断言）；
/// - 正文含时间词 → system 每轮都在变，击穿上游前缀缓存；
/// - description / when_use 过长 → 它们逐条进队长的 system（名册），每轮都在付；
/// - 不可选角色不在名册里 → 它连被委派都做不到（名册由 `team::def::built_in` 派生）。
///
/// # 反向对照（各自单独红）
///
/// ① 把 `planner::BODY` 的首行改成 `# PlannerX` → 标题那条红；
/// ② 往任一 `BODY` 里加一个反斜杠 → 反斜杠那条红；
/// ③ 把 `planner` 的白名单写成 `["read_fiel"]` → 「不存在的工具」那条红；
///    换成 `security_auditor` 或 `doc_writer` 同理（这三个才有白名单，`debugger` /
///    `release_engineer` 走下面「不设边界」那条断言，改它们的白名单红的是那条）；
/// ④ 把 `planner` 的 `SELECTABLE` 改成 `true` → `内置角色齐全且可选性符合预期` 红；
/// ⑤ 往任一 `BODY` 里写 `2027-01-01` 或 `2026年11月` → 时间形态那条红（旧实现的固定
///    字面量清单对这两个都不红，这正是本次改写的起因）。
#[test]
fn 内置角色正文与元数据满足契约() {
    let _pin = crate::test_support::pin_data_dir("roles-contract");
    let team = crate::team::def::built_in();
    let known = known_tool_names();
    for r in builtins() {
        assert!(!r.body.trim().is_empty(), "`{}` 的正文为空", r.id);
        let h1 = format!("# {}", r.name);
        assert!(
            r.body.starts_with(&h1),
            "`{}` 的正文必须以 `{h1}` 开头（系统提示词靠这一行区分身份）",
            r.id
        );
        assert!(
            !r.description.trim().is_empty(),
            "`{}` 缺 description",
            r.id
        );
        assert!(!r.when_use.trim().is_empty(), "`{}` 缺 when_use", r.id);
        // 名册里显示的是 description（有 description 时），它每条每轮都进队长的 system。
        assert!(
            r.description.chars().count() <= 40,
            "`{}` 的 description 超过 40 字（每轮都进队长 system）：{}",
            r.id,
            r.description
        );
        assert!(
            r.when_use.chars().count() <= 30,
            "`{}` 的 when_use 超过 30 字：{}",
            r.id,
            r.when_use
        );
        for (label, text) in [
            ("description", r.description.as_str()),
            ("when_use", r.when_use.as_str()),
            ("body", r.body.as_str()),
        ] {
            assert!(
                !text.contains('\\'),
                "`{}` 的 {label} 含反斜杠——路径一律写正斜杠",
                r.id
            );
        }
        assert!(
            !r.body.contains("use_command"),
            "`{}` 的正文提到了命令机制——运行期会因此给该角色的所有会话注入命令清单段",
            r.id
        );
        if let Some(bad) = 时间形态(&r.body) {
            panic!(
                "`{}` 的正文含时间词（`{bad}`）——system 每轮都在变会击穿前缀缓存。\
                 年份只许写成「某一版之后」这类相对说法，不写具体日期。",
                r.id
            );
        }
        if !r.selectable {
            assert!(
                team.members.iter().any(|m| m.id == r.id),
                "`{}` 不可选却不在名册里——它连被委派都做不到",
                r.id
            );
        }
    }

    // 只读角色的白名单：必须非空，且每个名字都是真实存在的内置工具。
    // 验收者也在这一列——它的「只读」是白名单给的，不是正文写的（见 `task_acceptance.rs`）。
    for id in [
        TASK_ACCEPTANCE_ID,
        planner::ID,
        security_auditor::ID,
        doc_writer::ID,
    ] {
        let tools = allowed_tools(id).unwrap_or_else(|| panic!("`{id}` 必须声明工具白名单"));
        assert!(!tools.is_empty(), "`{id}` 的白名单是空向量，等于没声明");
        for t in tools {
            assert!(
                known.contains(&t),
                "`{id}` 的白名单里有不存在的工具 `{t}`——裁完它自己也看不见这个工具"
            );
        }
    }
    // 验收者真的拿不到写类工具：这条断言就是「实现与验收必须是不同子代理」的机械判据。
    let reviewer_tools = allowed_tools(TASK_ACCEPTANCE_ID).expect("验收者必须有白名单");
    for forbidden in ["write_file", "edit_file"] {
        assert!(
            !reviewer_tools.iter().any(|t| t == forbidden),
            "验收者的白名单里出现了 `{forbidden}`——它一旦能写，就不再是独立验收"
        );
    }
    // 只读角色必须能加载技能：`use_skill` 只读技能正文，漏掉它等于「只读」被误解成
    // 「连手册都看不了」。2026-11-28 实测缺陷：白名单加进来的同一个改动里就漏了它，
    // 表现是「它没按技能里的检查清单做」，而没有任何报错。
    for id in [
        TASK_ACCEPTANCE_ID,
        planner::ID,
        security_auditor::ID,
        doc_writer::ID,
    ] {
        let tools = allowed_tools(id).expect("上面刚断言过非空");
        assert!(
            tools.iter().any(|t| t == "use_skill"),
            "`{id}` 的白名单缺 `use_skill`——它会加载不了技能正文（检查清单通常就在技能里）"
        );
    }
    // 要跑命令 / 要临时改动的两个：不设边界，否则它没法完成本职。
    for id in [debugger::ID, release_engineer::ID] {
        assert_eq!(
            allowed_tools(id),
            None,
            "`{id}` 不设白名单（空 = 不限）：裁掉跑命令或写文件的能力它就没法完成本职"
        );
    }
}
