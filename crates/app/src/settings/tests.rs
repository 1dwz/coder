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

#[test]
fn 保存斜杠模型名并清理首尾空白() {
    let (db, dir) = tmp_db("coder-test-model-name-slash");
    let models = vec![model(" sensenova/deepseek-flash ", "http://example.test")];

    save_models(&db, &models, " sensenova/deepseek-flash ").unwrap();

    let saved = load_models(&db);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name, "sensenova/deepseek-flash");
    assert_eq!(get(&db, "llm_active"), "sensenova/deepseek-flash");
    assert_eq!(active_model(&db).unwrap().name, "sensenova/deepseek-flash");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧的「最大迭代次数」（`max_iterations`）设置已**彻底移除**：
/// 一次对话的调用次数不再设任何上限，也不再提供/读取该设置项。
/// 库里即使残留旧键也会被忽略（没有任何读取入口）。
#[test]
fn 迭代次数设置已彻底移除() {
    let (db, dir) = tmp_db("coder-test-max-iter");
    // 残留旧键不得影响任何设置读取（本测试编译通过本身即证明 API 已删）
    db.set_setting("max_iterations", "5").unwrap();
    assert!(load_models(&db).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
