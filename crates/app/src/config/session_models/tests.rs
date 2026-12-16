use super::*;

fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
    crate::test_support::db(name)
}

/// 会话级隔离：两个会话各自记录模型，互不影响；重读（模拟重启）保持一致。
#[test]
fn 会话级模型互相隔离并持久化() {
    let (db, dir) = tmp_db("coder-test-session-models");
    assert!(load_checked(&db).unwrap().is_empty());
    assert_eq!(set(&db, "s1", "模型A").unwrap(), Some("模型A".to_string()));
    assert_eq!(set(&db, "s2", "模型B").unwrap(), Some("模型B".to_string()));
    // 重读模拟重启
    assert_eq!(get(&db, "s1").as_deref(), Some("模型A"));
    assert_eq!(get(&db, "s2").as_deref(), Some("模型B"));
    // 未指定的会话 → None（回退全局）
    assert_eq!(get(&db, "s3"), None);
    // 覆盖同会话
    set(&db, "s1", "模型C").unwrap();
    assert_eq!(get(&db, "s1").as_deref(), Some("模型C"));
    assert_eq!(get(&db, "s2").as_deref(), Some("模型B"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 空模型名 = 清除该会话的显式指定（回退全局）；remove 清理已删除会话。
#[test]
fn 空值清除与remove清理() {
    let (db, dir) = tmp_db("coder-test-session-models-clear");
    set(&db, "s1", "模型A").unwrap();
    assert_eq!(set(&db, "s1", "  ").unwrap(), None);
    assert_eq!(get(&db, "s1"), None);
    // remove 清掉残留
    set(&db, "s1", "模型A").unwrap();
    remove(&db, "s1").unwrap();
    assert_eq!(get(&db, "s1"), None);
    // 再次 remove 幂等
    remove(&db, "s1").unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 脏数据（非 JSON）回落空表，不 panic。
#[test]
fn 脏数据回落空表() {
    let (db, dir) = tmp_db("coder-test-session-models-bad");
    db.set_setting(KEY, "not-json").unwrap();
    assert!(load_checked(&db).unwrap().is_empty());
    assert_eq!(get(&db, "s1"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **写路径（`set` / `remove`）不得用会静默回落空表的 `load`。**
///
/// 这是一条源码判据：要让 `get_setting` 单独失败得毒化连接锁，而那会让同一测试里
/// 其它查询先失败（见 `.coder/memory/验证方法与工作区卫生.md` 里「用毒化锁造读失败」
/// 那一类假绿形态），行为用例会变成假绿。
///
/// 守的是数据丢失：`set` 是「读全量 → 改一项 → 整份写回」。读库失败时若 `load` 返回
/// 空表，`save` 就会把整份映射覆盖成只剩当前这一项——**其它会话的模型指定全部消失**，
/// 而且没有任何报错。用户看到的是「我明明设过，怎么变回默认了」。
///
/// 反向对照：把 `set` 里的 `load_checked(db)?` 改回 `load(db)`，本用例红。
///
/// # 2026-11-24 改判据：`remove` 已收敛到 `settings::kv::map_remove`
///
/// 原判据要求 `remove` 自己的函数体里出现字面量 `load_checked(db)?`。各会话级设置
/// 的 `remove` 都是逐字相同的「读—改—写回」，已合并到
/// `kv::map_remove`，于是那个字面量搬到了共享实现里——**判据按字面量定位，
/// 一搬家就失效**（本仓已记过同族事故：抽公共实现时守卫静默失效）。
///
/// 现在分两半守，判的仍是同一件事：
/// 1. `set` 仍在本文件里，仍必须自己用 `load_checked`；
/// 2. 所有写路径的最终落点 `kv::map_remove` 必须用 `map_load`（会回落空表的
///    `load` 在这里叫 `session_models::load`，共享层用不到它）。
///
/// 反向对照：把 `map_remove` 里的 `map_load(db, key)?` 换成任何会回落空表的读，
/// 第 2 半即红；把 `set` 的 `load_checked(db)?` 改回 `load(db)`，第 1 半即红。
#[test]
fn 写路径不得用会回落空表的load() {
    let src = include_str!("../session_models.rs");
    let start = src.find("pub fn set(").expect("找不到 pub fn set(");
    // 按行取窗口（字节切片会切在多字节字符中间 panic）。
    let body = src[start..].lines().take(12).collect::<Vec<_>>().join("\n");
    let code: String = body
        .lines()
        .map(|l| match l.find("//") {
            Some(i) => &l[..i],
            None => l,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        code.contains("load_checked(db)?"),
        "set 必须用 load_checked——用 load 会在读库失败时把整份映射覆盖掉"
    );
    assert!(
        !code.contains("= load(db)"),
        "set 不得用 load(db)：读失败时它会返回空表，随后的 save 会抹掉其它会话的指定"
    );

    // 第 2 半：共享写路径 `remove` 的落点。
    let kv = include_str!("../settings/kv.rs");
    let rm = kv
        .find("pub fn map_remove")
        .expect("找不到 kv::map_remove（rename 时先改本判据）");
    let rm_body = kv[rm..].lines().take(8).collect::<Vec<_>>().join("\n");
    let rm_code: String = rm_body
        .lines()
        .map(|l| match l.find("//") {
            Some(i) => &l[..i],
            None => l,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rm_code.contains("map_load(db, key)?"),
        "kv::map_remove 必须用 map_load（读库失败上抛）——用会回落空表的读会把整份映射写没"
    );
}

/// **单值读路径（`session_models::get` / `session_roles::bound`）不得把「读库失败」
/// 塌成「没设过」。**
///
/// 守的是一条静默降级：读失败回落 `None` 与「用户从没设过」在行为上**一模一样**，
/// 本轮会静默改用全局默认模型 / 默认角色（用户以为自己还在用会话指定的那个）。
/// 所以两处都必须走 `kv::map_get_or`——它在回落前 `warn` 一次，且是这一族的
/// **唯一实现**（两处各写一份 `match … Err(e) => warn!` 就会漂成两种文案）。
///
/// 为什么是源码判据而不是行为用例：要让读库单独失败得毒化连接锁，同一条理由见上面
/// 那条用例（毒化会让同一测试里的其它查询先失败，结果是假绿）。
///
/// 反向对照（两条都验过）：
/// - 把 `get` 改成 `load_checked(db).unwrap_or_default().remove(..)` → 第 2 断言红；
/// - 把 `kv::map_get_or` 里的 `map_load(db, key)` 换成会吞错的读 → 第 3 断言红。
#[test]
fn 单值读路径不得把读库失败塌成没设过() {
    let strip = |body: &str| -> String {
        body.lines()
            .map(|l| match l.find("//") {
                Some(i) => &l[..i],
                None => l,
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let window = |src: &'static str, at: &str, n: usize| -> String {
        let start = src.find(at).unwrap_or_else(|| panic!("找不到 {at}"));
        strip(&src[start..].lines().take(n).collect::<Vec<_>>().join("\n"))
    };

    // ① 会话级模型：读路径必须走共享实现。
    let models = include_str!("../session_models.rs");
    let get_code = window(models, "pub fn get(", 14);
    assert!(
        get_code.contains("map_get_or("),
        "session_models::get 必须走 kv::map_get_or——自己 match 会漏掉 warn，回落与「没设过」无法区分"
    );
    assert!(
        !get_code.contains(".unwrap_or_default()"),
        "get 不得把读失败压成空表 / None：那与「用户没设过」在行为上完全一样"
    );

    // ② 会话级角色：同一条判据（同族形态不得只修一处）。
    let roles = include_str!("../../prompt/session_roles.rs");
    let bound_code = window(roles, "fn bound(db: &Db", 8);
    assert!(
        bound_code.contains("map_get_or("),
        "session_roles::bound 必须走 kv::map_get_or——读失败要留痕，不能与「没绑过」混同"
    );

    // ③ 共享实现本身：读失败上抛的读法 + 必须真留痕。
    let kv = include_str!("../settings/kv.rs");
    let or_code = window(kv, "pub fn map_get_or", 16);
    assert!(
        or_code.contains("map_load(db, key)"),
        "kv::map_get_or 必须用 map_load（读库失败上抛）——用会吞错的读就分不出两种处境"
    );
    assert!(
        or_code.contains("tracing::warn!"),
        "kv::map_get_or 必须 warn：回落之前不留痕，等于把「读故障」说成「用户没设过」"
    );
}
