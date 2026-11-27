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
