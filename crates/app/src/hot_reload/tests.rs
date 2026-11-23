use super::*;

#[test]
fn 不存在的文件指纹为空() {
    let p = std::env::temp_dir().join("coder-hot-reload-not-exist-xyz.json");
    let _ = std::fs::remove_file(&p);
    assert!(fingerprint_of(&p).is_none());
}

#[test]
fn 目录不算文件() {
    assert!(fingerprint_of(&std::env::temp_dir()).is_none());
}

#[test]
fn 存在的文件指纹随内容变化() {
    let p = std::env::temp_dir().join(format!("coder-hot-reload-fp-{}.json", std::process::id()));
    std::fs::write(&p, "a").unwrap();
    let f1 = fingerprint_of(&p).expect("存在文件应有指纹");
    std::fs::write(&p, "abcdef").unwrap();
    let f2 = fingerprint_of(&p).expect("存在文件应有指纹");
    assert_ne!(f1.1, f2.1, "大小变化必须体现在指纹里");
    let _ = std::fs::remove_file(&p);
}

#[test]
fn 变更摘要判空() {
    let empty = ReloadOutcome::default();
    assert!(!empty.has_changes());
    let one = ReloadOutcome {
        added: vec!["x".into()],
        ..Default::default()
    };
    assert!(one.has_changes());
}

/// 序列化比较必须忽略字段顺序、识别值差异，且对 map 迭代顺序免疫。
#[test]
fn 配置等价用序列化判定() {
    #[derive(serde::Serialize)]
    struct C {
        name: String,
        vars: std::collections::HashMap<String, String>,
    }
    let mk = |v: &[(&str, &str)]| C {
        name: "n".into(),
        vars: v
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    };
    assert!(config_eq(
        &mk(&[("a", "1"), ("b", "2")]),
        &mk(&[("b", "2"), ("a", "1")])
    ));
    assert!(!config_eq(&mk(&[("a", "1")]), &mk(&[("a", "2")])));
}
