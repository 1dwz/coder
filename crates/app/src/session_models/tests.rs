use super::*;

fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
    crate::test_support::db(name)
}

/// 会话级隔离：两个会话各自记录模型，互不影响；重读（模拟重启）保持一致。
#[test]
fn 会话级模型互相隔离并持久化() {
    let (db, dir) = tmp_db("coder-test-session-models");
    assert!(load(&db).is_empty());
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
    assert!(load(&db).is_empty());
    assert_eq!(get(&db, "s1"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **写路径（`set` / `remove`）不得用会静默回落空表的 `load`。**
///
/// 这是一条源码判据：要让 `get_setting` 单独失败得毒化连接锁，而那会让同一测试里
/// 其它查询先失败（见 `转写与验证方法.md` 的「毒化锁造读失败的两种假绿」），
/// 行为用例会变成假绿。
///
/// 守的是数据丢失：`set` 是「读全量 → 改一项 → 整份写回」。读库失败时若 `load` 返回
/// 空表，`save` 就会把整份映射覆盖成只剩当前这一项——**其它会话的模型指定全部消失**，
/// 而且没有任何报错。用户看到的是「我明明设过，怎么变回默认了」。
///
/// 反向对照：把 `set` 里的 `load_checked(db)?` 改回 `load(db)`，本用例红。
///
/// # 2026-11-24 改判据：`remove` 已收敛到 `settings::kv::map_remove`
///
/// 原判据要求 `remove` 自己的函数体里出现字面量 `load_checked(db)?`。`remove` 与
/// `session_presets::remove` 是逐字相同的「读—改—写回」，已合并到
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
