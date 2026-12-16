use super::normalize_manual_title;

/// 手动标题的归一化口径：折叠空白、截断，但**不改**用户打的字符。
/// 最后一条是与 `clean_title` 的分界：那边剥引号/Markdown 前缀/末尾句号是治模型的
/// 习惯性赘余，用户手打的「重要：先看这里」被吃掉句号就是改坏内容。
#[test]
fn 归一化_折叠空白与截断() {
    assert_eq!(normalize_manual_title("  a \n\t b  "), "a b");
    assert_eq!(normalize_manual_title("\n\n"), "");
    // 按 Unicode 字符截断，不切坏多字节
    assert_eq!(
        normalize_manual_title(&"汉".repeat(200)).chars().count(),
        60
    );
    // 截断处留下的尾空格也要去掉
    let s = normalize_manual_title(&format!("{} x", "汉".repeat(59)));
    assert!(!s.ends_with(' '), "截断后不得留尾空格: {s:?}");
    // 用户原意保留
    assert_eq!(
        normalize_manual_title("重要：先看这里。"),
        "重要：先看这里。"
    );
    assert_eq!(normalize_manual_title("\"带引号\""), "\"带引号\"");
}

/// 手动重命名后，自动标题生成必须**不再**接手 —— `is_default_title` 是它唯一的闸门
/// （`generate_for_session` 开头靠它 return）。这条链断掉的后果很实际：
/// 用户辛苦改好的名字，会在下一条消息后被模型重新生成的标题冲掉。
#[test]
fn 手动重命名后的标题不再被自动生成覆盖() {
    use super::is_default_title;
    let cwd = "D:/MyFiles/workspace/rust/coder";
    let base = crate::platform::paths::cwd_basename(cwd);
    assert!(
        is_default_title(base, cwd),
        "刚建会话时闸门必须是开着的（否则自动标题永远不生效）"
    );
    // 用后端实际入库的那份归一化值来判定，而不是前端手里的字符串
    let renamed = normalize_manual_title("  修复登录\n  bug ");
    assert_eq!(renamed, "修复登录 bug");
    assert!(
        !is_default_title(&renamed, cwd),
        "改过名之后闸门必须关掉，自动生成不得覆盖用户输入"
    );
}
