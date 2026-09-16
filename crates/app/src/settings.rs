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

/// Agent 最大迭代次数默认值（设置项 max_iterations，未设置/非法 = 默认 200）
pub const DEFAULT_MAX_ITERATIONS: usize = 200;

/// 解析「最大迭代次数」设置。
///
/// 语义（三态，与设置页文案一致）：
/// - **未设置**（settings 无该键）→ `DEFAULT_MAX_ITERATIONS`（200）
/// - **0** → `None`，表示**不限制**（由用户按「无限迭代」显式选择）
/// - **N > 0** → `Some(N)`
///
/// 注意「未设置」与「显式填 0」是**两种不同语义**：前者回落默认 200，
/// 后者是用户主动要求的无限循环。旧实现把两者都当默认值，导致「填 0 想无限」
/// 被静默降级为 200 轮上限（用户只能看到任务莫名终止）。
///
/// 非法值（负号、超大数溢出、非数字）一律回落默认值，绝不 panic。
pub fn max_iterations_opt(db: &Db) -> Option<usize> {
    let raw = get(db, "max_iterations");
    let raw = raw.trim();
    if raw.is_empty() {
        return Some(DEFAULT_MAX_ITERATIONS); // 未设置 → 默认上限
    }
    match raw.parse::<usize>() {
        Ok(0) => None,                       // 显式 0 → 不限制
        Ok(n) => Some(n),                    // 显式 N → 上限 N
        Err(_) => Some(DEFAULT_MAX_ITERATIONS), // 非法 → 回落默认，不 panic
    }
}

/// 供设置页回显的**原始**取值：未设置 / 非法 → `DEFAULT_MAX_ITERATIONS`，
/// 显式 0 → 0（前端据此显示「不限制」），显式 N → N。
///
/// 与 `max_iterations_opt` 的区别仅在于「0 的呈现」：循环侧需要 `None`（无上限），
/// 设置页需要 `0`（用户填的就是 0）。两者共用同一份解析，避免口径分叉。
pub fn max_iterations_raw(db: &Db) -> usize {
    let raw = get(db, "max_iterations");
    match raw.trim().parse::<usize>() {
        Ok(n) => n,
        Err(_) => DEFAULT_MAX_ITERATIONS,
    }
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
mod tests {
    use super::*;

    fn model(name: &str, base: &str) -> ModelCfg {
        ModelCfg {
            name: name.into(),
            base_url: base.into(),
            api_key: String::new(),
            model: format!("{name}-id"),
            context_window: 0,
            max_tokens: 0,
            vision: false,
        }
    }

    fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        (Db::open(&dir).unwrap(), dir)
    }

    /// 会话级模型解析优先级：会话指定优先于全局；未指定回退全局；
    /// 会话指定的模型**已失效**（被删/改名）时回退全局而非返回 None。
    #[test]
    fn 会话级模型解析_优先级与失效回落() {
        let (db, dir) = tmp_db("coder-test-active-model-session");
        let models = vec![model("A", "http://a"), model("B", "http://b")];
        save_models(&db, &models, "A").unwrap();
        // 未指定会话 → 全局 A
        assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "A");
        assert_eq!(active_model(&db).unwrap().name, "A");
        // 会话 s1 指定 B → 会话级优先
        crate::session_models::set(&db, "s1", "B").unwrap();
        assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "B");
        // 另一会话 s2 不受影响（隔离）
        assert_eq!(active_model_for_session(&db, Some("s2")).unwrap().name, "A");
        // 全局仍为 A
        assert_eq!(active_model(&db).unwrap().name, "A");
        // 会话指定了不存在的模型名 → 回退全局（不返回 None）
        crate::session_models::set(&db, "s1", "不存在的模型").unwrap();
        assert_eq!(active_model_for_session(&db, Some("s1")).unwrap().name, "A");
        // 会话指定到一个 base_url 为空的模型 → 视作未配置（None），与全局同口径
        let models = vec![model("A", "http://a"), model("C", "")];
        save_models(&db, &models, "A").unwrap();
        crate::session_models::set(&db, "s1", "C").unwrap();
        assert!(
            active_model_for_session(&db, Some("s1")).is_none(),
            "base_url 为空的会话模型应视作未配置"
        );
        // None 会话 = 纯全局
        assert_eq!(active_model_for_session(&db, None).unwrap().name, "A");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 三态语义：未设置 → 默认 200；显式 0 → 不限制（None）；N → Some(N)。
    /// 这是「填 0 想无限」曾经的失效点：旧实现把 0 与未设置都当默认值。
    #[test]
    fn 最大迭代次数三态语义() {
        let (db, dir) = tmp_db("coder-test-max-iter");
        // 未设置 → 默认上限（有限）
        assert_eq!(max_iterations_opt(&db), Some(DEFAULT_MAX_ITERATIONS));
        assert_eq!(max_iterations_raw(&db), DEFAULT_MAX_ITERATIONS);
        // 显式 0 → 不限制
        db.set_setting("max_iterations", "0").unwrap();
        assert_eq!(max_iterations_opt(&db), None, "0 必须表示不限制");
        assert_eq!(max_iterations_raw(&db), 0, "设置页必须回显原始 0");
        // 显式 N → 上限 N（真实生效，不再是默认 200）
        db.set_setting("max_iterations", "5000").unwrap();
        assert_eq!(max_iterations_opt(&db), Some(5000));
        assert_eq!(max_iterations_raw(&db), 5000);
        // 非法值 → 回落默认，不 panic
        for bad in ["", "  ", "-1", "abc", "1e999", "999999999999999999999999"] {
            db.set_setting("max_iterations", bad).unwrap();
            assert_eq!(
                max_iterations_opt(&db),
                Some(DEFAULT_MAX_ITERATIONS),
                "非法值 {bad:?} 应回落默认"
            );
            assert_eq!(max_iterations_raw(&db), DEFAULT_MAX_ITERATIONS);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
