//! 工作区级属性：别名（侧栏显示名）与**目录可用性**。
//!
//! 别名与置顶（[`crate::workspace::pins`]）同属工作区级属性：按工作目录 cwd 记录，不随某个会话的存亡变化。
//!
//! 存储复用 settings 表：键 `workspace_aliases` 存 JSON 数组 `[{cwd, name}]`，
//! 与书签（`ws_bookmarks`）、置顶（`workspace_pins`）同一套路，无需新增表/迁移。
//!
//! 语义：别名只影响侧栏展示名，**不改动真实路径**——cwd 仍按原目录参与寻址，
//! 会话/规则/技能等所有按 cwd 的查找都不受影响。空别名视为「取消别名」，回落目录名。
//! （注意：cwd 定的是相对路径基准与命令起始目录，**不是**沙箱，见 `tools/fs` 与文档 §1.5。）

use crate::platform::db::Db;

const ALIASES_KEY: &str = "workspace_aliases";

/// 工作区目录是否仍可用（存在且确实是目录）。
///
/// **唯一实现**，各消费者必须同源：工作区只读回退判定（[`crate::tools::pipeline::Pipeline`]，
/// `agent/mod.rs` 的能力快照与执行前复判）与界面角标（`routes::session_dto` 及其列表路径）。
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
///
/// 返回 `Result`：读库失败必须上抛而不当空列表——[`set_name`] 会在它上面「读—改—写回整份」，
/// 压成空值会让一次瞬时读失败把全部别名覆盖成只剩当前这一条。见 [`crate::config::settings::kv`]。
pub fn load(db: &Db) -> anyhow::Result<Vec<Alias>> {
    crate::config::settings::kv::kv_load(db, ALIASES_KEY)
}

fn save(db: &Db, list: &[Alias]) -> anyhow::Result<()> {
    db.set_setting(ALIASES_KEY, &serde_json::to_string(list)?)
}

/// 设置/清除某工作区的别名，返回更新后的完整列表。
/// `name` 去空白后为空 → 清除该工作区别名（回落目录名），而不是存一个空名字。
pub fn set_name(db: &Db, cwd: &str, name: &str) -> anyhow::Result<Vec<Alias>> {
    let mut list = load(db)?;
    let key = crate::platform::paths::normalize_workspace_path(cwd);
    let name = name.trim();
    list.retain(|a| crate::platform::paths::normalize_workspace_path(&a.cwd) != key);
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
mod tests;
