//! 工作区级属性：别名（侧栏显示名）与**目录可用性**。
//!
//! 别名与置顶（[`crate::pins`]）同属工作区级属性：按工作目录 cwd 记录，不随某个会话的存亡变化。
//!
//! 存储复用 settings 表：键 `workspace_aliases` 存 JSON 数组 `[{cwd, name}]`，
//! 与书签（`ws_bookmarks`）、置顶（`workspace_pins`）同一套路，无需新增表/迁移。
//!
//! 语义：别名只影响侧栏展示名，**不改动真实路径**——cwd 仍按原目录参与寻址，
//! 会话/规则/技能等所有按 cwd 的查找都不受影响。空别名视为「取消别名」，回落目录名。
//! （注意：cwd 定的是相对路径基准与命令起始目录，**不是**沙箱，见 `tools/fs` 与文档 §1.5。）

use crate::db::Db;

const ALIASES_KEY: &str = "workspace_aliases";

/// 工作区目录是否仍可用（存在且确实是目录）。
///
/// **唯一实现**，各消费者必须同源：工作区只读回退判定（[`crate::tools::pipeline::Pipeline`]，
/// `agent/mod.rs` 的能力快照与执行前复判）、界面角标（`routes::session_dto` 及其列表路径）
/// 与模式管理端点的 cwd 校验（`routes::agents_admin`）。
/// 它们各写一份 `is_dir()` 的后果是「面板说这个项目能用、任务却报只读」这类互相矛盾的界面——
/// 而三种「不存在」（被删、改名、盘未挂载）在用户眼里本来就是同一件事。
///
/// 空 cwd 也算不可用：它连「相对路径的基准」都不是，任何基于它的判定都没有意义。
pub fn dir_exists(cwd: &str) -> bool {
    let trimmed = cwd.trim();
    !trimmed.is_empty() && std::path::Path::new(trimmed).is_dir()
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Alias {
    pub cwd: String,
    pub name: String,
}

/// 读取工作区别名列表（保持写入顺序）。
pub fn load(db: &Db) -> Vec<Alias> {
    db.get_setting(ALIASES_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Vec<Alias>>(&raw).ok())
        .unwrap_or_default()
}

fn save(db: &Db, list: &[Alias]) -> anyhow::Result<()> {
    db.set_setting(ALIASES_KEY, &serde_json::to_string(list)?)
}

/// 设置/清除某工作区的别名，返回更新后的完整列表。
/// `name` 去空白后为空 → 清除该工作区别名（回落目录名），而不是存一个空名字。
pub fn set_name(db: &Db, cwd: &str, name: &str) -> anyhow::Result<Vec<Alias>> {
    let mut list = load(db);
    let key = crate::paths::normalize_workspace_path(cwd);
    let name = name.trim();
    list.retain(|a| crate::paths::normalize_workspace_path(&a.cwd) != key);
    if !name.is_empty() {
        list.push(Alias {
            cwd: cwd.to_string(),
            name: name.to_string(),
        });
    }
    save(db, &list)?;
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
        crate::test_support::db(name)
    }

    #[test]
    fn set_and_persist() {
        let (db, dir) = tmp_db("coder-test-ws-alias");
        assert!(load(&db).is_empty());
        let list = set_name(&db, r"D:\ws\a", "前端项目").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "前端项目");
        // 重新读取（模拟重启）保持
        let again = load(&db);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].name, "前端项目");
        assert_eq!(again[0].cwd, r"D:\ws\a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 同一工作区的另一种写法（尾斜杠/大小写）应**覆盖**原别名，而不是留下两条。
    #[test]
    fn rename_is_path_normalized() {
        let (db, dir) = tmp_db("coder-test-ws-alias-norm");
        set_name(&db, r"D:\Ws\A", "旧名").unwrap();
        let list = set_name(&db, "d:/ws/a/", "新名").unwrap();
        assert_eq!(list.len(), 1, "同一工作区不得留下两条别名: {list:?}");
        assert_eq!(list[0].name, "新名");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 空/空白名字 = 清除别名（回落目录名），不会写入空名字条目。
    #[test]
    fn empty_name_clears_alias() {
        let (db, dir) = tmp_db("coder-test-ws-alias-clear");
        set_name(&db, r"D:\ws\a", "临时").unwrap();
        let list = set_name(&db, r"D:\ws\a", "   ").unwrap();
        assert!(list.is_empty(), "空白名字应清除别名: {list:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 解析失败（脏数据）时回落空列表，不 panic。
    #[test]
    fn bad_json_falls_back_to_empty() {
        let (db, dir) = tmp_db("coder-test-ws-alias-bad");
        db.set_setting(ALIASES_KEY, "not-json").unwrap();
        assert!(load(&db).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
