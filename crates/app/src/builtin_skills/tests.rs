//! `builtin_skills` 的判定口径：内置技能能被真正加载、且落盘不覆盖用户改动。

use super::*;

/// 落盘后，技能扫描器要能把它当一条真技能读出来。
///
/// 为什么必须走扫描器而不是只断言常量非空：技能只有「能被 `use_skill` 找到」才有意义。
/// 常量写对了而目录名与 frontmatter 的 `name` 不一致，`use_skill(name)` 会报「找不到」
/// ——那种失败在 system 里完全看不出来。
#[test]
fn 内置技能落盘后能被扫描到() {
    let _pin = crate::test_support::pin_data_dir("builtin-skill");

    seed().unwrap();
    assert!(dir().join("SKILL.md").is_file(), "SKILL.md 没落盘");

    let found = crate::skills::list_in_dirs(&crate::skills::Scope {
        dirs: vec![(
            crate::paths::skills_dir(),
            crate::skills::SkillLayer::Global,
        )],
        only: None,
    });
    let hit = found.iter().find(|s| s.name == NAME);
    assert!(
        hit.is_some(),
        "扫描器没读到内置技能（目录名与 frontmatter 的 name 必须一致）：{:?}",
        found.iter().map(|s| &s.name).collect::<Vec<_>>()
    );
    assert!(
        !hit.unwrap().description.is_empty(),
        "技能必须有 description——首轮上下文只靠它决定「该不该读」"
    );
}

/// 已存在时不覆盖：用户可能照着它改了自己的版本。
#[test]
fn 已存在的内置技能不被覆盖() {
    let _pin = crate::test_support::pin_data_dir("builtin-skill-keep");
    std::fs::create_dir_all(dir()).unwrap();
    std::fs::write(dir().join("SKILL.md"), "USER_EDITED\n").unwrap();

    seed().unwrap();

    let got = std::fs::read_to_string(dir().join("SKILL.md")).unwrap();
    assert_eq!(got, "USER_EDITED\n", "用户改过的副本不得被回滚");
}

/// 正文里必须留着那几条「不读就会猜错」的事实。
///
/// 反向对照：把 `MAX_MEMORY_ITEMS` 换成 `MAX_ITEMS`，本条即红——而 skill 正文里写错一个
/// 常量名不会有任何编译器或其它用例报错（它只是模型照着念的一页纸）。
#[test]
fn 内置技能点明关键事实() {
    for needle in [
        "data.db",
        "7610",
        "MAX_MEMORY_ITEMS",
        "alwaysApply",
        "mcp_reconnect",
        "mcp__",
        "无 BOM",
        "role_source",
    ] {
        assert!(
            BODY.contains(needle),
            "内置技能里缺 `{needle}`——读它的模型会去猜这一项"
        );
    }
}
