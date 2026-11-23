use super::*;

#[test]
fn 内置分类与预期一致() {
    assert_eq!(card_of("run_command"), Card::Terminal);
    assert_eq!(card_of("kill_task"), Card::Terminal);
    assert_eq!(card_of("write_file"), Card::Diff);
    assert_eq!(card_of("edit_file"), Card::Diff);
    assert_eq!(card_of("search_code"), Card::Search);
    assert_eq!(card_of("read_file"), Card::Read);
    assert_eq!(card_of("list_dir"), Card::Read);
    assert_eq!(card_of("ask_user_question"), Card::Generic);
    // 外部工具一律通用：宿主判不了远端工具语义，不替它猜
    assert_eq!(card_of("mcp__github__search_code"), Card::Generic);
    assert_eq!(card_of("ex__plugin__do_it"), Card::Generic);
}

#[test]
fn 终端卡片带出命令文本() {
    let v = presentation_of("run_command", &json!({"command": "cargo test"}), false);
    assert_eq!(v["card"], json!("terminal"));
    assert_eq!(v["command"], json!("cargo test"));
    assert_eq!(v["ok"], json!(false));
}

#[test]
fn 变更与读取卡片带出路径() {
    let d = presentation_of("write_file", &json!({"path": "src/a.rs"}), true);
    assert_eq!(d["card"], json!("diff"));
    assert_eq!(d["path"], json!("src/a.rs"));
    let r = presentation_of("read_file", &json!({"path": "src/b.rs"}), true);
    assert_eq!(r["card"], json!("read")); //
    assert_eq!(r["path"], json!("src/b.rs"));
}

/// 纯函数：同一输入必然同一输出（会话日志重放要能复现同样的卡片）。
#[test]
fn 纯函数可重放() {
    let a = presentation_of("search_code", &json!({"pattern": "fn main"}), true);
    let b = presentation_of("search_code", &json!({"pattern": "fn main"}), true);
    assert_eq!(a, b);
}

/// 缺参不得 panic：模型可能给空参数对象（展示层绝不能因此炸掉整轮）。
#[test]
fn 缺参不panic() {
    for t in [
        "run_command",
        "write_file",
        "read_file",
        "search_code",
        "nope",
    ] {
        let _ = presentation_of(t, &json!({}), true);
    }
}
