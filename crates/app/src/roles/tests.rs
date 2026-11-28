use super::*;
use crate::test_support::{fresh_temp_dir, open_db};

#[test]
fn 内置角色齐全且只有验收者不可选() {
    let roles = builtins();
    let ids: Vec<&str> = roles.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec![worker::ID, orchestrator::ID, task_acceptance::ID]);
    assert!(
        roles
            .iter()
            .find(|r| r.id == DEFAULT_ID)
            .unwrap()
            .selectable
    );
    assert!(
        roles
            .iter()
            .find(|r| r.id == ORCHESTRATOR_ID)
            .unwrap()
            .selectable
    );
    assert!(
        !roles
            .iter()
            .find(|r| r.id == TASK_ACCEPTANCE_ID)
            .unwrap()
            .selectable
    );
}

#[test]
fn 默认角色是worker且不可选角色不能被选中() {
    let data = fresh_temp_dir("roles-default");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    let db = open_db(&fresh_temp_dir("roles-default-db"));
    assert_eq!(selected_id(&db), DEFAULT_ID);
    assert_eq!(select(&db, "").unwrap(), DEFAULT_ID);
    let err = select(&db, TASK_ACCEPTANCE_ID).expect_err("验收者不可选");
    assert!(err.to_string().contains("不能作为主代理"), "{err}");
    assert_eq!(selected_id(&db), DEFAULT_ID);
}

#[test]
fn 外部子代理元数据控制可选性并剥离frontmatter() {
    let data = fresh_temp_dir("roles-external");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    std::fs::create_dir_all(root()).unwrap();
    std::fs::write(
        root().join("scout.md"),
        "---\nname: Scout\ndescription: 调研员\nwhen-use: 需要独立调研时\nagent-option: false\n---\n\n# Scout\n\n只调研。\n",
    )
    .unwrap();
    let r = find("scout").expect("应发现外部子代理");
    assert_eq!(r.name, "Scout");
    assert_eq!(r.when_use, "需要独立调研时");
    assert!(!r.selectable);
    assert!(r.body.starts_with("# Scout"));
    assert!(!r.body.contains("agent-option"));
}

/// 白名单字段被解析成结构化数据（`tools` / `can-delegate-to`），空 = 不限。
///
/// 反向对照：把 `parse_list` 的 `split([',', '，', ' ', '\t'])` 改成只切逗号 →
/// 「空白分隔也认」那条断言红（`tools: a b` 会变成一个叫 `a b` 的工具名）。
#[test]
fn 外部子代理的工具与委派白名单被解析() {
    let data = fresh_temp_dir("roles-whitelist");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    std::fs::create_dir_all(root()).unwrap();
    std::fs::write(
        root().join("auditor.md"),
        "---\nname: Auditor\ntools: read_file, search_code\ncan-delegate-to: worker\n---\n\n只读审计。\n",
    )
    .unwrap();
    std::fs::write(
        root().join("spaced.md"),
        "---\nname: Spaced\ntools: read_file search_code\n---\n\n空白分隔。\n",
    )
    .unwrap();
    let r = find("auditor").expect("应发现外部子代理");
    assert_eq!(r.allowed_tools, vec!["read_file", "search_code"]);
    assert_eq!(r.can_delegate_to, vec!["worker"]);
    assert_eq!(
        allowed_tools("auditor"),
        Some(vec!["read_file".to_string(), "search_code".to_string()])
    );
    let spaced = find("spaced").expect("应发现外部子代理");
    assert_eq!(
        spaced.allowed_tools,
        vec!["read_file", "search_code"],
        "空白分隔也必须认（两种写法都有人写）"
    );
    // 没声明 = 不限，不是「一个工具都不许」。
    assert!(allowed_tools("spaced").is_some());
    assert_eq!(allowed_tools(worker::ID), None, "内置角色不设白名单");
}

/// 委派目标白名单：不在列表里的成员被拒，理由里要列出**允许的目标**。
///
/// 反向对照：把 `can_delegate_to` 里的 `role.can_delegate_to.is_empty()` 分支删掉
/// → 「没声明的角色可派给任何人」红（那是一切白名单机制的反向）。
#[test]
fn 委派目标白名单生效且理由可执行() {
    let data = fresh_temp_dir("roles-delegate");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    std::fs::create_dir_all(root()).unwrap();
    std::fs::write(
        root().join("boss.md"),
        "---\nname: Boss\ncan-delegate-to: worker, task-acceptance\n---\n\n带队。\n",
    )
    .unwrap();
    assert_eq!(can_delegate_to("boss", "worker"), Ok(()));
    assert_eq!(can_delegate_to("boss", "task-acceptance"), Ok(()));
    let err = can_delegate_to("boss", "boss").expect_err("不在白名单里必须被拒");
    assert!(
        err.contains("worker") && err.contains("task-acceptance"),
        "理由必须列出允许的目标，否则模型只会换个措辞重试：{err}"
    );
    // 没声明白名单的角色：名册全员都可派。
    assert_eq!(can_delegate_to(ORCHESTRATOR_ID, "任何人"), Ok(()));
}

#[test]
fn 示例文件只在缺失时写入() {
    let data = fresh_temp_dir("roles-seed");
    let _pin = crate::test_support::pin_data_dir_at(&data);
    seed_example().unwrap();
    let file = root().join(EXAMPLE_FILE);
    let first = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, "user edit").unwrap();
    seed_example().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "user edit");
    assert!(!first.trim().is_empty());
}
