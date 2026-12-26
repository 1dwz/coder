//! 会话级角色绑定：每个会话记住自己用哪个角色，**发出第一条消息后锁定**。
//!
//! 存储与 [`crate::config::session_models`] 同一套路：settings 表里一个键存 JSON 对象
//! `{ "<session_id>": "<agent_id>" }`，无需建表、无需升 `SCHEMA_VERSION`。
//!
//! # 三种状态必须分开
//!
//! - **没有绑定行** → 跟随全局默认（`agent_role`）——绑定的写入失败、或老会话还没钉住过。
//! - **绑定到空串** → 明确使用内置默认，**不**跟随后来的全局变化。
//! - **绑定到某个 id** → 用它；文件被删后回落到全局默认（判据与 [`crate::prompt::roles::selected_id`] 同款）。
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

use crate::platform::db::Db;

/// 该会话的**实际生效**角色 id（永不为空：最终回落到内置默认）。
pub fn effective(db: &Db, session_id: &str) -> String {
    match bound(db, session_id) {
        None => crate::prompt::roles::selected_id(db),
        Some(v) if v.trim().is_empty() => crate::prompt::roles::DEFAULT_ID.to_string(),
        Some(v) => match crate::prompt::roles::find(&v) {
            // 返回**规范 id**：绑定里可能是 Zoo-Code 的 slug 别名
            // （`prompt-engineer` → `system-prompt-for-engineers`），也可能大小写不同；
            // 下游拿它去查正文/算能力组时必须看到同一个 id。
            Some(role) => role.id,
            None => {
                tracing::warn!(session = %session_id, bound = %v, "会话绑定的角色已不存在，回落到全局默认");
                crate::prompt::roles::selected_id(db)
            }
        },
    }
}

/// 会话 / 全局默认的**实际生效角色**（`None` = 该 id 不存在，调用方按不限制处理）。
///
/// 为什么住这里而不是 `roles`：解析需要「会话绑定 → 全局默认」这条链，而
/// `session_roles` 本来就依赖 `roles`；把函数放回 `roles` 会让两个模块成环
/// （`archAcyclic` 实测会红）。`None` 分支只是「没有会话上下文」时读全局默认。
pub fn effective_role(db: &Db, session: Option<&str>) -> Option<crate::prompt::roles::Role> {
    let id = match session.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => effective(db, id),
        None => crate::prompt::roles::selected_id(db),
    };
    crate::prompt::roles::find(&id)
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
    // 读全局默认失败必须上抛：压成内置默认再写进绑定，会把一次瞬时读库故障永久钉成
    // 「这个会话永远用 coder」，之后全局配置改了它也不会跟随。
    let id = crate::prompt::roles::selected_id_checked(db)?;
    set(db, session_id, Some(&id))
}

/// 写入绑定；`id` 为 `None`/空 → 绑定到内置默认（存空串，不删键）。
pub fn set(db: &Db, session_id: &str, id: Option<&str>) -> anyhow::Result<()> {
    let mut map = load_checked(db)?;
    map.insert(session_id.to_string(), id.unwrap_or("").trim().to_string());
    crate::config::settings::kv::map_save(db, crate::prompt::roles::BINDINGS_KEY, &map)
}

/// 会话删除时清理它的条目（无则 no-op）。
pub fn remove(db: &Db, session_id: &str) -> anyhow::Result<()> {
    crate::config::settings::kv::map_remove(db, crate::prompt::roles::BINDINGS_KEY, session_id)
}

/// **兜底回收**：剔掉指向已删会话的绑定，返回剔掉的条数。
///
/// 为何需要它（2026-12 审查 P2 实测）：删除责任在调用方，而删除路径不止一条
/// （HTTP 删会话 / 定时任务收回空会话）。实测库里攒下了 2 条指向已删会话的
/// `session_presets` 条目——会话已经没了，没有任何 UI 会再引用它们，永远不会回收。
/// 与 7x24 标准里「清理不得只挂某一个入口」同一条理由。
///
/// `alive` 由调用方一次查好传进来（不要在这里逐个 `get_session`：会话数 × 一次查询
/// 是 N+1，而这里每轮维护都要跑）。
///
/// **无孤儿时不写库**：减少与 `set` 的整份写回相互覆盖的窗口。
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
    crate::config::settings::kv::map_save(db, crate::prompt::roles::BINDINGS_KEY, &kept)?;
    Ok(orphans.len())
}

/// 该会话的绑定原文（`None` = 没有绑定行**或**读库失败——后者由 [`map_get_or`] 记日志）。
///
/// 为什么读失败也回落 `None`：调用方 [`effective`] 返回的是角色 id 而非 `Result`，
/// 这条链上没有 5xx 可挂（一次读故障不该让整轮任务失败）。但回落**必须留痕**，
/// 否则「用户没绑过」与「这一次没读出来」在行为上完全一样，用户看到的是
/// 「我设过的角色自己变回默认了」。
fn bound(db: &Db, session_id: &str) -> Option<String> {
    crate::config::settings::kv::map_get_or(
        db,
        crate::prompt::roles::BINDINGS_KEY,
        session_id,
        "会话级角色绑定",
    )
}

/// 全部绑定：读库失败上抛；解析失败回落空表（那是坏值，覆盖它就是恢复）。
///
/// 一切「读全量 → 改一项 → 整份写回」的路径都必须走这里——用回落空表的读法会在一次
/// 瞬时读失败后把别的会话的绑定整份抹掉。
fn load_checked(db: &Db) -> anyhow::Result<BTreeMap<String, String>> {
    crate::config::settings::kv::map_load(db, crate::prompt::roles::BINDINGS_KEY)
}

#[cfg(test)]
mod tests;
