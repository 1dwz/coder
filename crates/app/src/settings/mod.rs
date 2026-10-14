//! 设置模型层：多模型配置 + **模型用途解析**。
//!
//! 存储于 settings 表：`llm_models`（JSON 数组）+ `llm_active`（默认模型名）。
//! 兼容旧版单模型字段：llm_models 缺失时从 llm_base_url/llm_api_key/llm_model 合成。
//!
//! # 模型「用途」（本模块的核心概念）
//!
//! 同一个模型库会被**多个用途**使用，每个用途有自己的解析链，全部收敛在
//! [`resolve_model`] 一个函数里（每个用途一条显式链条，不散落在调用点）：
//!
//! - [`Purpose::Chat`]（主对话）：会话级指定 → 默认模型 → 首个可用模型；
//! - [`Purpose::Subagent`]（子代理）：类型专属 → 子代理默认 → **父会话级指定** → 默认模型 → 首个可用模型。
//!
//! 子代理链里的「父会话级指定」是刻意加的：子代理跑在**独立子会话**里，而子会话在
//! `session_models` 没有条目，所以历史实现下「父会话选了模型 X、子代理却用默认模型」——
//! 用户无法解释的现象。纳入链条后默认行为变成「子代理与父会话一致」，而
//! 「子代理默认」「类型专属」两层让「让探索类子代理用便宜模型」成为显式配置。
//!
//! # 两条宽容原则（与 `tool_policy` 同口径）
//!
//! 1. **解析不抛错**：候选模型不存在（被删/改名）或未启用（Base URL 为空）时**跳过并记 problem**，
//!    继续下一层；链条走完都没有就回落到首个可用模型。绝不因为一处配置失效就让整个 LLM 不可用。
//! 2. **失效必须可见**：每个 problem 都会随 [`Resolution::problems`] 带到 `GET /api/settings`，
//!    界面得以显示「这条绑定没生效」。静默回落正是「我明明配了却没生效」的成因。

use serde::{Deserialize, Serialize};

use crate::db::Db;

/// 一个模型配置。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelCfg {
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    /// 上下文窗口（tokens），0 = 未设置（不做历史裁剪）
    #[serde(default)]
    pub context_window: u64,
    /// 最大输出 tokens，0 = 未设置（不传给上游）
    #[serde(default)]
    pub max_tokens: u64,
    /// 模型是否支持图片输入
    #[serde(default)]
    pub vision: bool,
    /// 思考等级：**空串（默认）= 不指定**（不发送任何思考参数，跟随上游默认）；
    /// 否则为 `off` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max` 之一。
    ///
    /// 等级是**单一维度**（`off` 就是最低那一档），不是旧实现的「开关 + 等级」两个字段：
    /// 两个字段天然产生「等级有值但开关是 off」这种必须靠约定排除的组合，也无法表达
    /// 「这个模型不支持 xhigh」这类能力信息。归一为发送计划的唯一实现在 [`crate::thinking::plan`]。
    #[serde(default)]
    pub thinking_level: String,
    /// 该模型支持的思考等级：逗号分隔的 `等级` 或 `等级=上游取值`，`-` 表示不支持该等级。
    ///
    /// 留空 = 未声明 = 默认支持除 `xhigh` / `max` 外的全部等级；非空即白名单。
    /// 语法与语义见 [`crate::thinking::capability`]。
    #[serde(default)]
    pub thinking_map: String,
    /// 思考参数的发送格式：`auto`（按 `base_url` 与模型 id 探测）或
    /// [`crate::thinking::Format`] 的取值之一。字段名发错不会被上游报错，只会被静默忽略。
    #[serde(default)]
    pub thinking_format: String,
    /// 是否发送 `reasoning_effort`：`auto`（探测）/ `on` / `off`。
    #[serde(default)]
    pub effort_mode: String,
    /// 旧字段（**只读**，不再写回）：原「思考开关」`on` / `off`。
    ///
    /// 公开只是为了让外部模块能用 `..ModelCfg::default()` 构造（功能更新语法要求字段可见）；
    /// 语义上它只由 [`ModelCfg::normalize`] 读取并迁移，任何写入都会被下一次归一清掉。
    #[serde(default, rename = "thinking", skip_serializing)]
    pub legacy_thinking: Option<String>,
    /// 旧字段（**只读**，不再写回）：原「思考等级」。
    #[serde(default, rename = "thinking_effort", skip_serializing)]
    pub legacy_thinking_effort: Option<String>,
}

/// 旧「思考开关 + 等级」两个字段 → 新单一等级维度。
///
/// 旧语义：`thinking = "off"` 关闭思考；`thinking = "on"`（默认）时由 `thinking_effort`
/// 指定等级（等级为空 = 不指定）。映射即：开关为 off → `off` 等级；否则取等级本身
/// （空 = 不指定 = 跟随上游）。
fn migrate_legacy_thinking(thinking: Option<&str>, effort: Option<&str>) -> String {
    let off = thinking
        .map(|t| t.trim().eq_ignore_ascii_case("off"))
        .unwrap_or(false);
    if off {
        return crate::thinking::Level::Off.as_str().to_string();
    }
    effort
        .and_then(crate::thinking::Level::parse)
        .map(|l| l.as_str().to_string())
        .unwrap_or_default()
}

impl ModelCfg {
    /// 归一化手改/历史数据里的取值：未知思考字段一律回落「未指定」（宽容，不报错）。
    ///
    /// 宽容而不是报错：这些字段只影响请求体的可选项，写错了不该让整个模型不可用
    /// （与 [`resolve_model`] 的跳过策略同一考虑）。
    fn normalize(&mut self) {
        self.name = self.name.trim().to_string();
        self.thinking_level = crate::thinking::Level::parse(&self.thinking_level)
            .map(|l| l.as_str().to_string())
            .unwrap_or_default();
        // 旧数据迁移：只在「新字段为空」时做一次，随后清掉旧值。
        // `skip_serializing` 保证旧字段不再写回，因此第二次读就是新形态 —— 迁移幂等。
        if self.thinking_level.is_empty() {
            self.thinking_level = migrate_legacy_thinking(
                self.legacy_thinking.as_deref(),
                self.legacy_thinking_effort.as_deref(),
            );
        }
        self.legacy_thinking = None;
        self.legacy_thinking_effort = None;
        self.thinking_map = crate::thinking::normalize_map_spec(&self.thinking_map);
        self.thinking_format = crate::thinking::Format::parse(&self.thinking_format)
            .map(|f| f.as_str().to_string())
            .unwrap_or_else(|| crate::thinking::Format::Auto.as_str().to_string());
        self.effort_mode = crate::thinking::normalize_effort_mode(&self.effort_mode);
    }

    /// 该模型是否可用于调用：Base URL 为空视作未配置（不参与调用）。
    pub fn is_usable(&self) -> bool {
        !self.base_url.trim().is_empty()
    }

    /// 投影出提示词用的**自述事实**（见 [`ModelIdentity`]）。
    ///
    /// **纯投影**：只 `trim`，不做任何展示决策（「上游 id 与配置名相同就不写」那类判断属于渲染侧，
    /// 见 [`crate::prompt_render::env_text`]）。
    pub fn identity(&self) -> ModelIdentity {
        ModelIdentity {
            name: self.name.trim().to_string(),
            upstream: self.model.trim().to_string(),
            vision: self.vision,
        }
    }
}

/// 模型**自述事实**：这一轮用的模型在系统提示词里怎么称呼、能不能读图。
///
/// 它是 [`ModelCfg`] 的**投影**，不是新的事实来源：取值只有一个出处——当前 run 解析出的那份配置
/// （[`resolve_model`]）。渲染期**不再**查库、不再解析一次模型，因此「系统提示词说的模型」与
/// 「实际请求用的模型 / `read_file` 实际采用的图片能力」不可能分叉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIdentity {
    /// 配置名（设置页模型列表里显示的名字），已 `trim`。
    pub name: String,
    /// 上游请求体 `model` 字段的取值，已 `trim`；空串 = 未填。
    pub upstream: String,
    /// 是否支持图片输入（与 `read_file` 图片分支同源，经 `tools::ToolContext::vision` 传入）。
    pub vision: bool,
}

/// 模型用途（一个用途 = 一条解析链）。
#[derive(Debug, Clone, Copy)]
pub enum Purpose<'a> {
    /// 主对话。`session_id` 为 `None` 时等价于「纯默认模型」。
    Chat { session_id: Option<&'a str> },
    /// 子代理：按类型 + 父会话共同定位。
    Subagent {
        agent_type: &'a str,
        parent_session_id: &'a str,
    },
}

/// 生效值来自哪一层（界面据此显示「→ X（来自子代理默认）」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// 该会话显式指定（`session_models`）。
    SessionOverride,
    /// 子代理类型专属配置。
    SubagentType,
    /// 子代理默认配置。
    SubagentDefault,
    /// 子代理跟随其父会话的会话级指定。
    ParentSession,
    /// 默认模型（`llm_active`）。
    Default,
    /// 未配置默认模型时取到的首个可用模型。
    FirstAvailable,
}

/// 一次解析的结果。
#[derive(Debug, Clone)]
pub struct Resolution {
    /// 最终生效的模型；`None` = 没有任何可用模型（mock 模式）。
    pub model: Option<ModelCfg>,
    /// 生效值来自哪一层；`None` 与 `model.is_none()` 同时出现。
    pub source: Option<ModelSource>,
    /// 链条上被跳过/未生效的绑定（已删或未启用的模型名），供界面如实展示。
    pub problems: Vec<String>,
}

impl Resolution {
    fn empty() -> Self {
        Self {
            model: None,
            source: None,
            problems: Vec::new(),
        }
    }
}

fn get(db: &Db, key: &str) -> String {
    match db.get_setting(key) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            tracing::warn!(key, "读取设置失败: {e:#}");
            String::new()
        }
    }
}

/// 读取全部模型配置（已归一化）；缺失时从旧版单模型字段合成。
pub fn load_models(db: &Db) -> Vec<ModelCfg> {
    let raw = get(db, "llm_models");
    if !raw.trim().is_empty() {
        if let Ok(mut models) = serde_json::from_str::<Vec<ModelCfg>>(&raw) {
            for model in &mut models {
                model.normalize();
            }
            return models;
        }
    }
    // 兼容旧字段
    let base = get(db, "llm_base_url");
    if base.trim().is_empty() {
        return Vec::new();
    }
    let model = get(db, "llm_model");
    let mut cfg = ModelCfg {
        name: if model.is_empty() {
            "默认模型".into()
        } else {
            model.clone()
        },
        base_url: base,
        api_key: get(db, "llm_api_key"),
        model,
        ..ModelCfg::default()
    };
    cfg.normalize();
    vec![cfg]
}

/// 默认模型名（`llm_active`）。
pub fn default_model_name(db: &Db) -> String {
    get(db, "llm_active").trim().to_string()
}

/// 按名字取模型（**不要求可用**，可用性判定交给调用方）。
pub fn model_by_name(db: &Db, name: &str) -> Option<ModelCfg> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    load_models(db).into_iter().find(|m| m.name == name)
}

/// 当前选中的模型（主对话、无会话上下文）；未设置时取第一个可用模型。
#[cfg(test)]
pub fn active_model(db: &Db) -> Option<ModelCfg> {
    active_model_for_session(db, None)
}

/// 主对话用途的解析（保留旧签名，内部走统一的 [`resolve_model`]）。
pub fn active_model_for_session(db: &Db, session_id: Option<&str>) -> Option<ModelCfg> {
    resolve_model(db, Purpose::Chat { session_id }).model
}

/// 解析某个用途应当使用的模型（**唯一实现**，每条链条在此显式展开）。
pub fn resolve_model(db: &Db, purpose: Purpose<'_>) -> Resolution {
    let models = load_models(db);
    if models.is_empty() {
        return Resolution::empty();
    }
    let mut result = Resolution::empty();

    // 依次尝试一个候选：能取到可用模型就定案，否则记一条 problem 继续下一层。
    //
    // 为什么「未启用的模型」也按未命中处理：Base URL 为空的模型本就不参与调用，
    // 把它定为生效值只会让整条链失效（用户视角是「我配了却不生效」）；跳过它并如实
    // 报一条 problem，才是「配置写错不该让功能整体失效」的应有行为。
    let take = |name: &str, source: ModelSource, result: &mut Resolution| -> bool {
        if name.trim().is_empty() {
            return false;
        }
        match models.iter().find(|m| m.name == name.trim()) {
            Some(m) if m.is_usable() => {
                result.model = Some(m.clone());
                result.source = Some(source);
                true
            }
            Some(_) => {
                result
                    .problems
                    .push(format!("{name} 已被停用（Base URL 为空），该绑定未生效"));
                false
            }
            None => {
                result
                    .problems
                    .push(format!("{name} 已不在模型列表中，该绑定未生效"));
                false
            }
        }
    };

    match purpose {
        Purpose::Chat { session_id } => {
            // 会话级指定：失效（已删/改名/停用）时**跳过并继续**走默认层，与历史回落行为一致。
            if let Some(name) = session_id.and_then(|sid| crate::session_models::get(db, sid)) {
                take(&name, ModelSource::SessionOverride, &mut result);
            }
        }
        Purpose::Subagent {
            agent_type,
            parent_session_id,
        } => {
            // ① 类型专属 → ② 子代理默认（这两层来自 `subagent_models`，整份一次读出，
            //    避免逐层读库）
            let sub = crate::subagent_models::load(db);
            let type_pick = sub
                .types
                .get(agent_type.trim())
                .cloned()
                .unwrap_or_default();
            let fallback = sub.default.clone();
            if !take(&type_pick, ModelSource::SubagentType, &mut result)
                && !take(&fallback, ModelSource::SubagentDefault, &mut result)
            {
                // ③ 父会话级指定（子代理默认与父会话一致，除非上面两层显式覆盖）
                if let Some(name) = crate::session_models::get(db, parent_session_id) {
                    take(&name, ModelSource::ParentSession, &mut result);
                }
            }
        }
    }

    if result.model.is_some() {
        return result;
    }

    // ④ 默认模型 → ⑤ 首个可用模型
    let default_name = default_model_name(db);
    if !take(&default_name, ModelSource::Default, &mut result) {
        if let Some(m) = models.iter().find(|m| m.is_usable()) {
            result.model = Some(m.clone());
            result.source = Some(ModelSource::FirstAvailable);
        }
    }
    result
}

/// 子代理用途的**模型名覆盖**：给子代理执行链用（执行期参数，不落库）。
///
/// 返回 `Some(名字)` = 该子代理由这三层之一指定了模型；`None` = 无覆盖，
/// 由 `agent::load_llm_config` 走正常链条（子会话 → 默认模型）。
///
/// **顺序必须与 [`resolve_model`] 的 `Subagent` 分支一致**（类型 → 子代理默认 → 父会话），
/// 否则「界面显示的生效值」与「执行时实际用的模型」会分叉——那是本功能最坏的失效形态。
pub fn subagent_model_override(
    db: &Db,
    agent_type: &str,
    parent_session_id: &str,
) -> Option<String> {
    let usable = |name: String| -> Option<String> {
        if name.trim().is_empty() {
            return None;
        }
        match model_by_name(db, &name) {
            Some(m) if m.is_usable() => Some(m.name),
            Some(_) => {
                tracing::warn!("子代理模型 {name} 已停用（Base URL 为空），忽略该绑定");
                None
            }
            None => {
                tracing::warn!("子代理模型 {name} 不在模型列表中，忽略该绑定");
                None
            }
        }
    };
    let sub = crate::subagent_models::load(db);
    usable(
        sub.types
            .get(agent_type.trim())
            .cloned()
            .unwrap_or_default(),
    )
    .or_else(|| usable(sub.default.clone()))
    .or_else(|| usable(crate::session_models::get(db, parent_session_id).unwrap_or_default()))
}

/// 保存：写 llm_models / llm_active，并同步旧字段（llm_base_url 等）保持兼容。
pub fn save_models(db: &Db, models: &[ModelCfg], active: &str) -> anyhow::Result<()> {
    let models: Vec<ModelCfg> = models
        .iter()
        .cloned()
        .map(|mut model| {
            model.normalize();
            model
        })
        .collect();
    let active = active.trim();
    db.set_setting("llm_models", &serde_json::to_string(&models)?)?;
    db.set_setting("llm_active", active)?;
    // 同步旧字段为当前默认模型，保证旧逻辑/展示兼容
    if let Some(m) = models
        .iter()
        .find(|m| m.name == active)
        .or_else(|| models.first())
    {
        db.set_setting("llm_base_url", &m.base_url)?;
        db.set_setting("llm_api_key", &m.api_key)?;
        db.set_setting("llm_model", &m.model)?;
    }
    Ok(())
}

/// 模型库当前被哪些用途引用（界面用来提示「删了这个模型会影响谁」）。
///
/// 返回 `模型名 → 引用它的用途描述`（有序，便于展示与断言）。
pub fn references(
    db: &Db,
    agent_types: &[String],
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut add = |name: &str, label: String| {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        out.entry(name.to_string()).or_default().push(label);
    };
    add(&default_model_name(db), "默认模型".to_string());
    let sub = crate::subagent_models::load(db);
    add(&sub.default, "子代理默认".to_string());
    for t in agent_types {
        let bound = sub.types.get(t.trim()).cloned().unwrap_or_default();
        add(&bound, format!("子代理：{t}"));
    }
    for list in out.values_mut() {
        list.sort();
        list.dedup();
    }
    out
}

#[cfg(test)]
mod tests;
