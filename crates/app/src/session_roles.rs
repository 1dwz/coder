//! 会话级角色绑定：每个会话记住自己用哪个角色，**发出第一条消息后锁定**。
//!
//! 存储与 [`crate::session_models`] 同一套路：settings 表里一个键存 JSON 对象
//! `{ "<session_id>": "<agent_id>" }`，无需建表、无需升 `SCHEMA_VERSION`。
//!
//! # 三种状态必须分开
//!
//! - **没有绑定行** → 跟随全局默认（`agent_role`）——绑定的写入失败、或老会话还没钉住过。
//! - **绑定到空串** → 明确使用内置默认，**不**跟随后来的全局变化。
//! - **绑定到某个 id** → 用它；文件被删后回落到全局默认（判据与 [`crate::roles::selected_id`] 同款）。
//!
//! 混同前两者会让「我明明选了默认」在下次读时变回全局值。
//!
//! # 为什么锁定
//!
//! system 是请求的第一个 token，历史里那些轮次是在另一个身份下生成的。中途换掉，新角色会
//! 继承一段「不是我说的」对话，而没有任何东西告诉它这件事发生过。所以「开了口」之后只允许
//! 新建会话换角色。锁定的判据是**库里有没有 user 消息**，不是内存标志：重启、F5、看门狗
//! 替换进程之后必须给出同一个答案。

use std::collections::BTreeMap;

use crate::db::Db;

/// 该会话的**实际生效**角色 id（永不为空：最终回落到内置默认）。
pub fn effective(db: &Db, session_id: &str) -> String {
    match bound(db, session_id) {
        None => crate::roles::selected_id(db),
        Some(v) if v.trim().is_empty() => crate::roles::DEFAULT_ID.to_string(),
        Some(v) => {
            let v = v.trim();
            if crate::roles::exists(v) {
                v.to_string()
            } else {
                tracing::warn!(session = %session_id, bound = %v, "会话绑定的角色已不存在，回落到全局默认");
                crate::roles::selected_id(db)
            }
        }
    }
}

/// 该会话是否已锁定：库里已有 user 消息即锁定。
///
/// **读库失败必须上抛**：编一个 `false` 会让界面把锁住的会话显示成「可以切」，用户点了才吃到
/// 409；编 `true` 则会让所有会话都切不动。
pub fn is_locked(db: &Db, session_id: &str) -> anyhow::Result<bool> {
    Ok(db.count_messages_by_role(session_id, "user")? > 0)
}

/// 绑定并**立刻钉住**（新建会话时调用）：会话一建出来身份就固定，之后改全局默认不影响它。
pub fn bind_new_session(db: &Db, session_id: &str) -> anyhow::Result<()> {
    set(db, session_id, Some(&crate::roles::selected_id(db)))
}

/// 写入绑定；`id` 为 `None`/空 → 绑定到内置默认（存空串，不删键）。
pub fn set(db: &Db, session_id: &str, id: Option<&str>) -> anyhow::Result<()> {
    let mut map = load_checked(db)?;
    map.insert(session_id.to_string(), id.unwrap_or("").trim().to_string());
    crate::settings::kv::map_save(db, crate::roles::BINDINGS_KEY, &map)
}

/// 会话删除时清理它的条目（无则 no-op）。
pub fn remove(db: &Db, session_id: &str) -> anyhow::Result<()> {
    crate::settings::kv::map_remove(db, crate::roles::BINDINGS_KEY, session_id)
}

fn bound(db: &Db, session_id: &str) -> Option<String> {
    load_checked(db).ok()?.remove(session_id)
}

/// 全部绑定：读库失败上抛；解析失败回落空表（那是坏值，覆盖它就是恢复）。
///
/// 一切「读全量 → 改一项 → 整份写回」的路径都必须走这里——用回落空表的读法会在一次
/// 瞬时读失败后把别的会话的绑定整份抹掉。
fn load_checked(db: &Db) -> anyhow::Result<BTreeMap<String, String>> {
    crate::settings::kv::map_load(db, crate::roles::BINDINGS_KEY)
}

#[cfg(test)]
mod tests;
