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

use crate::platform::db::Db;

const PINS_KEY: &str = "workspace_pins";

/// 读取置顶工作区路径列表（保持插入顺序，最近的置顶在末尾）。
///
/// # 为什么返回 `Result` 而不是直接回落空列表
///
/// 空列表与「读库失败」在调用方眼里必须分开：`toggle` 会在这个结果上做
/// 「读—改—写」回写，若把读失败压成空列表，用户点一次置顶就会（a）看到**其它**工作区
/// 的置顶全部消失（因为写回的是只含一个新条目的列表），且（b）库里其余置顶被真实
/// 删掉——一次瞬时读失败变成永久数据丢失，且没有任何报错。
///
/// 解析失败（脏 JSON）仍回落空列表：那是「这份值不可用」，与「读不到」不同——
/// 它已经是一个坏值，再写回覆盖它是恢复而不是丢失。区分由调用方决定（见
/// [`crate::config::settings::kv_load`] 的统一口径）。
pub fn load(db: &Db) -> anyhow::Result<Vec<String>> {
    crate::config::settings::kv::kv_load(db, PINS_KEY)
}

/// 写回置顶工作区路径列表。
pub fn save(db: &Db, cwds: &[String]) -> anyhow::Result<()> {
    db.set_setting(PINS_KEY, &serde_json::to_string(cwds)?)
}

/// 切换某工作区的置顶状态，返回切换后的 `(is_pinned, pins)`。
/// 置顶 = 追加到列表末尾；取消 = 从列表中移除（路径比较忽略大小写与尾斜杠差异）。
pub fn toggle(db: &Db, cwd: &str) -> anyhow::Result<(bool, Vec<String>)> {
    let mut cwds = load(db)?;
    let key = crate::platform::paths::normalize_workspace_path(cwd);
    let pinned = if let Some(pos) = cwds
        .iter()
        .position(|x| crate::platform::paths::normalize_workspace_path(x) == key)
    {
        cwds.remove(pos);
        false
    } else {
        cwds.push(cwd.to_string());
        true
    };
    save(db, &cwds)?;
    Ok((pinned, cwds))
}

// 下面这四条的护栏价值全靠「被编译」：`workspace/pins/tests.rs` 从 2026-12 的重组里
// 落了单 —— 文件在、断言在，但本模块从未 `mod tests;`，于是 `cargo test` 永远看不见它
// （其中一条是「读库失败不得抹掉已有置顶」的静默数据丢失护栏）。
//
// 放在文件末尾：`leaf-scc.cjs` 按第一个 `#[cfg(test)]` 截断后数依赖边，提前放会让
// `use crate::platform::db::Db` / `platform::paths` 这两条边对环检测隐身。
#[cfg(test)]
mod tests;
