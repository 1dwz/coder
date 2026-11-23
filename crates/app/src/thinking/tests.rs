//! [`crate::thinking`] 的单元测试：全是纯函数，不依赖网络与数据库。

use super::*;

/// 等级全集的声明顺序必须与 [`Level::ALL`] 一致 —— 收敛（clamp）按「从低到高」
/// 上下查找，两者错位会让 `max` 被收敛成 `off` 这种反向结果。
#[test]
fn 等级顺序从低到高且与枚举一致() {
    assert_eq!(
        level_names(),
        vec!["off", "minimal", "low", "medium", "high", "xhigh", "max"]
    );
    for (i, level) in Level::ALL.iter().enumerate() {
        assert_eq!(level.index(), i, "枚举判别值与 ALL 顺序不一致: {level:?}");
        assert_eq!(Level::parse(level.as_str()), Some(*level));
    }
    // 大小写 / 空白归一
    assert_eq!(Level::parse("  XHigh "), Some(Level::XHigh));
    assert_eq!(Level::parse(""), None);
    assert_eq!(Level::parse("ultra"), None);
}

/// 未声明能力时：除 `xhigh` / `max` 外全部可用（与 pi 一致）。
#[test]
fn 未声明能力时默认除高两档外全部可用() {
    let cap = capability("");
    assert_eq!(
        cap.levels,
        vec![
            Level::Off,
            Level::Minimal,
            Level::Low,
            Level::Medium,
            Level::High
        ]
    );
    assert!(cap.values.is_empty());
}

/// 声明后按**白名单**语义：只有列出的等级可用；`-` 显式声明不支持。
#[test]
fn 能力声明是非空白名单() {
    let cap = capability("low, high , max");
    assert_eq!(cap.levels, vec![Level::Low, Level::High, Level::Max]);
    assert!(!cap.supports(Level::Off), "白名单外一律不支持");

    // `-` / 空值 = 显式不支持；后写的覆盖先写的
    let cap = capability("low, high=-, max");
    assert_eq!(cap.levels, vec![Level::Low, Level::Max]);

    // 只声明 off = 「非推理模型」的写法
    let cap = capability("off");
    assert_eq!(cap.levels, vec![Level::Off]);

    // 无法识别的词跳过，不影响其余项
    let cap = capability("low, 随便, high");
    assert_eq!(cap.levels, vec![Level::Low, Level::High]);
}

/// 等级 → 上游取值映射只记显式写了 `等级=值` 的那些。
#[test]
fn 能力可声明上游取值映射() {
    let cap = capability("low=low1,high=high1,max");
    assert_eq!(cap.levels, vec![Level::Low, Level::High, Level::Max]);
    assert_eq!(
        cap.values.get(&Level::Low).map(String::as_str),
        Some("low1")
    );
    assert_eq!(
        cap.values.get(&Level::High).map(String::as_str),
        Some("high1")
    );
    assert!(
        !cap.values.contains_key(&Level::Max),
        "没写映射的等级不留条目（发等级名本身）"
    );
    assert!(!cap.values.contains_key(&Level::Off));
    // 计划里最终发出的值：显式映射优先，否则等级名本身
    let spec = "low=low1,high=high1,max";
    let p = plan("high", spec, "openai", "auto", "", "m");
    assert_eq!(p.on_value(), "high1");
    let p = plan("max", spec, "openai", "auto", "", "m");
    assert_eq!(p.on_value(), "max");
}

/// 归一：标准写法（按等级从低到高、逗号分隔）；一项都没解析出来时回落「未声明」
/// —— 写错一个词应当是「按默认工作」，而不是「一个等级都不支持」。
#[test]
fn 能力声明归一() {
    assert_eq!(normalize_map_spec(""), "");
    assert_eq!(normalize_map_spec("  "), "");
    assert_eq!(normalize_map_spec("high, LOW ,max"), "low,high,max");
    assert_eq!(normalize_map_spec("low,high=-,max"), "low,max");
    assert_eq!(normalize_map_spec("low=low1,low=low2"), "low=low2");
    assert_eq!(normalize_map_spec("随便写的"), "", "全非法 → 回到未声明");
    assert_eq!(normalize_map_spec("low;high\nmax"), "low,high,max");
}

/// 收敛顺序：先向上找最近的更高等级，再向下找，都没有则 `off`。
#[test]
fn 收敛先上后下() {
    // 往上：模型只到 high，请求 max → high
    assert_eq!(
        clamp_level(Level::Max, &capability("off,low,high")),
        Level::High
    );
    // 往下：模型只有 low/medium，请求 max → medium（没有更高的）
    assert_eq!(
        clamp_level(Level::Max, &capability("low,medium")),
        Level::Medium
    );
    // 请求 minimal 而模型只有 low/high → low（向上）
    assert_eq!(
        clamp_level(Level::Minimal, &capability("low,high")),
        Level::Low
    );
    // 支持就直接用
    assert_eq!(clamp_level(Level::Low, &capability("low,high")), Level::Low);
    // 空能力集（不可能命中任何等级）→ off
    assert_eq!(clamp_level(Level::High, &Capability::default()), Level::Off);
    // 非推理模型（只声明 off）：任何请求都收敛到 off
    assert_eq!(clamp_level(Level::Max, &capability("off")), Level::Off);
}

/// 预算是一套**不做**的旧玩法（`budget_tokens` / `thinking_budget`）：
/// 计划里没有任何预算字段，形态上就没地方放。
#[test]
fn 计划不发任何预算字段() {
    let p = plan(
        "high",
        "",
        "qwen",
        "auto",
        "https://dashscope.aliyuncs.com",
        "qwen3-max",
    );
    assert_eq!(p.format, Format::Qwen);
    let json = serde_json::to_value(&p).unwrap();
    let keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert!(
        !keys.iter().any(|k| k.contains("budget")),
        "Plan 不得再带预算字段: {json}"
    );
}

/// 格式探测：URL 认不出时按模型 id 兜底（本项目多数配置指向自建网关）。
#[test]
fn 格式按地址与模型名探测() {
    let cases = [
        (
            "https://api.deepseek.com/v1",
            "deepseek-chat",
            Format::Deepseek,
        ),
        (
            "http://127.0.0.1:3099/v1",
            "deepseek-v4-pro",
            Format::Deepseek,
        ),
        ("https://openrouter.ai/api/v1", "x", Format::Openrouter),
        ("https://api.together.xyz/v1", "x", Format::Together),
        ("https://api.z.ai/api/paas/v4", "x", Format::Zai),
        ("http://x/v1", "glm-5.3", Format::Zai),
        (
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "x",
            Format::Qwen,
        ),
        ("http://x/v1", "qwen3-max", Format::Qwen),
        ("https://api.openai.com/v1", "gpt-5.2-codex", Format::Openai),
    ];
    for (url, model, want) in cases {
        assert_eq!(detect_format(url, model), want, "{url} / {model}");
    }
    // 显式指定优先于探测；未知值回落探测
    assert_eq!(
        resolve_format("openai", "https://api.deepseek.com", "deepseek-chat"),
        Format::Openai
    );
    assert_eq!(
        resolve_format("", "https://api.deepseek.com", "x"),
        Format::Deepseek
    );
    // 所有格式名都能往返解析（设置里存的就是这些值）
    for f in Format::ALL {
        assert_eq!(Format::parse(f.as_str()), Some(f));
    }
}

/// `reasoning_effort` 三态：显式覆盖优先，`auto` 按上游探测。
#[test]
fn effort三态() {
    assert!(
        supports_effort("on", "https://api.z.ai", "glm-5.3"),
        "显式 on 必须覆盖探测"
    );
    assert!(
        !supports_effort("off", "https://api.openai.com/v1", "gpt-5"),
        "显式 off 必须覆盖探测"
    );
    assert!(!supports_effort(
        "auto",
        "https://api.z.ai/api/paas/v4",
        "glm-5.3"
    ));
    assert!(
        !supports_effort("auto", "", "glm-5.3"),
        "模型名也要参与探测"
    );
    assert!(!supports_effort(
        "auto",
        "https://api.moonshot.cn/v1",
        "kimi-k2"
    ));
    assert!(supports_effort(
        "auto",
        "https://api.openai.com/v1",
        "gpt-5.2"
    ));
    assert!(supports_effort(
        "auto",
        "http://127.0.0.1:3099/v1",
        "deepseek-v4-pro"
    ));
    assert_eq!(normalize_effort_mode("  ON "), "on");
    assert_eq!(normalize_effort_mode("随便"), "auto");
}

/// 预算字段已废弃：无论格式/配置怎么写，都不存在能发出预算的路径。
#[test]
fn 预算字段已废弃() {
    // 计划里没有预算字段（形态上就没地方放），请求体的逐键断言在 `llm::tests`。
    let p = plan(
        "high",
        "",
        "qwen",
        "on",
        "https://dashscope.aliyuncs.com",
        "qwen3-max",
    );
    assert_eq!(p.format, Format::Qwen);
    assert_eq!(p.on_value(), "high");
    let json = serde_json::to_value(&p).unwrap();
    assert!(
        !json.to_string().contains("budget"),
        "计划里不得再出现任何预算字段: {json}"
    );
}

/// 计划端到端：等级收敛 + 上游取值 + 格式/effort 探测。
#[test]
fn 发送计划端到端() {
    // 自建网关 + deepseek 模型：按模型名探测出 deepseek 格式
    let p = plan(
        "high",
        "",
        "auto",
        "auto",
        "http://127.0.0.1:3099/v1",
        "deepseek-v4-pro",
    );
    assert_eq!(p.level, Some(Level::High));
    assert_eq!(p.format, Format::Deepseek);
    assert!(p.effort);
    assert_eq!(p.on_value(), "high");
    assert!(p.emits_request_fields());

    // 请求 max 但模型只声明到 high → 收敛为 high（而不是原样发 max）
    let p = plan("max", "low,high", "openai", "off", "http://x/v1", "gpt-5");
    assert_eq!(p.level, Some(Level::High));
    assert_eq!(p.on_value(), "high");
    assert!(!p.effort, "effort_mode=off 时不发 reasoning_effort");

    // 显式声明上游取值：发的是映射值
    let p = plan("medium", "medium=medium2", "auto", "auto", "", "x");
    assert_eq!(p.level, Some(Level::Medium));
    assert_eq!(p.on_value(), "medium2");

    // 显式格式覆盖探测
    let p = plan(
        "high",
        "",
        "qwen",
        "auto",
        "https://dashscope.aliyuncs.com",
        "qwen3-max",
    );
    assert_eq!(p.format, Format::Qwen);

    // 关闭思考：仍然是一个「要发送」的计划（关闭也要发关闭形态）
    let p = plan(
        "off",
        "",
        "auto",
        "auto",
        "https://api.deepseek.com",
        "deepseek-chat",
    );
    assert_eq!(p.level, Some(Level::Off));
    assert!(p.emits_request_fields());

    // 不指定等级（空串 / 未知值）→ 一个参数都不发
    for spec in ["", "  ", "ultra"] {
        let p = plan(spec, "", "auto", "auto", "https://api.openai.com", "gpt-5");
        assert!(p.is_follow(), "{spec:?} 应回落「跟随上游」");
        assert!(!p.emits_request_fields());
        assert_eq!(p, {
            let mut want = Plan::follow();
            want.format = Format::Openai;
            want
        });
    }
}

/// 思考回传判据：只对 DeepSeek 系上游为真。
///
/// 守的真缺陷（2026-11-06 生产事故）：DeepSeek 思考模式要求把此前每一轮的
/// `reasoning_content` 原样送回；历史里带 `tool_calls` 却没带它的一轮会让**整份请求**
/// 400「The `reasoning_content` in the thinking mode must be passed back to the API」。
/// 反过来，把别家模型的思考塞给非 DeepSeek 上游只是噪声，不能无条件回传。
#[test]
fn 只有deepseek系上游要求回传思考() {
    // 按模型名认
    assert!(replays_reasoning(
        Format::Auto,
        "http://127.0.0.1:3099/v1",
        "deepseek-v4.1-flash"
    ));
    // 按宿主认
    assert!(replays_reasoning(
        Format::Auto,
        "https://api.deepseek.com/v1",
        "whatever"
    ));
    // 显式声明该网关是 DeepSeek 兼容的
    assert!(replays_reasoning(
        Format::Deepseek,
        "https://my-gateway.internal/v1",
        "my-model"
    ));
    // 其余一律不回传：把别家的思考读进上下文只是噪声
    for (f, url, model) in [
        (Format::Auto, "https://api.openai.com/v1", "gpt-5"),
        (Format::Openai, "https://api.openai.com/v1", "gpt-5"),
        (Format::Zai, "https://api.z.ai/api/paas/v4", "glm-5.3"),
        (Format::Qwen, "https://dashscope.aliyuncs.com", "qwen3-max"),
        (Format::Openrouter, "https://openrouter.ai/api/v1", "x/y"),
        (Format::Auto, "", "m"),
    ] {
        assert!(
            !replays_reasoning(f, url, model),
            "{f:?} / {url} / {model} 不该回传思考"
        );
    }
}

/// `low=` 这种**空值**写法的语义：与 `low`（无等号）等价，还是与 `low=-` 等价？
///
/// 文档（`docs/CONFIGURATION.md` §2.1 的 `thinking_map` 行）只写了「`-` 显式声明不支持」，
/// 没有说空值。实现里 `Some("-") | Some("") => None` 把两者都判为不支持——而同一函数
/// 上方第 137 行的注释写的是「`Some("")` = 支持但用等级名本身」，**注释与实现相反**。
///
/// 本用例把实际行为钉住，并把结论写进文档。若将来决定改成「空值 = 支持但用等级名」，
/// 这里的断言就是变更点（不会静默漂移）。
///
/// 反向对照：把实现的 `Some("-") | Some("") => None` 改成只匹配 `Some("-")` →
/// 本用例红（`low=` 会变成支持）。
#[test]
fn 空值写法按显式不支持处理() {
    let cap = capability("low=,high=max,");
    // `low=` 走的是「显式写了一个值但值为空」——按实现是不支持。
    assert!(
        !cap.levels.contains(&Level::Low),
        "`low=`（空值）当前被当作「显式不支持」——与 `low=-` 同义，不是「用等级名本身」"
    );
    // `high=max` 有一个空条目 `max,` 的尾巴：空项被跳过，不影响 high。
    assert!(cap.levels.contains(&Level::High));
    assert_eq!(
        cap.values.get(&Level::High).map(String::as_str),
        Some("max")
    );
}
