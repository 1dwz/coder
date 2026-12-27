//! 本地模型发现：解析口径、「有数据」判据、只补不覆盖的合并规则。
//!
//! 夹具来自本机网关 `http://127.0.0.1:3099/v1/models` 的**真实响应**（2026-12-09 实测
//! 77 条、其中 50 条有数据；2026-12-27 格式更新后 75 条、53 条有数据，见 [`NEW_SHAPE`]）。
//! 用真形状而非手写理想形状，是因为占位行与真实行的差异恰好就在 `manifold.configured` /
//! `context_length` 这几个字段上——用理想形状测不到它。

use super::*;

/// 一份最小但形状真实的旧版响应：一条有数据的、一条占位行、一条缺输出的。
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

/// 2026-12-27 起本机网关的新版形状：顶层多了 LiteLLM 别名（`max_input_tokens` /
/// `max_output_tokens` / `supports_vision`）与思考等级（`thinking_levels` /
/// `thinking_level_map`），不再给 `context_length` / `top_provider` 以外的旧顶层键。
/// 夹具按真实响应的键位裁剪（只留解析器读到的字段）。
const NEW_SHAPE: &str = r#"{"data":[
  {"id":"deepseek-v4.1-flash","object":"model","mode":"chat","name":"DeepSeek V4.1 Flash",
   "max_input_tokens":1000000,"max_output_tokens":384000,
   "supports_vision":true,"supports_function_calling":true,"supports_reasoning":true,
   "thinking_levels":["off","low","high","max"],
   "thinking_level_map":{"off":"none","low":"low","high":"high","max":"max","minimal":null,"medium":null},
   "manifold":{"schema_version":1,"configured":true,"priced":true,"max_context":1000000,"max_output":384000,
               "thinking_level_map":{"off":"none","low":"low","high":"high","max":"max"}}},
  {"id":"no-thinking","name":"No Thinking","max_input_tokens":131072,"max_output_tokens":8192,
   "supports_vision":false,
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
    let report = merge_into(&mut existing, &d.models, &[]);
    assert_eq!(
        report.added, 0,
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
    assert_eq!(
        existing[0].synced.as_ref().map(|s| s.context_window),
        Some(1_000_000),
        "生效字段不覆盖，但**上游基线必须写进去**：否则界面永远回答不了「上游报多少」"
    );
    assert_eq!(report.refreshed, 1, "初次写入基线算一次刷新");

    // 再跑一次同一个响应：基线没变，就不应该再计一次刷新（否则每轮日志都是白噪声）。
    let report = merge_into(&mut existing, &d.models, &[]);
    assert_eq!(report.refreshed, 0, "基线未变时不得重复计刷新");

    // 换一个没见过的模型 → 必须加进去，且带来源标记。
    let mut fresh = Vec::new();
    let report = merge_into(&mut fresh, &d.models, &[]);
    assert_eq!(report.added, 1);
    assert_eq!(fresh[0].model, "deepseek-v4.1-flash");
    assert_eq!(fresh[0].source, SOURCE_LOCAL_GATEWAY);
}

/// 上游读数变了（网关把窗口从 1M 提到 2M）：只刷基线，**仍不动用户的 400k**。
///
/// 守的失败模式：把「刷新上游读数」实现成「把上游值写进生效字段」——那会在用户毫不知情的
/// 情况下改掉他被得死死的压缩阈值（本仓的上下文压缩就是按 `context_window` 算的）。
#[test]
fn 上游读数变了只刷基线不动生效值() {
    let body1 = r#"{"data":[{"id":"m","name":"M","context_length":1000000,
        "top_provider":{"max_completion_tokens":8000}}]}"#;
    let body2 = r#"{"data":[{"id":"m","name":"M","context_length":2000000,
        "top_provider":{"max_completion_tokens":8000}}]}"#;
    let mut list = Vec::new();
    merge_into(
        &mut list,
        &parse_discovery(body1.as_bytes(), "http://gw/v1", "k")
            .unwrap()
            .models,
        &[],
    );
    // 用户把它改成 400k
    list[0].context_window = 400_000;
    let report = merge_into(
        &mut list,
        &parse_discovery(body2.as_bytes(), "http://gw/v1", "k")
            .unwrap()
            .models,
        &[],
    );
    assert_eq!(report.added, 0);
    assert_eq!(report.refreshed, 1, "上游读数变了，必须计一次刷新");
    assert_eq!(list[0].context_window, 400_000, "生效值不得被覆盖");
    assert_eq!(
        list[0].synced.as_ref().unwrap().context_window,
        2_000_000,
        "基线必须跟上上游"
    );
}

/// 删过的条目不得被同步回来（忽略清单）。
///
/// 守的失败模式（加周期同步时必然发生）：用户在设置页删了 30 条不用的模型，
/// 下一轮同步全加回来——每 30 分钟一次，而用户的删除动作在界面上看不出任何效果。
#[test]
fn 忽略清单拦住已被删除的条目() {
    let d = parse_discovery(REAL_SHAPE.as_bytes(), "http://127.0.0.1:3099/v1", "root").unwrap();
    let ignored = vec![ModelRef::new(
        "http://127.0.0.1:3099/v1",
        "deepseek-v4.1-flash",
    )];
    let mut list = Vec::new();
    let report = merge_into(&mut list, &d.models, &ignored);
    assert_eq!(report.added, 0, "忽略清单里的条目不得被加回来");
    assert_eq!(report.ignored, 1, "要如实报出「因忽略而跳过 1 条」");
    assert!(list.is_empty());

    // 地址写成尾斜杠 / 大小写不同也必须命中（归一化与判重同口径）。
    let ignored = vec![ModelRef::new(
        "HTTP://127.0.0.1:3099/v1/",
        "DeepSeek-V4.1-Flash",
    )];
    let mut list = Vec::new();
    assert_eq!(merge_into(&mut list, &d.models, &ignored).added, 0);
}

/// 删除 → 落忽略项；加回 → 清忽略项。两者都由**服务端看差集**得出，不由前端上报。
///
/// 反向对照：把 `tombstone_deleted` 里的 `ignored.contains` 改成永远回 false → 最后一条断言红。
#[test]
fn 差集推出忽略清单() {
    let stored = vec![
        ModelCfg {
            name: "auto".into(),
            base_url: "http://gw/v1".into(),
            model: "m1".into(),
            source: SOURCE_LOCAL_GATEWAY.into(),
            ..ModelCfg::default()
        },
        ModelCfg {
            name: "auto2".into(),
            base_url: "http://gw/v1".into(),
            model: "m2".into(),
            source: SOURCE_LOCAL_GATEWAY.into(),
            ..ModelCfg::default()
        },
        ModelCfg {
            name: "manual".into(),
            base_url: "http://gw/v1".into(),
            model: "m3".into(),
            ..ModelCfg::default()
        },
    ];
    // 用户删了 m1 与 m3（m3 是手工条目）
    let incoming = vec![stored[1].clone()];
    let mut ignored: Vec<ModelRef> = Vec::new();
    let added = tombstone_deleted(&mut ignored, &stored, &incoming);
    assert_eq!(added, 1, "只记自动发现条目的删除");
    assert_eq!(ignored[0].model, "m1");
    assert!(
        ignored.iter().all(|r| r.model != "m3"),
        "手工条目的删除不记账：下次同步本来也不会把它加回来"
    );

    // 同一份差集再跑一次不得重复记账
    assert_eq!(tombstone_deleted(&mut ignored, &stored, &incoming), 0);

    // 用户把 m1 手工加回来 → 它的忽略项必须被清掉（否则「加回来了却不更新」无解）
    let back = vec![stored[0].clone(), stored[1].clone()];
    assert_eq!(reconcile_ignored(&mut ignored, &back), 1);
    assert!(ignored.is_empty());
}

/// 改显示名不是删除：同一 `(base_url, model)` 换了名字，不得被记进忽略清单。
///
/// 守的失败模式：用户在设置页把某条自动发现条目改了名字（不改 Model ID）→ 整份提交里
/// 旧行「消失」、新行「出现」，前端不带 `model_sync_removed` → 差集把这一对当成
/// 「删了旧的、加了新的」→ 忽略清单里记下这个 model id → 之后网关**真实**再出现这个 id
/// （用户在编辑弹窗里改了一下 Model ID 又改回来、手工重加）时会被无声跳过，
/// 而用户唯一的动作只是改了个名。
///
/// 反向对照：把 `renamed` 判断改成恒 false（退回纯差集），本用例第一条断言会红。
#[test]
fn 改名不当成删除记账() {
    let auto = |name: &str, model: &str| ModelCfg {
        name: name.into(),
        base_url: "http://gw/v1".into(),
        model: model.into(),
        source: SOURCE_LOCAL_GATEWAY.into(),
        ..ModelCfg::default()
    };
    let stored = vec![auto("auto", "m1"), auto("auto2", "m2")];

    // ① 纯改名（m1 从 "auto" 改成 "我的主力"）：不记账
    let mut renamed = stored.clone();
    renamed[0].name = "我的主力".into();
    let mut ignored: Vec<ModelRef> = Vec::new();
    assert_eq!(
        tombstone_deleted(&mut ignored, &stored, &renamed),
        0,
        "同一 id 换了显示名不是删除"
    );
    assert!(ignored.is_empty());

    // ② 改名 + 真删（m2 根本不在新列表里）：只记 m2
    let only_renamed = vec![renamed[0].clone()];
    assert_eq!(tombstone_deleted(&mut ignored, &stored, &only_renamed), 1);
    assert_eq!(ignored.len(), 1);
    assert_eq!(ignored[0].model, "m2", "真删的那条照常记账");
}

/// 保存模型时把库里的上游基线搬到提交上来的条目上（前端不感知这个字段）。
///
/// 守的失败模式：用户只改一下上下文窗口 → 整份提交里没有 `synced` → 该条基线被静默抹掉。
#[test]
fn 保存时搬回上游基线() {
    let stored = vec![ModelCfg {
        name: "m".into(),
        base_url: "http://gw/v1".into(),
        model: "m1".into(),
        context_window: 400_000,
        synced: Some(SyncedMeta {
            name: "M1".into(),
            context_window: 1_000_000,
            max_tokens: 8000,
            vision: true,
        }),
        ..ModelCfg::default()
    }];
    // 前端整份提交：字段齐全，但没有 synced（它不在表单里）
    let mut incoming = vec![ModelCfg {
        name: "m".into(),
        base_url: "http://gw/v1".into(),
        model: "m1".into(),
        context_window: 300_000,
        ..ModelCfg::default()
    }];
    assert_eq!(carry_baseline(&mut incoming, &stored), 1);
    assert_eq!(
        incoming[0].synced.as_ref().map(|s| s.context_window),
        Some(1_000_000)
    );
    assert_eq!(incoming[0].context_window, 300_000, "搬基线不得改生效值");

    // 换了上游 id 就是另一个可调用目标：不搬（旧基线不能冒充新目标的上游读数）。
    let mut other = vec![ModelCfg {
        name: "m".into(),
        base_url: "http://gw/v1".into(),
        model: "m2".into(),
        ..ModelCfg::default()
    }];
    assert_eq!(carry_baseline(&mut other, &stored), 0);
    assert!(other[0].synced.is_none());
}

/// 新版形状（2026-12-27）的解析：别名读数、`supports_vision`、思考等级映射都要接上。
///
/// 守的失败模式：
/// ① 只认旧键（`context_length` / `top_provider.*`）→ 只给 LiteLLM 别名的条目被当成占位行跳过；
/// ② 忽略 `thinking_levels` / `thinking_level_map` → 新发现的模型少一份能力声明
///    （`thinking_map` 为空 = coder 默认集合，模型自己支持的等级/取值全丢）。
#[test]
fn 解析新版形状_别名能力位与思考等级() {
    let d = parse_discovery(NEW_SHAPE.as_bytes(), "http://127.0.0.1:3099/v1", "root").unwrap();
    assert_eq!(d.usable, 2, "两条都有元数据");

    let m = &d.models[0];
    assert_eq!(
        m.context_window, 1_000_000,
        "顶层 max_input_tokens 别名必须读出来"
    );
    assert_eq!(
        m.max_tokens, 384_000,
        "顶层 max_output_tokens 别名必须读出来"
    );
    assert!(m.vision, "supports_vision=true ⇒ vision");
    assert_eq!(
        m.thinking_map, "off=none,low,high,max",
        "thinking_levels 定白名单，thinking_level_map 给 off=非等级名 的取值；\
         与等级名相同的值（low/high/max）省略 =值"
    );

    let plain = &d.models[1];
    assert_eq!(plain.context_window, 131_072);
    assert_eq!(plain.max_tokens, 8_192);
    assert!(!plain.vision);
    assert_eq!(
        plain.thinking_map, "",
        "上游没给思考元数据 = 未声明（coder 默认集合），不是「不支持思考」"
    );
}

/// 只有 `thinking_level_map`、没有 `thinking_levels` 时按 pi 语义推导可选等级：
/// 键存在且为 null → 隐藏；字符串 → 可选；键缺失 → 默认 `off..high`。
/// 顶层映射缺失时退回 `manifold.thinking_level_map`（同值副本）。
#[test]
fn 思考等级_缺清单时按pi语义从映射推导() {
    let body = r#"{"data":[{"id":"m","context_length":1000,
        "top_provider":{"max_completion_tokens":100},
        "thinking_level_map":{"low":"low","max":"max","minimal":null}}]}"#;
    let d = parse_discovery(body.as_bytes(), "http://gw/v1", "").unwrap();
    assert_eq!(
        d.models[0].thinking_map, "off,low,medium,high,max",
        "minimal 被 null 隐藏、xhigh 未声明不在默认集合里；off/medium/high 走默认可用"
    );

    let body = r#"{"data":[{"id":"m","context_length":1000,
        "top_provider":{"max_completion_tokens":100},
        "manifold":{"configured":true,"thinking_level_map":{"high":"high"}}}]}"#;
    let d = parse_discovery(body.as_bytes(), "http://gw/v1", "").unwrap();
    assert_eq!(
        d.models[0].thinking_map, "off,minimal,low,medium,high",
        "顶层缺 thinking_level_map 时退回 manifold 段里的同值副本"
    );
}

/// `supports_vision` 与 `architecture.input_modalities` 同时存在时以前者为准。
#[test]
fn supports_vision优先于architecture() {
    let body = r#"{"data":[{"id":"m","context_length":1000,
        "top_provider":{"max_completion_tokens":100},
        "supports_vision":false,"architecture":{"input_modalities":["text","image"]}}]}"#;
    let d = parse_discovery(body.as_bytes(), "http://gw/v1", "").unwrap();
    assert!(
        !d.models[0].vision,
        "有 supports_vision 就不看旧的能力推导位置"
    );
}

/// 上下文窗口的第三条来源 `manifold.max_context` / `max_output`。
///
/// 守的失败模式（本机网关实测）：只认 `context_length` 与 `top_provider.*` 时，
/// 一个只在 `manifold` 段里报读数的网关会被当成「全是占位行」→ 发现结果 0 条。
#[test]
fn 上下文与输出支持_manifold_回退() {
    let body = r#"{"data":[{"id":"m","name":"M",
        "manifold":{"configured":true,"max_context":131072,"max_output":8192}}]}"#;
    let d = parse_discovery(body.as_bytes(), "http://gw/v1", "").unwrap();
    assert_eq!(d.usable, 1, "只在 manifold 段报读数也必须算「有元数据」");
    assert_eq!(d.models[0].context_window, 131_072);
    assert_eq!(d.models[0].max_tokens, 8_192);
}

/// 端到端：`apply_discovery` 把「只补不覆盖 + 基线 + 忽略清单 + 无改动不写」四件事一起做对。
///
/// 反向对照（三条，已各自手算）：
/// - 把 `merge_into` 里的 `ignored_keys.contains` 删掉 → 第二条断言红（被删的又回来了）；
/// - 把 `apply_discovery` 的 `report.changed()` 去掉 → 第三次调用的“无改动”断言仍绿，
///   但它守的是另一件事（不空写），所以本用例改成断言「基线没被覆盖」；
/// - 把 `e.synced = m.synced.clone()` 换成同时写 `context_window` → 第一条断言红。
#[test]
fn 应用发现结果时保留手改值并记住基线() {
    let (db, dir) = crate::test_support::db("discovery-apply");
    let d = parse_discovery(REAL_SHAPE.as_bytes(), "http://127.0.0.1:3099/v1", "root").unwrap();
    assert_eq!(apply_discovery(&db, &d.models).unwrap().added, 1);
    let mut models = crate::config::settings::load_models(&db);
    assert_eq!(models.len(), 1);
    // 用户把窗口从 1M 改成 400k 并保存
    models[0].context_window = 400_000;
    crate::config::settings::save_models(&db, &models, "").unwrap();
    // 再同步一次：生效值不动，基线仍然是上游的 1M
    let report = apply_discovery(&db, &d.models).unwrap();
    assert_eq!(report.added, 0);
    let models = crate::config::settings::load_models(&db);
    assert_eq!(models[0].context_window, 400_000, "手改值不得被覆盖");
    assert_eq!(
        models[0].synced.as_ref().map(|s| s.context_window),
        Some(1_000_000),
        "基线必须是上游的读数"
    );
    // 用户删掉它 → 落忽略项 → 再同步不得回来
    crate::config::settings::save_models(&db, &[], "").unwrap();
    let mut ignored = load_ignored(&db).unwrap();
    assert_eq!(
        tombstone_deleted(&mut ignored, &[models[0].clone()], &[]),
        1
    );
    save_ignored(&db, &ignored).unwrap();
    let report = apply_discovery(&db, &d.models).unwrap();
    assert_eq!(report.added, 0, "删过的条目不得被同步回来");
    assert_eq!(report.ignored, 1);
    assert!(crate::config::settings::load_models(&db).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 同步间隔：`0` = 关闭，其余钳到 `MIN..=MAX`，非数字回落缺省（且不得静默）。
#[test]
fn 同步间隔的钳制与缺省() {
    let (db, dir) = crate::test_support::db("discovery-interval");
    assert_eq!(
        sync_interval_secs(&db),
        DEFAULT_SYNC_INTERVAL_SECS,
        "未设置时取缺省"
    );
    assert_eq!(save_sync_interval(&db, 0).unwrap(), 0);
    assert_eq!(sync_interval_secs(&db), 0, "0 = 关闭");
    assert_eq!(save_sync_interval(&db, 5).unwrap(), MIN_SYNC_INTERVAL_SECS);
    assert_eq!(sync_interval_secs(&db), MIN_SYNC_INTERVAL_SECS);
    assert_eq!(
        save_sync_interval(&db, u64::MAX).unwrap(),
        MAX_SYNC_INTERVAL_SECS
    );
    db.set_setting(SYNC_INTERVAL_KEY, "abc").unwrap();
    assert_eq!(
        sync_interval_secs(&db),
        DEFAULT_SYNC_INTERVAL_SECS,
        "非法值回落缺省（而不是 0 静默关闭）"
    );
    let _ = std::fs::remove_dir_all(&dir);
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
        merge_into(&mut existing, &d.models, &[]).added,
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
    crate::config::settings::save_models(&db, &[auto, other], "auto").unwrap();

    assert_eq!(
        backfill_source_marker(&db).unwrap(),
        1,
        "只命中本机网关地址 + 内置 key 的无标记条目"
    );
    let models = crate::config::settings::load_models(&db);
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
