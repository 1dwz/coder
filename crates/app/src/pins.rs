//! 会话置顶（侧栏「置顶」分组）。
//!
//! 存储复用 settings 表：键 `ws_pins` 存 JSON 数组（会话 id 字符串列表），
//! 与书签（`ws_bookmarks`）同一套路，无需新增表/迁移。
//!
//! 语义：置顶是**会话级**的（一次任务会话），不随工作区变化；置顶会话在
//! 侧栏顶部单独成组，同时仍按其工作区归类（前端负责分组展示）。
//! 读取时按传入的「当前有效会话 id 集合」做一次惰性清理：会话被删除后
//! 其残留 id 不会再出现在列表里（写回时机由调用方决定，避免每次 GET 都落库）。

use crate::db::Db;

const PINS_KEY: &str = "ws_pins";

/// 读取置顶会话 id 列表（保持插入顺序，最近的置顶在末尾）。
/// 解析失败/缺省时返回空列表。
pub fn load(db: &Db) -> Vec<String> {
    db.get_setting(PINS_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .unwrap_or_default()
}

/// 写回置顶会话 id 列表。
pub fn save(db: &Db, ids: &[String]) -> anyhow::Result<()> {
    db.set_setting(PINS_KEY, &serde_json::to_string(ids)?)
}

/// 切换某会话的置顶状态，返回切换后的 `(is_pinned, pins)`。
/// 置顶 = 追加到列表末尾；取消 = 从列表中移除。
pub fn toggle(db: &Db, session_id: &str) -> anyhow::Result<(bool, Vec<String>)> {
    let mut ids = load(db);
    let pinned = if let Some(pos) = ids.iter().position(|x| x == session_id) {
        ids.remove(pos);
        false
    } else {
        ids.push(session_id.to_string());
        true
    };
    save(db, &ids)?;
    Ok((pinned, ids))
}

/// 从置顶列表中剔除给定会话（删除会话时调用），保持其余顺序。
pub fn remove(db: &Db, session_id: &str) -> anyhow::Result<()> {
    let mut ids = load(db);
    let before = ids.len();
    ids.retain(|x| x != session_id);
    if ids.len() != before {
        save(db, &ids)?;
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

    #[test]
    fn toggle_and_persist() {
        let (db, dir) = tmp_db("coder-test-pins");
        assert!(load(&db).is_empty());
        let (on, ids) = toggle(&db, "s1").unwrap();
        assert!(on);
        assert_eq!(ids, vec!["s1"]);
        let (on2, ids2) = toggle(&db, "s2").unwrap();
        assert!(on2);
        assert_eq!(ids2, vec!["s1", "s2"]);
        // 重新读取（模拟重启）保持顺序
        assert_eq!(load(&db), vec!["s1", "s2"]);
        // 取消置顶
        let (off, ids3) = toggle(&db, "s1").unwrap();
        assert!(!off);
        assert_eq!(ids3, vec!["s2"]);
        // remove 剔除
        remove(&db, "s2").unwrap();
        assert!(load(&db).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 解析失败（脏数据）时回落空列表，不 panic。
    #[test]
    fn bad_json_falls_back_to_empty() {
        let (db, dir) = tmp_db("coder-test-pins-bad");
        db.set_setting(PINS_KEY, "not-json").unwrap();
        assert!(load(&db).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
