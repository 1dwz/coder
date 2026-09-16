//! 会话级模型选择（每个任务会话可独立指定使用的模型）。
//!
//! 存储复用 settings 表：键 `session_models` 存 JSON 对象 `{ "<session_id>": "<模型名>" }`，
//! 与置顶（`workspace_pins`）、工作区别名（`workspace_aliases`）同一套路，无需新增表/迁移。
//!
//! 语义：模型选择是**会话级**的——两个会话可以同时用不同模型；会话未显式指定时
//! 回退全局 `llm_active`（见 [`crate::settings::active_model_for_session`]）。
//! 会话被删除后其残留键由 [`remove`] 清理。

use std::collections::BTreeMap;

use crate::db::Db;

const KEY: &str = "session_models";

/// 读取全部会话→模型的映射；解析失败/缺省时返回空表。
pub fn load(db: &Db) -> BTreeMap<String, String> {
    db.get_setting(KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
        .unwrap_or_default()
}

fn save(db: &Db, map: &BTreeMap<String, String>) -> anyhow::Result<()> {
    db.set_setting(KEY, &serde_json::to_string(map)?)
}

/// 读取某会话显式指定的模型名（未指定返回 None）。
pub fn get(db: &Db, session_id: &str) -> Option<String> {
    load(db).remove(session_id)
}

/// 为某会话设置模型名；`model` 为空则清除该会话的显式指定（回退全局）。
/// 返回设置后的最终值（None = 已清除）。
pub fn set(db: &Db, session_id: &str, model: &str) -> anyhow::Result<Option<String>> {
    let mut map = load(db);
    let model = model.trim();
    let result = if model.is_empty() {
        map.remove(session_id);
        None
    } else {
        map.insert(session_id.to_string(), model.to_string());
        Some(model.to_string())
    };
    save(db, &map)?;
    Ok(result)
}

/// 会话删除时清理其条目（无则 no-op，不写库）。
pub fn remove(db: &Db, session_id: &str) -> anyhow::Result<()> {
    let mut map = load(db);
    if map.remove(session_id).is_some() {
        save(db, &map)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        (Db::open(&dir).unwrap(), dir)
    }

    /// 会话级隔离：两个会话各自记录模型，互不影响；重读（模拟重启）保持一致。
    #[test]
    fn 会话级模型互相隔离并持久化() {
        let (db, dir) = tmp_db("coder-test-session-models");
        assert!(load(&db).is_empty());
        assert_eq!(set(&db, "s1", "模型A").unwrap(), Some("模型A".to_string()));
        assert_eq!(set(&db, "s2", "模型B").unwrap(), Some("模型B".to_string()));
        // 重读模拟重启
        assert_eq!(get(&db, "s1").as_deref(), Some("模型A"));
        assert_eq!(get(&db, "s2").as_deref(), Some("模型B"));
        // 未指定的会话 → None（回退全局）
        assert_eq!(get(&db, "s3"), None);
        // 覆盖同会话
        set(&db, "s1", "模型C").unwrap();
        assert_eq!(get(&db, "s1").as_deref(), Some("模型C"));
        assert_eq!(get(&db, "s2").as_deref(), Some("模型B"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 空模型名 = 清除该会话的显式指定（回退全局）；remove 清理已删除会话。
    #[test]
    fn 空值清除与remove清理() {
        let (db, dir) = tmp_db("coder-test-session-models-clear");
        set(&db, "s1", "模型A").unwrap();
        assert_eq!(set(&db, "s1", "  ").unwrap(), None);
        assert_eq!(get(&db, "s1"), None);
        // remove 清掉残留
        set(&db, "s1", "模型A").unwrap();
        remove(&db, "s1").unwrap();
        assert_eq!(get(&db, "s1"), None);
        // 再次 remove 幂等
        remove(&db, "s1").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 脏数据（非 JSON）回落空表，不 panic。
    #[test]
    fn 脏数据回落空表() {
        let (db, dir) = tmp_db("coder-test-session-models-bad");
        db.set_setting(KEY, "not-json").unwrap();
        assert!(load(&db).is_empty());
        assert_eq!(get(&db, "s1"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
