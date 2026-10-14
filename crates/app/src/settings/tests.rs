//! `settings` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

fn model(name: &str, base: &str) -> ModelCfg {
    ModelCfg {
        name: name.into(),
        base_url: base.into(),
        api_key: String::new(),
        model: format!("{name}-id"),
        context_window: 0,
        max_tokens: 0,
        vision: false,
        ..ModelCfg::default()
    }
}

fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
    crate::test_support::db(name)
}

/// 会话级模型解析优先级：会话指定优先于默认；未指定回退默认；
/// 会话指定的模型**已失效**（被删/改名/停用）时回落默认而非返回 None。
#[test]
fn 会话级模型解析_优先级与失效回落() {
    let (db, dir) = tmp_db("coder-test-active-model-session");
    let models = vec![model("A", "http://a"), model("B", "http://b")];
    save_models(&db, &models, "A").unwrap();
    // 未指定会话 → 默认 A
    assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "A");
    assert_eq!(active_model(&db).unwrap().name, "A");
    // 会话 s1 指定 B → 会话级优先
    crate::session_models::set(&db, "s1", "B").unwrap();
    assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "B");
    // 另一会话 s2 不受影响（隔离）
    assert_eq!(active_model_for_session(&db, Some("s2")).unwrap().name, "A");
    // 全局仍为 A
    assert_eq!(active_model(&db).unwrap().name, "A");
    // 会话指定了不存在的模型名 → 回退默认（不返回 None）
    crate::session_models::set(&db, "s1", "不存在的模型").unwrap();
    assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "A");
    // 会话指定到一个已停用（base_url 为空）的模型 → **跳过它**并回落默认，
    // 且如实记一条 problem（旧行为是整体视作未配置、返回 None；那会让一处配置写错
    // 就把整个会话的模型能力抹掉，而用户只会看到「我配了却不生效」）。
    let models = vec![model("A", "http://a"), model("C", "")];
    save_models(&db, &models, "A").unwrap();
    crate::session_models::set(&db, "s1", "C").unwrap();
    let r = resolve_model(
        &db,
        Purpose::Chat {
            session_id: Some("s1"),
        },
    );
    assert_eq!(r.model.unwrap().name, "A", "停用的会话模型应回落默认");
    assert_eq!(r.source, Some(ModelSource::Default));
    assert!(
        r.problems
            .iter()
            .any(|p| p.contains("C") && p.contains("停用")),
        "失效绑定必须如实上报: {:?}",
        r.problems
    );
    // None 会话 = 纯全局
    assert_eq!(active_model_for_session(&db, None).unwrap().name, "A");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 没有任何可用模型时 `resolve_model` 给出 `None`（mock 模式），而不是报错或 panic。
#[test]
fn 无可用模型时返回None() {
    let (db, dir) = tmp_db("coder-test-model-none");
    assert!(resolve_model(&db, Purpose::Chat { session_id: None })
        .model
        .is_none());
    // 有模型但都被停用 → 同样 None，且不静默（problems 会带出来）
    save_models(&db, &[model("A", "")], "A").unwrap();
    let r = resolve_model(&db, Purpose::Chat { session_id: None });
    assert!(r.model.is_none());
    assert!(r.source.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子代理解析链：**类型专属 > 子代理默认 > 父会话级 > 默认模型**，逐层可覆盖、空串跟随。
///
/// 这条链是本功能的核心契约：四层各有唯一用途，任何一层被跳过都必须能被断言到。
#[test]
fn 子代理模型链逐层覆盖() {
    let (db, dir) = tmp_db("coder-test-subagent-chain");
    save_models(
        &db,
        &[
            model("默认", "http://d"),
            model("子代理默认", "http://s"),
            model("研究专用", "http://r"),
            model("父会话专用", "http://p"),
        ],
        "默认",
    )
    .unwrap();

    let sub = |_db: &Db| Purpose::Subagent {
        agent_type: "research",
        parent_session_id: "父会话",
    };
    // ① 全空 → 默认模型
    let r = resolve_model(&db, sub(&db));
    assert_eq!(r.model.unwrap().name, "默认");
    assert_eq!(r.source, Some(ModelSource::Default));

    // ② 父会话级指定 → 子代理跟随父会话（历史实现做不到这点：子代理会落回默认，
    //    用户看到的是「父会话选了模型、子代理没用它」）
    crate::session_models::set(&db, "父会话", "父会话专用").unwrap();
    let r = resolve_model(&db, sub(&db));
    assert_eq!(r.model.unwrap().name, "父会话专用");
    assert_eq!(r.source, Some(ModelSource::ParentSession));

    // ③ 子代理默认 → 覆盖父会话
    let mut m = crate::subagent_models::SubagentModels {
        default: "子代理默认".into(),
        ..Default::default()
    };
    crate::subagent_models::save(&db, &m).unwrap();
    let r = resolve_model(&db, sub(&db));
    assert_eq!(r.model.unwrap().name, "子代理默认");
    assert_eq!(r.source, Some(ModelSource::SubagentDefault));

    // ④ 类型专属 → 覆盖子代理默认
    m.types.insert("research".into(), "研究专用".into());
    crate::subagent_models::save(&db, &m).unwrap();
    let r = resolve_model(&db, sub(&db));
    assert_eq!(r.model.unwrap().name, "研究专用");
    assert_eq!(r.source, Some(ModelSource::SubagentType));

    // ⑤ 别的类型不受影响 → 仍走子代理默认
    let other = Purpose::Subagent {
        agent_type: "general",
        parent_session_id: "父会话",
    };
    let r = resolve_model(&db, other);
    assert_eq!(r.model.unwrap().name, "子代理默认");
    assert_eq!(r.source, Some(ModelSource::SubagentDefault));

    // ⑥ 清掉子代理两层 → 回到父会话级
    crate::subagent_models::save(&db, &crate::subagent_models::SubagentModels::default()).unwrap();
    let r = resolve_model(&db, sub(&db));
    assert_eq!(r.model.unwrap().name, "父会话专用");
    assert_eq!(r.source, Some(ModelSource::ParentSession));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 执行期覆盖（`subagent_model_override`）必须与展示用解析（`resolve_model`）
/// **给出同一个答案**——两者分叉就等于「界面说到 A、实际用 B」，那是本功能最坏的失效形态。
#[test]
fn 执行期覆盖与展示解析同值() {
    let (db, dir) = tmp_db("coder-test-subagent-override-agree");
    save_models(
        &db,
        &[
            model("默认", "http://d"),
            model("子代理默认", "http://s"),
            model("研究专用", "http://r"),
            model("父会话专用", "http://p"),
        ],
        "默认",
    )
    .unwrap();
    crate::session_models::set(&db, "父会话", "父会话专用").unwrap();

    let cases: Vec<(Option<&str>, Option<&str>, &str)> = vec![
        // (子代理默认, 类型专属, 期望生效的模型名)
        (None, None, "父会话专用"),
        (Some("子代理默认"), None, "子代理默认"),
        (Some("子代理默认"), Some("研究专用"), "研究专用"),
    ];
    for (default, type_pick, want) in cases {
        let mut m = crate::subagent_models::SubagentModels {
            default: default.unwrap_or("").into(),
            ..Default::default()
        };
        if let Some(t) = type_pick {
            m.types.insert("research".into(), t.into());
        }
        crate::subagent_models::save(&db, &m).unwrap();

        let shown = resolve_model(
            &db,
            Purpose::Subagent {
                agent_type: "research",
                parent_session_id: "父会话",
            },
        );
        let used = subagent_model_override(&db, "research", "父会话");
        assert_eq!(
            shown.model.unwrap().name,
            want,
            "展示解析错了（default={default:?} type={type_pick:?}）"
        );
        assert_eq!(
            used.as_deref(),
            Some(want),
            "执行期覆盖与展示解析必须同值（default={default:?} type={type_pick:?}）"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 停用/失效的子代理绑定被跳过并记 problem，且**不阻塞**整条链（继续往下找）。
#[test]
fn 子代理失效绑定被跳过并上报() {
    let (db, dir) = tmp_db("coder-test-subagent-invalid");
    save_models(&db, &[model("默认", "http://d")], "默认").unwrap();
    let mut m = crate::subagent_models::SubagentModels {
        default: "不存在的模型".into(),
        ..Default::default()
    };
    m.types.insert("research".into(), "默认".into());
    crate::subagent_models::save(&db, &m).unwrap();

    // 类型专属命中 → 生效；子代理默认那条无效不该影响它
    let r = resolve_model(
        &db,
        Purpose::Subagent {
            agent_type: "research",
            parent_session_id: "父会话",
        },
    );
    assert_eq!(r.model.unwrap().name, "默认");
    assert_eq!(r.source, Some(ModelSource::SubagentType));

    // 换个类型：子代理默认无效 → 跳过 → 回落默认模型，并报出失效绑定
    let r = resolve_model(
        &db,
        Purpose::Subagent {
            agent_type: "general",
            parent_session_id: "父会话",
        },
    );
    assert_eq!(r.model.unwrap().name, "默认");
    assert_eq!(r.source, Some(ModelSource::Default));
    assert!(
        r.problems.iter().any(|p| p.contains("不存在的模型")),
        "无效绑定必须上报: {:?}",
        r.problems
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 思考字段的归一：等级大小写归一、未知值回落「未指定」，能力声明归一为标准写法。
/// 宽容是刻意的——这些字段只影响请求体的可选项，写错不该让整个模型不可用。
#[test]
fn 思考字段归一与未知值宽容() {
    let (db, dir) = tmp_db("coder-test-thinking-normalize");
    db.set_setting(
        "llm_models",
        r#"[{"name":"A","base_url":"http://a","thinking_level":"MAX","thinking_map":" high , low=low1 ",
             "thinking_format":"DEEPSEEK","effort_mode":"乱写"},
            {"name":"B","base_url":"http://b","thinking_level":"ultra","thinking_map":"随便写的"}]"#,
    )
    .unwrap();
    let models = load_models(&db);
    assert_eq!(models[0].thinking_level, "max", "等级大小写归一");
    assert_eq!(
        models[0].thinking_map, "low=low1,high",
        "能力声明归一（去空白并按等级从低到高排序）"
    );
    assert_eq!(models[0].thinking_format, "deepseek");
    assert_eq!(models[0].effort_mode, "auto", "未知 effort 模式 → auto");
    assert_eq!(models[1].thinking_level, "", "未知等级 → 不指定等级");
    assert_eq!(
        models[1].thinking_map, "",
        "能力声明全是非法项 → 回到未声明"
    );
    // 老库（没有这些字段）读回来必须是默认值，而不是空串以外的怪值
    db.set_setting("llm_models", r#"[{"name":"A","base_url":"http://a"}]"#)
        .unwrap();
    let m = load_models(&db);
    assert_eq!(m[0].thinking_level, "");
    assert_eq!(m[0].thinking_format, "auto");
    assert_eq!(m[0].effort_mode, "auto");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧的「开关 + 等级」两字段必须被迁移成新的单一等级维度，且**只迁移一次**
/// （迁移后落盘只剩新字段，旧字段不再写回）。
#[test]
fn 旧思考字段迁移为单一等级维度() {
    let (db, dir) = tmp_db("coder-test-thinking-migrate");
    db.set_setting(
        "llm_models",
        r#"[{"name":"A","base_url":"http://a","thinking":"off","thinking_effort":"max"},
            {"name":"B","base_url":"http://b","thinking":"on","thinking_effort":"HIGH"},
            {"name":"C","base_url":"http://c","thinking":"on","thinking_effort":""},
            {"name":"D","base_url":"http://d","thinking":"随便","thinking_effort":"ultra"}]"#,
    )
    .unwrap();
    let models = load_models(&db);
    assert_eq!(models[0].thinking_level, "off", "关掉的开关 → off 等级");
    assert_eq!(models[1].thinking_level, "high", "开关 + 等级 → 该等级");
    assert_eq!(
        models[2].thinking_level, "",
        "开关开 + 无等级 → 不指定（跟随上游）"
    );
    assert_eq!(models[3].thinking_level, "", "两个旧字段都非法 → 不指定");
    // 迁移后落盘不再带旧字段（否则每次读都要再迁移一次）
    save_models(&db, &models, "A").unwrap();
    let raw = db.get_setting("llm_models").unwrap().unwrap();
    assert!(!raw.contains("\"thinking\""), "旧字段不得再写回: {raw}");
    assert!(!raw.contains("thinking_effort"), "旧字段不得再写回: {raw}");
    // 迁移幂等：再读一次结果不变
    assert_eq!(load_models(&db)[0].thinking_level, "off");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 等级 → 传输计划的每一步（能力收敛 + 格式/effort 探测 + 预算收敛）都由
/// 模型设置驱动：这条用例钉住「设置里的四个字符串 θ 真的影响了请求计划」。
#[test]
fn 模型设置驱动传输计划() {
    let mut cfg = model("A", "http://127.0.0.1:3099/v1");
    cfg.model = "deepseek-v4-pro".into();
    cfg.max_tokens = 4_096;
    cfg.thinking_level = "max".into();
    cfg.thinking_map = "off,low,high".into();
    cfg.thinking_format = "auto".into();
    cfg.normalize();
    let plan = crate::thinking::Plan::from_model(&cfg);
    assert_eq!(
        plan.level,
        Some(crate::thinking::Level::High),
        "max 不在能力集里 → 收敛到 high"
    );
    assert_eq!(
        plan.format,
        crate::thinking::Format::Deepseek,
        "按模型名探测出 deepseek 格式"
    );
    assert!(plan.effort);

    // 未指定等级 → 完全不干预上游
    cfg.thinking_level = String::new();
    cfg.normalize();
    assert!(crate::thinking::Plan::from_model(&cfg).is_follow());
}

/// 引用计数：界面据此提示「删这个模型会影响哪些用途」。
#[test]
fn 引用计数覆盖各用途() {
    let (db, dir) = tmp_db("coder-test-model-refs");
    save_models(&db, &[model("A", "http://a"), model("B", "http://b")], "A").unwrap();
    crate::subagent_models::save(
        &db,
        &crate::subagent_models::SubagentModels {
            default: "A".into(),
            types: [("research".to_string(), "B".to_string())].into(),
        },
    )
    .unwrap();
    let refs = references(&db, &["general".into(), "research".into()]);
    assert_eq!(
        refs.get("A").unwrap(),
        &vec!["子代理默认".to_string(), "默认模型".to_string()]
    );
    assert_eq!(
        refs.get("B").unwrap(),
        &vec!["子代理：research".to_string()]
    );
    // 未被引用的模型不出现在表里（界面据此显示「未被引用」）
    assert!(!refs.contains_key("C"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 保存斜杠模型名并清理首尾空白() {
    let (db, dir) = tmp_db("coder-test-model-name-slash");
    let models = vec![model(" sensenova/deepseek-flash ", "http://example.test")];

    save_models(&db, &models, " sensenova/deepseek-flash ").unwrap();

    let saved = load_models(&db);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name, "sensenova/deepseek-flash");
    assert_eq!(get(&db, "llm_active"), "sensenova/deepseek-flash");
    assert_eq!(active_model(&db).unwrap().name, "sensenova/deepseek-flash");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧的「最大迭代次数」（`max_iterations`）设置已**彻底移除**：
/// 一次对话的调用次数不再设任何上限，也不再提供/读取该设置项。
/// 库里即使残留旧键也会被忽略（没有任何读取入口）。
#[test]
fn 迭代次数设置已彻底移除() {
    let (db, dir) = tmp_db("coder-test-max-iter");
    // 残留旧键不得影响任何设置读取（本测试编译通过本身即证明 API 已删）
    db.set_setting("max_iterations", "5").unwrap();
    assert!(load_models(&db).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 自述事实是 `ModelCfg` 的**纯投影**：只 `trim`、原样透传能力位，
/// 不做任何展示决策（「上游 id 与配置名相同就不写」在渲染侧，见 `prompt_render::env_text`）。
///
/// 反向对照：把 `identity()` 里的 `trim` 去掉 → 首条断言即红。
#[test]
fn identity投影取配置名与图片能力() {
    let cfg = ModelCfg {
        name: " DeepSeek V4.1 Flash ".into(),
        model: " deepseek-v4.1-flash ".into(),
        vision: true,
        ..model("x", "http://x")
    };
    let id = cfg.identity();
    assert_eq!(id.name, "DeepSeek V4.1 Flash");
    assert_eq!(id.upstream, "deepseek-v4.1-flash");
    assert!(id.vision);

    // 配置名与上游 id 相同：投影**不合并**（是否省略括号由渲染侧决定，两处各判一次必然漂移）
    let same = ModelCfg {
        name: "glm-5.3".into(),
        model: "glm-5.3".into(),
        vision: false,
        ..model("y", "http://y")
    };
    assert_eq!(same.identity().name, same.identity().upstream);
    assert!(!same.identity().vision);
}
