//! 协议工具名单的契约测试。

use super::*;

/// 名单必须真的解析到两个工具定义（而不是退回成一份手写字面量）。
#[test]
fn 协议工具名单来自工具定义本身() {
    let names = protocol_names();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&crate::engine::todo::tool_def_def().name));
    assert!(names.contains(&crate::engine::finish::tool_def_def().name));
    assert!(is_protocol(&names[0]));
    assert!(!is_protocol("write_file"));
}
