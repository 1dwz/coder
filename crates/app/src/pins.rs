//! 工作区置顶（侧栏「置顶」分组）。
//!
//! 存储复用 settings 表：键 `workspace_pins` 存 JSON 数组（工作区绝对路径 cwd 列表），
//! 与书签（`ws_bookmarks`）同一套路，无需新增表/迁移。
//!
//! 语义：置顶是**工作区级**的（按工作目录 cwd），不随某个会话的存亡变化。
//! 置顶的工作区即使**没有任何会话**也常驻侧栏「置顶」分组，便于随时从其右侧 +
//! 直接开启新会话；取消置顶后方才随之消失。
//!
//! 键名从早期的会话级 `ws_pins`（存会话 id）改为 `workspace_pins`（存 cwd）：
//! 旧键里是会话 id 字符串，若沿用同键会把这些 id 误读成工作区路径，凭空造出
//! 一批指向不存在路径的「置顶工作区」。单用户场景不做兼容迁移，直接换键即可。

use crate::db::Db;

const PINS_KEY: &str = "workspace_pins";

/// 读取置顶工作区路径列表（保持插入顺序，最近的置顶在末尾）。
/// 解析失败/缺省时返回空列表。
pub fn load(db: &Db) -> Vec<String> {
    db.get_setting(PINS_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .unwrap_or_default()
}

/// 写回置顶工作区路径列表。
pub fn save(db: &Db, cwds: &[String]) -> anyhow::Result<()> {
    db.set_setting(PINS_KEY, &serde_json::to_string(cwds)?)
}

/// 切换某工作区的置顶状态，返回切换后的 `(is_pinned, pins)`。
/// 置顶 = 追加到列表末尾；取消 = 从列表中移除（路径比较忽略大小写与尾斜杠差异）。
pub fn toggle(db: &Db, cwd: &str) -> anyhow::Result<(bool, Vec<String>)> {
    let mut cwds = load(db);
    let key = normalize(cwd);
    let pinned = if let Some(pos) = cwds.iter().position(|x| normalize(x) == key) {
        cwds.remove(pos);
        false
    } else {
        cwds.push(cwd.to_string());
        true
    };
    save(db, &cwds)?;
    Ok((pinned, cwds))
}

/// 路径归一：去掉尾部斜杠、统一小写。Windows 下 `D:\a` 与 `d:\a/` 视为同一处。
fn normalize(p: &str) -> String {
    p.replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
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
        let (on, ids) = toggle(&db, r"D:\ws\a").unwrap();
        assert!(on);
        assert_eq!(ids, vec![r"D:\ws\a"]);
        let (on2, ids2) = toggle(&db, r"D:\ws\b").unwrap();
        assert!(on2);
        assert_eq!(ids2, vec![r"D:\ws\a", r"D:\ws\b"]);
        // 重新读取（模拟重启）保持顺序
        assert_eq!(load(&db), vec![r"D:\ws\a", r"D:\ws\b"]);
        // 取消置顶
        let (off, ids3) = toggle(&db, r"D:\ws\a").unwrap();
        assert!(!off);
        assert_eq!(ids3, vec![r"D:\ws\b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 尾斜杠与大小写差异视为同一工作区：不会重复置顶，也能正确取消。
    #[test]
    fn toggle_is_path_normalized() {
        let (db, dir) = tmp_db("coder-test-pins-norm");
        let (on, _) = toggle(&db, r"D:\Ws\A").unwrap();
        assert!(on);
        // 同一个工作区的另一种写法：应判为「已置顶」并取消，而不是再置顶一遍
        let (off, ids) = toggle(&db, "d:/ws/a/").unwrap();
        assert!(!off, "尾斜杠/大小写不同应视为同一工作区");
        assert!(ids.is_empty());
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
