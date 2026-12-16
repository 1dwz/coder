//! `settings` 表的 JSON 值读写：**「读不到」与「没有值」必须分开**。
//!
//! # 为什么需要这个模块（一次真实的静默数据丢失）
//!
//! 三个工作区级属性——置顶（`workspace_pins`）、别名（`workspace_aliases`）、
//! 目录书签（`ws_bookmarks`）——都走「读整份 JSON → 改 → 写回整份」这条路。
//!
//! 它们原先各自写成：
//!
//! ```ignore
//! db.get_setting(KEY).ok().flatten()
//!     .and_then(|raw| serde_json::from_str(&raw).ok())
//!     .unwrap_or_default()
//! ```
//!
//! 这一行把**三种完全不同的处境**压成同一个 `Vec::new()`：
//!
//! 1. 键不存在（新库 / 用户从没置顶过）—— 空列表是**正确**的；
//! 2. 值存在但不是合法 JSON（脏数据）—— 空列表是**可接受的恢复**（那个值已经坏了）；
//! 3. **读库失败**（连接锁中毒、磁盘 IO 错误、库被占用）—— 空列表是**错的**。
//!
//! 第 3 种在前两个消者的手里会变成**永久数据丢失**：`toggle` / `set_name` /
//! `add_bookmark` 拿到空列表后继续「改一条、写回整份」，于是库里原本那 N 条被**覆盖成 1 条**。
//! 用户看到的是「我点了个置顶，别的置顶全没了」，而没有任何报错——一次瞬时读失败
//! 就抹掉了长期积累的工作区属性，且无从恢复。
//!
//! 所以本模块只做一件事：**把「读不到」如实上抛成 `Err`**，让调用方回 500 而不是
//! 拿一份假的空值继续写。解析失败（第 2 种）仍回落空列表——它不是「读不到」，
//! 而是一个已经没救的值，覆盖它就是恢复。
//!
//! # 同一个坑的第二个漏网者（2026-11-05）
//!
//! `session_models`（会话 → 模型名，值是 JSON **对象**而不是数组，因此没走本模块）
//! 犯的是同一形态：`set` / `remove` 用会回落空表的 `load`，一次读失败就把整份映射
//! 覆盖成只剩当前这一项。已改为 `session_models::load_checked`。
//! **新增任何「读整份 → 改 → 写回整份」的 settings 键时**，先看这里——
//! 若值是数组就用 [`kv_load`]，否则照 `load_checked` 的形态写一个。
//!
//! # 为什么不做成 `Db` 的方法
//!
//! `get_setting` 本身是通用的 KV 读，返回 `Result<Option<String>>` 已经正确；
//! 缺的那层是「**这个键的值是 JSON，解析失败怎么算**」——那是**消费方**的语义，
//! 不该塞进 `Db`。放这里由三个消费方共用，保证三者口径一致（此前它们各写一份
//! 完全相同的链，改一处必漏两处）。

use crate::platform::db::Db;

/// 读一个「值是 JSON 数组」的 settings 键。
///
/// - 键不存在 → `Ok(vec![])`
/// - 值解析失败（脏数据）→ `Ok(vec![])`，并 `warn` 一次（否则用户无从知道自己的配置坏了）
/// - **读库失败 → `Err`**（关键：不得压成空值，否则调用方的「写回整份」会抹掉真实数据）
pub fn kv_load<T>(db: &Db, key: &str) -> anyhow::Result<Vec<T>>
where
    T: serde::de::DeserializeOwned,
{
    let raw = db.get_setting(key)?;
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    match serde_json::from_str::<Vec<T>>(&raw) {
        Ok(v) => Ok(v),
        Err(e) => {
            // 不静默：解析失败意味着这份配置已经不可用，用户会看到「我的置顶/别名没了」。
            // 保留原始值不删（下一次写回会覆盖它，但那是用户主动操作的结果）。
            tracing::warn!(
                key,
                bytes = raw.len(),
                "settings 里的 JSON 值解析失败，按空列表处理: {e}"
            );
            Ok(Vec::new())
        }
    }
}

/// 读一个「值是 JSON **对象**」的 settings 键（`BTreeMap<String, String>`）。
///
/// 与 [`kv_load`] 同一口径：读库失败上抛为 `Err`，解析失败回落空表并 `warn`。
///
/// **唯一实现**：`session_models` 等读写点共用这一份
/// （其中一处注释还写着「与另一处完全同源」）。这类重复的漂移不报错，只表现为
/// 「一处改了 `warn` 文案、另一处没改」。
pub fn map_load(db: &Db, key: &str) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    let raw = db.get_setting(key)?;
    let Some(raw) = raw else {
        return Ok(Default::default());
    };
    match serde_json::from_str(&raw) {
        Ok(v) => Ok(v),
        Err(e) => {
            tracing::warn!(
                key,
                bytes = raw.len(),
                "settings 里的 JSON 对象解析失败，按空表处理: {e}"
            );
            Ok(Default::default())
        }
    }
}

/// 读 JSON 对象键里**某一个键的值**（读库失败时 `warn` 一次再回落 `None`）。
///
/// 为什么不能直接用 [`map_load`] + `.ok()`：`map_load` 把读失败上抛是对的（写路径必须
/// 5xx，而不是拿空表把真实数据抹掉），但**有些读路径上没有 `Result` 可挂**——它们是
/// 「解析用途 → 用哪个模型 / 哪个角色」的单值查询，一次读故障不该让整轮任务失败。
/// 这些路径真正的问题是**把「读不到」与「用户没设过」压成同一个 `None`**：后者是本仓
/// 最典型的静默降级形态——一次瞬时读失败会表现成「我设过的选择自己变回了默认」，
/// 而现场只能猜。
///
/// 所以这里只做一件事：**回落之前先 `warn`**，带上 key 与 id，让日志能直接回答
/// 「哪个会话的哪一项没读出来」。`what` 是给人读的中文标签（如「会话级模型指定」）。
pub fn map_get_or(db: &Db, key: &str, id: &str, what: &str) -> Option<String> {
    match map_load(db, key) {
        Ok(mut m) => m.remove(id),
        Err(e) => {
            tracing::warn!(
                key,
                id,
                "读取{what}失败：本次回落到默认值（**不是**「该会话没设过」）: {e:#}"
            );
            None
        }
    }
}

/// 写一个 JSON 对象值（与 [`map_load`] 配对）。
pub fn map_save(
    db: &Db,
    key: &str,
    map: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<()> {
    db.set_setting(key, &serde_json::to_string(map)?)
}

/// 从 JSON 对象键里删掉一个会话的条目（无则 no-op，**不写库**）。
///
/// 「读—改—写回整份」的第三条腿，与 [`map_load`] / [`map_save`] 同住：`session_models`
/// 与其它会话级设置曾各持一份逐字相同的 `remove`，两处都是
/// 「`load_checked` → `map.remove` → 有变化才 `map_save`」。
///
/// 两条判据都不可省：
/// - **用 `load_checked`**：读失败若当空表，写回会把别的会话的整份映射抹掉；
/// - **无变化不写库**：`remove` 最常见的调用是「这个会话本来就没绑定」，
///   照写一遍会让每个被删的会话都产生一次无意义写入（且在 WAL 里留痕）。
pub fn map_remove(db: &Db, key: &str, session_id: &str) -> anyhow::Result<()> {
    let mut map = map_load(db, key)?;
    if map.remove(session_id).is_some() {
        map_save(db, key, &map)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 键不存在 → 空列表（新库的正常路径，不是错误）。
    #[test]
    fn 缺省键返回空列表() {
        let (db, dir) = crate::test_support::db("kv-load-absent");
        let v: Vec<String> = kv_load(&db, "workspace_pins").unwrap();
        assert!(v.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 脏 JSON → 空列表（可接受的恢复），**不是** Err。
    ///
    /// 判据：它与「读不到」必须是两种结果，否则消费方无法区分「该恢复」与「该拒绝写」。
    #[test]
    fn 脏json返回空列表而不是错误() {
        let (db, dir) = crate::test_support::db("kv-load-dirty");
        db.set_setting("workspace_pins", "not-json").unwrap();
        let v: Vec<String> = kv_load(&db, "workspace_pins").unwrap();
        assert!(v.is_empty(), "脏数据应回落空列表");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **读库失败必须上抛**。反向对照：把 `db.get_setting(key)?` 改回
    /// `.ok().flatten()`，本用例立刻变红——而那正是「瞬时读失败 → 写回抹掉全部数据」的成因。
    #[test]
    fn 读库失败必须上抛而不是当空值() {
        let (db, dir) = crate::test_support::db("kv-load-poison");
        db.set_setting("workspace_pins", r#"["D:\\ws\\a"]"#)
            .unwrap();
        // 毒化连接锁：此后任何 lock() 都返回 Err（用的是生产的 lock() 路径，无测试后门）
        let conn = db.conn.clone();
        let _ = std::thread::spawn(move || {
            let _g = conn.lock().unwrap();
            panic!("毒化数据库连接锁（测试注入，用于制造读库失败）");
        })
        .join();
        // 前置自检：故障注入真的生效了
        assert!(db.get_setting("workspace_pins").is_err(), "故障注入未生效");

        let r: anyhow::Result<Vec<String>> = kv_load(&db, "workspace_pins");
        assert!(
            r.is_err(),
            "读库失败必须上抛：压成空列表会让调用方把库里真实的置顶覆盖掉"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真实值原样读出（顺序保持）。
    #[test]
    fn 正常值原样读出() {
        let (db, dir) = crate::test_support::db("kv-load-ok");
        db.set_setting("workspace_pins", r#"["D:\\ws\\b","D:\\ws\\a"]"#)
            .unwrap();
        let v: Vec<String> = kv_load(&db, "workspace_pins").unwrap();
        assert_eq!(v, vec![r"D:\ws\b", r"D:\ws\a"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
