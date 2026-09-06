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
        name: if model.is_empty() { "默认模型".into() } else { model.clone() },
        base_url: base,
        api_key: get(db, "llm_api_key"),
        model,
        context_window: 0,
        max_tokens: 0,
        vision: false,
    }]
}

/// 当前选中的模型；未设置时取第一个。base_url 为空视作未配置（mock 模式）。
pub fn active_model(db: &Db) -> Option<ModelCfg> {
    let models = load_models(db);
    if models.is_empty() {
        return None;
    }
    let active = get(db, "llm_active");
    let pick = models
        .iter()
        .find(|m| m.name == active)
        .or_else(|| models.first())?;
    if pick.base_url.trim().is_empty() {
        return None;
    }
    Some(pick.clone())
}

/// Agent 最大迭代次数默认值（设置项 max_iterations，0/未设置 = 默认）
pub const DEFAULT_MAX_ITERATIONS: usize = 200;

pub fn max_iterations(db: &Db) -> usize {
    get(db, "max_iterations")
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_ITERATIONS)
}

/// 保存：写 llm_models / llm_active，并同步旧字段（llm_base_url 等）保持兼容。
pub fn save_models(db: &Db, models: &[ModelCfg], active: &str) -> anyhow::Result<()> {
    db.set_setting("llm_models", &serde_json::to_string(models)?)?;
    db.set_setting("llm_active", active)?;
    // 同步旧字段为当前激活模型，保证旧逻辑/展示兼容
    if let Some(m) = models.iter().find(|m| m.name == active).or_else(|| models.first()) {
        db.set_setting("llm_base_url", &m.base_url)?;
        db.set_setting("llm_api_key", &m.api_key)?;
        db.set_setting("llm_model", &m.model)?;
    }
    Ok(())
}
