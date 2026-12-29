//! 本地网关模型自动发现：把 `GET {base_url}/models` 里有真实数据的条目注册进模型列表，
//! 并打上 [`SOURCE_LOCAL_GATEWAY`] 来源标记（界面据此与手填条目区分）。
//!
//! # 为什么住 `settings` 而不是 `llm`
//!
//! 发现结果要变成 [`ModelCfg`] 并写回 `llm_models`，而 `ModelCfg` 属于 `settings`。
//! 若把本模块放在 `llm` 下，`llm` 就要 `use crate::config::settings::ModelCfg`，而 `settings`
//! 本来就依赖 `llm`（`ModelCfg::thinking_plan` 调 `crate::model::thinking`、`to_llm_config`
//! 调 `crate::model::llm::LlmConfig`）——两个顶层模块就此成环（原 `archAcyclic.test.mjs` 已删，
//! 当前无机械门禁）。
//! 依赖方向只能是一个：`settings → llm`。
//!
//! # 为什么需要
//!
//! 本机网关（`http://127.0.0.1:3099/v1`）会返回 **77 个** 条目，但其中相当一部分是
//! 「占位行」——`manifold.configured = false`、`context_length = 0`、
//! `max_completion_tokens = 0`、连 `name` 都没有。把它们全量抄进设置页的模型列表，
//! 结果是一屏无法调用的条目，用户仍要逐条手填参数。用户要的是**能直接用的那一批**。
//!
//! 因此本模块只登记「有数据」的条目，判据见 [`is_usable_entry`]。
//!
//! # 为什么由服务端做
//!
//! 三条理由，都不是偏好问题：
//! 1. **API Key 不能出前端**：`/v1/models` 需要 Bearer。若由浏览器直连，key 要写进
//!    前端代码或 localStorage —— 前者等于提交凭据，后者等于任何人都能从 devtools 读到。
//! 2. **内网地址由服务端解析才通**：网关在 `127.0.0.1`，浏览器与进程同机时尚可，
//!    但局域网访问（`lan_enabled=1`，手机连同一网段）时那样的 `127.0.0.1` 指向手机自己。
//! 3. **字段映射只有一份**：`context_length` → `context_window`、
//!    `architecture.input_modalities` → `vision` 这类映射写在两处必然漂移，
//!    而漂移的表现是「界面上填了 1M 上下文，实际请求被上游 400」。
//!
//! # 7x24 有界性
//!
//! - **请求有界**：单次发现只发 1 个 GET，带整体超时（[`FETCH_TIMEOUT_SECS`]）与
//!   响应体上限（[`MAX_BODY_BYTES`]）。不重试：这是用户点一下的交互动作，
//!   失败立刻可见比悄悄重试三次更好。
//! - **结果有界**：条目数截断到 [`MAX_MODELS`]，字段长度按 `ModelCfg` 的既有口径。
//! - **句柄有界**：走共享 `reqwest::Client`（`AppState.http`），用完即释放。

use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use super::ModelCfg;

/// 本机网关的根地址。**只在调用方没给 base_url 时兜底**（设置页的「发现本地模型」按钮
/// 与启动期自动配置都走它）。写死在这里而不是让前端传：它是「本机默认网关」这一条事实，
/// 与 `docs/CONFIGURATION.md` 的模型段同源，两处各写一份就会漂移。
pub const LOCAL_GATEWAY: &str = "http://127.0.0.1:3099/v1";

/// 本机网关的 API Key 兜底值。本机网关（manifold 类型）用固定的 `root`，
/// 不是真实凭据——它连的是同一台机器上的回环端口，没有跨网络暴露面。
pub const LOCAL_GATEWAY_KEY: &str = "root";

/// 自动发现写入的条目在 [`ModelCfg::source`] 上的标记。
///
/// 空串（缺省）= 手工添加。把它落库而不是由界面按 base_url 猜：
/// 用户完全可能手填同一个网关的地址，而「这条删了会不会被自动加回来」不能靠猜。
pub const SOURCE_LOCAL_GATEWAY: &str = "local_gateway";

/// 单次发现的整体超时。本机回环实测 < 100 ms；给 8 秒是为了容纳「网关刚启动还在加载
/// 上游清单」这种情形，同时不至于让用户对着按钮等到超时判定的边缘。
pub const FETCH_TIMEOUT_SECS: u64 = 8;
/// 响应体上限。77 条带完整元数据的条目实测约 60 KB；给 8 MB 是防上游异常膨胀，
/// 不是性能预算。
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// 单次发现最多返回多少个模型。本机网关 77 条，实际有数据的约 50 条；
/// 上限留着防「某网关把整个 models.dev 镜像出来」。
pub const MAX_MODELS: usize = 500;

/// 「用户已忽略」清单的容量上限。
///
/// 为什么会超过几十条：周期同步会把网关新增的模型持续并进来，用户逐条删掉的量随时间线性
/// 增长（本机网关一次就有 43 条有数据）。到上限后**保留旧条目、新条目不记**——
/// 两者都会导致「删了又回来」，但保留旧的至少不会让已经被压下去的条目复活一片。
pub const MAX_IGNORED: usize = 500;

/// 「用户已删除、不要再同步回来」清单在 settings 里的键。
///
/// 它的作者是**服务端**：用户在设置页删掉一条自动发现条目时，`PUT /api/settings` 看到的是
/// 「库里这份与提交上来那份的差集」，由服务端自己推出「这条被删了」并落库。
/// 前端不（也不该）上报「我删了谁」——那是服务端查得到的事实。
pub const IGNORED_KEY: &str = "llm_models_ignored";

/// 上游**上一次报告**的能力元数据快照，落在 [`ModelCfg::synced`] 上。
///
/// 字段故意只有「上游真的会给、且会变」的那几个：名称、上下文窗口、最大输出、图片能力。
/// `thinking_*` 不在里面——那些是用户对本网关的适配决定，上游 `/models` 从不给出可信答案。
///
/// **为什么不在里面放时间戳**：同步每轮都会读到一份基线，若把「读取时间」也落库，
/// 那么即使上游一个字节没变，每轮也要重写一遍整份 `llm_models`（每 30 分钟一次的真实写盘）。
/// 「这条为什么现在没有基线」用「它是手工条目」回答得起；「上次同步是什么时候」回答不了，
/// 那属于常驻任务读数（`/api/health` 的 `residents[name=model_sync]`），不该抄进模型配置。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncedMeta {
    /// 上游给的展示名（如 `DeepSeek V4.1 Flash`）。本地名 `ModelCfg::name` 可被改，两者独立。
    #[serde(default)]
    pub name: String,
    /// 上游报告的上文窗口（> 0；没有这个值的条目根本进不来，见 [`is_usable_entry`]）。
    #[serde(default)]
    pub context_window: u64,
    /// 上游报告的最大输出。
    #[serde(default)]
    pub max_tokens: u64,
    /// 上游报告的图片输入能力。
    #[serde(default)]
    pub vision: bool,
}

/// 一条「哪个端点上的哪个上游模型」的引用（忽略清单的元素）。
///
/// 判重口径与 [`merge_into`] **完全一致**：`(base_url, model)`，不是展示名。
/// 归一化（去首末空白、去尾斜杠、小写）在 [`ModelRef::key`] 里做，存库也存归一后的值——
/// 手写 JSON、尾斜杠差异、大小写差异都不该让一个「已忽略」失救。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelRef {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
}

/// 归一化一个地址：去空白、去尾斜杠、转小写。**唯一实现**（判重与忽略清单共用）。
fn norm_addr(s: &str) -> String {
    s.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// 归一化一个上游 model id：只去空白、转小写（id 中间不会有斜杠语义）。
fn norm_model(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

impl ModelRef {
    /// 由一对连接信息构造归一化引用。
    pub fn new(base_url: &str, model: &str) -> Self {
        Self {
            base_url: norm_addr(base_url),
            model: norm_model(model),
        }
    }

    /// 与 [`merge_into`] 同口径的身份键。
    pub fn key(&self) -> (String, String) {
        (norm_addr(&self.base_url), norm_model(&self.model))
    }

    /// 这条引用是否指向某个具体可调用目标（空地址或空 id 的引用永远不匹配任何东西）。
    pub fn is_valid(&self) -> bool {
        !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }
}

/// 一次发现的结果（直接序列化给前端）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Discovery {
    /// 实际请求的 models 端点（回显，便于用户确认打到了哪个地址）。
    pub endpoint: String,
    /// 上游返回的条目总数（含占位行）。
    pub total: usize,
    /// 通过「有数据」判据的条目数（= `models.len()`）。
    pub usable: usize,
    /// 被跳过的条目：`id` + 跳过原因。前端据此展示「为什么少了这些」，
    /// 而不是让用户以为发现失败了。
    pub skipped: Vec<Skipped>,
    /// 映射好的模型配置（`base_url` / `api_key` 已填成本次请求用的值）。
    pub models: Vec<ModelCfg>,
}

/// 一个被跳过的条目及原因。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub id: String,
    /// 跳过原因（`CoupleString` 而非 `&'static str`：本结构要能反序列化，
    /// 而 `Deserialize` 对 `&'static str` 要求 `'de: 'static`）。
    pub reason: String,
}

/// 把 `base_url` 归一成 `{base}/models` 端点。
///
/// 用户在设置页填的是「含协议与端口的**根地址**」（`http://127.0.0.1:3099/v1`），
/// 末尾可能带 `/`。归一成「去掉尾部斜杠 + `/models`」这一种形态，避免出现
/// `//models` 或重复 `/v1`——两者都不会报错，只会 404。
pub fn models_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    format!("{trimmed}/models")
}

/// 该条目是否「有数据」—— **唯一的判据实现**。
///
/// 四条同时成立才算：
/// 1. 有非空 `id`（没有它无法调用）；
/// 2. 上下文窗口 > 0（没有它就无法裁剪历史，长会话必然 400）；
/// 3. 最大输出 > 0（没有它只能瞎猜，而猜大了上游直接 400）；
/// 4. 不是显式标记为「未配置」的占位行（`manifold.configured == false`）。
///
/// 为什么第 4 条不单独判「`configured` 必须为 true」：不是所有 OpenAI 兼容网关都下发
/// `manifold` 段（那是本机网关的扩展）。**缺这个字段（`None`）视为未知而非未配置**，
/// 否则接任何第三方网关都会得到空列表——那比误收几条占位行糟得多。
pub fn is_usable_entry(id: &str, context: u64, output: u64, configured: Option<bool>) -> bool {
    !id.trim().is_empty() && context > 0 && output > 0 && configured != Some(false)
}

/// 上游条目的**防御式**读取（不用强类型 derive）。
///
/// 与 `llm` 的响应解析同一取向：上游是外部数据，强类型反序列化对任何一处字段不符都会让
/// **整份**失败——一个畸形条目就让「所有模型都发现不了」，而报错指向一段无法定位的 JSON。
/// 这里改成字段级宽容：读不出就用默认值，由 [`is_usable_entry`] 决定去留。
fn jstr(v: Option<&serde_json::Value>) -> String {
    v.and_then(|x| x.as_str()).unwrap_or_default().to_string()
}

fn ju64(v: Option<&serde_json::Value>) -> u64 {
    v.and_then(|x| x.as_u64()).unwrap_or(0)
}

/// 取第一个 > 0 的值。上游会把同一个读数摆在好几个位置，且**先出现的那个未必是有的**
/// （本机网关的 `context_length` 与 `manifold.max_context` 同时存在，但 `auto` / `fast`
/// 这两个条目前者缺失、后者是 `0`——两者都拿不到就是真的没有，不是解析失配）。
fn first_positive(vals: impl IntoIterator<Item = u64>) -> u64 {
    vals.into_iter().find(|v| *v > 0).unwrap_or(0)
}

/// 思考等级清单的权威顺序（与 `crate::model::thinking::Level::ALL` 同序，但这里只认字符串：
/// 上游是外部数据，未知等级名直接丢弃，不进 `thinking_map`）。
const LEVEL_ORDER: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// 映射里**缺失键**时的默认可用等级（pi 语义：`off..high`；`xhigh` / `max` 必须显式声明）。
const DEFAULT_THINKING_LEVELS: [&str; 5] = ["off", "minimal", "low", "medium", "high"];

/// 从上游条目的思考元数据生成 `ModelCfg::thinking_map` 文本（`等级` 或 `等级=上游取值`）。
///
/// 2026-12-27 起本机网关把思考等级提到 `/v1/models` 顶层：
/// - `thinking_levels`：可选等级清单（从低到高，网关已按 pi 语义推导）；
/// - `thinking_level_map`：等级 → 上游 effort 值（`null` = 隐藏该等级）；同值副本在
///   `manifold.thinking_level_map`（顶层缺失时用那份兜底）。
///
/// 两处都没有 → 返回空串（= 未声明 = coder 的默认集合）：上游没给思考元数据 ≠ 不支持思考。
/// 映射值与等级名相同（`high` → `"high"`）时省略 `=值`：`Plan::on_value` 本就用等级名本身。
fn thinking_map_spec(item: &serde_json::Value) -> String {
    let map = item
        .get("thinking_level_map")
        .filter(|v| v.is_object())
        .or_else(|| {
            item.get("manifold")
                .and_then(|m| m.get("thinking_level_map"))
                .filter(|v| v.is_object())
        });
    let mut levels: Vec<String> = Vec::new();
    if let Some(arr) = item.get("thinking_levels").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(s) = v.as_str() {
                let l = s.trim().to_ascii_lowercase();
                if LEVEL_ORDER.contains(&l.as_str()) && !levels.contains(&l) {
                    levels.push(l);
                }
            }
        }
    } else if let Some(m) = map {
        // 没有清单时按 pi 语义从映射推：键存在且为 null → 隐藏；字符串 → 可选；
        // 键缺失 → 走默认集合（`off..high`）。
        for lvl in LEVEL_ORDER {
            let offered = match m.get(lvl) {
                Some(serde_json::Value::Null) => false,
                Some(v) => v.is_string(),
                None => DEFAULT_THINKING_LEVELS.contains(&lvl),
            };
            if offered {
                levels.push(lvl.to_string());
            }
        }
    }
    if levels.is_empty() {
        return String::new();
    }
    levels.sort_by_key(|l| {
        LEVEL_ORDER
            .iter()
            .position(|x| x == l)
            .unwrap_or(usize::MAX)
    });
    let spec: Vec<String> = levels
        .iter()
        .map(|lvl| match map.and_then(|m| m.get(lvl.as_str())) {
            Some(serde_json::Value::String(v))
                if !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case(lvl) =>
            {
                format!("{lvl}={}", v.trim())
            }
            _ => lvl.clone(),
        })
        .collect();
    crate::model::thinking::normalize_map_spec(&spec.join(","))
}

/// 解析一份 `/v1/models` 响应体，返回 [`Discovery`]。
///
/// `base_url` / `api_key` 由调用方给：它们是要写进每个 `ModelCfg` 的**连接信息**，
/// 上游响应里没有（也不该有）。
pub fn parse_discovery(body: &[u8], base_url: &str, api_key: &str) -> anyhow::Result<Discovery> {
    let root: serde_json::Value = serde_json::from_slice(body)?;
    // OpenAI 的 `{data: [...]}` 与少数网关直接给数组的形态都收。
    let list = root
        .get("data")
        .and_then(|d| d.as_array())
        .or_else(|| root.as_array())
        .ok_or_else(|| anyhow::anyhow!("响应里没有 data 数组（不是 /v1/models 的形状）"))?;

    let base = base_url.trim().trim_end_matches('/').to_string();
    let mut models: Vec<ModelCfg> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();
    for item in list {
        let id = jstr(item.get("id"));
        // 上下文与输出：多个可能的位置依次看，**取第一个 > 0 的**。
        //
        // 来源（本机网关 2026-12-27 的真实响应）：
        //   `context_length` / `max_input_tokens`（顶层，OpenRouter / LiteLLM 口径）、
        //   `top_provider.context_length` / `top_provider.max_completion_tokens`（OpenRouter 嵌套）、
        //   `max_output_tokens`（顶层，LiteLLM 别名）、
        //   `manifold.max_context` / `manifold.max_output`（本机网关扩展段）。
        // 漏掉任何一种位置都会把有元数据的条目当成占位行跳过（`manifold.*` 那次就是这么补的）。
        let context = first_positive([
            ju64(item.get("context_length")),
            ju64(
                item.get("top_provider")
                    .and_then(|t| t.get("context_length")),
            ),
            ju64(item.get("max_input_tokens")),
            ju64(item.get("manifold").and_then(|m| m.get("max_context"))),
        ]);
        let output = first_positive([
            ju64(item.get("max_completion_tokens")),
            ju64(
                item.get("top_provider")
                    .and_then(|t| t.get("max_completion_tokens")),
            ),
            ju64(item.get("max_output_tokens")),
            ju64(item.get("manifold").and_then(|m| m.get("max_output"))),
        ]);
        // `configured` 只在 manifold 段里出现；缺段 = 未知（None）。
        let configured = item
            .get("manifold")
            .and_then(|m| m.get("configured"))
            .and_then(|c| c.as_bool());
        if !is_usable_entry(&id, context, output, configured) {
            let reason = if id.trim().is_empty() {
                "缺 id"
            } else if configured == Some(false) {
                "网关标记为未配置"
            } else if context == 0 {
                "缺上下文窗口"
            } else {
                "缺最大输出"
            };
            skipped.push(Skipped {
                id,
                reason: reason.to_string(),
            });
            continue;
        }
        // 能力位优先用顶层 `supports_vision`（LiteLLM 口径，2026-12-27 起本机网关都给）；
        // 旧网关/其它网关只有 `architecture.input_modalities`，缺前者时退回它。
        let vision = match item.get("supports_vision").and_then(|v| v.as_bool()) {
            Some(v) => v,
            None => item
                .get("architecture")
                .and_then(|a| a.get("input_modalities"))
                .and_then(|m| m.as_array())
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
                }),
        };
        let name = {
            let n = jstr(item.get("name"));
            if n.trim().is_empty() {
                id.clone()
            } else {
                n
            }
        };
        // 基线里的名字取**上游原文**（未回退到 id 也存原值）：
        // 「上游没说名字」与「上游就叫这个 id」是两件事，前者在界面上该显示为空（未报）。
        let name_for_baseline = jstr(item.get("name"));
        models.push(ModelCfg {
            name,
            base_url: base.clone(),
            api_key: api_key.to_string(),
            model: id.clone(),
            context_window: context,
            max_tokens: output,
            vision,
            // 思考等级映射：只在**新增条目**时采用上游读到的值；已有条目由 `merge_into`
            // 保留用户自己的设置（与 context / max_tokens / vision 同一条「只补不覆盖」规则）。
            thinking_map: thinking_map_spec(item),
            source: SOURCE_LOCAL_GATEWAY.to_string(),
            // 基线就是这次读到的上游读数本身。新条目与基线没必要留两份值，
            // 但它必须存在：以后用户在设置页改了任何一个字段，界面才回答得起
            // 「上游原本报的是多少」。
            synced: Some(SyncedMeta {
                name: name_for_baseline,
                context_window: context,
                max_tokens: output,
                vision,
            }),
            ..ModelCfg::default()
        });
        if models.len() >= MAX_MODELS {
            break;
        }
    }
    Ok(Discovery {
        endpoint: models_endpoint(&base),
        total: list.len(),
        usable: models.len(),
        skipped,
        models,
    })
}

/// 请求一次 `/models` 并解析。`api_key` 为空时不发 `Authorization` 头。
pub async fn discover(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> anyhow::Result<Discovery> {
    let endpoint = models_endpoint(base_url);
    let mut req = http
        .get(&endpoint)
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS));
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }
    let resp = req.send().await.with_context_fmt(&endpoint)?;
    if !resp.status().is_success() {
        anyhow::bail!("{endpoint} 返回 {}", resp.status());
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_BODY_BYTES as u64 {
            anyhow::bail!("响应体过大（{len} 字节 > {MAX_BODY_BYTES}）");
        }
    }
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_BODY_BYTES {
        anyhow::bail!("响应体过大（{} 字节）", bytes.len());
    }
    parse_discovery(&bytes, base_url, api_key)
}

/// 一次性回填：旧版本已经自动导入、但库里还没有 `source` 标记的条目。
///
/// 为什么需要：来源标记是 2026-12 才落库的；升级前同步进来的 50 条在库里没有标记，
/// 新版界面会把它们全部显示成「手动添加」——与用户的认知相反（那些正是自动采集的）。
///
/// 判据故意收紧到「三条同时成立」：无标记 + `base_url` 归一后等于本机网关 +
/// `api_key` 等于内置 key。这只会命中旧版自动发现（或用户手工照抄本机网关）的条目；
/// 其它网关/其它 key 一条都不碰。跑过一次即写 `model_source_backfill_v1`，
/// 之后手工新增的同地址条目不会再被"顺手"改标（那时它确实是手工添加的）。
pub fn backfill_source_marker(db: &crate::platform::db::Db) -> anyhow::Result<usize> {
    const MARKER: &str = "model_source_backfill_v1";
    if db.get_setting(MARKER)?.as_deref() == Some("1") {
        return Ok(0);
    }
    let raw = db.get_setting("llm_models")?.unwrap_or_default();
    if raw.trim().is_empty() {
        db.set_setting(MARKER, "1")?;
        return Ok(0);
    }
    // 解析失败不得当成空表继续写：那会把一份坏值覆盖成空列表。
    let mut models: Vec<ModelCfg> = serde_json::from_str(&raw)
        .context("旧模型列表不是合法 JSON，跳过来源回填（未做任何改动）")?;
    let norm = |s: &str| s.trim().trim_end_matches('/').to_ascii_lowercase();
    let local = norm(LOCAL_GATEWAY);
    let mut changed = 0;
    for m in &mut models {
        if m.source.is_empty()
            && norm(&m.base_url) == local
            && m.api_key.trim() == LOCAL_GATEWAY_KEY
        {
            m.source = SOURCE_LOCAL_GATEWAY.to_string();
            changed += 1;
        }
    }
    if changed > 0 {
        let active = crate::config::settings::default_model_name_checked(db)?;
        crate::config::settings::save_models(db, &models, &active)?;
    }
    db.set_setting(MARKER, "1")?;
    Ok(changed)
}

/// 把请求错误包上端点地址——`reqwest` 的错误只说「连接被拒绝」，不说是哪个地址。
trait WithEndpoint<T> {
    fn with_context_fmt(self, endpoint: &str) -> anyhow::Result<T>;
}

impl<T> WithEndpoint<T> for Result<T, reqwest::Error> {
    fn with_context_fmt(self, endpoint: &str) -> anyhow::Result<T> {
        self.map_err(|e| anyhow::anyhow!("请求 {endpoint} 失败: {e}"))
    }
}

/// 把发现结果并入现有模型列表：**只补不覆盖**，同时刷新上游基线。
///
/// # 判重口径：`(base_url, model)`，不是 `name`
///
/// `name` 是**展示名**（用户可任意改名，发现结果里是上游给的 `DeepSeek V4.1 Flash`），
/// 而 `model` 是上游请求体的取值 —— 只有后者能唯一标识「同一个可调用目标」。
/// 实测踩到：已配置项名为 `deepseek-v4.1-flash`（= id），发现项名为 `DeepSeek V4.1 Flash`，
/// 按 `name` 判重会把同一个模型加两遍，界面上出现两个行为完全相同、参数不同的条目。
///
/// 加上 `base_url` 是因为**同名模型可以来自不同网关**（本机 3099 与官方 API 都叫
/// `glm-5.3`，但上下文与计费不同），跨网关不应互相判重。
///
/// # 已存在的条目：生效字段一个不动，只刷基线
///
/// `context_window` / `max_tokens` / `vision` / `name` / `api_key` 是**用户的决定**：
/// 用户完全可能把 `deepseek-v4.1-flash` 的窗口从上游报的 1M 改成 400k 来压住开销，
/// 自动发现没有资格覆盖它。所以这里只写 [`ModelCfg::synced`]（上游读数快照）——
/// 它不参与任何执行路径，只用来回答界面上的「上游报的是多少」。
///
/// # `ignored`：用户删过的条目不再回来
///
/// 忽略清单是服务端根据「库里的清单 ⇄ 用户提交上来的清单」的差集推出来的
/// （[`tombstone_deleted`]），写入方不是前端。周期同步必须看它，否则「删了又回」会
/// 每 30 分钟发生一次，而用户的删除动作在界面上看不出任何效果。
pub fn merge_into(
    existing: &mut Vec<ModelCfg>,
    discovered: &[ModelCfg],
    ignored: &[ModelRef],
) -> MergeReport {
    let ignored_keys: std::collections::HashSet<(String, String)> =
        ignored.iter().map(|r| r.key()).collect();
    let mut report = MergeReport::default();
    for m in discovered {
        let key = ModelRef::new(&m.base_url, &m.model).key();
        if ignored_keys.contains(&key) {
            report.ignored += 1;
            continue;
        }
        if let Some(e) = existing
            .iter_mut()
            .find(|e| ModelRef::new(&e.base_url, &e.model).key() == key)
        {
            // 只刷基线；值真的变了才算一次刷新（否则每轮都是「刷新 43 条」的白噪声）。
            if e.synced != m.synced {
                e.synced = m.synced.clone();
                report.refreshed += 1;
            }
            continue;
        }
        if existing.len() >= MAX_MODELS {
            report.dropped += 1;
            continue;
        }
        existing.push(m.clone());
        report.added += 1;
    }
    report
}

/// `merge_into` 的记账。三项分开而不是一个总数：
/// 「新增了 3 条」与「上游读数变了 3 条」是两件完全不同的事，合并后界面与日志都只能猜。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// 新增的条数。
    pub added: usize,
    /// 基线被**真正刷新**的条数（上游读数与上一份不同）。
    pub refreshed: usize,
    /// 命中忽略清单而跳过的条数（用户删过它）。
    pub ignored: usize,
    /// 因总量上限 `MAX_MODELS` 而没收下的条数。
    pub dropped: usize,
}

impl MergeReport {
    /// 这一轮有没有真的改动（决定要不要写库：无改动就不写，避免周期性空写）。
    pub fn changed(&self) -> bool {
        self.added > 0 || self.refreshed > 0
    }
}

/// 读取忽略清单。
///
/// # 读失败 / 坏值为什么上抛而不当空表
///
/// 空表 + 紧接着的写回 = 把用户攒了几个月的忽略清单清空，于是下一次同步把他删掉的
/// 几十条模型全部加回来（而他只是重启了一次/一次瞬时的读错）。这与 `llm_models`
/// 自己的「读失败不得当空表」是同一条判据；调用方的处置是**本轮不同步**。
pub fn load_ignored(db: &crate::platform::db::Db) -> anyhow::Result<Vec<ModelRef>> {
    let raw = db.get_setting(IGNORED_KEY)?.unwrap_or_default();
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut list: Vec<ModelRef> = serde_json::from_str(&raw).with_context(|| {
        format!("{IGNORED_KEY} 不是合法的模型引用数组，本轮不同步（未做任何改动）")
    })?;
    list.retain(|r| r.is_valid());
    for r in &mut list {
        *r = ModelRef::new(&r.base_url, &r.model);
    }
    list.truncate(MAX_IGNORED);
    Ok(list)
}

/// 整份写入忽略清单（去重、归一化、封顶）。
pub fn save_ignored(db: &crate::platform::db::Db, list: &[ModelRef]) -> anyhow::Result<()> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<ModelRef> = Vec::new();
    for r in list.iter().filter(|r| r.is_valid()) {
        let n = ModelRef::new(&r.base_url, &r.model);
        if seen.insert(n.key()) {
            out.push(n);
        }
        if out.len() >= MAX_IGNORED {
            break;
        }
    }
    db.set_setting(IGNORED_KEY, &serde_json::to_string(&out)?)?;
    Ok(())
}

/// 把「库里这条自动发现条目已经不在用户提交的清单里」变成忽略项。
///
/// 只在**自动发现**的条目上生效（`source == SOURCE_LOCAL_GATEWAY`）：手工条目被删就是
/// 不想要了，但下次同步本来也不会把它加回来（同步只收上游报告上来的），记一笔只会
/// 让清单长满永不匹配的噪声。
///
/// # 改名不是删除
///
/// 前端改某条自动发现条目的**显示名**时（`PUT` 只发 `llm_models`、不带
/// `model_sync_removed`），旧行在差集里与新行一模一样：`(base_url, model)` 没变、只是
/// 名字不同。若按差集记忽略，上游**下一次真实出现这个 id** 时（网关下架又上架、周期同步
/// 轮换清单、或用户在别处看到它想手工加回来）就会被无限期跳过；而用户这边已经没有任何
/// 可见的「删除」动作——他只改了个名字。
///
/// 判据取「改名有痕迹」：`stored` 里有且 `incoming` 里没有的旧**名字**，必须能在
/// `incoming` 里作为**新名字**找到（同一个 `(base_url, model)`）。这在本层只看得到两份
/// 快照时推得出来，不需要前端多说一句话。真正的删除（旧名字根本不在了）照常记账。
///
/// 返回新增的忽略条数。
pub fn tombstone_deleted(
    ignored: &mut Vec<ModelRef>,
    stored: &[ModelCfg],
    incoming: &[ModelCfg],
) -> usize {
    use std::collections::{HashMap, HashSet};
    let alive: HashSet<(String, String)> = incoming
        .iter()
        .map(|m| ModelRef::new(&m.base_url, &m.model).key())
        .collect();
    // 旧名字 → 新名字（按身份键）。同一身份上出现过两个旧名字时只留一个：只要有一个
    // 旧名字仍存续，「这条被改名了」就成立。
    let stored_names: HashMap<(String, String), HashSet<&str>> =
        stored.iter().fold(HashMap::new(), |mut acc, m| {
            acc.entry(ModelRef::new(&m.base_url, &m.model).key())
                .or_default()
                .insert(m.name.trim());
            acc
        });
    let incoming_names: HashSet<&str> = incoming.iter().map(|m| m.name.trim()).collect();
    let mut seen: HashSet<(String, String)> = ignored.iter().map(|r| r.key()).collect();
    let mut added = 0;
    for m in stored {
        if m.source != SOURCE_LOCAL_GATEWAY {
            continue;
        }
        let key = ModelRef::new(&m.base_url, &m.model).key();
        if alive.contains(&key) || !seen.insert(key.clone()) {
            continue;
        }
        // 改名而非删除：同一个身份键仍有旧名字在 `incoming` 里存活。
        let renamed = stored_names
            .get(&key)
            .is_some_and(|names| names.iter().any(|n| incoming_names.contains(n)));
        if renamed {
            continue;
        }
        if ignored.len() >= MAX_IGNORED {
            break;
        }
        ignored.push(ModelRef {
            base_url: key.0,
            model: key.1,
        });
        added += 1;
    }
    added
}

/// 显式声明「这几条被我删了」→ 记进忽略清单（只对自动发现条目生效）。
///
/// 与 [`tombstone_deleted`]（看差集）的分工：差集分不清删除与改名，而后果完全不同——
/// 前者要记忽略（否则下一轮同步把它加回来），后者绝不能记（否则改了名就再也同步不回来）。
///
/// `stored` 用来判「这条确实是自动发现的」：用户删一条**手工条目**不该进忽略清单
/// （同步本来也不会把它加回来，记了只会让清单长满永不匹配的噪声）。
///
/// 返回新增的忽略条数。
pub fn tombstone_explicit(
    ignored: &mut Vec<ModelRef>,
    stored: &[ModelCfg],
    removed: &[ModelRef],
) -> usize {
    let auto: std::collections::HashSet<(String, String)> = stored
        .iter()
        .filter(|m| m.source == SOURCE_LOCAL_GATEWAY)
        .map(|m| ModelRef::new(&m.base_url, &m.model).key())
        .collect();
    let mut seen: std::collections::HashSet<(String, String)> =
        ignored.iter().map(|r| r.key()).collect();
    let mut added = 0;
    for r in removed {
        if !r.is_valid() {
            continue;
        }
        let key = ModelRef::new(&r.base_url, &r.model).key();
        if !auto.contains(&key) || !seen.insert(key.clone()) {
            continue;
        }
        if ignored.len() >= MAX_IGNORED {
            break;
        }
        ignored.push(ModelRef {
            base_url: key.0,
            model: key.1,
        });
        added += 1;
    }
    added
}

/// 用户手工把一条模型**加回来**时清掉它的忽略项（他改主意了）。
///
/// 不清理的后果：用户删错了、手工重填一遍，界面看着一切正常，而下次同步时这一条
/// 因为还在忽略清单里而被跳过——「我明明加回来了，为什么上游值不更新」无解。
pub fn reconcile_ignored(ignored: &mut Vec<ModelRef>, incoming: &[ModelCfg]) -> usize {
    let alive: std::collections::HashSet<(String, String)> = incoming
        .iter()
        .map(|m| ModelRef::new(&m.base_url, &m.model).key())
        .collect();
    let before = ignored.len();
    ignored.retain(|r| !alive.contains(&r.key()));
    before - ignored.len()
}

/// 一轮发现的**落库写回**：读—改—写三件全在锁内。
///
/// # 为什么必须是一个函数
///
/// 三个调用点（设置页按钮、启动自举、常驻周期同步）都要做同一个动作，而它包含三条
/// 都会静默出错的判据：
/// 1. **读不出就停**（[`crate::config::settings::load_models_checked`]）：当空表写回 = 抹掉全部配置；
/// 2. **删过的不能再回来**（[`load_ignored`] + [`merge_into`]）；
/// 3. **网络请求必须在锁外，读—改—写在锁内**（[`crate::config::settings::models_write_lock`]），
///    否则一次发现（最长 8 秒）会把用户同时在设置页做的保存整份写回旧值。
///
/// `discovered` 是已经拿到手的发现结果（网络部分由调用方做，才能把它摆在锁外）。
pub fn apply_discovery(
    db: &crate::platform::db::Db,
    discovered: &[ModelCfg],
) -> anyhow::Result<MergeReport> {
    let _guard = crate::config::settings::models_write_lock();
    let mut models = crate::config::settings::load_models_checked(db)?;
    let ignored = load_ignored(db)?;
    let report = merge_into(&mut models, discovered, &ignored);
    // 无改动就不写：周期同步每 30 分钟跑一次，空写会让整份 JSON 反复落盘（WAL 也跟着长）。
    if report.changed() {
        let active = crate::config::settings::default_model_name_checked(db)?;
        crate::config::settings::save_models(db, &models, &active)?;
    }
    Ok(report)
}

/// 周期同步间隔在 settings 里的键。
///
/// `0` = 关闭周期同步（只留设置页那个按钮与启动自举）。缺省 `DEFAULT_SYNC_INTERVAL_SECS`。
pub const SYNC_INTERVAL_KEY: &str = "model_sync_interval_secs";

/// 缺省同步间隔：30 分钟。
///
/// 为何不是更短：网关的模型清单变动是**天极**的（新模型上线 / 下架），而每轮要发 1~8 个
/// HTTP 请求。5 分钟一轮完全是白跑；30 分钟对一个自迭代的工具已经足够「新模型自己就出现了」。
/// 用户在设置页可以选 5 分钟 / 30 分钟 / 1 小时 / 关闭。
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 1800;

/// 周期同步间隔的下限（秒）。
///
/// 单轮最坏耗时 = `MAX_SYNC_ENDPOINTS × FETCH_TIMEOUT_SECS` = 64s，而停摆判据是
/// 「连续 `interval × 3` 没有成功完成」。间隔低于 5 分钟时，一个网关全死就能把
/// `stalled` 当真（假警报会让外部看门狗重启进程）。
pub const MIN_SYNC_INTERVAL_SECS: u64 = 300;

/// 间隔上限（一天）。再大就等于关闭，而「关闭」有专门的 `0`。
pub const MAX_SYNC_INTERVAL_SECS: u64 = 24 * 3600;

/// 读取同步间隔（秒）。读失败 / 值非法一律回落缺省值并 `warn`。
///
/// 为何宽容：这是调度参数，写错一个数字不该让周期同步永久停摆。但**不能静默**：
/// 用户把 5 分钟写成了 5（秒），钳到下限也会变成 5 分钟，日志里得能看出来。
pub fn sync_interval_secs(db: &crate::platform::db::Db) -> u64 {
    let raw = match db.get_setting(SYNC_INTERVAL_KEY) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            tracing::warn!("读取模型同步间隔失败，按缺省 30 分钟: {e:#}");
            return DEFAULT_SYNC_INTERVAL_SECS;
        }
    };
    let t = raw.trim();
    if t.is_empty() {
        return DEFAULT_SYNC_INTERVAL_SECS;
    }
    match t.parse::<u64>() {
        Ok(0) => 0,
        Ok(v) => v.clamp(MIN_SYNC_INTERVAL_SECS, MAX_SYNC_INTERVAL_SECS),
        Err(_) => {
            tracing::warn!(value = t, "模型同步间隔不是数字，按缺省 30 分钟");
            DEFAULT_SYNC_INTERVAL_SECS
        }
    }
}

/// 写入同步间隔（钳到 `0 | MIN..=MAX`，`0` = 关闭）。
pub fn save_sync_interval(db: &crate::platform::db::Db, secs: u64) -> anyhow::Result<u64> {
    let v = if secs == 0 {
        0
    } else {
        secs.clamp(MIN_SYNC_INTERVAL_SECS, MAX_SYNC_INTERVAL_SECS)
    };
    db.set_setting(SYNC_INTERVAL_KEY, &v.to_string())?;
    Ok(v)
}

/// 把库里已有的上游基线搬到用户提交上来的同一条目上。
///
/// # 为何需要
///
/// [`ModelCfg::synced`] 是**服务端写的事实**（发现/同步流程），而 `PUT /api/settings` 的
/// `llm_models` 是前端整份提交的列表——前端并不感知这个字段（也不应该：它不属于表单）。
/// 不做搬移的话，用户**只要改一下上下文窗口**，那条的上游基线就丢了，于是界面从
/// 「上游 1,000,000 / 本地 400,000」变回「上游未知」：一次无关的编辑擦掉了一个事实，
/// 而界面上看不出任何异常。
///
/// 判重口径与 [`merge_into`] 完全一致：`(base_url, model)`。用户改了 `base_url` 或
/// `model` 的，就是另一个可调用目标了，基线的搬移自然失效（正确）。
///
/// 返回实际搬过来的条数（只用于日志与断言）。
pub fn carry_baseline(incoming: &mut [ModelCfg], stored: &[ModelCfg]) -> usize {
    let mut by_key: std::collections::HashMap<(String, String), SyncedMeta> =
        std::collections::HashMap::new();
    for m in stored {
        if let Some(s) = &m.synced {
            by_key.insert(ModelRef::new(&m.base_url, &m.model).key(), s.clone());
        }
    }
    let mut carried = 0;
    for m in incoming.iter_mut() {
        if m.synced.is_some() {
            continue;
        }
        if let Some(s) = by_key.get(&ModelRef::new(&m.base_url, &m.model).key()) {
            m.synced = Some(s.clone());
            carried += 1;
        }
    }
    carried
}

#[cfg(test)]
mod tests;
