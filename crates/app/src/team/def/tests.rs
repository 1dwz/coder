//! 内置协作名册：固定首领、内置成员与外部 Agents 的加入规则。

use super::*;

fn pin(tag: &str) -> crate::paths::EnvGuard {
    crate::test_support::pin_data_dir(&format!("team-def-{tag}"))
}

#[test]
fn 名册包含编排者worker与验收者() {
    let _g = pin("builtin");
    let team = built_in();
    assert_eq!(team.lead, roles::ORCHESTRATOR_ID);
    let ids: Vec<&str> = team.members.iter().map(|m| m.id.as_str()).collect();
    assert!(ids.contains(&roles::ORCHESTRATOR_ID));
    assert!(ids.contains(&roles::DEFAULT_ID));
    assert!(ids.contains(&roles::TASK_ACCEPTANCE_ID));
    assert_eq!(
        effective_role(&team.members[0]),
        roster_role(roles::ORCHESTRATOR_ID)
    );
}

#[test]
fn 外部agent自动加入名册并带when_use() {
    let _g = pin("external");
    std::fs::create_dir_all(roles::root()).unwrap();
    std::fs::write(
        roles::root().join("scout.md"),
        "---\nname: Scout\ndescription: 独立调研\nwhen-use: 需要外部视角时\nagent-option: false\n---\n正文\n",
    )
    .unwrap();
    let team = built_in();
    let scout = team.members.iter().find(|m| m.id == "scout").unwrap();
    let role = effective_role(scout);
    assert!(role.contains("独立调研"));
    assert!(role.contains("需要外部视角时"));
}

#[test]
fn 只加载内置编排id() {
    let _g = pin("load");
    assert!(load(ORCHESTRATOR_ID).is_some());
    assert!(load("用户团队").is_none());
}

#[test]
fn 序列化报告成员是否存在() {
    let _g = pin("json");
    let team = built_in();
    let json = to_json(ORCHESTRATOR_ID, &team);
    assert_eq!(json["lead"], roles::ORCHESTRATOR_ID);
    assert!(json["members"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| { m["agent_exists"] == serde_json::json!(true) }));
}
