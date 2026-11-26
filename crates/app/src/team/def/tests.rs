//! 团队定义（`team.json`）的判定口径。每个用例各用一个临时数据目录（`paths::data_dir` 读环境变量，
//! 测试里按 `test_support::pin_data_dir` 钉住，并行不互相污染）。

use super::*;

fn with_data_dir(tag: &str) -> crate::paths::EnvGuard {
    crate::test_support::pin_data_dir(&format!("team-def-{tag}"))
}

fn write_team(id: &str, json: &str) -> std::path::PathBuf {
    let dir = team_dir(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(TEAM_FILE), json).unwrap();
    dir
}

/// 合法定义能读回；队长不在成员里 / 成员重复 / 成员为空各自被拒。
///
/// 反向对照：把 `validate` 里 `leads != 1` 的判据删掉 → 「队长必须在成员里」红。
#[test]
fn 团队定义的语义校验() {
    let _g = with_data_dir("validate");
    let ok = r#"{"lead":"主控","description":"d","members":[
        {"id":"主控","role":"r","instructions":""},{"id":"编程专家"}]}"#;
    write_team("ok", ok);
    let t = load("ok").expect("合法定义必须能读回");
    assert_eq!(t.lead, "主控");
    assert_eq!(t.members.len(), 2);
    assert_eq!(t.members[1].role, "", "缺省字段回落空串");

    write_team("nolead", r#"{"lead":"外人","members":[{"id":"主控"}]}"#);
    assert!(load("nolead").is_none(), "队长不在成员里必须被拒");

    write_team("dup", r#"{"lead":"a","members":[{"id":"a"},{"id":"a"}]}"#);
    assert!(load("dup").is_none(), "成员重复必须被拒");

    write_team("empty", r#"{"lead":"a","members":[]}"#);
    assert!(load("empty").is_none(), "成员为空必须被拒");

    write_team("badjson", "{not json");
    assert!(load("badjson").is_none(), "坏 JSON 必须被拒而不是 panic");

    assert!(load("notexist").is_none());
    assert!(!is_team_dir(&crate::models::root()), "根目录不是团队");
}

/// 列表只含团队目录、按 id 排序、坏文件跳过；角色目录（只有 system.md）不算团队。
#[test]
fn 列表只含可用团队并按id排序() {
    let _g = with_data_dir("list");
    crate::models::seed_preset("某角色", "某角色", "你是某角色").unwrap();
    write_team("b队", r#"{"lead":"x","members":[{"id":"x"}]}"#);
    write_team("a队", r#"{"lead":"x","members":[{"id":"x"}]}"#);
    write_team("坏的", "{oops");
    let ids: Vec<String> = list().into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        ids,
        vec!["a队".to_string(), "b队".to_string()],
        "角色目录与坏团队都不进列表"
    );
}

/// 保存校验不过不写盘；合法保存可读回且原子（UTF-8 无 BOM、末尾换行）。
#[test]
fn 保存先校验再落盘() {
    let _g = with_data_dir("save");
    let bad = Team {
        lead: "无".into(),
        description: String::new(),
        members: vec![Member {
            id: "a".into(),
            role: String::new(),
            instructions: String::new(),
        }],
    };
    assert!(save("t", &bad).is_err(), "队长不在成员里：不得写盘");
    assert!(
        !team_dir("t").join(TEAM_FILE).exists(),
        "校验失败不得留下半截文件"
    );

    let good = Team {
        lead: "a".into(),
        description: "说明".into(),
        members: vec![Member {
            id: "a".into(),
            role: "职责".into(),
            instructions: "交待".into(),
        }],
    };
    save("t", &good).unwrap();
    let back = load("t").unwrap();
    assert_eq!(back, good);
    let bytes = std::fs::read(team_dir("t").join(TEAM_FILE)).unwrap();
    assert!(bytes.ends_with(b"\n"), "末尾换行：可 diff");
    assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "UTF-8 无 BOM");
}

/// 删除只删 `team.json`；目录里还有别的文件时目录保留。
#[test]
fn 删除不动其它文件() {
    let _g = with_data_dir("remove");
    let dir = write_team("t", r#"{"lead":"x","members":[{"id":"x"}]}"#);
    assert!(remove("t").unwrap());
    assert!(!dir.join(TEAM_FILE).exists());
    assert!(!dir.exists(), "只剩 team.json 时连目录一起删");
    let dir = write_team("t2", r#"{"lead":"x","members":[{"id":"x"}]}"#);
    std::fs::write(dir.join("notes.md"), "用户的笔记").unwrap();
    assert!(remove("t2").unwrap());
    assert!(dir.join("notes.md").exists(), "用户的文件不许动");
    assert!(!remove("t2").unwrap(), "再删一次返回 false");
}

/// 生效职责：任务书 `role` 优先，空则回落角色档案 `description`，都没有回落 id。
#[test]
fn 生效职责的三级回落() {
    let _g = with_data_dir("role");
    crate::models::seed_preset(
        "有描述",
        "有描述",
        "<!-- desc: 角色档案里的职责 -->\n你是谁",
    )
    .unwrap();
    assert_eq!(
        effective_role(&Member {
            id: "有描述".into(),
            role: "任务书职责".into(),
            instructions: String::new()
        }),
        "任务书职责"
    );
    assert_eq!(
        effective_role(&Member {
            id: "有描述".into(),
            role: "  ".into(),
            instructions: String::new()
        }),
        "角色档案里的职责"
    );
    assert_eq!(
        effective_role(&Member {
            id: "不存在".into(),
            role: String::new(),
            instructions: String::new()
        }),
        "不存在"
    );
}
