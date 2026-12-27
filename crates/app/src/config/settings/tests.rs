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
    crate::config::session_models::set(&db, "s1", "B").unwrap();
    assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "B");
    // 另一会话 s2 不受影响（隔离）
    assert_eq!(active_model_for_session(&db, Some("s2")).unwrap().name, "A");
    // 全局仍为 A
    assert_eq!(active_model(&db).unwrap().name, "A");
    // 会话指定了不存在的模型名 → 回退默认（不返回 None）
    crate::config::session_models::set(&db, "s1", "不存在的模型").unwrap();
    assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "A");
    // 会话指定到一个已停用（base_url 为空）的模型 → **跳过它**并回落默认，
    // 且如实记一条 problem（旧行为是整体视作未配置、返回 None；那会让一处配置写错
    // 就把整个会话的模型能力抹掉，而用户只会看到「我配了却不生效」）。
    let models = vec![model("A", "http://a"), model("C", "")];
    save_models(&db, &models, "A").unwrap();
    crate::config::session_models::set(&db, "s1", "C").unwrap();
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

/// 标题模型绑定：该写进去、该读出来、失效时跳过并如实报 problem。
///
/// 为什么必须单独有一条：它是一条**新长出来的解析分支**，而失败的形态全是静默的——
/// 写进去没生效（用户改了刷新又变回去）、或者写了一个不存在的名字后标题干脆不再生成
/// （侧栏永远停在目录名，而任务照跑、日志也无法归因）。
///
/// 反向对照（已实测）：把 `Purpose::Title` 分支从 `resolve_model` 里删掉 →
/// 第 ① 条立即变红（标题走到了默认模型）。
#[test]
fn 标题模型绑定_写入生效与失效回落() {
    let (db, dir) = tmp_db("coder-test-title-model");
    let models = vec![model("A", "http://a"), model("便宜", "http://c")];
    save_models(&db, &models, "A").unwrap();

    // 未绑定 → 跟随默认模型（链条第二层），而不是「无可用模型」
    let r = resolve_model(&db, Purpose::Title);
    assert_eq!(r.model.unwrap().name, "A");
    assert_eq!(r.source, Some(ModelSource::Default));

    // 绑定后 → 就是它，来源如实是「用途绑定」
    db.set_setting(TITLE_MODEL_KEY, "便宜").unwrap();
    let r = resolve_model(&db, Purpose::Title);
    assert_eq!(r.model.unwrap().name, "便宜");
    assert_eq!(r.source, Some(ModelSource::PurposeBinding));
    // 主对话**不受影响**：两个用途各走各的链
    assert_eq!(active_model(&db).unwrap().name, "A");

    // 绑定到一个不存在的名字 → 跳过并回落默认，**且如实报 problem**
    db.set_setting(TITLE_MODEL_KEY, "不存在的模型").unwrap();
    let r = resolve_model(&db, Purpose::Title);
    assert_eq!(r.model.unwrap().name, "A");
    assert!(
        r.problems.iter().any(|p| p.contains("不存在的模型")),
        "失效绑定必须如实上报: {:?}",
        r.problems
    );

    // 引用表要能说出「谁在用这个模型」（删模型时的提示靠它）
    db.set_setting(TITLE_MODEL_KEY, "便宜").unwrap();
    let refs = references(&db, &Default::default()).unwrap();
    assert_eq!(refs.get("便宜").unwrap(), &vec!["会话标题".to_string()]);
    assert_eq!(refs.get("A").unwrap(), &vec!["默认模型".to_string()]);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 「优化指令」用途绑定：与标题同一条形态（空 = 跟随默认、绑定生效、失效回落并报 problem），
/// 但**是独立的一条链**——两条用途各绑各的模型时不得互相影响。
///
/// 反向对照（已实测）：把 `Purpose::Polish` 分支从 `resolve_model` 里删掉 →
/// 第 ② 条立即变红（优化走到了默认模型）。
#[test]
fn 优化模型绑定_生效且与标题互不影响() {
    let (db, dir) = tmp_db("coder-test-polish-model");
    let polish = |db: &Db| resolve_model(db, Purpose::Polish).model;
    save_models(
        &db,
        &[
            model("A", "http://a"),
            model("便宜", "http://c"),
            model("快", "http://f"),
        ],
        "A",
    )
    .unwrap();

    // ① 未绑定 → 跟随默认模型
    assert_eq!(polish(&db).unwrap().name, "A");
    assert_eq!(polish_model_name(&db), "");

    // ② 绑定后生效，来源是「用途绑定」
    db.set_setting(POLISH_MODEL_KEY, "快").unwrap();
    let r = resolve_model(&db, Purpose::Polish);
    assert_eq!(r.model.unwrap().name, "快");
    assert_eq!(r.source, Some(ModelSource::PurposeBinding));

    // ③ 两条辅助用途互不影响：标题绑「便宜」，优化仍是「快」
    db.set_setting(TITLE_MODEL_KEY, "便宜").unwrap();
    assert_eq!(polish(&db).unwrap().name, "快");
    assert_eq!(title_model(&db).unwrap().name, "便宜");
    assert_eq!(active_model(&db).unwrap().name, "A", "主对话不受影响");

    // ④ 失效绑定 → 跳过 + 回落默认 + 如实报 problem（按钮仍然可用）
    db.set_setting(POLISH_MODEL_KEY, "不存在的模型").unwrap();
    let r = resolve_model(&db, Purpose::Polish);
    assert_eq!(r.model.unwrap().name, "A");
    assert!(
        r.problems.iter().any(|p| p.contains("不存在的模型")),
        "失效绑定必须如实上报: {:?}",
        r.problems
    );

    // ⑤ 引用表说得出「谁在用这个模型」（删模型时的提示靠它）
    db.set_setting(POLISH_MODEL_KEY, "快").unwrap();
    assert_eq!(
        references(&db, &Default::default())
            .unwrap()
            .get("快")
            .unwrap(),
        &vec!["指令优化".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `locate_code` 的定位用途：只认自己的绑定，**未绑定不回落默认模型**（空 = 没有可用模型）。
///
/// 为什么单独钉：另两条辅助用途（标题 / 优化）都是「绑定 → 默认 → 首个可用」，
/// 这一条是整条链里唯一的例外。如果它也回落默认，定位工具就会拿主对话模型（最贵的那个）
/// 去跑子循环，而界面上看不出任何异常。
///
/// 反向对照（已实测）：把 `Purpose::Locate` 分支里的 `return result;` 删掉 →
/// 第 ① 条立即变红（未绑定时 resolve 出了默认模型）。
#[test]
fn 定位模型绑定_只认自己的绑定且不回落默认() {
    let (db, dir) = tmp_db("coder-test-locate-model");
    let models = vec![model("A", "http://a"), model("免费小模型", "http://f")];
    save_models(&db, &models, "A").unwrap();

    // ① 未绑定 → 空（不是默认模型）
    let r = resolve_model(&db, Purpose::Locate);
    assert!(r.model.is_none(), "未绑定定位模型时不得回落到默认模型");
    assert_eq!(locate_model_name(&db), "");

    // ② 绑定后 → 就是它，来源如实是「用途绑定」
    db.set_setting(LOCATE_MODEL_KEY, "免费小模型").unwrap();
    let r = resolve_model(&db, Purpose::Locate);
    assert_eq!(r.model.unwrap().name, "免费小模型");
    assert_eq!(r.source, Some(ModelSource::PurposeBinding));

    // ③ 主对话不受影响
    assert_eq!(active_model(&db).unwrap().name, "A");

    // ④ 绑定失效 → 跳过并如实报 problem，仍是空（不回落默认）
    db.set_setting(LOCATE_MODEL_KEY, "不存在的模型").unwrap();
    let r = resolve_model(&db, Purpose::Locate);
    assert!(r.model.is_none(), "失效绑定也不得回落到默认模型");
    assert!(
        r.problems.iter().any(|p| p.contains("不存在的模型")),
        "失效绑定必须如实上报: {:?}",
        r.problems
    );

    // ⑤ 引用表说得出「谁在用这个模型」
    db.set_setting(LOCATE_MODEL_KEY, "免费小模型").unwrap();
    assert_eq!(
        references(&db, &Default::default())
            .unwrap()
            .get("免费小模型")
            .unwrap(),
        &vec!["代码定位".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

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

/// 旧的「开关 + 等级」两字段已在 2026-10-29 删除（单人本机库里的 `llm_models`
/// 从来都是新形态，没有任何一条带旧字段；留着迁移代码只是死路径）。
///
/// 这里的守卫换成**反向断言**：库里如果还残留旧字段名，读回来的必须是「未指定」
/// （旧字段已被忽略），而不得被当成 `thinking_level` 的某种映射——
/// 那会让一个早已停用的字段继续影响请求体。
#[test]
fn 已删的旧思考字段不再影响读取() {
    let (db, dir) = tmp_db("coder-test-thinking-legacy-ignored");
    db.set_setting(
        "llm_models",
        r#"[{"name":"A","base_url":"http://a","thinking":"off","thinking_effort":"max"}]"#,
    )
    .unwrap();
    let models = load_models(&db);
    assert_eq!(
        models[0].thinking_level, "",
        "已停用的旧字段不得再参与归一（它们已不是 ModelCfg 的字段，serde 直接忽略）"
    );
    // 落盘也不该把它们写回（结构体里已无这两个字段）
    save_models(&db, &models, "A").unwrap();
    let raw = db.get_setting("llm_models").unwrap().unwrap();
    assert!(!raw.contains("thinking_effort"), "旧字段不得被写回: {raw}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 等级 → 传输计划的每一步（能力收敛 + 格式/effort 探测 + 预算收敛）都由
/// 模型设置驱动：这条用例钉住「设置里的四个字符串 θ 真的影响了请求计划」。
#[test]
fn 模型设置驱动传输计划() {
    let (db, dir) = tmp_db("coder-test-model-thinking-plan");
    let mut cfg = model("A", "http://127.0.0.1:3099/v1");
    cfg.model = "deepseek-v4-pro".into();
    cfg.max_tokens = 4_096;
    cfg.thinking_level = "max".into();
    cfg.thinking_map = "off,low,high".into();
    cfg.thinking_format = "auto".into();
    cfg.normalize();
    let plan = thinking_plan_for(&db, &cfg, None);
    assert_eq!(
        plan.level,
        Some(crate::model::thinking::Level::High),
        "max 不在能力集里 → 收敛到 high"
    );
    assert_eq!(
        plan.format,
        crate::model::thinking::Format::Deepseek,
        "按模型名探测出 deepseek 格式"
    );
    assert!(plan.effort);

    // 未指定等级 → 完全不干预上游
    cfg.thinking_level = String::new();
    cfg.normalize();
    assert!(thinking_plan_for(&db, &cfg, None).is_follow());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 全局默认思考等级（`THINKING_LEVEL_KEY`）：只在模型未单独指定时生效，
/// 且只替换**等级**（格式/能力声明仍取模型的）。
///
/// 反向对照：把 `thinking_plan_for` 改回直接调 `thinking::plan(cfg 的等级)` → 第二条断言红
/// （level 变回 None），而它描述的正是用户在设置页设了默认却「一个字段都不发」的形态。
#[test]
fn 全局默认思考等级只在模型未单独指定时生效() {
    let (db, dir) = tmp_db("coder-test-default-thinking-level");
    let mut a = model("A", "http://127.0.0.1:3099/v1");
    a.model = "deepseek-v4-pro".into();
    a.normalize();

    // 两级都空 → 一个字段都不发（与引入全局默认前逐字一致）
    assert!(
        thinking_plan_for(&db, &a, None).is_follow(),
        "全局与模型都未指定时不得凭空发思考字段"
    );

    // 只设全局 → 跟随它，且探测出的格式仍来自模型自己的上游
    db.set_setting(THINKING_LEVEL_KEY, "high").unwrap();
    let plan = thinking_plan_for(&db, &a, None);
    assert_eq!(plan.level, Some(crate::model::thinking::Level::High));
    assert_eq!(
        plan.format,
        crate::model::thinking::Format::Deepseek,
        "全局默认只替换等级，格式探测仍看模型自己的地址/模型名"
    );

    // 模型级非空 → 它胜出（全局只是兼容默认）
    let mut b = a.clone();
    b.thinking_level = "low".into();
    assert_eq!(
        thinking_plan_for(&db, &b, None).level,
        Some(crate::model::thinking::Level::Low)
    );

    // 会话级覆盖（模型弹窗里的「思考强度」）排在模型级与全局之前：只换等级，其余仍看模型
    // （先把能力集扩到含 max，否则 max 会被 clamp 回 high）。
    b.thinking_map = "off,low,high,max".into();
    b.normalize();
    crate::config::session_thinking::set(&db, "s1", "max").unwrap();
    let plan = thinking_plan_for(&db, &b, Some("s1"));
    assert_eq!(plan.level, Some(crate::model::thinking::Level::Max));
    assert_eq!(
        plan.format,
        crate::model::thinking::Format::Deepseek,
        "会话级也只换等级，格式仍看模型自己的地址/模型名"
    );
    assert!(
        thinking_plan_for(&db, &b, Some("s2")).level == Some(crate::model::thinking::Level::Low),
        "其它会话不受影响（会话级隔离）"
    );
    // 清除覆盖 → 回退模型级（low）
    crate::config::session_thinking::set(&db, "s1", "").unwrap();
    assert_eq!(
        thinking_plan_for(&db, &b, Some("s1")).level,
        Some(crate::model::thinking::Level::Low)
    );

    // 归一与宽容：同义写法落成标准名，认不出的词回落「不指定」
    db.set_setting(THINKING_LEVEL_KEY, " High ").unwrap();
    assert_eq!(default_thinking_level(&db), "high");
    db.set_setting(THINKING_LEVEL_KEY, "ultra").unwrap();
    assert!(thinking_plan_for(&db, &a, None).is_follow());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 引用计数：界面据此提示「删这个模型会影响哪些用途」。
#[test]
fn 引用计数覆盖各用途() {
    let (db, dir) = tmp_db("coder-test-model-refs");
    save_models(&db, &[model("A", "http://a"), model("B", "http://b")], "A").unwrap();
    let refs = references(&db, &Default::default()).unwrap();
    assert_eq!(refs.get("A").unwrap(), &vec!["默认模型".to_string()]);
    // 未被引用的模型不出现在表里（界面据此显示「未被引用」）
    assert!(!refs.contains_key("B"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 文案口径：同一模型同时是默认模型又绑了标题时，两个用途都要列出来。
#[test]
fn 同一个模型被两个用途引用时都列出来() {
    let (db, dir) = tmp_db("coder-test-model-refs-same");
    save_models(&db, &[model("A", "http://a")], "A").unwrap();
    db.set_setting(TITLE_MODEL_KEY, "A").unwrap();
    let refs = references(&db, &Default::default()).unwrap();
    assert_eq!(
        refs.get("A").unwrap(),
        &vec!["默认模型".to_string(), "会话标题".to_string()],
        "删掉这个模型会同时影响两处，提示必须说全"
    );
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
/// 库里即使残留旧键也会被忽略（没有任何读取入口），
/// 且启动迁移会把它删掉（见 `db::tests::启动迁移只删无读者的设置键`）。
///
/// 本用例是在 `Db::open` **之后**才写入该键，因此验的是「无读取入口」，
/// 不是「启动会被删」——后者由上面那条用例负责。
#[test]
fn 迭代次数设置已彻底移除() {
    let (db, dir) = tmp_db("coder-test-max-iter");
    // 残留旧键不得影响任何设置读取（本测试编译通过本身即证明 API 已删）
    db.set_setting("max_iterations", "5").unwrap();
    assert!(load_models(&db).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 自述事实是 `ModelCfg` 的**纯投影**：只 `trim`、原样透传能力位，
/// 不做任何展示决策（「上游 id 与配置名相同就不写」在渲染侧，见 `prompt::render::env_text`）。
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

/// 会话级指定也是「谁在用这个模型」：改名/删模型时那些会话会静默回落到上一层，
/// 而设置页的「被引用」清单以前一个字都不提它们（2026-12 审查 P2）。
///
/// 反向对照：把 `references` 里那段 `per_model` 循环删掉 → 本条红
/// （refs.get("A") 只剩 `默认模型`，`:2 个会话指定` 消失）。
#[test]
fn 引用计数包含会话级指定() {
    let (db, dir) = tmp_db("coder-test-model-refs-session");
    save_models(&db, &[model("A", "http://a"), model("B", "http://b")], "A").unwrap();
    let sessions = std::collections::BTreeMap::from([
        ("s1".to_string(), "A".to_string()),
        ("s2".to_string(), "A".to_string()),
        // 空串是「跟随默认」（`session_models::set` 用空串表示清除），不算引用
        ("s3".to_string(), String::new()),
    ]);
    let refs = references(&db, &sessions).unwrap();
    assert_eq!(
        refs.get("A").unwrap(),
        &vec!["默认模型".to_string(), "2 个会话指定".to_string()],
        "同一模型被多个会话点名时只占一条，并用数字说清有几个"
    );
    // 只被会话引用、没被三处全局用途引用的模型同样要报（否则删它时零提示）
    let sessions_b = std::collections::BTreeMap::from([("s9".to_string(), "B".to_string())]);
    assert_eq!(
        references(&db, &sessions_b).unwrap().get("B").unwrap(),
        &vec!["1 个会话指定".to_string()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
