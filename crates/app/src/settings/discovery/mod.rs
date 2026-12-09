//! 本地网关模型自动发现：把 `GET {base_url}/models` 里有真实数据的条目注册进模型列表，
//! 并打上 [`SOURCE_LOCAL_GATEWAY`] 来源标记（界面据此与手填条目区分）。
//!
//! # 为什么住 `settings` 而不是 `llm`
//!
//! 发现结果要变成 [`ModelCfg`] 并写回 `llm_models`，而 `ModelCfg` 属于 `settings`。
//! 若把本模块放在 `llm` 下，`llm` 就要 `use crate::settings::ModelCfg`，而 `settings`
//! 本来就依赖 `llm`（`ModelCfg::thinking_plan` 调 `crate::thinking`、`to_llm_config`
//! 调 `crate::llm::LlmConfig`）——两个顶层模块就此成环，`archAcyclic.test.mjs` 当场红。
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
        // 上下文：优先 `context_length`，退回 `top_provider.context_length`。
        let context = {
            let direct = ju64(item.get("context_length"));
            if direct > 0 {
                direct
            } else {
                ju64(
                    item.get("top_provider")
                        .and_then(|t| t.get("context_length")),
                )
            }
        };
        let output = {
            let direct = ju64(item.get("max_completion_tokens"));
            if direct > 0 {
                direct
            } else {
                ju64(
                    item.get("top_provider")
                        .and_then(|t| t.get("max_completion_tokens")),
                )
            }
        };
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
        let vision = item
            .get("architecture")
            .and_then(|a| a.get("input_modalities"))
            .and_then(|m| m.as_array())
            .is_some_and(|arr| {
                arr.iter()
                    .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")))
            });
        let name = {
            let n = jstr(item.get("name"));
            if n.trim().is_empty() {
                id.clone()
            } else {
                n
            }
        };
        models.push(ModelCfg {
            name,
            base_url: base.clone(),
            api_key: api_key.to_string(),
            model: id,
            context_window: context,
            max_tokens: output,
            vision,
            source: SOURCE_LOCAL_GATEWAY.to_string(),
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
pub fn backfill_source_marker(db: &crate::db::Db) -> anyhow::Result<usize> {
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
        let active = crate::settings::default_model_name_checked(db)?;
        crate::settings::save_models(db, &models, &active)?;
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

/// 把发现结果并入现有模型列表：**只补不覆盖**。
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
/// 已存在的条目一个字段都不碰——用户可能手改过上下文、思考等级或 key，
/// 自动发现没有资格覆盖这些决定。
///
/// 返回实际新增的条数。`MAX_MODELS` 之外的部分不并入（防总量无界）。
pub fn merge_into(existing: &mut Vec<ModelCfg>, discovered: &[ModelCfg]) -> usize {
    let norm = |s: &str| s.trim().trim_end_matches('/').to_ascii_lowercase();
    let mut added = 0;
    for m in discovered {
        if existing.len() >= MAX_MODELS {
            break;
        }
        let dup = existing
            .iter()
            .any(|e| norm(&e.model) == norm(&m.model) && norm(&e.base_url) == norm(&m.base_url));
        if dup {
            continue;
        }
        existing.push(m.clone());
        added += 1;
    }
    added
}

#[cfg(test)]
mod tests;
