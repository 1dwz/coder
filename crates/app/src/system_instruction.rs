//! 系统指令（system-instruction.md）：system 段的**内置文案**统一收敛到 markdown 文件。
//!
//! # 定位
//!
//! 本模块只服务**内置** markdown —— 编译时经 `include_str!` 内嵌进 exe，**无运行时外部覆盖**。
//! 它承载三类内置文案，各由**一级标题 `# `** 分隔：
//!
//! - `# 身份与目标`：身份/人格（**软内容**，可被 `.coder/system.md` / `.pi/system.md` 整段替换）。
//! - `# 核心指令`：行为内核（不可丢，不可被外部覆盖）。
//! - `# 工程事实`：客观事实（路径、上限、生效方式；不可丢）。
//!
//! 另有一份 `tool-instructions.md`（`# 工具指令规则`）：跨工具的通用调用纪律。
//! 工具**专属**规则不写在这里，而是下沉到各工具的 `description`。
//!
//! # 契约（[`parse`] / [`validate_tool`] 严格校验）
//!
//! - 一级标题（行首 `# `）即分节标记；正文为两标题之间的文本（去首尾空白）。
//! - `system-instruction.md` 必须含 `身份与目标` / `核心指令` / `工程事实` 三节且均非空；
//!   任一缺失、为空、重复，或出现未知一级标题 → `Err`。
//! - `tool-instructions.md` 必须含 `工具指令规则` 一节且非空；出现未知标题 → `Err`。
//! - 分节正文内不得出现行首 `# `（`### ` 子标题不受影响）；误写会被判为未知一级标题。
//!
//! # 为什么从 XML 改为 markdown
//!
//! 旧实现是「XML 只放 `<role>` + 两个 Rust 常量模块放行为/事实」。现改为两份 markdown：
//! 人可直接编辑、结构与渲染标题一一对应，且 `include_str!` 仍保证编译期内嵌（改文件必须重建）。
//! `core_directives.rs` / `hard_facts.rs` / `tool_instructions.rs` 只做**读取器**（`body()`），
//! 内容单一来源仍是本目录下的 markdown。
//!
//! # 依赖
//!
//! 手写极简解析（不引第三方 markdown 框架）：文件由工程维护、结构受契约约束，
//! 只需覆盖「一级标题 + 文本」这一子集。

use std::sync::OnceLock;

/// 内置系统指令（编译进 exe，唯一来源）。
pub const BUILTIN_MD: &str = include_str!("../resources/system-instruction.md");

/// 内置工具指令规则（编译进 exe，唯一来源）。
pub const TOOL_MD: &str = include_str!("../resources/tool-instructions.md");

/// `system-instruction.md` 的身份节标题（`# 身份与目标`）。
pub const ROLE_TITLE: &str = "身份与目标";
/// `system-instruction.md` 的核心指令节标题（`# 核心指令`）。
pub const CORE_TITLE: &str = "核心指令";
/// `system-instruction.md` 的工程事实节标题（`# 工程事实`）。
pub const FACTS_TITLE: &str = "工程事实";
/// `tool-instructions.md` 的工具指令规则节标题（`# 工具指令规则`）。
pub const TOOL_TITLE: &str = "工具指令规则";

/// 契约允许的一级标题（缺任一即 `Err`）。
const REQUIRED: &[&str] = &[ROLE_TITLE, CORE_TITLE, FACTS_TITLE];

/// 解析结果：角色正文。
///
/// 只暴露**可被外部覆盖**的身份正文；`核心指令` / `工程事实` / `工具指令规则` 由各自的
/// 读取器（`core_directives::body` / `hard_facts::body` / `tool_instructions::body`）直接取，
/// 不进入本结构（它们不可被外部身份覆盖，语义上不属于「可替换的身份」）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemInstruction {
    /// 身份与目标段正文（`# 身份与目标`，保留原始换行；空白视为缺失）。
    pub role: Option<String>,
}

/// 加载并解析**内置**系统指令。解析失败即工程 bug，直接 panic（暴露在测试/启动）。
pub fn builtin() -> SystemInstruction {
    let si = parse(BUILTIN_MD)
        .unwrap_or_else(|e| panic!("内置 system-instruction.md 解析失败（工程 bug）: {e}"));
    if let Err(e) = validate_tool(TOOL_MD) {
        panic!("内置 tool-instructions.md 解析失败（工程 bug）: {e}");
    }
    tracing::debug!(has_role = si.role.is_some(), "内置系统指令解析完成");
    si
}

/// 取内置 `system-instruction.md` 中指定一级标题的正文（不存在返回 `None`）。
///
/// 返回 `&'static str`（切片自编译期内嵌的 markdown），供各读取器与渲染直接复用，无需拷贝。
pub fn builtin_section(title: &str) -> Option<&'static str> {
    static CACHE: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    CACHE
        .get_or_init(|| split_sections(BUILTIN_MD))
        .iter()
        .find(|(t, _)| *t == title)
        .map(|(_, b)| *b)
}

/// 取内置 `tool-instructions.md` 中指定一级标题的正文（不存在返回 `None`）。
pub fn tool_section(title: &str) -> Option<&'static str> {
    static CACHE: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    CACHE
        .get_or_init(|| split_sections(TOOL_MD))
        .iter()
        .find(|(t, _)| *t == title)
        .map(|(_, b)| *b)
}

/// 极简 markdown 分段：按行首 `# ` 切分，返回 `(标题, 正文)`，正文去首尾空白。
///
/// 支持子集：一级标题 + 文本（内部可含 `### ` 子标题）。不做嵌套、不解析其它 markdown 语法。
pub fn split_sections(md: &str) -> Vec<(&str, &str)> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    // (标题, 正文起始字节偏移)
    let mut current: Option<(&str, usize)> = None;
    let mut pos = 0usize;
    for line in md.split_inclusive('\n') {
        let head = line.trim_end_matches(['\r', '\n']);
        if let Some(title) = head.strip_prefix("# ") {
            if let Some((t, start)) = current.take() {
                out.push((t, md[start..pos].trim()));
            }
            current = Some((title.trim(), pos + line.len()));
        }
        pos += line.len();
    }
    if let Some((t, start)) = current {
        out.push((t, md[start..pos].trim()));
    }
    out
}

/// 解析 `system-instruction.md` 并做契约校验（纯函数，便于单测）。
pub fn parse(md: &str) -> Result<SystemInstruction, String> {
    let sections = split_sections(md);
    check_titles(&sections, REQUIRED)?;
    let get = |title: &str| -> &str {
        sections
            .iter()
            .find(|(t, _)| *t == title)
            .map(|(_, b)| *b)
            .unwrap_or("")
    };
    let role = get(ROLE_TITLE).trim();
    if role.is_empty() {
        return Err(format!("缺少 # {ROLE_TITLE} 或为空（契约要求非空）"));
    }
    for title in [CORE_TITLE, FACTS_TITLE] {
        if get(title).trim().is_empty() {
            return Err(format!("缺少 # {title} 或为空（契约要求非空）"));
        }
    }
    Ok(SystemInstruction {
        role: Some(role.to_string()),
    })
}

/// 校验 `tool-instructions.md`：只允许 `# 工具指令规则` 一节且非空。
pub fn validate_tool(md: &str) -> Result<(), String> {
    let sections = split_sections(md);
    check_titles(&sections, &[TOOL_TITLE])?;
    let body = sections
        .iter()
        .find(|(t, _)| *t == TOOL_TITLE)
        .map(|(_, b)| *b)
        .unwrap_or("");
    if body.trim().is_empty() {
        return Err(format!("缺少 # {TOOL_TITLE} 或为空（契约要求非空）"));
    }
    Ok(())
}

/// 标题白名单 + 重复校验。
fn check_titles(sections: &[(&str, &str)], allowed: &[&str]) -> Result<(), String> {
    for (t, _) in sections {
        if !allowed.contains(t) {
            return Err(format!("未知一级标题: # {t}（允许: {allowed:?}）"));
        }
    }
    for (i, (t, _)) in sections.iter().enumerate() {
        if sections[..i].iter().any(|(p, _)| p == t) {
            return Err(format!("一级标题重复: # {t}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 内置md通过契约校验() {
        let si = parse(BUILTIN_MD).expect("内置 system-instruction.md 必须通过契约校验");
        assert!(si.role.is_some(), "内置指令必须带身份正文");
        validate_tool(TOOL_MD).expect("内置 tool-instructions.md 必须通过契约校验");
    }

    #[test]
    fn builtin_解析成功() {
        let si = builtin();
        assert!(si.role.is_some());
    }

    /// 三个必需小节都能通过 `builtin_section` 取到且非空。
    #[test]
    fn 内置三小节均可取到() {
        for title in REQUIRED {
            let body = builtin_section(title).unwrap_or_else(|| panic!("缺少小节: {title}"));
            assert!(!body.trim().is_empty(), "小节 {title} 不得为空");
        }
        let tool = tool_section(TOOL_TITLE).expect("缺少工具指令规则小节");
        assert!(!tool.trim().is_empty());
    }

    #[test]
    fn 最小文档解析() {
        let md = "# 身份与目标\n你是测试助手。\n# 核心指令\n内核。\n# 工程事实\n事实。";
        let si = parse(md).unwrap();
        assert_eq!(si.role.as_deref(), Some("你是测试助手。"));
    }

    /// 身份正文保留原始换行（多行 markdown 不能被压平）。
    #[test]
    fn md保留换行() {
        let md = "# 身份与目标\n第一行\n第二行\n# 核心指令\n内核。\n# 工程事实\n事实。";
        let si = parse(md).unwrap();
        assert!(si.role.unwrap().contains('\n'));
    }

    #[test]
    fn 缺失role报错() {
        let md = "# 核心指令\n内核。\n# 工程事实\n事实。";
        assert!(parse(md).unwrap_err().contains("身份与目标"));
    }

    #[test]
    fn 空白role报错() {
        let md = "# 身份与目标\n   \n# 核心指令\n内核。\n# 工程事实\n事实。";
        assert!(parse(md).unwrap_err().contains("身份与目标"));
    }

    #[test]
    fn 缺少核心指令报错() {
        let md = "# 身份与目标\nr\n# 工程事实\n事实。";
        let e = parse(md).unwrap_err();
        assert!(e.contains("核心指令"), "{e}");
    }

    #[test]
    fn 缺少工程事实报错() {
        let md = "# 身份与目标\nr\n# 核心指令\n内核。";
        let e = parse(md).unwrap_err();
        assert!(e.contains("工程事实"), "{e}");
    }

    #[test]
    fn 未知标题报错() {
        let md = "# 身份与目标\nr\n# 核心指令\n内核。\n# 工程事实\n事实。\n# 别的\nx";
        let e = parse(md).unwrap_err();
        assert!(e.contains("未知一级标题"), "{e}");
    }

    #[test]
    fn 标题重复报错() {
        let md = "# 身份与目标\nr\n# 身份与目标\nr2\n# 核心指令\n内核。\n# 工程事实\n事实。";
        let e = parse(md).unwrap_err();
        assert!(e.contains("重复"), "{e}");
    }

    /// `### ` 子标题不受影响（不是一级标题）。
    #[test]
    fn 子标题不被误切() {
        let md = "# 身份与目标\nr\n# 核心指令\n### 小节\n内容\n# 工程事实\n事实。";
        let si = parse(md).unwrap();
        assert_eq!(si.role.as_deref(), Some("r"));
        let core = builtin_style_core(md);
        assert!(core.contains("### 小节"), "子标题必须留在正文里: {core}");
    }

    fn builtin_style_core(md: &str) -> String {
        split_sections(md)
            .into_iter()
            .find(|(t, _)| *t == CORE_TITLE)
            .map(|(_, b)| b.to_string())
            .unwrap()
    }

    #[test]
    fn 工具md缺少标题报错() {
        assert!(validate_tool("# 别的\nx").is_err());
        assert!(validate_tool("# 工具指令规则\n   ").is_err());
        assert!(validate_tool("# 工具指令规则\n有内容。").is_ok());
    }

    #[test]
    fn 逐字节稳定() {
        let a = parse(BUILTIN_MD).unwrap();
        let b = parse(BUILTIN_MD).unwrap();
        assert_eq!(a, b);
    }
}
