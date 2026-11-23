use super::*;

#[test]
fn 无frontmatter时正文原样() {
    let f = split("# 标题\n正文");
    assert_eq!(f.head, "");
    assert_eq!(f.body, "# 标题\n正文");
}

#[test]
fn 切出头部与正文() {
    let f = split("---\nname: a\ndescription: d\n---\n正文");
    assert_eq!(f.head.trim_end(), "name: a\ndescription: d");
    assert_eq!(f.body, "正文");
}

/// 回归：行内出现的 `---` 不得被当成结束分隔行。
///
/// 旧实现用 `find("\n---")` + 固定偏移 4，会把 `a---中` 切断在汉字中间并 panic
/// （线上事故，见 `agent-iterations-and-终止取证.md`）。
#[test]
fn 行内三个连字符不是结束符() {
    let f = split("---\nname: a---中\n---\nbody");
    assert_eq!(f.head.trim_end(), "name: a---中");
    assert_eq!(f.body, "body");
}

/// CRLF 文件：`---\r\n` 开头与 `\r\n---\r\n` 结束都必须识别。
#[test]
fn 支持crlf() {
    let f = split("---\r\nname: a\r\n---\r\nbody");
    assert_eq!(f.head.trim(), "name: a");
    assert_eq!(f.body, "body");
}

/// 只有开头没有结束：按「全是头、无正文」处理，且不得 panic。
#[test]
fn 未闭合不panic() {
    let f = split("---\nname: a\nbody 但没有结束分隔");
    assert!(f.head.contains("name: a"));
    assert_eq!(f.body, "");
}

#[test]
fn 取值去引号() {
    let f = split("---\nname: \"my-skill\"\ndescription: '中文 描述'\n---\n");
    assert_eq!(value(f.head, "name").as_deref(), Some("my-skill"));
    assert_eq!(value(f.head, "description").as_deref(), Some("中文 描述"));
    assert_eq!(value(f.head, "missing"), None);
}

/// YAML 折叠块（`>`）：续行折成一行，且**不得**把 `>` 本身当成值。
///
/// 反向对照：把 `value` 里的块标量分支删掉，本用例与下一条一起变红，
/// 清单里会出现 `- 某技能: >`（模型看到的描述是字面量 `>`）。
#[test]
fn 折叠块标量拼成一行() {
    let f =
        split("---\nname: a\ndescription: >\n  第一行说明\n  第二行说明\nglobs: **/*.rs\n---\n");
    assert_eq!(
        value(f.head, "description").as_deref(),
        Some("第一行说明 第二行说明")
    );
    // 后面的键仍是普通单行值，不得被当成续行吞进去
    assert_eq!(value(f.head, "globs").as_deref(), Some("**/*.rs"));
}

/// `>-` 同样按折叠处理（后缀只影响末尾空白）。
#[test]
fn 折叠块标量带strip后缀() {
    let f = split("---\ndescription: >-\n  只有一行\n---\n");
    assert_eq!(value(f.head, "description").as_deref(), Some("只有一行"));
}

/// YAML 字面块（`|`）：换行有含义，不得被折成空格。
#[test]
fn 字面块标量保留换行() {
    let f = split("---\ndescription: |\n  第一行\n  第二行\n---\n");
    assert_eq!(
        value(f.head, "description").as_deref(),
        Some("第一行\n第二行")
    );
}

/// 只有标记没有续行：值应是空串，而不是标记本身。
#[test]
fn 空块标量不返回标记() {
    let f = split("---\ndescription: >\nname: a\n---\n");
    assert_eq!(value(f.head, "description").as_deref(), Some(""));
    assert_eq!(value(f.head, "name").as_deref(), Some("a"));
}
