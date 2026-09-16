//! 系统指令（system-instruction.xml）：把 system 段的**软内容**从 Rust 代码分离到 XML。
//!
//! # 定位
//!
//! 本模块只服务**内置** XML —— 编译时经 `include_str!` 内嵌进 exe。
//! 它承载的是「这个智能体是谁」这类**可替换的软内容**（身份与人格），
//! 而非不可丢失的工程事实：后者固化在 [`crate::hard_facts`]，与本模块无关。
//!
//! **内容不做校验**：`<role>` 是身份陈述，外部文件可整段覆盖它，
//! 因此对它施加措辞黑名单、字数上限或结构要求都没有意义
//! （用户替换后照样绕过）。只校验**结构**：根元素正确、`<role>` 存在且非空。
//!
//! # 结构（最简单的形态：只有 role）
//!
//! ```xml
//! <?xml version="1.0" encoding="UTF-8"?>
//! <system-instruction version="2">
//!   <role>…身份与人格正文，保留换行…</role>
//! </system-instruction>
//! ```
//!
//! `<role>` 是**唯一**的顶层元素，必需且非空（纯空白视为缺失 → `Err`）。
//! 历史上曾支持 `<section id="…">` 行为规范分段，已移除：硬事实改由代码常量承载
//! （见 [`crate::hard_facts`]），XML 只保留可替换的身份正文，避免两处表达同一事实。
//!
//! # 为什么不再有外部覆盖
//!
//! XML 本身**无外部覆盖入口**（不读 `.coder/` 或 `<数据目录>/` 下的同名文件）。
//! 身份与追加段仍保留为外部文件（见 `identity.rs`）：`.coder/system.md`（默认身份，覆盖 `<role>`）
//! 与 `.coder/system_append.md`（追加段，作为「自定义指令」段紧跟角色段之后注入）。
//!
//! # 契约（[`parse`] 严格校验）
//!
//! - 根元素 `<system-instruction version="2">`。
//! - 顶层只允许 `<role>`（必需，非空，至多一次）。
//! - 未知元素/属性、未知版本、重复元素、DOCTYPE/CDATA/处理指令 → `Err`。
//! - `<role>` 保留原始换行；纯空白视为缺失（违反「必需非空」契约 → `Err`）。
//!
//! # 依赖
//!
//! 手写极简解析（不引第三方 XML 框架）：文件由工程维护、结构受契约约束，
//! 只需覆盖「单层元素 + 文本节点 + 注释」这一子集，避免为一个小文件引入重依赖。

/// 内置系统指令（编译进 exe，唯一来源）。
pub const BUILTIN_XML: &str = include_str!("../resources/system-instruction.xml");

/// 契约版本（根元素 `version` 属性必须等于此值）。
pub const CONTRACT_VERSION: &str = "2";

/// 解析结果：角色正文。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemInstruction {
    /// 身份与目标段正文（`<role>`，保留原始换行；空白视为缺失）。
    pub role: Option<String>,
}

/// 加载并解析**内置**系统指令。解析失败即工程 bug，直接 panic（暴露在测试/启动）。
pub fn builtin() -> SystemInstruction {
    let si = parse(BUILTIN_XML)
        .unwrap_or_else(|e| panic!("内置 system-instruction.xml 解析失败（工程 bug）: {e}"));
    tracing::debug!(has_role = si.role.is_some(), "内置系统指令解析完成");
    si
}

/// 契约允许的顶层元素（只有角色）。
const TOP_ELEMENTS: &[&str] = &["role"];

/// 极简 XML 解析 + 契约校验（纯函数，便于单测）。
///
/// 支持子集：声明行、注释 `<!-- -->`、单层元素、文本节点。
/// 返回 `Err(原因)` 表示违反契约（调用方应视为工程错误）。
pub fn parse(xml: &str) -> Result<SystemInstruction, String> {
    let mut out = SystemInstruction::default();
    // 是否已出现 `<role>`（重复即违反契约）
    let mut role_seen = false;

    // 去除 XML 声明与注释（注释可跨行；声明仅首行），并拒绝危险构造
    let body = strip_comments_and_decl(xml)?;
    // 元素栈：root → role。仅这两层（无嵌套子元素）。
    let mut stack: Vec<String> = Vec::new();
    // 文本缓冲：只在「离开文本承载元素」时收口。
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
        let raw_tag = rest[1..gt].trim().to_string();
        rest = &rest[gt + 1..];

        if let Some(name) = raw_tag.strip_prefix('/') {
            // 结束标签：必须与栈顶一致
            let name = name.trim().to_string();
            if name.is_empty() {
                return Err("空结束标签 </>".into());
            }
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
                "role" => flush_role(&mut buf, &mut out),
                other => return Err(format!("未处理的结束标签 </{other}>")),
            }
            buf.clear();
            continue;
        }

        // 开始标签
        let (name, attrs) = split_tag(&raw_tag);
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
                // 顶层元素；根元素下不得有裸文本（收口前检查）
                if !buf.trim().is_empty() {
                    return Err("根元素不允许直接文本内容".into());
                }
                if !TOP_ELEMENTS.contains(&name.as_str()) {
                    return Err(format!("未知顶层元素 <{name}>（允许: {TOP_ELEMENTS:?}）"));
                }
                if role_seen {
                    return Err("顶层元素 <role> 重复出现".into());
                }
                role_seen = true;
                check_no_attrs(&name, &attrs)?;
                buf.clear();
                stack.push(name);
            }
            _ => return Err(format!("嵌套过深（不支持子层级）: <{name}>")),
        }
    }

    if !stack.is_empty() {
        return Err(format!("元素 <{}> 未闭合", stack.last().unwrap()));
    }
    if !rest.trim().is_empty() {
        return Err("根元素之后存在多余内容".into());
    }
    if out.role.as_deref().unwrap_or("").trim().is_empty() {
        return Err("缺少 <role> 或 <role> 为空（契约要求 role 必需且非空）".into());
    }
    Ok(out)
}

/// 收口 `<role>` 文本。
fn flush_role(buf: &mut String, out: &mut SystemInstruction) {
    let text = buf.trim();
    out.role = if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    };
    buf.clear();
}

/// 去除 XML 声明与注释；注释未闭合报错；拒绝 DOCTYPE / CDATA / 处理指令。
fn strip_comments_and_decl(xml: &str) -> Result<String, String> {
    let mut s = xml.to_string();
    // 声明（可选，仅首部）
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix("<?") {
        if let Some(end) = rest.find("?>") {
            let consumed = s.len() - trimmed.len() + 2 + end + 2;
            s = s[consumed..].to_string();
        } else {
            return Err("处理指令未闭合（缺少 '?>'）".into());
        }
    }
    // 注释：循环剥离
    while let Some(start) = s.find("<!--") {
        let Some(end) = s[start + 4..].find("-->") else {
            return Err("注释未闭合（缺少 '-->'）".into());
        };
        s.replace_range(start..start + 4 + end + 3, "");
    }
    // 危险构造（解析器不支持，静默误吞会产出错误文案）
    for bad in ["<!DOCTYPE", "<!doctype", "<![CDATA[", "<?"] {
        if s.contains(bad) {
            return Err(format!("不支持的结构: {bad}"));
        }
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

/// 严格解析属性串为 `(名, 值)` 列表。
///
/// 只接受 `name="value"` / `name='value'`（引号必须配对、值内允许空格），
/// 属性之间必须有空白分隔。任何偏差（缺 `=`、属性名含空白、值缺引号、引号未闭合、
/// 末尾有多余字符）都返回 `Err`——不做「尽力猜测」，避免把畸形文档静默解析成错误文案。
fn parse_attrs(attrs: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            return Err(format!("非法属性: {rest:?}（缺少 '=' 或值）"));
        };
        let key = rest[..eq].trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            return Err(format!("非法属性: {:?}（属性名不合法）", rest[..eq].trim()));
        }
        let after = rest[eq + 1..].trim_start();
        let Some(quote) = after.chars().next() else {
            return Err(format!("元素属性 {key} 缺值"));
        };
        if quote != '"' && quote != '\'' {
            return Err(format!("元素属性 {key} 的值缺引号"));
        }
        let inner = &after[1..];
        let Some(endq) = inner.find(quote) else {
            return Err(format!("元素属性 {key} 引号未闭合"));
        };
        out.push((key.to_string(), inner[..endq].to_string()));
        rest = inner[endq + 1..].trim_start();
    }
    Ok(out)
}

/// 从属性串中取指定属性值。
fn attr_value(attrs: &str, key: &str) -> Option<String> {
    parse_attrs(attrs)
        .ok()?
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

/// 根元素属性校验：必须 `version="2"`，且只允许该属性。
fn check_root_attrs(attrs: &str) -> Result<(), String> {
    let attrs = attrs.trim().trim_end_matches('/').trim();
    if attrs.is_empty() {
        return Err(format!(
            "根元素缺少 version 属性（必须为 \"{CONTRACT_VERSION}\"）"
        ));
    }
    check_attrs_only("system-instruction", attrs, &["version"])?;
    match attr_value(attrs, "version").as_deref() {
        Some(v) if v == CONTRACT_VERSION => Ok(()),
        Some(v) => Err(format!(
            "不支持的 version: {v}（只支持 \"{CONTRACT_VERSION}\"）"
        )),
        None => Err("根元素缺少 version 属性".into()),
    }
}

/// 属性白名单校验：属性串必须为合法 `key="value"` 形态，且键在 `allowed` 内。
fn check_attrs_only(name: &str, attrs: &str, allowed: &[&str]) -> Result<(), String> {
    for (k, _) in parse_attrs(attrs)? {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("元素 <{name}> 出现未知属性: {k}"));
        }
    }
    Ok(())
}

/// 非根、无属性元素的校验：`role` 不接受任何属性。
fn check_no_attrs(name: &str, attrs: &str) -> Result<(), String> {
    let attrs = attrs.trim();
    if attrs.is_empty() || attrs == "/" {
        Ok(())
    } else {
        Err(format!("元素 <{name}> 不允许属性: {attrs:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 内置xml通过契约校验() {
        let si = parse(BUILTIN_XML).expect("内置 system-instruction.xml 必须通过契约校验");
        assert!(si.role.is_some(), "内置提示词必须带 role");
    }

    #[test]
    fn builtin_解析成功() {
        let si = builtin();
        assert!(si.role.is_some());
    }

    #[test]
    fn 最小文档解析() {
        let xml = r#"<?xml version="1.0"?><system-instruction version="2"><role>你是测试助手。</role></system-instruction>"#;
        let si = parse(xml).unwrap();
        assert_eq!(si.role.as_deref(), Some("你是测试助手。"));
    }

    /// role 保留原始换行（身份正文是多行 Markdown，不能被压平）。
    #[test]
    fn role保留换行() {
        let xml =
            "<system-instruction version=\"2\"><role>第一行\n第二行</role></system-instruction>";
        let si = parse(xml).unwrap();
        assert!(si.role.unwrap().contains('\n'));
    }

    #[test]
    fn 缺失role报错() {
        let xml = r#"<system-instruction version="2"></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("role"));
    }

    #[test]
    fn 空白role报错() {
        let xml = r#"<system-instruction version="2"><role>   </role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("role"));
    }

    #[test]
    fn role重复报错() {
        let xml =
            r#"<system-instruction version="2"><role>a</role><role>b</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("重复"));
    }

    #[test]
    fn 注释兼容() {
        let xml = r#"<system-instruction version="2">
  <!-- 这是注释 -->
  <role>r</role>
</system-instruction>"#;
        assert_eq!(parse(xml).unwrap().role.as_deref(), Some("r"));
    }

    /// 历史上支持过的 <section> 已移除：现在必须被拒绝，防止有人把它加回来。
    #[test]
    fn section已废弃且报错() {
        let xml = r#"<system-instruction version="2"><role>r</role><section id="output" title="O">- o</section></system-instruction>"#;
        assert!(
            parse(xml).unwrap_err().contains("未知顶层元素"),
            "<section> 已废弃，必须报错"
        );
    }

    #[test]
    fn 未知元素报错() {
        let xml = r#"<system-instruction version="2"><role>r</role><bogus>x</bogus></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("未知顶层元素"));
    }

    #[test]
    fn 未知属性报错() {
        let xml = r#"<system-instruction version="2"><role x="1">r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不允许属性"));
    }

    #[test]
    fn 未知版本报错() {
        let xml = r#"<system-instruction version="1"><role>r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不支持的 version"));
        let xml2 = r#"<system-instruction><role>r</role></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("version"));
    }

    #[test]
    fn 根元素错误报错() {
        let xml = r#"<wrong version="2"></wrong>"#;
        assert!(parse(xml).unwrap_err().contains("根元素必须是"));
        let xml2 = r#"<system-instruction version="2"><role>x</role>"#;
        assert!(parse(xml2).unwrap_err().contains("未闭合"));
    }

    #[test]
    fn 根元素之前文本报错() {
        let xml = r#"前导文本<system-instruction version="2"><role>r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("根元素之前出现文本"));
    }

    #[test]
    fn 根元素直接文本报错() {
        let xml = r#"<system-instruction version="2">裸文本<role>r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("根元素不允许直接文本内容"));
    }

    #[test]
    fn 嵌套过深报错() {
        let xml =
            r#"<system-instruction version="2"><role><inner>x</inner></role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("嵌套过深"));
    }

    #[test]
    fn 根元素之后多余内容报错() {
        let xml = r#"<system-instruction version="2"><role>r</role></system-instruction> 尾巴"#;
        assert!(parse(xml).unwrap_err().contains("根元素之后存在多余内容"));
    }

    #[test]
    fn 未处理的结束标签报错() {
        let xml = r#"<system-instruction version="2"><role>r</role></weird></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("结束标签"));
    }

    #[test]
    fn 注释未闭合报错() {
        let xml =
            r#"<system-instruction version="2"><!-- 未闭合 <role>r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("注释未闭合"));
    }

    #[test]
    fn 危险构造报错() {
        let xml =
            r#"<system-instruction version="2"><role>r</role><!DOCTYPE x></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不支持的结构"));
    }

    #[test]
    fn 逐字节稳定() {
        let a = parse(BUILTIN_XML).unwrap();
        let b = parse(BUILTIN_XML).unwrap();
        assert_eq!(a, b);
    }
}
