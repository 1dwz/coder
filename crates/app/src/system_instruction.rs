//! 系统指令（system-instruction.xml）：把 system 段的固定文案从 Rust 代码分离到 XML。
//!
//! # 定位（工程内部资源）
//!
//! 本模块只服务**内置** XML —— 编译时经 `include_str!` 内嵌进 exe，
//! 是 system 段固定文案的**唯一事实源**。不读取任何外部文件、不做运行时容错：
//! 内容在编译期就固定，解析失败即 bug，由单元测试在编译期暴露（[`parse`] 返回 `Err`）。
//!
//! # 只有两个部分
//!
//! XML 只承载两块内容：
//! - `<role>`：**角色**（身份与目标，整段正文，保留换行）。
//! - `<tools>`：**内置工具指导**（工具使用与行为补充条款，逐行解析）。
//!
//! # 为什么不再有外部覆盖
//!
//! XML 本身**无外部覆盖入口**（不读 `.coder/` 或 `%APPDATA%\coder\` 下的同名文件）。
//! 身份与追加段仍保留为外部文件（见 `identity.rs`）：`.coder/system.md`（默认身份，覆盖 `<role>`）
//! 与 `.coder/system_append.md`（追加段，紧跟角色段之后注入「自定义指令」段）。
//! 改本 XML 文案 = 改这一个文件 + 重新编译，不再有运行时加载、优先级、编码/截断等一整套容错路径。
//!
//! # 契约（[`parse`] 严格校验）
//!
//! - 根元素 `<system-instruction version="1">`。
//! - 只允许 `role / tools` 两个元素，各最多出现一次。
//! - 未知元素/属性、未知版本、重复元素 → `Err`。
//! - `<tools>` 文本节点逐行：`- 条款` 或普通行各算一条；空行忽略。
//! - `<role>` 保留原始换行；空则 `None`。
//!
//! # 依赖
//!
//! 手写极简解析（不引第三方 XML 框架）：文件由工程维护、结构受契约约束，
//! 只需覆盖「单层嵌套 + 文本节点 + 注释 + 属性」这一子集，避免为一个小文件引入重依赖。

/// 内置系统指令（编译进 exe，唯一来源）。
pub const BUILTIN_XML: &str = include_str!("../resources/system-instruction.xml");

/// 解析结果：角色 + 工具指导。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemInstruction {
    /// 身份与目标段正文（`<role>`，保留原始换行；空白视为无）。
    pub role: Option<String>,
    /// 内置工具指导条款（`<tools>`，逐行解析）。
    pub tools: Vec<String>,
}

/// 加载并解析**内置**系统指令。解析失败即工程 bug，直接 panic（暴露在测试/启动）。
pub fn builtin() -> SystemInstruction {
    parse(BUILTIN_XML).unwrap_or_else(|e| panic!("内置 system-instruction.xml 解析失败（工程 bug）: {e}"))
}

/// 契约允许的顶层元素（仅两部分：角色 / 工具指导）。
const TOP_ELEMENTS: &[&str] = &["role", "tools"];

/// 极简 XML 解析 + 契约校验（纯函数，便于单测）。
///
/// 支持子集：声明行、注释 `<!-- -->`、单层元素、文本节点、元素属性。
/// 返回 `Err(原因)` 表示违反契约（调用方应视为工程错误）。
pub fn parse(xml: &str) -> Result<SystemInstruction, String> {
    let mut out = SystemInstruction::default();
    // 已见元素集合 —— 重复即违反契约
    let mut seen_top: Vec<String> = Vec::new();

    // 去除 XML 声明与注释（注释可跨行；声明仅首行）
    let body = strip_comments(xml)?;
    // 元素栈：root → 顶层元素。仅这两层（无嵌套子元素）。
    let mut stack: Vec<String> = Vec::new();
    // 文本缓冲：栈内每个元素共享一个缓冲，只在「离开文本承载元素」时收口。
    let mut buf = String::new();

    let mut rest: &str = body.as_str();
    // 逐 token 扫描：<tag ...> / </tag> / 文本
    while let Some(lt) = rest.find('<') {
        let text = &rest[..lt];
        if !text.trim().is_empty() && stack.is_empty() {
            return Err(format!("根元素之前出现文本: {:?}", text.trim()));
        }
        if !stack.is_empty() {
            buf.push_str(text);
        }
        rest = &rest[lt..];

        let Some(gt) = rest.find('>') else {
            return Err("标签未闭合（缺少 '>'）".into());
        };
        let raw_tag = &rest[1..gt];
        rest = &rest[gt + 1..];
        let raw_tag = raw_tag.trim();

        if let Some(name) = raw_tag.strip_prefix('/') {
            // 结束标签：必须与栈顶一致
            let name = name.trim().to_string();
            let Some(top) = stack.pop() else {
                return Err(format!("意外的结束标签 </{name}>"));
            };
            if top != name {
                return Err(format!("结束标签 </{name}> 与当前元素 <{top}> 不匹配"));
            }
            // 收口：把缓冲中属于本元素的文本落到 out
            match name.as_str() {
                "system-instruction" => {
                    if !buf.trim().is_empty() {
                        return Err("根元素不允许直接文本内容".into());
                    }
                }
                "role" | "tools" => flush_top(&name, &mut buf, &mut out),
                other => return Err(format!("未处理的结束标签 </{other}>")),
            }
            buf.clear();
            continue;
        }

        // 开始标签
        let (name, attrs) = split_tag(raw_tag);
        match stack.len() {
            0 => {
                // 根元素
                if name != "system-instruction" {
                    return Err(format!("根元素必须是 <system-instruction>，实为 <{name}>"));
                }
                check_root_attrs(&attrs)?;
                stack.push(name);
            }
            1 => {
                // 顶层元素
                if !TOP_ELEMENTS.contains(&name.as_str()) {
                    return Err(format!("未知顶层元素 <{name}>（允许: {TOP_ELEMENTS:?}）"));
                }
                if seen_top.contains(&name) {
                    return Err(format!("顶层元素 <{name}> 重复出现"));
                }
                check_no_attrs(&name, &attrs)?;
                seen_top.push(name.clone());
                buf.clear();
                stack.push(name);
            }
            _ => return Err(format!("嵌套过深（不支持子层级）: <{name}>")),
        }
    }

    if !stack.is_empty() {
        return Err(format!("元素 <{}> 未闭合", stack[stack.len() - 1]));
    }
    if !rest.trim().is_empty() {
        return Err("根元素之后存在多余内容".into());
    }
    Ok(out)
}

/// 去除 XML 声明与注释；注释未闭合报错。
fn strip_comments(xml: &str) -> Result<String, String> {
    let mut s = xml.to_string();
    // 声明（可选，仅首部）
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix("<?") {
        if let Some(end) = rest.find("?>") {
            let consumed = s.len() - trimmed.len() + 2 + end + 2;
            s = s[consumed..].to_string();
        }
    }
    // 注释：循环剥离
    while let Some(start) = s.find("<!--") {
        let Some(end) = s[start + 4..].find("-->") else {
            return Err("注释未闭合（缺少 '-->'）".into());
        };
        s.replace_range(start..start + 4 + end + 3, "");
    }
    Ok(s)
}

/// 拆分标签为 (名称, 属性串)。
fn split_tag(tag: &str) -> (String, String) {
    match tag.find(char::is_whitespace) {
        Some(i) => (tag[..i].trim().to_string(), tag[i..].trim().to_string()),
        None => (tag.trim().to_string(), String::new()),
    }
}

/// 根元素属性校验：必须 `version="1"`。
fn check_root_attrs(attrs: &str) -> Result<(), String> {
    let attrs = attrs.trim().trim_end_matches('/').trim();
    if attrs.is_empty() {
        return Err("根元素缺少 version 属性（必须为 \"1\"）".into());
    }
    // 只允许 version 属性
    let mut version: Option<String> = None;
    for kv in attrs.split_whitespace() {
        let Some((k, v)) = kv.split_once('=') else {
            return Err(format!("非法属性: {kv:?}"));
        };
        if k != "version" {
            return Err(format!("根元素出现未知属性: {k}"));
        }
        version = Some(v.trim().trim_matches('"').trim_matches('\'').to_string());
    }
    match version.as_deref() {
        Some("1") => Ok(()),
        Some(v) => Err(format!("不支持的 version: {v}（只支持 \"1\"）")),
        None => Err("根元素缺少 version 属性".into()),
    }
}

/// 非根元素的属性校验：role/tools 都不接受属性。
fn check_no_attrs(name: &str, attrs: &str) -> Result<(), String> {
    let attrs = attrs.trim();
    if attrs.is_empty() || attrs == "/" {
        Ok(())
    } else {
        Err(format!("元素 <{name}> 不允许属性: {attrs:?}"))
    }
}

/// 收口一个顶层元素的文本。
fn flush_top(top: &str, buf: &mut String, out: &mut SystemInstruction) {
    match top {
        "role" => {
            let text = buf.trim();
            out.role = if text.is_empty() { None } else { Some(text.to_string()) };
        }
        "tools" => out.tools = parse_items(buf),
        _ => unreachable!("已由 parse 校验过顶层元素名"),
    }
    buf.clear();
}

/// 把文本节点解析为条款列表：逐行，去 `-`/`*`/`+` 前缀，丢弃空行。
fn parse_items(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| {
            let t = l.trim();
            for b in ['-', '*', '+'] {
                if let Some(rest) = t.strip_prefix(b) {
                    return rest.trim().to_string();
                }
            }
            t.to_string()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 内置xml通过契约校验() {
        let si = parse(BUILTIN_XML).expect("内置 system-instruction.xml 必须通过契约校验");
        assert!(si.role.as_deref().unwrap_or("").contains("你是 Coder"));
        assert!(si.tools.iter().any(|s| s.contains("并行发起互不依赖的工具调用")));
        assert!(si.tools.iter().any(|s| s.contains("必须先确认")));
    }

    #[test]
    fn builtin_解析成功() {
        let si = builtin();
        assert!(si.role.is_some());
        assert!(!si.tools.is_empty());
    }

    #[test]
    fn 完整文档解析两层() {
        let xml = r#"<?xml version="1.0"?>
<system-instruction version="1">
  <role>你是测试助手。</role>
  <tools>- 先确认路径。
- 失败重试。</tools>
</system-instruction>"#;
        let si = parse(xml).unwrap();
        assert_eq!(si.role.as_deref(), Some("你是测试助手。"));
        assert_eq!(si.tools, vec!["先确认路径。", "失败重试。"]);
    }

    #[test]
    fn 空节为none或空vec() {
        let xml = r#"<system-instruction version="1">
  <role></role>
  <tools></tools>
</system-instruction>"#;
        let si = parse(xml).unwrap();
        assert!(si.role.is_none());
        assert!(si.tools.is_empty());
    }

    #[test]
    fn 注释与无符号行兼容() {
        let xml = r#"<system-instruction version="1">
  <!-- 这是注释 -->
  <tools>
这是无符号的一行
- 带符号的一条
  </tools>
</system-instruction>"#;
        let si = parse(xml).unwrap();
        assert_eq!(si.tools, vec!["这是无符号的一行", "带符号的一条"]);
    }

    #[test]
    fn 未知元素报错() {
        let xml = r#"<system-instruction version="1"><bogus>x</bogus></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("未知顶层元素"));
        // 旧的 rules 元素现已不允许
        let xml2 = r#"<system-instruction version="1"><rules><security>x</security></rules></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("未知顶层元素"));
    }

    #[test]
    fn 未知属性报错() {
        let xml = r#"<system-instruction version="1"><role x="1">r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不允许属性"));
    }

    #[test]
    fn 未知版本报错() {
        let xml = r#"<system-instruction version="2"><role>r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不支持的 version"));
        let xml2 = r#"<system-instruction><role>r</role></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("version"));
    }

    #[test]
    fn 重复元素报错() {
        let xml = r#"<system-instruction version="1"><role>a</role><role>b</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("重复出现"));
    }

    #[test]
    fn 根元素错误报错() {
        let xml = r#"<wrong version="1"></wrong>"#;
        assert!(parse(xml).unwrap_err().contains("根元素必须是"));
        let xml2 = r#"<system-instruction version="1"><role>x</role>"#;
        assert!(parse(xml2).unwrap_err().contains("未闭合"));
    }

    #[test]
    fn 逐字节稳定() {
        let a = parse(BUILTIN_XML).unwrap();
        let b = parse(BUILTIN_XML).unwrap();
        assert_eq!(a, b);
    }
}
