//! 本地模型发现：解析口径、「有数据」判据、只补不覆盖的合并规则。
//!
//! 夹具来自本机网关 `http://127.0.0.1:3099/v1/models` 的**真实响应**（2026-12-09 实测
//! 77 条、其中 50 条有数据）。用真形状而非手写理想形状，是因为占位行与真实行的差异
//! 恰好就在 `manifold.configured` / `context_length` 这几个字段上——用理想形状测不到它。

use super::*;

/// 一份最小但形状真实的响应：一条有数据的、一条占位行、一条缺输出的。
const REAL_SHAPE: &str = r#"{"data":[
  {"id":"deepseek-v4.1-flash","object":"model","name":"DeepSeek V4.1 Flash",
   "context_length":1000000,"top_provider":{"context_length":1000000,"max_completion_tokens":384000},
   "architecture":{"input_modalities":["text","image"]},
   "manifold":{"schema_version":1,"configured":true,"priced":true}},
  {"id":"balanced-model","object":"model","owned_by":"manifold",
   "manifold":{"schema_version":1,"configured":false,"priced":false}},
  {"id":"no-output","name":"No Output","context_length":131072,
   "manifold":{"schema_version":1,"configured":true}}
]}"#;

/// 端点的归一化：末尾斜杠不能变成 `//models`，重复的 `/v1` 不能被吃掉。
///
/// 反向对照：把 `trim_end_matches('/')` 删掉 → 用例红（`.../v1//models`）。
#[test]
fn models端点归一化() {
    assert_eq!(
        models_endpoint("http://127.0.0.1:3099/v1"),
        "http://127.0.0.1:3099/v1/models"
    );
    assert_eq!(
        models_endpoint("http://127.0.0.1:3099/v1/"),
        "http://127.0.0.1:3099/v1/models",
        "末尾斜杠不得变成双斜杠"
    );
    assert_eq!(
        models_endpoint("  http://127.0.0.1:3099/v1//  "),
        "http://127.0.0.1:3099/v1/models",
        "空白与多重尾斜杠都要归一"
    );
}

/// 「有数据」的四条判据，逐条反向对照。
///
/// 守的失败模式：任一判据缺失，占位行就会进模型列表，而占位行的上下文是 0 ——
/// 用户在界面上看到它、选中它，请求一发出去就被上游 400（或悄悄不做历史裁剪）。
#[test]
fn 有数据判据逐条成立() {
    assert!(is_usable_entry("m", 1000, 500, Some(true)));
    assert!(
        is_usable_entry("m", 1000, 500, None),
        "缺 configured 字段（第三方网关）必须视为可用，否则接任何非本机网关都得到空列表"
    );
    assert!(
        !is_usable_entry("m", 0, 500, Some(true)),
        "上下文为 0 不可用"
    );
    assert!(
        !is_usable_entry("m", 1000, 0, Some(true)),
        "输出为 0 不可用"
    );
    assert!(
        !is_usable_entry("m", 1000, 500, Some(false)),
        "显式未配置必须跳过"
    );
    assert!(
        !is_usable_entry("  ", 1000, 500, Some(true)),
        "空 id 不可用"
    );
}

/// 真实形状的解析：有数据的留下、占位行进 `skipped` 并带原因。
#[test]
fn 解析真实形状只留有数据的条目() {
    let d = parse_discovery(REAL_SHAPE.as_bytes(), "http://127.0.0.1:3099/v1", "root").unwrap();
    assert_eq!(d.total, 3, "total 必须如实报上游条目数");
    assert_eq!(d.usable, 1, "只有 1 条有数据");
    assert_eq!(d.models.len(), 1);
    let m = &d.models[0];
    assert_eq!(m.name, "DeepSeek V4.1 Flash");
    assert_eq!(m.model, "deepseek-v4.1-flash");
    assert_eq!(m.base_url, "http://127.0.0.1:3099/v1");
    assert_eq!(m.api_key, "root", "key 必须原样带进每条配置");
    assert_eq!(m.context_window, 1_000_000);
    assert_eq!(m.max_tokens, 384_000);
    assert!(m.vision, "input_modalities 含 image ⇒ vision");
    assert_eq!(
        m.source, SOURCE_LOCAL_GATEWAY,
        "发现导入的条目必须带来源标记，界面据此与手填条目区分"
    );
    // 跳过的两条必须给出可读原因，而不是静默丢弃。
    assert_eq!(d.skipped.len(), 2);
    assert!(
        d.skipped
            .iter()
            .any(|s| s.id == "balanced-model" && s.reason.contains("未配置")),
        "占位行的原因必须是「网关标记为未配置」，实际: {:?}",
        d.skipped
    );
    assert!(
        d.skipped
            .iter()
            .any(|s| s.id == "no-output" && s.reason.contains("最大输出")),
        "缺输出的原因必须指名「最大输出」，实际: {:?}",
        d.skipped
    );
}

/// `context_length` 缺失时退回 `top_provider.context_length`；两者都没有才算缺。
#[test]
fn 上下文与输出支持_top_provider_回退() {
    let body = r#"{"data":[{"id":"m","name":"M",
        "top_provider":{"context_length":200000,"max_completion_tokens":64000},
        "manifold":{"configured":true}}]}"#;
    let d = parse_discovery(body.as_bytes(), "http://gw/v1", "").unwrap();
    assert_eq!(d.usable, 1);
    assert_eq!(d.models[0].context_window, 200_000);
    assert_eq!(d.models[0].max_tokens, 64_000);
}

/// 顶层直接是数组的形态也要收（少数网关这么给）。
#[test]
fn 解析容忍顶层数组形态() {
    let body = r#"[{"id":"m","name":"M","context_length":1000,
        "top_provider":{"max_completion_tokens":100}}]"#;
    let d = parse_discovery(body.as_bytes(), "http://gw/v1", "k").unwrap();
    assert_eq!(d.usable, 1, "数组形态且缺 configured 时仍应可用");
}

/// 不是 `/v1/models` 形状的响应必须报错（而不是返回空列表冒充「发现到 0 个」）。
#[test]
fn 非models形状必须报错() {
    let err = parse_discovery(br#"{"error":"unauthorized"}"#, "http://gw/v1", "k")
        .expect_err("错误页必须报错");
    assert!(
        format!("{err:#}").contains("data"),
        "错误文案要点明缺 data: {err:#}"
    );
}

/// 合并：**只补不覆盖**，且判重按 `(base_url, model)` 而不是展示名。
///
/// 守两个真实缺陷：
/// ① 按 `name` 判重 → 同一个模型被加两遍（已配置项名 `deepseek-v4.1-flash`，
///    发现项名 `DeepSeek V4.1 Flash`，两者是同一个模型）；
/// ② 覆盖已有条目 → 用户手改的上下文被上游值换掉，且没有任何提示。
///
/// 反向对照：把判重改成 `e.name == m.name` → 第一条断言红（added=1）。
#[test]
fn 合并只补不覆盖且按上游id判重() {
    let mut existing = vec![ModelCfg {
        // 名字用手写的小写 id（用户自己起的），model 字段才是真实身份。
        name: "deepseek-v4.1-flash".into(),
        base_url: "http://127.0.0.1:3099/v1".into(),
        api_key: "手改的 key".into(),
        model: "deepseek-v4.1-flash".into(),
        context_window: 400_000, // 用户手改过（与上游的 1M 不同）
        max_tokens: 384_000,
        ..ModelCfg::default()
    }];
    let d = parse_discovery(REAL_SHAPE.as_bytes(), "http://127.0.0.1:3099/v1", "root").unwrap();
    let added = merge_into(&mut existing, &d.models);
    assert_eq!(
        added, 0,
        "同一个 (base_url, model) 不得重复加入，即使展示名不同"
    );
    assert_eq!(existing.len(), 1);
    assert_eq!(
        existing[0].context_window, 400_000,
        "用户手改过的字段不得被自动发现覆盖"
    );
    assert_eq!(existing[0].api_key, "手改的 key");
    assert_eq!(
        existing[0].source, "",
        "已被手填的同名条目不得被打上「自动发现」标记——来源是写入方的事实，不能猜"
    );

    // 换一个没见过的模型 → 必须加进去，且带来源标记。
    let mut fresh = Vec::new();
    let added = merge_into(&mut fresh, &d.models);
    assert_eq!(added, 1);
    assert_eq!(fresh[0].model, "deepseek-v4.1-flash");
    assert_eq!(fresh[0].source, SOURCE_LOCAL_GATEWAY);
}

/// 同名模型来自**不同网关**时不判重：它们的上下文与计费不同，是两个可独立选择的条目。
#[test]
fn 同名模型跨网关不判重() {
    let mut existing = vec![ModelCfg {
        name: "glm-5.3".into(),
        base_url: "https://open.bigmodel.cn/api/paas/v4".into(),
        model: "glm-5.3".into(),
        ..ModelCfg::default()
    }];
    let body = r#"{"data":[{"id":"glm-5.3","name":"GLM-5.3","context_length":1000000,
        "top_provider":{"max_completion_tokens":131072}}]}"#;
    let d = parse_discovery(body.as_bytes(), "http://127.0.0.1:3099/v1", "root").unwrap();
    assert_eq!(
        merge_into(&mut existing, &d.models),
        1,
        "不同 base_url 下的同名模型必须各自保留"
    );
}

/// 名字缺失时用 id 兜底：模型列表按 `name` 展示，空名字的条目在界面上是一行空白。
#[test]
fn 缺名字时用id兜底() {
    let body = r#"{"data":[{"id":"m-1","context_length":1000,
        "top_provider":{"max_completion_tokens":100}}]}"#;
    let d = parse_discovery(body.as_bytes(), "http://gw/v1", "").unwrap();
    assert_eq!(d.models[0].name, "m-1");
}

/// 旧版自动导入的条目（无 source、地址与 key 都是本机网关）一次性回填来源标记。
///
/// 守的失败模式：升级后界面把 50 条自动采集的模型全说成「手动添加」——正是用户
/// 抱怨「自动采集没有区分」的形态。判据收紧到三条同时成立，其它网关/其它 key 不碰；
/// 跑过一次写 marker，之后手工新增的同地址条目不会被顺手改标。
#[test]
fn 旧自动导入条目一次性补来源标记() {
    let (db, dir) = crate::test_support::db("discovery-backfill");
    let auto = ModelCfg {
        name: "auto".into(),
        base_url: LOCAL_GATEWAY.into(),
        api_key: LOCAL_GATEWAY_KEY.into(),
        model: "m1".into(),
        ..ModelCfg::default()
    };
    let other = ModelCfg {
        name: "other".into(),
        base_url: "https://example.com/v1".into(),
        api_key: "k".into(),
        model: "m2".into(),
        ..ModelCfg::default()
    };
    crate::settings::save_models(&db, &[auto, other], "auto").unwrap();

    assert_eq!(
        backfill_source_marker(&db).unwrap(),
        1,
        "只命中本机网关地址 + 内置 key 的无标记条目"
    );
    let models = crate::settings::load_models(&db);
    assert_eq!(models[0].source, SOURCE_LOCAL_GATEWAY);
    assert_eq!(models[1].source, "", "其它网关的条目不得被改标");
    assert_eq!(
        backfill_source_marker(&db).unwrap(),
        0,
        "marker 落库后不得重复回填"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 坏 JSON 必须报错且**不改动**原值（回填是数据迁移，不能把坏值覆盖成空表）。
#[test]
fn 来源回填遇坏JSON不改动原值() {
    let (db, dir) = crate::test_support::db("discovery-backfill-bad");
    db.set_setting("llm_models", "{not json").unwrap();
    let err = backfill_source_marker(&db).expect_err("坏 JSON 必须报错");
    assert!(
        format!("{err:#}").contains("JSON"),
        "错误要点名 JSON: {err:#}"
    );
    assert_eq!(
        db.get_setting("llm_models").unwrap().as_deref(),
        Some("{not json"),
        "坏值必须原样保留"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
