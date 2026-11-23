//! 思考等级（reasoning / thinking）的**唯一实现**。
//!
//! 设计取自 earendil-works/pi（`packages/ai/src/models.ts`、
//! `packages/ai/src/api/simple-options.ts`、`packages/ai/src/api/openai-completions.ts`），
//! 按本项目「设置表里存字符串」的形态落地。四条核心机制：
//!
//! 1. **等级是单一维度**：`off` 就是最低那一档，不存在「开关 + 等级」两个字段。
//!    旧实现用两个字段表达同一件事，天然产生「等级有值但开关是 off」这种必须靠约定排除的组合。
//! 2. **按模型能力收敛（clamp）**：模型声明自己支持哪些等级（`thinking_map`），
//!    请求的等级不在其中时**先往上找最近的、再往下找**（pi `clampThinkingLevel`），
//!    而不是把一个上游不认的等级直接发出去、等它报错再重试。
//! 3. **按上游格式发送**：各网关对「思考」的字段名与结构差异极大
//!    （`reasoning_effort` / `thinking.type` / `reasoning.effort` / `enable_thinking` / 顶层字符串），
//!    按 `base_url` 与模型 id 探测它认的那一种；**关闭**也要发关闭形态，
//!    不然「关掉」等于「跟随上游默认」，根本关不掉。
//! 4. **不做思考预算**。`budget_tokens` / `thinking_budget` 那一套是旧玩法：
//!    现在是「等级」直接由上游解释（OpenAI 系 `reasoning_effort`、DeepSeek 系 `thinking.type` +
//!    `reasoning_effort`），再叠一层自称收敛 token 的预算，只会多出一个被静默忽略的字段，
//!    让用户以为它生效了。因此本模块**不发任何预算字段**，也不在设置里提供该维度。
//!
//! 刻意**没有**搬运的部分（pi 有、本项目无用，写下来免得后来者以为是漏了）：
//! `baseten` / `ant-ling` / `qwen-chat-template` 三个高度专用的格式分支不实现
//! （无用户遇到就写规则属于提前实现）；`samplingParamsByThinkingLevel` 不在本任务范围内；
//! `thinkingBudgets` 同上——旧玩法，不搬。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 等级
// ---------------------------------------------------------------------------

/// 思考等级。**单一维度**：`off` 是「不思考」这一档，不是另开一个「开关」字段。
///
/// 声明顺序即「从低到高」，`Ord` 因此可直接用于收敛时的上下查找。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl Level {
    /// 全部等级（从低到高）。唯一权威顺序 —— [`Level::as_str`]、界面下拉、
    /// 收敛（clamp）时的上下查找都由它派生，避免「枚举顺序」与「常量表顺序」两处可能不一致。
    pub const ALL: [Level; 7] = [
        Level::Off,
        Level::Minimal,
        Level::Low,
        Level::Medium,
        Level::High,
        Level::XHigh,
        Level::Max,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Off => "off",
            Level::Minimal => "minimal",
            Level::Low => "low",
            Level::Medium => "medium",
            Level::High => "high",
            Level::XHigh => "xhigh",
            Level::Max => "max",
        }
    }

    /// 解析等级名（大小写不敏感、容忍两侧空白）。未知返回 `None` —— 调用方按「不指定」处理。
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL.iter().copied().find(|l| l.as_str() == s)
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|l| *l == self).unwrap_or(0)
    }

    /// 是否需要**显式声明**才可用（与 pi 一致：`xhigh` / `max` 不在默认集合里）。
    /// 理由：这两个等级大多数上游不认，默认放开等于默认发一个会被忽略或报错的字段。
    fn is_opt_in(self) -> bool {
        matches!(self, Level::XHigh | Level::Max)
    }
}

/// 等级名清单（供 `/api/settings` 下发，前端不再硬编码这张表）。
pub fn level_names() -> Vec<&'static str> {
    Level::ALL.iter().map(|l| l.as_str()).collect()
}

// ---------------------------------------------------------------------------
// 模型能力（哪些等级这个模型认）
// ---------------------------------------------------------------------------

/// 一个模型的思考能力声明（由设置里的 `thinking_map` 文本解析而来）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capability {
    /// 可用的等级（从低到高）。
    pub levels: Vec<Level>,
    /// 等级 → 上游实际取值（只有显式写了 `等级=值` 的才有条目）。
    ///
    /// 没有条目的等级发**等级名本身**，这个回退在 [`Plan::on_value`] 里做 ——
    /// 那里同时要区分「显式写了值」与「没写」，所以不在本结构里预填默认值。
    pub values: BTreeMap<Level, String>,
}

impl Capability {
    pub fn supports(&self, level: Level) -> bool {
        self.levels.contains(&level)
    }
}

/// 解析 `thinking_map` 文本：逗号（或分号/换行）分隔的 `等级` 或 `等级=上游值`。
///
/// - **留空** = 未声明 = 默认支持除 `xhigh` / `max` 外的全部等级
///   （与 pi「未在 `thinkingLevelMap` 里声明的等级默认可用」一致）。
/// - **非空** = 白名单：只有列出的等级可用。`等级=-`（或 `等级=`）显式声明该等级**不支持**
///   —— 于是「非推理模型」可以直接写成 `thinking_map = "off"`。
/// - 无法识别的等级名**跳过**（宽容：一个手写错的词不该让整个模型不可用）。
pub fn capability(spec: &str) -> Capability {
    let spec = spec.trim();
    if spec.is_empty() {
        return Capability {
            levels: Level::ALL
                .iter()
                .copied()
                .filter(|l| !l.is_opt_in())
                .collect(),
            values: BTreeMap::new(),
        };
    }
    // 外层的 `None` = 该项**没写等号**（`low`，支持且用等级名本身）；
    // 内层 `None` = 写了等号但值是 `-` 或空（`low=-` / `low=`，都算**显式不支持**）。
    //
    // 空值算不支持而不是「用等级名本身」：用户写 `low=` 时最可能是漏填了映射值，
    // 当成「不支持」会安静地少一个等级；当成「支持」则会把它发成字面量 `low`，
    // 而多数上游不认这个名字——两害相权取前者（少一个等级可观测，发错值不可观测）。
    // 文档 `CONFIGURATION.md` §2.1 已写明这条，护栏 `空值写法按显式不支持处理`。
    let mut found: BTreeMap<Level, Option<String>> = BTreeMap::new();
    for item in spec.split([',', ';', '\n']) {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let (name, value) = match item.split_once('=') {
            Some((n, v)) => (n.trim(), Some(v.trim())),
            None => (item, None),
        };
        let Some(level) = Level::parse(name) else {
            continue;
        };
        found.insert(
            level,
            match value {
                Some("-") | Some("") => None,
                Some(v) => Some(v.to_string()),
                None => Some(String::new()),
            },
        );
    }
    Capability {
        levels: found
            .iter()
            .filter(|(_, v)| v.is_some())
            .map(|(l, _)| *l)
            .collect(),
        values: found
            .into_iter()
            .filter_map(|(l, v)| v.filter(|s| !s.is_empty()).map(|s| (l, s)))
            .collect(),
    }
}

/// 把 `thinking_map` 文本规整为唯一的标准写法（按等级从低到高、逗号分隔、去重）。
///
/// 归一后落盘，避免「同义写法」在库里并存。两个刻意选择：
/// - **显式声明「不支持」的等级不写回**：白名单语义下「不列出」与「写 `-`」结果相同，
///   写回只会让文本更长；用户的意图（限制在哪些等级）仍然完整保留在结果里。
/// - **一项都没解析出来时回落空串**（= 未声明 = 默认集合），而不是「一个等级都不支持」：
///   前者让写错一个词变成「按默认工作」，后者会让模型彻底无法思考且看不出原因。
pub fn normalize_map_spec(spec: &str) -> String {
    let spec = spec.trim();
    if spec.is_empty() {
        return String::new();
    }
    let cap = capability(spec);
    let items: Vec<String> = Level::ALL
        .iter()
        .filter(|l| cap.supports(**l))
        .map(|l| match cap.values.get(l) {
            Some(v) => format!("{}={v}", l.as_str()),
            None => l.as_str().to_string(),
        })
        .collect();
    items.join(",")
}

/// 把请求的等级收敛到模型真正支持的等级。
///
/// 顺序与 pi `clampThinkingLevel` 一致：**先向上找最近的更高等级，再向下找**，
/// 都没有则 `off`。理由：用户选 `max` 而模型只支持到 `high` 时给 `high`——
/// 「想更用力思考」的意图应被满足到可能的程度，而不是被反向理解成「不想思考」。
pub fn clamp_level(want: Level, cap: &Capability) -> Level {
    if cap.supports(want) {
        return want;
    }
    let from = want.index();
    for i in from + 1..Level::ALL.len() {
        if cap.supports(Level::ALL[i]) {
            return Level::ALL[i];
        }
    }
    for i in (0..from).rev() {
        if cap.supports(Level::ALL[i]) {
            return Level::ALL[i];
        }
    }
    Level::Off
}

// ---------------------------------------------------------------------------
// 发送格式
// ---------------------------------------------------------------------------

/// 思考参数在请求体里的**写法**。字段名发错的后果不是报错，而是「静默忽略」
/// —— 用户以为设了，其实上游根本没看见。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    /// 按 `base_url` 与模型 id 自动探测（默认）。
    #[default]
    Auto,
    /// 顶层 `reasoning_effort`（OpenAI 原生）。
    Openai,
    /// 嵌套 `reasoning: { effort }`（OpenRouter）。
    Openrouter,
    /// `thinking: { type }` +（可选）`reasoning_effort`（DeepSeek 兼容层）。
    Deepseek,
    /// `reasoning: { enabled }` +（可选）`reasoning_effort`（Together）。
    Together,
    /// `thinking: { type, clear_thinking }`（z.ai / 智谱 GLM）。
    Zai,
    /// 顶层 `enable_thinking: bool`（通义千问 / DashScope / SGLang）。
    Qwen,
    /// 顶层 `thinking` 为**字符串**。
    StringThinking,
    /// `chat_template_kwargs: { enable_thinking, preserve_thinking }`（vLLM / llama.cpp 本地模板）。
    ChatTemplate,
}

impl Format {
    pub const ALL: [Format; 9] = [
        Format::Auto,
        Format::Openai,
        Format::Openrouter,
        Format::Deepseek,
        Format::Together,
        Format::Zai,
        Format::Qwen,
        Format::StringThinking,
        Format::ChatTemplate,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Format::Auto => "auto",
            Format::Openai => "openai",
            Format::Openrouter => "openrouter",
            Format::Deepseek => "deepseek",
            Format::Together => "together",
            Format::Zai => "zai",
            Format::Qwen => "qwen",
            Format::StringThinking => "string-thinking",
            Format::ChatTemplate => "chat-template",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL.iter().copied().find(|f| f.as_str() == s)
    }
}

/// 格式名清单（供 `/api/settings` 下发）。
pub fn format_names() -> Vec<&'static str> {
    Format::ALL.iter().map(|f| f.as_str()).collect()
}

/// 按 `base_url` 与模型 id 探测格式（pi `detectCompat` 的等价物 + 模型名兜底）。
///
/// 加模型名兜底的理由：本项目多数配置指向自建/中转网关，`base_url` 是
/// `http://127.0.0.1:3099/v1` 这类**不含上游线索**的地址，而模型 id 仍写着
/// `deepseek-v4-pro` / `glm-5.3` / `qwen3-max`；只看 URL 会把它们全判成 openai 格式，
/// 于是发出去的 `reasoning_effort` 被静默忽略。
pub fn detect_format(base_url: &str, model: &str) -> Format {
    let url = base_url.to_ascii_lowercase();
    let id = model.to_ascii_lowercase();
    let hit = |needles: &[&str]| needles.iter().any(|n| url.contains(n) || id.contains(n));
    if hit(&["deepseek"]) {
        return Format::Deepseek;
    }
    if hit(&["openrouter"]) {
        return Format::Openrouter;
    }
    if hit(&["api.together.", "together.ai", "together.xyz"]) {
        return Format::Together;
    }
    if hit(&["api.z.ai", "open.bigmodel.cn", "bigmodel", "zhipu", "glm"]) {
        return Format::Zai;
    }
    if hit(&["dashscope", "aliyuncs", "qwen", "qwq"]) {
        return Format::Qwen;
    }
    Format::Openai
}

/// 解析格式设置：`auto`（或未知值）时按 [`detect_format`] 探测。
pub fn resolve_format(spec: &str, base_url: &str, model: &str) -> Format {
    match Format::parse(spec) {
        Some(Format::Auto) | None => detect_format(base_url, model),
        Some(f) => f,
    }
}

/// 该上游是否要求把历史 assistant 消息的思考**原样回传**
/// （请求消息里的 `reasoning_content`）。
///
/// 为什么需要一条独立判据：思考参数（`thinking` / `reasoning_effort`）描述的是
/// 「这一轮要不要想」，而回传描述的是「历史里已经想过的那几轮」。DeepSeek 思考模式
/// 对后者是**硬性**要求——历史里带 `tool_calls` 却没带 `reasoning_content` 的 assistant
/// 消息会让整份请求 400：
/// 「The `reasoning_content` in the thinking mode must be passed back to the API.」
/// 这个 400 与「思考参数不被支持」毫无关系，去掉思考参数救不了它
/// （2026-11-06 实测，见 `.coder/memory/llm-响应兼容与重试.md`）。
///
/// 判据：**按上游宿主与模型名认 DeepSeek**（与 manifold `chatReplaysReasoning` 同口径），
/// 或者用户显式把 `thinking_format` 设成 `deepseek`——那等于声明「这个自定义网关是
/// DeepSeek 兼容的」。`plan_format` 传**已解析**的格式（[`Plan::format`]），
/// 因此 `Auto` 会在 [`plan`] 里就按 `base_url` / 模型名收敛掉，本函数只需兜住
/// 「`Plan::follow()` 的 `Auto` 默认值」这一种情形（降级重发路径会用到它）。
pub fn replays_reasoning(plan_format: Format, base_url: &str, model: &str) -> bool {
    plan_format == Format::Deepseek || detect_format(base_url, model) == Format::Deepseek
}

// ---------------------------------------------------------------------------
// reasoning_effort 三态
// ---------------------------------------------------------------------------

/// `reasoning_effort` 的发送策略：按上游能力探测。
pub const EFFORT_AUTO: &str = "auto";
/// 总是发送。
pub const EFFORT_ON: &str = "on";
/// 从不发送。
pub const EFFORT_OFF: &str = "off";

/// 三态取值清单（供 `/api/settings` 下发）。
pub const EFFORT_MODES: &[&str] = &[EFFORT_AUTO, EFFORT_ON, EFFORT_OFF];

/// 该上游是否认 `reasoning_effort`（pi `compat.supportsReasoningEffort` 的等价物）。
///
/// pi 的探测表把 grok / z.ai / moonshot / together / nvidia / ant-ling 标为不支持。
/// 这里只覆盖会真实遇到的几类：其余厂商没出现就不写规则（用户可用 `on` 手动覆盖）。
pub fn supports_effort(mode: &str, base_url: &str, model: &str) -> bool {
    match mode.trim().to_ascii_lowercase().as_str() {
        EFFORT_ON => true,
        EFFORT_OFF => false,
        _ => {
            let url = base_url.to_ascii_lowercase();
            let id = model.to_ascii_lowercase();
            let hit = |needles: &[&str]| needles.iter().any(|n| url.contains(n) || id.contains(n));
            !hit(&[
                "api.z.ai",
                "open.bigmodel.cn",
                "bigmodel",
                "zhipu",
                "glm",
                "api.x.ai",
                "moonshot",
                "kimi",
                "together.ai",
                "api.together.",
            ])
        }
    }
}

/// 归一 `effort_mode`：未知值回落 `auto`。
pub fn normalize_effort_mode(spec: &str) -> String {
    let s = spec.trim().to_ascii_lowercase();
    if EFFORT_MODES.contains(&s.as_str()) {
        s
    } else {
        EFFORT_AUTO.to_string()
    }
}

// ---------------------------------------------------------------------------
// 发送计划
// ---------------------------------------------------------------------------

/// 一次请求的思考发送计划 —— 本模块的**唯一出口**。
///
/// `llm::build_request` 只认它，不再自己判断等级/格式；设置层只负责把字符串存下来。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// `None` = 不发送任何思考参数（跟随上游默认）。
    #[serde(default)]
    pub level: Option<Level>,
    /// 该等级对应的上游取值（只有 `thinking_map` 显式写了 `等级=值` 才有；空 = 用等级名本身）。
    #[serde(default)]
    pub value: String,
    /// `reasoning_effort` 是否发送。
    #[serde(default)]
    pub effort: bool,
    #[serde(default)]
    pub format: Format,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            level: None,
            value: String::new(),
            effort: true,
            format: Format::Auto,
        }
    }
}

impl Plan {
    /// 不发送任何思考参数（跟随上游默认）。
    pub fn follow() -> Self {
        Self::default()
    }

    pub fn is_follow(&self) -> bool {
        self.level.is_none()
    }

    /// 是否会在请求体里写入任何思考参数（供「被拒 → 去掉后重试」判定用）。
    pub fn emits_request_fields(&self) -> bool {
        self.level.is_some()
    }

    /// 开启时要发的等级字符串：显式映射优先，否则等级名本身。
    pub fn on_value(&self) -> &str {
        if self.value.is_empty() {
            self.level.map(|l| l.as_str()).unwrap_or("")
        } else {
            self.value.as_str()
        }
    }

    /// 关闭时的显式映射值（只在 `thinking_map` 写了 `off=值` 时非空）。
    pub fn off_value(&self) -> &str {
        self.value.as_str()
    }
}

/// 由模型设置的四个字符串 + 连接信息算出计划（**唯一实现**）。
pub fn plan(
    level_spec: &str,
    map_spec: &str,
    format_spec: &str,
    effort_mode: &str,
    base_url: &str,
    model: &str,
) -> Plan {
    let format = resolve_format(format_spec, base_url, model);
    let effort = supports_effort(effort_mode, base_url, model);
    let Some(want) = Level::parse(level_spec) else {
        return Plan {
            format,
            effort,
            ..Plan::follow()
        };
    };
    let cap = capability(map_spec);
    let level = clamp_level(want, &cap);
    Plan {
        level: Some(level),
        // 只记**显式映射**：`Plan::value` 为空表示「用等级名本身」，
        // 「关闭」分支要靠这个区分「用户写了 off=值」与「没写」——
        // 没写时不能凭空发一个 `reasoning_effort: "off"`（多数上游认为它是非法值）。
        value: cap.values.get(&level).cloned().unwrap_or_default(),
        effort,
        format,
    }
}

#[cfg(test)]
mod tests;
