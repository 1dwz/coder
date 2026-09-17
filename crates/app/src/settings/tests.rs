//! `settings` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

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
    crate::test_support::db(name)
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

/// 三态语义（**默认不限制**）：不限制（未设置 / 非法 / 显式 0）→ `None`；N → `Some(N)`。
/// 旧实现把「未设置」当 200 轮上限，导致对话被一个隐藏常量截断。
#[test]
fn 最大迭代次数默认不限制() {
    let (db, dir) = tmp_db("coder-test-max-iter");
    // 未设置 → 不限制
    assert_eq!(max_iterations_opt(&db), None, "未设置必须表示不限制");
    assert_eq!(max_iterations_raw(&db), 0, "设置页回显 0 表示不限制");
    // 显式 0 → 不限制
    db.set_setting("max_iterations", "0").unwrap();
    assert_eq!(max_iterations_opt(&db), None, "0 必须表示不限制");
    assert_eq!(max_iterations_raw(&db), 0, "设置页必须回显原始 0");
    // 显式 N → 上限 N（用户仍可主动设一个硬上限）
    db.set_setting("max_iterations", "5000").unwrap();
    assert_eq!(max_iterations_opt(&db), Some(5000));
    assert_eq!(max_iterations_raw(&db), 5000);
    // 非法值 → 同样不限制，不 panic
    for bad in ["", "  ", "-1", "abc", "1e999", "999999999999999999999999"] {
        db.set_setting("max_iterations", bad).unwrap();
        assert_eq!(max_iterations_opt(&db), None, "非法值 {bad:?} 应回落不限制");
        assert_eq!(max_iterations_raw(&db), 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
