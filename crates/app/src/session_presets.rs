//! 会话级角色绑定（每个会话绑定一个角色预设，**一旦开始就不许换**）。
//!
//! 存储与 [`crate::session_models`] 同一套路：settings 表里一个键存 JSON 对象
//! `{ "<session_id>": "<preset_id>" }`，无需新增表、无需升 `SCHEMA_VERSION`
//! （升版本会整库重建，历史会话全丢——那条红线见 `db/schema.rs`）。
//!
//! # 为什么角色要会话级，而全局那个键降格成「新会话的默认值」
//!
//! 全局单选表达不了「A 会话用默认、B 会话用富江破甲」——两个会话并行时它们会互相把
//! 对方切掉。会话级绑定让两者各自独立；全局键只决定**下一个新会话**从哪个角色起步。
//!
//! # 为什么「开始了就锁」
//!
//! system 是请求的第一个 token，而历史里那些轮次是在**另一个身份**下生成的。中途换掉，
//! 新角色会继承一段「不是我说的」对话，且没有任何东西告诉它这件事发生过——
//! 比「必须新建会话」昂贵得多。
//!
//! 判据是**库里有没有 user 消息**（[`is_locked`]），不是内存标志：重启、F5、
//! 看门狗替换进程之后必须给出同一个答案。
//!
//! 空预定义（`None` = 内置默认）也是合法绑定值，因此本模块区分两层：
//! - 「**没有绑定行**」（`get` 返回 `None`）= 还没快照过，读的时候回落到全局；
//! - 「**绑定到内置默认**」（`get_bound` 返回 `Some(None)`）= 明确绑定到 `default`。
//!
//! 两者混同会让「我明明选了默认」在下次读时变回全局值。

use std::collections::BTreeMap;

use crate::db::Db;

const KEY: &str = "session_presets";

/// 全部会话的绑定（**值可空**：空串在存储里表示「绑定到内置默认」）。
///
/// 与 `session_models` 一样分成两个入口：本函数读库失败时回落空表（仅供只读展示），
/// 一切「读全量 → 改一项 → 整份写回」的路径**必须**用 [`load_checked`]，
/// 否则一次读失败就会把别的会话的绑定整份抹掉。
pub fn load(db: &Db) -> BTreeMap<String, String> {
    load_checked(db).unwrap_or_default()
}

/// 同 [`load`]，但把读库失败如实上抛。
/// 全部绑定（读库失败上抛；解析失败回落空表）。唯一实现在 `settings::kv::map_load`。
pub fn load_checked(db: &Db) -> anyhow::Result<BTreeMap<String, String>> {
    crate::settings::kv::map_load(db, KEY)
}

fn save(db: &Db, map: &BTreeMap<String, String>) -> anyhow::Result<()> {
    crate::settings::kv::map_save(db, KEY, map)
}

/// 该会话的绑定原始值（`None` = 尚无绑定行；`Some("")` = 绑定到内置默认）。
fn bound_raw(db: &Db, session_id: &str) -> Option<String> {
    load(db).remove(session_id)
}

/// 该会话绑定到哪个预设（用于给用户看的文案：`None` = 内置默认）。
///
/// 与 [`effective`] 的区别：本函数**不校验存在性**，只回答「当初绑的是谁」——
/// 目录被删后两者不同，而 409 文案要说的是用户当初选的那个名字。
pub fn get(db: &Db, session_id: &str) -> Option<String> {
    bound_raw(db, session_id).and_then(|v| {
        let v = v.trim().to_string();
        (!v.is_empty()).then_some(v)
    })
}

/// 该会话**实际生效**的预设 id（`None` = 内置默认）。
///
/// 三种情形必须分开（混同会让「我明明选了默认」在下次读时变回全局值）：
/// - **没有绑定行** → 跟全局走（绑定写失败、老会话还没快照过的情形）；
/// - **绑定到空串** → 明确选了内置默认，**不跟全局**；
/// - **绑定到某个 id** → 用它（目录被删时由 `models::existing_or_default` 回落）。
pub fn effective(db: &Db, session_id: &str) -> Option<String> {
    match bound_raw(db, session_id) {
        None => crate::models::existing_or_default(db, None),
        Some(v) if v.trim().is_empty() => None,
        Some(v) => crate::models::existing_or_default(db, Some(v.as_str())),
    }
}

/// 该会话是否有**明确的**绑定行（用于区分「跟随默认」与「明确选了默认」的展示）。
pub fn is_bound(db: &Db, session_id: &str) -> bool {
    bound_raw(db, session_id).is_some()
}

/// 该会话是否已锁定：库里已有 user 消息即锁定。
///
/// **读库失败必须上抛**：编一个 `false` 会让界面把锁住的会话显示成「可以切」，
/// 用户点了才吃到 409；编 `true` 则会让所有会话都切不动。
pub fn is_locked(db: &Db, session_id: &str) -> anyhow::Result<bool> {
    Ok(db.count_messages_by_role(session_id, "user")? > 0)
}

/// 写入该会话的绑定；`preset` 为 `None`/空 → 绑定到内置默认（存空串，不删键）。
pub fn set(db: &Db, session_id: &str, preset: Option<&str>) -> anyhow::Result<()> {
    let mut map = load_checked(db)?;
    map.insert(
        session_id.to_string(),
        preset.unwrap_or("").trim().to_string(),
    );
    save(db, &map)
}

/// 会话删除时清理其条目（无则 no-op，不写库）。
pub fn remove(db: &Db, session_id: &str) -> anyhow::Result<()> {
    let mut map = load_checked(db)?;
    if map.remove(session_id).is_some() {
        save(db, &map)?;
    }
    Ok(())
}

/// 首条 user 消息落库时把**当前全局默认**快照进该会话（幂等：已有绑定行就不动）。
///
/// 调用点在 [`crate::agent`] 的 user 消息插入成功之后、`build_system_prompt` 之前——
/// 这样本轮 system 就已经用上快照值，不会出现「第一轮用 A、第二轮变 B」的跳变。
///
/// 失败只告警：绑定缺失时 [`effective`] 会回落到全局值，行为等价于旧实现。
pub fn bind_on_first_message(db: &Db, session_id: &str) {
    if is_bound(db, session_id) {
        return;
    }
    let global = crate::models::stored(db);
    if let Err(e) = set(db, session_id, global.as_deref()) {
        tracing::warn!(session = %session_id, "快照会话角色失败: {e:#}");
    }
}

#[cfg(test)]
mod tests;
