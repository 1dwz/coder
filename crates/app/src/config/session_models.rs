//! 会话级模型选择（每个任务会话可独立指定使用的模型）。
//!
//! 存储复用 settings 表：键 `session_models` 存 JSON 对象 `{ "<session_id>": "<模型名>" }`，
//! 与置顶（`workspace_pins`）、工作区别名（`workspace_aliases`）同一套路，无需新增表/迁移。
//!
//! 语义：模型选择是**会话级**的——两个会话可以同时用不同模型；会话未显式指定时
//! 回退全局 `llm_active`（见 [`crate::config::settings::active_model_for_session`]）。
//! 会话被删除后其残留键由 [`remove`] 清理。

use std::collections::BTreeMap;

use crate::platform::db::Db;

const KEY: &str = "session_models";

/// 读取会话级模型映射的**唯一入口**：读库失败如实上抛，只有解析失败才回落空表。
///
/// 旧实现里还有一个会连读库失败都回落空表的 `load()`，已于 2026-12 删除：它的每个
/// 调用点都落在「读全量 → 改 → 写回整份」或「判定该用哪个模型」上，而那两种处境下
/// 把读失败当成空表，结果就是整份映射被覆盖、或本轮静默换模型。
///
/// # 为什么必须有它（这是数据丢失级的缺陷）
///
/// [`set`] / [`remove`] 都是「读全量 → 改一项 → 整份写回」。若它们读库失败时
/// 静默返回空表，那么一次 `set(s1, A)` 就会把**整份映射覆盖成只剩 s1** —— 其它会话的
/// 模型指定全部消失，且没有任何报错。用户看到的是「我明明设过，怎么变回默认了」。
///
/// 列表路由同理：读失败时把每个会话都报成「未指定模型」，用户会以为自己的设置丢了。
/// 这些路径都要用本函数，把故障如实变成 500，而不是一次静默的「重置」。
/// 全部绑定（读库失败上抛；解析失败回落空表）。唯一实现在 `settings::kv::map_load`。
pub fn load_checked(db: &Db) -> anyhow::Result<BTreeMap<String, String>> {
    crate::config::settings::kv::map_load(db, KEY)
}

fn save(db: &Db, map: &BTreeMap<String, String>) -> anyhow::Result<()> {
    crate::config::settings::kv::map_save(db, KEY, map)
}

/// 读取某会话显式指定的模型名（未指定返回 None）。
///
/// **「读库失败」与「没设过」必须能分开**：所以走 [`load_checked`]，读库失败时
/// 记一条 `warn` 再回落 `None`。
///
/// 为什么不上抛：本函数在「解析用途 → 模型」的链路上（`settings::active_model_for_session`），
/// 上抛会让整轮任务因为一次读故障直接失败。
/// 为什么必须留痕：读失败回落 `None` 与「用户没设过」在行为上**完全一样**——本轮会
/// 静默改用全局默认模型，而用户以为自己还在用会话指定的那个。旧实现直接调 `load`
/// （连读库失败都回落成空表），现场因此只剩「模型怎么自己换了」的猜测。
pub fn get(db: &Db, session_id: &str) -> Option<String> {
    crate::config::settings::kv::map_get_or(db, KEY, session_id, "会话级模型指定")
}

/// 为某会话设置模型名；`model` 为空则清除该会话的显式指定（回退全局）。
/// 返回设置后的最终值（None = 已清除）。
///
/// 读失败时**必须**返回 Err：这是「读全量 → 改一项 → 整份写回」，读失败当成空表就会
/// 把其它会话的指定全部抹掉（见 [`load_checked`] 的文档）。
pub fn set(db: &Db, session_id: &str, model: &str) -> anyhow::Result<Option<String>> {
    let mut map = load_checked(db)?;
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
///
/// 与 [`set`] 同一条理由：读失败时若拿空表去写，会把整份映射清空。
pub fn remove(db: &Db, session_id: &str) -> anyhow::Result<()> {
    crate::config::settings::kv::map_remove(db, KEY, session_id)
}

/// **兜底回收**：剔掉指向已删会话的模型选择，返回剔掉的条数。
///
/// 与 [`crate::prompt::session_roles::prune_orphans`] 同一理由与同一形态：删除责任在调用方，
/// 而删除路径不止一条，漏一处就是一批永不回收的条目（实测在 `session_presets`
/// 那一张上真的漏了）。
///
/// **无孤儿时不写库**：减少与 [`set`] 的整份写回相互覆盖的窗口。
pub fn prune_orphans(db: &Db, alive: &std::collections::BTreeSet<String>) -> anyhow::Result<usize> {
    let map = load_checked(db)?;
    let orphans: Vec<String> = map
        .keys()
        .filter(|k| !alive.contains(*k))
        .cloned()
        .collect();
    if orphans.is_empty() {
        return Ok(0);
    }
    let mut kept = map;
    for k in &orphans {
        kept.remove(k);
    }
    save(db, &kept)?;
    Ok(orphans.len())
}

#[cfg(test)]
mod tests;
