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

/// 思考字段的归一：未知开关回落「跟随上游」，未知等级回落「不指定」。
/// 宽容是刻意的——这两个字段只影响请求体的可选项，写错不该让整个模型不可用。
#[test]
fn 思考字段归一与未知值宽容() {
    let (db, dir) = tmp_db("coder-test-thinking-normalize");
    db.set_setting(
        "llm_models",
        r#"[{"name":"A","base_url":"http://a","thinking":"随便写的","thinking_effort":"MAX"},
            {"name":"B","base_url":"http://b","thinking":"off","thinking_effort":"ultra"}]"#,
    )
    .unwrap();
    let models = load_models(&db);
    assert_eq!(models[0].thinking, THINKING_ON, "未知开关 → 跟随上游");
    assert_eq!(
        models[0].thinking_effort, "max",
        "等级大小写归一（MAX → max）"
    );
    assert_eq!(models[1].thinking, THINKING_OFF);
    assert_eq!(models[1].thinking_effort, "", "未知等级 → 不指定");
    // 老库（没有这两个字段）读回来必须是默认值，而不是空串
    db.set_setting("llm_models", r#"[{"name":"A","base_url":"http://a"}]"#)
        .unwrap();
    let m = load_models(&db);
    assert_eq!(m[0].thinking, THINKING_ON);
    assert_eq!(m[0].thinking_effort, "");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 等级 → 预算的映射表是一处实现，未知等级没有预算（调用方按「不发送」处理）。
#[test]
fn 等级预算映射() {
    assert_eq!(effort_budget("low"), Some(1_024));
    assert_eq!(effort_budget("medium"), Some(4_096));
    assert_eq!(effort_budget("high"), Some(8_192));
    assert_eq!(effort_budget("max"), Some(16_384));
    assert_eq!(effort_budget(""), None);
    assert_eq!(effort_budget("ultra"), None);
    // 展示顺序必须与「从低到高」一致（前端按它渲染下拉）
    assert_eq!(EFFORTS, &["low", "medium", "high", "max"]);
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
