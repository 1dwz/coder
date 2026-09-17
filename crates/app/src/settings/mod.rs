//! 设置模型层：多模型配置（名称/BaseURL/APIKey/模型ID/上下文窗口/最大输出/图片支持）。
//! 存储于 settings 表：`llm_models`（JSON 数组）+ `llm_active`（当前模型名）。
//! 兼容旧版单模型字段：llm_models 缺失时从 llm_base_url/llm_api_key/llm_model 合成。

use serde::{Deserialize, Serialize};

use crate::db::Db;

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
}

fn get(db: &Db, key: &str) -> String {
    db.get_setting(key).ok().flatten().unwrap_or_default()
}

/// 读取全部模型配置；缺失时从旧版单模型字段合成。
pub fn load_models(db: &Db) -> Vec<ModelCfg> {
    let raw = get(db, "llm_models");
    if !raw.trim().is_empty() {
        if let Ok(v) = serde_json::from_str::<Vec<ModelCfg>>(&raw) {
            return v;
        }
    }
    // 兼容旧字段
    let base = get(db, "llm_base_url");
    if base.trim().is_empty() {
        return Vec::new();
    }
    let model = get(db, "llm_model");
    vec![ModelCfg {
        name: if model.is_empty() {
            "默认模型".into()
        } else {
            model.clone()
        },
        base_url: base,
        api_key: get(db, "llm_api_key"),
        model,
        context_window: 0,
        max_tokens: 0,
        vision: false,
    }]
}

/// 当前选中的模型；未设置时取第一个。base_url 为空视作未配置（mock 模式）。
#[cfg(test)]
pub fn active_model(db: &Db) -> Option<ModelCfg> {
    active_model_for_session(db, None)
}

/// 解析某会话应使用的模型：**会话级指定优先**（`session_models`），
/// 未指定则回退全局 `llm_active`，再回退第一个模型。
/// 会话显式指定的模型名不存在（已被删/改名）时同样回退全局，避免会话「卡死」在失效模型上。
/// `session_id` 为 None 或未指定时等价于纯全局选择。
pub fn active_model_for_session(db: &Db, session_id: Option<&str>) -> Option<ModelCfg> {
    let models = load_models(db);
    if models.is_empty() {
        return None;
    }
    let session_pick = session_id
        .and_then(|sid| crate::session_models::get(db, sid))
        .and_then(|name| models.iter().find(|m| m.name == name).cloned());
    let fallback = || {
        let active = get(db, "llm_active");
        models
            .iter()
            .find(|m| m.name == active)
            .or_else(|| models.first())
            .cloned()
    };
    let pick = session_pick.or_else(fallback)?;
    if pick.base_url.trim().is_empty() {
        return None;
    }
    Some(pick)
}

/// 解析「最大迭代次数」设置。
///
/// 语义（**默认不限制**，与设置页文案一致）：
/// - **未设置**（settings 无该键）→ `None`，即**不限制**
/// - **非法值**（负号、超大数溢出、非数字）→ `None`，即不限制（绝不 panic）
/// - **0** → `None`，表示**不限制**
/// - **N > 0** → `Some(N)`，上限 N
///
/// 默认「不限制」是刻意的：一次对话的轮数不应被宿主隐藏常量截断，
/// 由模型自行结束（或用户显式设上限）。用户仍可填 N 得到一个硬上限。
///
/// 三态中「未设置/非法」与「显式 0」都投影为 `None`，语义等价（都是不限制）；
/// 这与旧版的「未设置 → 200」相反，不要再改回去。
pub fn max_iterations_opt(db: &Db) -> Option<usize> {
    match get(db, "max_iterations").trim().parse::<usize>() {
        Ok(0) => None,            // 显式 0 → 不限制
        Ok(n) => Some(n),         // 显式 N → 上限 N
        Err(_) => None,           // 未设置 / 非法 → 不限制（默认），不 panic
    }
}

/// 供设置页回显的**原始**取值：不限制（未设置 / 非法）→ `0`，显式 N → N。
///
/// 与 `max_iterations_opt` 的区别仅在于「不限制的呈现」：循环侧需要 `None`，
/// 设置页需要 `0`（输入框显示 0 = 不限制）。两者共用同一份解析，避免口径分叉。
pub fn max_iterations_raw(db: &Db) -> usize {
    max_iterations_opt(db).unwrap_or(0)
}

/// 保存：写 llm_models / llm_active，并同步旧字段（llm_base_url 等）保持兼容。
pub fn save_models(db: &Db, models: &[ModelCfg], active: &str) -> anyhow::Result<()> {
    db.set_setting("llm_models", &serde_json::to_string(models)?)?;
    db.set_setting("llm_active", active)?;
    // 同步旧字段为当前激活模型，保证旧逻辑/展示兼容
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


#[cfg(test)]
mod tests;
