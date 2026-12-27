//! 会话级思考等级覆盖（每个会话可单独指定「这一轮想多用力」）。
//!
//! 存储复用 settings 表：键 `session_thinking` 存 JSON 对象 `{ "<session_id>": "<等级>" }`，
//! 与 `session_models`（`{ "<session_id>": "<模型名>" }`）同一套路，无需新增表/迁移。
//!
//! 语义：思考等级是**会话级**的偏好（文档 §1.1.2：「等级是这一轮想多用力」）。未指定时
//! 回退模型自己的 `thinking_level`，再回退全局默认（解析链唯一实现在
//! `settings::thinking_plan_for`）。空串在 [`set`] 里表示**清除**该会话的覆盖。
//! 会话被删除后其残留键由 [`remove`] 清理（维护轮另有 [`prune_orphans`] 兜底）。

use std::collections::BTreeMap;

use crate::platform::db::Db;

const KEY: &str = "session_thinking";

/// 读取会话级思考等级映射（读库失败上抛；解析失败回落空表）。
/// 与 `session_models::load_checked` 同一条判据：读失败当成空表再去整份写回会抹掉别人。
pub fn load_checked(db: &Db) -> anyhow::Result<BTreeMap<String, String>> {
    crate::config::settings::kv::map_load(db, KEY)
}

fn save(db: &Db, map: &BTreeMap<String, String>) -> anyhow::Result<()> {
    crate::config::settings::kv::map_save(db, KEY, map)
}

/// 读取某会话的思考等级覆盖（未指定返回 None）。
///
/// 读库失败回落 `None` 并留 `warn`：本函数在「解析本轮思考计划」的链路上，
/// 上抛会让整轮任务因一次读故障失败；而读失败等价于「未覆盖」在行为上分不开，
/// 所以必须留痕（与 `session_models::get` 同口径）。
pub fn get(db: &Db, session_id: &str) -> Option<String> {
    crate::config::settings::kv::map_get_or(db, KEY, session_id, "会话级思考等级")
}

/// 为某会话设置思考等级；空串 = 清除覆盖（回退模型级 / 全局默认）。
/// 返回设置后的最终值（None = 已清除）。
///
/// 读失败必须返回 Err：「读全量 → 改一项 → 整份写回」读失败当空表会抹掉其它会话。
pub fn set(db: &Db, session_id: &str, level: &str) -> anyhow::Result<Option<String>> {
    let mut map = load_checked(db)?;
    let level = level.trim();
    let result = if level.is_empty() {
        map.remove(session_id);
        None
    } else {
        map.insert(session_id.to_string(), level.to_string());
        Some(level.to_string())
    };
    save(db, &map)?;
    Ok(result)
}

/// 会话删除时清理其条目（无则 no-op，不写库）。
pub fn remove(db: &Db, session_id: &str) -> anyhow::Result<()> {
    crate::config::settings::kv::map_remove(db, KEY, session_id)
}

/// **兜底回收**：剔掉指向已删会话的条目，返回剔掉的条数（无孤儿时不写库）。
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
