//! 系统指令（system-instruction.xml）：把 system 段的固定文案从 Rust 代码分离到 XML。
//!
//! # 定位（工程内部资源）
//!
//! 本模块只服务**内置** XML —— 编译时经 `include_str!` 内嵌进 exe，
//! 是 system 段固定文案的**唯一事实源**。不读取任何外部文件、不做运行时容错：
//! 内容在编译期就固定，解析失败即 bug，由单元测试在编译期暴露（[`parse`] 返回 `Err`）。
//!
//! # 结构（version 2）
//!
//! XML 承载两块内容：
//! - `<role>`：**角色**（身份与目标，整段正文，保留换行）。必需且非空。
//! - `<section id="…" title="…">`：**行为规范分段**，正文逐行解析为条款。
//!
//! **顺序与文案分离**：[`SECTION_ORDER`] 是分段渲染顺序的唯一定义（Rust），
//! `title` 与条款文案在 XML。因此文件里 section 的书写顺序**不影响**输出，
//! 输出顺序始终由 [`SECTION_ORDER`] 决定；`parse` 结果也按该顺序归一化排序。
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
//! - 顶层只允许 `<role>`（必需，非空）与 `<section>`（可选，多个）。
//! - `<section>` 必须带 `id`（[`SECTION_ORDER`] 闭集）与非空 `title`；同一 `id` 至多一次。
//! - 未知元素/属性、未知版本、重复元素、DOCTYPE/CDATA/处理指令 → `Err`。
//! - `<section>` 文本节点逐行：`- 条款` 或普通行各算一条；空行忽略。
//! - `<role>` 保留原始换行；纯空白视为缺失（违反「必需非空」契约 → `Err`）。
//! - 长度/数量上限见本文件顶部常量（`MAX_*`）。
//!
//! # 依赖
//!
//! 手写极简解析（不引第三方 XML 框架）：文件由工程维护、结构受契约约束，
//! 只需覆盖「单层嵌套 + 文本节点 + 注释 + 属性」这一子集，避免为一个小文件引入重依赖。

/// 内置系统指令（编译进 exe，唯一来源）。
pub const BUILTIN_XML: &str = include_str!("../resources/system-instruction.xml");

/// 契约版本（根元素 `version` 属性必须等于此值）。
pub const CONTRACT_VERSION: &str = "2";

/// 分段渲染顺序的**唯一定义**：`(id, 说明)`。
///
/// - 顺序：数组顺序即 system 段内分段顺序（XML 里 section 的书写顺序不影响输出）。
/// - 闭集：XML 只能出现这些 `id`；未知 `id` → [`parse`] 报错。
/// - `title` 不在此表（文案在 XML）；此表只保证「有哪些段、按什么顺序」。
pub const SECTION_ORDER: &[(&str, &str)] = &[
    ("discipline", "执行纪律"),
    ("progress", "状态与进度"),
    ("safety", "安全边界"),
    ("output", "输出规范"),
];

/// `<role>` 正文最大字符数（防单段膨胀）。
pub const MAX_ROLE_CHARS: usize = 4000;
/// 最多允许的分段数（≤ [`SECTION_ORDER`] 长度）。
pub const MAX_SECTION_COUNT: usize = SECTION_ORDER.len();
/// 单个分段最多条款数。
pub const MAX_ITEMS_PER_SECTION: usize = 64;
/// 单条条款最大字符数。
pub const MAX_ITEM_CHARS: usize = 300;
/// 全部条款合计最大字符数。
pub const MAX_TOTAL_ITEM_CHARS: usize = 8000;

/// 一个行为规范分段：`id`（闭集）+ `title`（文案）+ 条款列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// 分段标识（取自 [`SECTION_ORDER`] 闭集）。
    pub id: String,
    /// 分段标题（渲染为 `## {title}`）。
    pub title: String,
    /// 条款（逐行解析，已剥离列表符号）。
    pub items: Vec<String>,
}

/// 解析结果：角色 + 行为规范分段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemInstruction {
    /// 身份与目标段正文（`<role>`，保留原始换行；空白视为缺失）。
    pub role: Option<String>,
    /// 行为规范分段（已按 [`SECTION_ORDER`] 归一化排序）。
    pub sections: Vec<Section>,
}

impl SystemInstruction {
    /// 按 `id` 取分段。
    pub fn section(&self, id: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.id == id)
    }

    /// 全部条款的扁平迭代器（供编写纪律校验）。
    pub fn all_items(&self) -> impl Iterator<Item = &str> {
        self.sections.iter().flat_map(|s| s.items.iter().map(|i| i.as_str()))
    }
}

/// 加载并解析**内置**系统指令。解析失败即工程 bug，直接 panic（暴露在测试/启动）。
///
/// 解析成功后做一次**启动期自检**：登记在 [`SECTION_ORDER`] 的分段必须都存在且非空
/// （防止代码登记了新分段而 XML 忘了写正文——那种情况会静默少一段规范）。
pub fn builtin() -> SystemInstruction {
    let si =
        parse(BUILTIN_XML).unwrap_or_else(|e| panic!("内置 system-instruction.xml 解析失败（工程 bug）: {e}"));
    for (id, _) in SECTION_ORDER {
        let ok = si.section(id).map(|s| !s.items.is_empty()).unwrap_or(false);
        if !ok {
            panic!("内置 system-instruction.xml 缺少分段 {id} 或该段无条款（工程 bug）");
        }
    }
    tracing::debug!(
        sections = si.sections.len(),
        clauses = si.all_items().count(),
        "内置系统指令解析完成"
    );
    si
}

/// 契约允许的顶层元素（角色 / 行为规范分段）。
const TOP_ELEMENTS: &[&str] = &["role", "section"];

/// 判断分段 `id` 是否在闭集内。
fn known_section(id: &str) -> bool {
    SECTION_ORDER.iter().any(|(k, _)| *k == id)
}

/// 极简 XML 解析 + 契约校验（纯函数，便于单测）。
///
/// 支持子集：声明行、注释 `<!-- -->`、单层元素、文本节点、元素属性。
/// 返回 `Err(原因)` 表示违反契约（调用方应视为工程错误）。
pub fn parse(xml: &str) -> Result<SystemInstruction, String> {
    let mut out = SystemInstruction::default();
    // 已见分段 id —— 重复即违反契约
    let mut seen_ids: Vec<String> = Vec::new();
    // 是否已出现 `<role>`（重复即违反契约）
    let mut role_seen = false;
    // 待收口的分段 (id, title)：`<section>` 文本在其结束标签处收口
    let mut pending_section: Option<(String, String)> = None;

    // 去除 XML 声明与注释（注释可跨行；声明仅首行），并拒绝危险构造
    let body = strip_comments_and_decl(xml)?;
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
                "role" => flush_role(&mut buf, &mut out)?,
                "section" => {
                    let Some((id, title)) = pending_section.take() else {
                        return Err("分段收口缺少 id（内部状态错误）".into());
                    };
                    let items = parse_items(&buf);
                    out.sections.push(Section { id, title, items });
                }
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
                if name == "role" {
                    if role_seen {
                        return Err("顶层元素 <role> 重复出现".into());
                    }
                    role_seen = true;
                    check_no_attrs(&name, &attrs)?;
                    buf.clear();
                    stack.push(name);
                } else {
                    // section：先严格校验属性形态（畸形 → "非法属性"/"缺引号"），再取 id/title
                    let vals = parse_attrs(&attrs)
                        .map_err(|e| format!("元素 <section> {e}"))?;
                    for (k, _) in &vals {
                        if k != "id" && k != "title" {
                            return Err(format!("元素 <section> 出现未知属性: {k}"));
                        }
                    }
                    let id = vals
                        .iter()
                        .find(|(k, _)| k == "id")
                        .map(|(_, v)| v.clone())
                        .ok_or_else(|| "分段 <section> 缺少 id 属性".to_string())?;
                    if !known_section(&id) {
                        let allowed: Vec<&str> = SECTION_ORDER.iter().map(|(k, _)| *k).collect();
                        return Err(format!("未知分段 id: {id}（允许: {allowed:?}）"));
                    }
                    if seen_ids.contains(&id) {
                        return Err(format!("分段 id 重复出现: {id}"));
                    }
                    let title = vals
                        .iter()
                        .find(|(k, _)| k == "title")
                        .map(|(_, v)| v.clone())
                        .ok_or_else(|| format!("分段 <section id=\"{id}\"> 缺少 title 属性"))?;
                    if title.trim().is_empty() {
                        return Err(format!("分段 <section id=\"{id}\"> 的 title 为空"));
                    }
                    seen_ids.push(id.clone());
                    // 分段文本在离开 <section> 时收口
                    pending_section = Some((id, title.trim().to_string()));
                    buf.clear();
                    stack.push(name);
                }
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
    normalize(&mut out)?;
    Ok(out)
}

/// 归一化：按 [`SECTION_ORDER`] 排序，并校验上限。
fn normalize(out: &mut SystemInstruction) -> Result<(), String> {
    let role = out.role.as_deref().unwrap_or("").trim();
    if role.is_empty() {
        return Err("缺少 <role> 或 <role> 为空（契约要求 role 必需且非空）".into());
    }
    if role.chars().count() > MAX_ROLE_CHARS {
        return Err(format!("<role> 超过上限 {MAX_ROLE_CHARS} 字符"));
    }
    let mut total = 0usize;
    if out.sections.len() > MAX_SECTION_COUNT {
        return Err(format!("分段数超过上限 {MAX_SECTION_COUNT}"));
    }
    for sec in &out.sections {
        if sec.items.len() > MAX_ITEMS_PER_SECTION {
            return Err(format!("分段 {} 条款数超过上限 {MAX_ITEMS_PER_SECTION}", sec.id));
        }
        for it in &sec.items {
            if it.chars().count() > MAX_ITEM_CHARS {
                return Err(format!("条款超过上限 {MAX_ITEM_CHARS} 字符: {it}"));
            }
            total += it.chars().count();
        }
    }
    if total > MAX_TOTAL_ITEM_CHARS {
        return Err(format!("条款合计超过上限 {MAX_TOTAL_ITEM_CHARS} 字符"));
    }
    // 按 SECTION_ORDER 归一化排序（XML 书写顺序不影响输出）
    out.sections.sort_by_key(|s| {
        SECTION_ORDER.iter().position(|(k, _)| *k == s.id).unwrap_or(usize::MAX)
    });
    Ok(())
}

/// 收口 `<role>` 文本。
fn flush_role(buf: &mut String, out: &mut SystemInstruction) -> Result<(), String> {
    let text = buf.trim();
    out.role = if text.is_empty() { None } else { Some(text.to_string()) };
    buf.clear();
    Ok(())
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
        return Err(format!("根元素缺少 version 属性（必须为 \"{CONTRACT_VERSION}\"）"));
    }
    check_attrs_only("system-instruction", attrs, &["version"])?;
    match attr_value(attrs, "version").as_deref() {
        Some(v) if v == CONTRACT_VERSION => Ok(()),
        Some(v) => Err(format!("不支持的 version: {v}（只支持 \"{CONTRACT_VERSION}\"）")),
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

/// 把文本节点解析为条款列表：逐行，循环剥离 `-`/`*`/`+` 前缀，丢弃空行。
fn parse_items(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let mut t = l;
            // 循环剥离：`-- 条款` / `-* 条款` 等重复前缀只保留正文
            loop {
                let stripped = t.trim_start();
                let mut changed = false;
                for b in ['-', '*', '+'] {
                    if let Some(rest) = stripped.strip_prefix(b) {
                        t = rest;
                        changed = true;
                        break;
                    }
                }
                if !changed {
                    t = stripped;
                    break;
                }
            }
            t.trim().to_string()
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
        let ids: Vec<&str> = si.sections.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["discipline", "progress", "safety", "output"], "分段应为 SECTION_ORDER 顺序");
        let safety = si.section("safety").unwrap();
        assert!(safety.title == "安全边界");
        assert!(safety.items.iter().any(|s| s.contains("必须先取得用户同意")), "缺确认条款");
    }

    #[test]
    fn builtin_解析成功() {
        let si = builtin();
        assert!(si.role.is_some());
        assert!(!si.sections.is_empty());
    }

    #[test]
    fn 完整文档解析两层() {
        let xml = r#"<?xml version="1.0"?>
<system-instruction version="2">
  <role>你是测试助手。</role>
  <section id="output" title="输出规范">- 先确认路径。
- 失败重试。</section>
</system-instruction>"#;
        let si = parse(xml).unwrap();
        assert_eq!(si.role.as_deref(), Some("你是测试助手。"));
        assert_eq!(si.section("output").unwrap().items, vec!["先确认路径。", "失败重试。"]);
    }

    #[test]
    fn 分段书写顺序不影响输出() {
        let a = r#"<system-instruction version="2"><role>x</role>
<section id="output" title="O">- o</section>
<section id="discipline" title="D">- d</section></system-instruction>"#;
        let b = r#"<system-instruction version="2"><role>x</role>
<section id="discipline" title="D">- d</section>
<section id="output" title="O">- o</section></system-instruction>"#;
        assert_eq!(parse(a).unwrap(), parse(b).unwrap(), "输出顺序应只由 SECTION_ORDER 决定");
    }

    #[test]
    fn 空分段为空_vec() {
        let xml = r#"<system-instruction version="2">
  <role>r</role>
  <section id="output" title="输出规范"></section>
</system-instruction>"#;
        let si = parse(xml).unwrap();
        assert!(si.section("output").unwrap().items.is_empty());
    }

    #[test]
    fn 缺失role报错() {
        let xml = r#"<system-instruction version="2"><section id="output" title="O">- o</section></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("role"));
    }

    #[test]
    fn 空白role报错() {
        let xml = r#"<system-instruction version="2"><role>   </role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("role"));
    }

    #[test]
    fn 注释与无符号行兼容() {
        let xml = r#"<system-instruction version="2">
  <!-- 这是注释 -->
  <role>r</role>
  <section id="output" title="O">
这是无符号的一行
- 带符号的一条
  </section>
</system-instruction>"#;
        let si = parse(xml).unwrap();
        assert_eq!(si.section("output").unwrap().items, vec!["这是无符号的一行", "带符号的一条"]);
    }

    #[test]
    fn 列表前缀循环剥离() {
        let xml = r#"<system-instruction version="2"><role>r</role>
<section id="output" title="O">-- 双横线
-* 混合前缀
+ 加号</section></system-instruction>"#;
        let si = parse(xml).unwrap();
        assert_eq!(si.section("output").unwrap().items, vec!["双横线", "混合前缀", "加号"]);
    }

    #[test]
    fn 未知元素报错() {
        let xml = r#"<system-instruction version="2"><role>r</role><bogus>x</bogus></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("未知顶层元素"));
        let xml2 = r#"<system-instruction version="2"><role>r</role><tools><x>y</x></tools></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("未知顶层元素"));
    }

    #[test]
    fn 未知属性报错() {
        let xml = r#"<system-instruction version="2"><role x="1">r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不允许属性"));
    }

    #[test]
    fn 分段非法属性形态报错() {
        // 缺 '=' 
        let xml = r#"<system-instruction version="2"><role>r</role><section id title="O">- o</section></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("非法属性"));
        // 值缺引号
        let xml2 = r#"<system-instruction version="2"><role>r</role><section id=output title="O">- o</section></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("缺引号"));
    }

    #[test]
    fn 未知版本报错() {
        let xml = r#"<system-instruction version="1"><role>r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不支持的 version"));
        let xml2 = r#"<system-instruction><role>r</role></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("version"));
    }

    #[test]
    fn 未知与重复分段id报错() {
        let xml = r#"<system-instruction version="2"><role>r</role><section id="bogus" title="B">- b</section></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("未知分段 id"));
        let xml2 = r#"<system-instruction version="2"><role>r</role>
<section id="output" title="O">- a</section><section id="output" title="O2">- b</section></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("重复出现"));
    }

    #[test]
    fn 分段缺id或title报错() {
        let xml = r#"<system-instruction version="2"><role>r</role><section title="O">- o</section></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("缺少 id"));
        let xml2 = r#"<system-instruction version="2"><role>r</role><section id="output">- o</section></system-instruction>"#;
        assert!(parse(xml2).unwrap_err().contains("缺少 title"));
        let xml3 = r#"<system-instruction version="2"><role>r</role><section id="output" title="">- o</section></system-instruction>"#;
        assert!(parse(xml3).unwrap_err().contains("title 为空"));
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
        let xml = r#"<system-instruction version="2"><role>r</role><section id="output" title="O"><inner>x</inner></section></system-instruction>"#;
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
        let xml = r#"<system-instruction version="2"><!-- 未闭合 <role>r</role></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("注释未闭合"));
    }

    #[test]
    fn 危险构造报错() {
        let xml = r#"<system-instruction version="2"><role>r</role><!DOCTYPE x></system-instruction>"#;
        assert!(parse(xml).unwrap_err().contains("不支持的结构"));
    }

    #[test]
    fn 超长条款报错() {
        let long = "а".repeat(MAX_ITEM_CHARS + 1);
        let xml = format!("<system-instruction version=\"2\"><role>r</role><section id=\"output\" title=\"O\">- {long}</section></system-instruction>");
        assert!(parse(&xml).unwrap_err().contains("条款超过上限"));
    }

    #[test]
    fn 逐字节稳定() {
        let a = parse(BUILTIN_XML).unwrap();
        let b = parse(BUILTIN_XML).unwrap();
        assert_eq!(a, b);
    }
}
