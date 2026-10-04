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

/// 思考开关的取值：显式关闭（发 `thinking.type = "disabled"`）。
pub const THINKING_OFF: &str = "off";
/// 思考开关的取值：跟随上游默认（**不发送任何思考参数**）。
///
/// 为什么「开」是不发参数：实测（2026-10-04，本机 OpenAI 兼容网关）基线下
/// `deepseek-v4-pro` / `-flash` / `glm-5.3` 等推理模型**默认就思考**，而显式发
/// `thinking.type = "enabled"` 反而被静默忽略。发一个被忽略的参数只会让「开关」
/// 看起来无效，所以「开」= 什么都不发。
pub const THINKING_ON: &str = "on";

/// 思考等级取值（顺序即展示顺序，从低到高）。
pub const EFFORTS: &[&str] = &["low", "medium", "high", "max"];

/// 思考等级 → `thinking.budget_tokens`。
///
/// 这是**惯例映射**，不是上游承诺：OpenAI 系认 `reasoning_effort`，Anthropic 系认
/// `thinking.budget_tokens`，两者都发以覆盖更多网关。实测本机网关忽略全部等级字段
/// （静默，不报错），因此界面上必须如实标注「取决于上游是否支持」，不得承诺效果。
/// 常量表放这里而不是散在各处，改数值只有一处。
pub const EFFORT_BUDGETS: &[(&str, u32)] = &[
    ("low", 1_024),
    ("medium", 4_096),
    ("high", 8_192),
    ("max", 16_384),
];

/// 等级对应的预算；未知等级返回 `None`（调用方按「不发送」处理）。
pub fn effort_budget(effort: &str) -> Option<u32> {
    EFFORT_BUDGETS
        .iter()
        .find(|(name, _)| *name == effort)
        .map(|(_, budget)| *budget)
}

/// 一个模型配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// 思考开关：[`THINKING_ON`]（默认，跟随上游）或 [`THINKING_OFF`]（显式关闭）。
    #[serde(default = "default_thinking")]
    pub thinking: String,
    /// 思考等级：[`EFFORTS`] 之一；空串（默认）= 不指定等级。
    #[serde(default)]
    pub thinking_effort: String,
}

fn default_thinking() -> String {
    THINKING_ON.to_string()
}

impl Default for ModelCfg {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            context_window: 0,
            max_tokens: 0,
            vision: false,
            thinking: default_thinking(),
            thinking_effort: String::new(),
        }
    }
}

impl ModelCfg {
    /// 归一化手改/历史数据里的取值：未知思考开关回落「跟随上游」，未知等级回落「不指定」。
    ///
    /// 宽容而不是报错：这两个字段只影响请求体的可选项，写错了不该让整个模型不可用
    /// （与 [`resolve_model`] 的跳过策略同一考虑）。
    fn normalize(&mut self) {
        self.name = self.name.trim().to_string();
        self.thinking = match self.thinking.trim() {
            THINKING_OFF => THINKING_OFF.to_string(),
            _ => THINKING_ON.to_string(),
        };
        let effort = self.thinking_effort.trim().to_lowercase();
        self.thinking_effort = if effort_budget(&effort).is_some() {
            effort
        } else {
            String::new()
        };
    }

    /// 该模型是否可用于调用：Base URL 为空视作未配置（不参与调用）。
    pub fn is_usable(&self) -> bool {
        !self.base_url.trim().is_empty()
    }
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
