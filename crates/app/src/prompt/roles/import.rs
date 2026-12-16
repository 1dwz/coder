//! Zoo-Code `customModes` YAML 的解析（角色目录里 `.yaml` / `.yml` 文件的唯一入口）。
//!
//! # 为什么自己解析而不是引入 YAML 依赖
//!
//! 需要读的只是一个**固定形状的子集**：`customModes:` 列表、`slug` / `name` /
//! `roleDefinition` / `whenToUse` / `customInstructions` 与 `groups`。完整 YAML 的锚点、
//! 流式映射、多文档等能力在这里全是成本；而一个 300 行的解析器可以逐条覆盖真实导出文件，
//! 并且把「不认识的键」明确忽略而不是报错——Zoo-Code 以后加字段不该让整份角色消失。
//!
//! # 契约
//!
//! - 一个文件可以含多个模式；`slug` 是唯一必需字段。
//! - `>-` / `|-` / `>` / `|` 四种块标量都认；折行规则按 YAML 的 folded / literal 基本语义。
//! - `groups:` 既吃块列表（`- read`）也吃行内列表（`[read, edit]` / `read, edit`）。
//! - 未知键（含其块内容）跳过；解析失败只让**这个文件**被跳过，不阻塞其它角色。
//!
//! 解析结果由 `roles::roles_at` 转成 [`super::Role`]；本模块不读盘、不碰全局状态。

use super::{FileRestriction, ToolGroup};

/// 一个 Zoo-Code 自定义模式。字段名与导出 YAML 的 camelCase 一一对应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZooMode {
    pub slug: String,
    pub name: String,
    pub role_definition: String,
    pub when_to_use: String,
    /// Zoo-Code `description`：与 `whenToUse` 分开的短说明（清单/选型用）。
    pub description: String,
    pub custom_instructions: String,
    pub groups: Vec<ToolGroup>,
    pub file_restrictions: Vec<FileRestriction>,
    /// Zoo-Code `allowedMcpServers`：None = 全部，Some([]) = 一个都不允许。
    pub allowed_mcp_servers: Option<Vec<String>>,
    /// 本仓扩展：能否作为队友派发（Zoo-Code 没有这个字段，导出/导入时保留）。
    pub dispatchable: bool,
}

impl ZooMode {
    /// 拼成 coder 的角色正文：`roleDefinition` 是身份，另外两段按 Zoo 的语义追加为
    /// 「何时使用」与「工作准则」。空段整段省略，不产生空标题。
    pub fn render_body(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.role_definition.trim().is_empty() {
            parts.push(self.role_definition.trim().to_string());
        }
        if !self.when_to_use.trim().is_empty() {
            parts.push(format!("## 何时使用\n{}", self.when_to_use.trim()));
        }
        if !self.custom_instructions.trim().is_empty() {
            parts.push(format!("## 工作准则\n{}", self.custom_instructions.trim()));
        }
        parts.join("\n\n")
    }
}

/// 解析一份 Zoo-Code 导出的模式文件。没有 `customModes` 列表项时返回错误。
pub fn parse(text: &str) -> Result<Vec<ZooMode>, String> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut chunks: Vec<Vec<&str>> = Vec::new();
    for line in &lines {
        if is_slug_line(line) {
            chunks.push(vec![*line]);
        } else if let Some(last) = chunks.last_mut() {
            last.push(*line);
        }
    }
    if chunks.is_empty() {
        return Err("未找到 `customModes` 列表项（需要 `- slug: <id>`）".into());
    }
    chunks
        .iter()
        .map(|chunk| parse_mode(chunk))
        .collect::<Result<Vec<_>, _>>()
}

/// `- slug: xxx`（允许 `- slug : xxx`，允许前导空白）。
fn is_slug_line(line: &str) -> bool {
    // 只认**列表项缩进**（0–4 空格）的 `- slug:`。块标量里的示例文本可能有同样的
    // 字面量（缩进更深），把它当成新模式会把一份文件切成两半。
    if indent_of(line) > 4 {
        return false;
    }
    let t = line.trim_start();
    let Some(rest) = t.strip_prefix('-') else {
        return false;
    };
    let rest = rest.trim_start();
    match rest.split_once(':') {
        Some((key, _)) => key.trim().eq_ignore_ascii_case("slug"),
        None => false,
    }
}

fn parse_mode(chunk: &[&str]) -> Result<ZooMode, String> {
    let first = chunk.first().ok_or("空模式块")?;
    let (_, raw_slug) = first
        .trim_start()
        .strip_prefix('-')
        .and_then(|r| r.trim_start().split_once(':'))
        .ok_or("模式块首行不是 `- slug: ...`")?;
    let slug = unquote(raw_slug);
    if slug.is_empty() {
        return Err("slug 为空".into());
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "slug `{slug}` 含非法字符（只允许 ASCII 字母/数字/-/_）"
        ));
    }
    let mut mode = ZooMode {
        slug,
        name: String::new(),
        role_definition: String::new(),
        when_to_use: String::new(),
        description: String::new(),
        custom_instructions: String::new(),
        groups: Vec::new(),
        file_restrictions: Vec::new(),
        allowed_mcp_servers: None,
        dispatchable: true,
    };

    let mut i = 1;
    while i < chunk.len() {
        let line = chunk[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        let indent = indent_of(line);
        let Some((key, rest)) = split_key(line.trim_start()) else {
            i += 1;
            continue;
        };
        let key_lower = key.to_ascii_lowercase();
        if key_lower == "groups" {
            if rest.trim().is_empty() {
                // 块列表：`- read` 与 Zoo-Code 的受限组 `- - edit` 都走这一条。
                let (groups, restrictions, next) = parse_groups_block(chunk, i + 1, indent)?;
                mode.groups = groups;
                mode.file_restrictions = restrictions;
                i = next;
                continue;
            }
            mode.groups = parse_groups(rest)?;
            i += 1;
            continue;
        }
        if key_lower == "allowedmcpservers" {
            if rest.trim().is_empty() {
                let (servers, next) = parse_string_list_block(chunk, i + 1, indent);
                mode.allowed_mcp_servers = Some(servers);
                i = next;
            } else {
                mode.allowed_mcp_servers = Some(parse_string_list(rest));
                i += 1;
            }
            continue;
        }
        let Some((block, next)) = block_value(chunk, i, indent, rest) else {
            // 普通单行值。
            let v = unquote(rest);
            match key_lower.as_str() {
                "name" => mode.name = v,
                "roledefinition" | "role_definition" => mode.role_definition = v,
                "whentouse" | "when_to_use" => mode.when_to_use = v,
                "description" => mode.description = v,
                "dispatchable" => {
                    let raw = v.split('#').next().unwrap_or("").trim();
                    mode.dispatchable = !raw.eq_ignore_ascii_case("false");
                }
                "custominstructions" | "custom_instructions" => mode.custom_instructions = v,
                _ => {}
            }
            i += 1;
            continue;
        };
        match key_lower.as_str() {
            "roledefinition" | "role_definition" => mode.role_definition = block,
            "whentouse" | "when_to_use" => mode.when_to_use = block,
            "description" => mode.description = block,
            "custominstructions" | "custom_instructions" => mode.custom_instructions = block,
            _ => {}
        }
        i = next;
    }

    Ok(mode)
}

/// `key: rest`，key 只收 ASCII 标识符；prose 行（含中文冒号）不会被误判成键。
fn split_key(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.split_once(':')?;
    let key = key.trim();
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some((key, rest.trim_start()))
}

fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

fn unquote(raw: &str) -> String {
    let v = raw.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        return unescape_double(&v[1..v.len() - 1]);
    }
    if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        // YAML 单引号里只有 `''` 是转义，反斜杠是字面量（正则常用）。
        return v[1..v.len() - 1].replace("''", "'");
    }
    v.to_string()
}

/// 双引号标量的基本转义。`fileRegex` 经 `serde_json` 导出后是 `"\\.md$"`，
/// 不还原就会把「一个反斜杠」变成「两个」，导入回来的正则从此不匹配。
fn unescape_double(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(other) => {
                // 未知转义按字面保留反斜杠，避免把 `\.` 这类正则写法吃掉。
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn parse_groups(raw: &str) -> Result<Vec<ToolGroup>, String> {
    let v = raw.trim();
    let v = v.strip_prefix('[').unwrap_or(v);
    let v = v.strip_suffix(']').unwrap_or(v);
    let mut groups = Vec::new();
    for token in v.split(|c: char| c == ',' || c.is_whitespace()) {
        append_group(&mut groups, token)?;
    }
    Ok(groups)
}

/// 加入一个能力组。Zoo-Code 的 `browser` 已被官方 schema 静默剔除（deprecated），
/// 未知组必须报错：静默忽略会让 `groups: [browser]` 落到空集，而空集在旧实现里
/// 曾等于「不限制」——一个只允许浏览器的模式反而拿到全部工作区工具。
fn append_group(groups: &mut Vec<ToolGroup>, raw: &str) -> Result<(), String> {
    let token = unquote(raw);
    if token.is_empty() {
        return Ok(());
    }
    if token.eq_ignore_ascii_case("browser") {
        return Ok(());
    }
    let Some(group) = ToolGroup::parse(&token) else {
        return Err(format!(
            "未知能力组 `{token}`（支持 read/edit/command/mcp/modes/ask）"
        ));
    };
    push_group(groups, group);
    Ok(())
}

/// 解析 Zoo-Code `allowedMcpServers` 的行内列表（`[github, fs]` / `github, fs`）。
fn parse_string_list(raw: &str) -> Vec<String> {
    let v = raw.trim();
    let v = v.strip_prefix('[').unwrap_or(v);
    let v = v.strip_suffix(']').unwrap_or(v);
    v.split(|c: char| c == ',' || c.is_whitespace())
        .map(unquote)
        .filter(|s| !s.is_empty())
        .collect()
}

/// 解析 `allowedMcpServers:` 的 YAML 块列表（`- github`）。缩进回到键层即结束。
fn parse_string_list_block(
    lines: &[&str],
    start: usize,
    key_indent: usize,
) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        if indent_of(line) <= key_indent {
            break;
        }
        if let Some(item) = line.trim_start().strip_prefix('-') {
            let v = unquote(item.trim_start());
            if !v.is_empty() {
                out.push(v);
            }
        }
        i += 1;
    }
    (out, i)
}

/// 解析 `groups:` 块列表，含 Zoo-Code 的受限组：
///
/// ```yaml
/// groups:
///   - read
///   - - edit
///     - fileRegex: \.(md|mdx)$
///       description: Markdown only
///   - command
/// ```
///
/// 返回 `(groups, restrictions, 下一个下标)`。受限组的 `fileRegex` / `description`
/// 住在紧随其后的更深缩进行里；遇到下一个列表项（缩进 ≤ 组项缩进）就结束。
fn parse_groups_block(
    lines: &[&str],
    start: usize,
    key_indent: usize,
) -> Result<(Vec<ToolGroup>, Vec<FileRestriction>, usize), String> {
    let mut groups: Vec<ToolGroup> = Vec::new();
    let mut restrictions: Vec<FileRestriction> = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        let indent = indent_of(line);
        if indent <= key_indent {
            break;
        }
        let Some(item) = line.trim_start().strip_prefix('-') else {
            // 受限组内部可能还有 `description:` 这类非列表行；由内层循环消费。
            i += 1;
            continue;
        };
        let item = item.trim_start();
        if let Some(inner) = item.strip_prefix('-') {
            let inner = inner.trim_start();
            let token = unquote(inner);
            let deprecated = token.eq_ignore_ascii_case("browser");
            let Some(group) = ToolGroup::parse(&token) else {
                if deprecated {
                    // 已废弃组：静默剔除，但仍要消费它下面的 fileRegex/description 行。
                    i += 1;
                    while i < lines.len() {
                        let l = lines[i];
                        if l.trim().is_empty() {
                            i += 1;
                            continue;
                        }
                        if indent_of(l) <= indent {
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
                return Err(format!(
                    "未知能力组 `{token}`（支持 read/edit/command/mcp/modes/ask）"
                ));
            };
            push_group(&mut groups, group);
            let mut regex = String::new();
            let mut description = String::new();
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                if l.trim().is_empty() {
                    i += 1;
                    continue;
                }
                if indent_of(l) <= indent {
                    break;
                }
                let t = l.trim_start();
                let t = t.strip_prefix('-').map(str::trim_start).unwrap_or(t);
                if let Some((k, v)) = t.split_once(':') {
                    match k.trim().to_ascii_lowercase().as_str() {
                        "fileregex" => regex = unquote(v.trim()),
                        "description" => description = unquote(v.trim()),
                        _ => {}
                    }
                }
                i += 1;
            }
            if !regex.trim().is_empty() {
                restrictions.push(FileRestriction {
                    group,
                    regex,
                    description,
                });
            }
            continue;
        }
        append_group(&mut groups, item)?;
        i += 1;
    }
    Ok((groups, restrictions, i))
}

fn push_group(groups: &mut Vec<ToolGroup>, group: ToolGroup) {
    if !groups.contains(&group) {
        groups.push(group);
    }
}

/// 若 `rest` 是块标量头（`>`, `>-`, `|`, `|-` …），返回 `(值, 下一个下标)`；
/// 否则返回 `None`，由调用方按单行值处理。
fn block_value(
    lines: &[&str],
    index: usize,
    key_indent: usize,
    rest: &str,
) -> Option<(String, usize)> {
    let marker = rest.trim();
    if !matches!(marker, ">" | ">-" | ">+" | "|" | "|-" | "|+") {
        return None;
    }
    let folded = marker.starts_with('>');
    let mut end = index + 1;
    while end < lines.len() {
        let line = lines[end];
        if line.trim().is_empty() {
            end += 1;
            continue;
        }
        if indent_of(line) <= key_indent {
            break;
        }
        end += 1;
    }
    let body = &lines[index + 1..end];
    let min_indent = body
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| indent_of(l))
        .min()
        .unwrap_or(key_indent + 2);
    let dedented: Vec<String> = body
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                l.chars().skip(min_indent).collect()
            }
        })
        .collect();
    let value = if folded {
        fold(&dedented)
    } else {
        dedented.join("\n").trim().to_string()
    };
    Some((value, end))
}

/// YAML folded 的基本语义：段内单换行变空格，空行变硬换行。
fn fold(lines: &[String]) -> String {
    let mut out = String::new();
    for line in lines {
        if line.trim().is_empty() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push(' ');
        }
        out.push_str(line.trim_end());
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"customModes:
  - slug: debug
    name: Debug Expert
    roleDefinition: >-
      你是一个顶级的排障与调试专家（Debug Expert），团队中的"急诊医生"。
      你的信条：先找到真凶，再开处方。
    whenToUse: >-
      当任务的核心诉求是"定位并修复 Bug、排查故障或分析异常"时使用本模式。
      1. 报错排查。
      2. 最小修复。
    customInstructions: |-
      - 绝对自包含原则（禁止提问）。
      - 强制结构化排障工作流。
    groups:
      - read
      - edit
      - command
      - mcp
    source: project
"#;

    #[test]
    fn 解析zoo模式的核心字段与块标量() {
        let modes = parse(SAMPLE).unwrap();
        assert_eq!(modes.len(), 1);
        let m = &modes[0];
        assert_eq!(m.slug, "debug");
        assert_eq!(m.name, "Debug Expert");
        assert!(m.role_definition.contains("急诊医生"));
        assert!(
            !m.role_definition.contains('\n'),
            "folded 块内单换行应变空格"
        );
        assert!(m.when_to_use.contains("报错排查。 2. 最小修复。"));
        assert!(m.custom_instructions.contains('\n'), "literal 块保留换行");
        assert_eq!(
            m.groups,
            vec![
                ToolGroup::Read,
                ToolGroup::Edit,
                ToolGroup::Command,
                ToolGroup::Mcp
            ]
        );
    }

    #[test]
    fn 一个文件可含多个模式且支持行内groups() {
        let text = r#"customModes:
  - slug: code
    name: Code
    roleDefinition: 写代码
    groups: [read, edit]
  - slug: ask
    name: Ask
    roleDefinition: 只回答
    groups: read
"#;
        let modes = parse(text).unwrap();
        assert_eq!(modes.len(), 2);
        assert_eq!(modes[0].slug, "code");
        assert_eq!(modes[0].groups, vec![ToolGroup::Read, ToolGroup::Edit]);
        assert_eq!(modes[1].groups, vec![ToolGroup::Read]);
    }

    #[test]
    fn 未知键与其块内容被跳过() {
        let text = r#"customModes:
  - slug: x
    name: X
    roleDefinition: 正文
    unknownKey: >-
      这段不是正文
      也不该混进 name
    whenToUse: 用我
"#;
        let m = &parse(text).unwrap()[0];
        assert_eq!(m.role_definition, "正文");
        assert_eq!(m.when_to_use, "用我");
        assert_eq!(m.name, "X");
    }

    #[test]
    fn 没有customModes时报错而不是空清单() {
        assert!(parse("name: nope\n").is_err());
        assert!(parse("customModes:\n").is_err());
    }

    #[test]
    fn 块正文里的slug示例不会被切成新模式() {
        let text = r#"customModes:
  - slug: x
    name: X
    roleDefinition: 正文
    customInstructions: |-
      - 示例：
        - slug: not-a-mode
    whenToUse: 用我
"#;
        let modes = parse(text).unwrap();
        assert_eq!(modes.len(), 1, "块正文里的 `- slug:` 不是列表项: {modes:?}");
        assert!(modes[0].custom_instructions.contains("not-a-mode"));
    }

    #[test]
    fn 解析描述与allowedMcpServers() {
        let text = r#"customModes:
  - slug: mcp-mode
    name: MCP Mode
    description: 只用 GitHub 的 MCP 模式
    roleDefinition: 写代码
    whenToUse: 需要 GitHub 时
    allowedMcpServers:
      - github
      - "fs"
    groups:
      - read
      - mcp
"#;
        let m = &parse(text).unwrap()[0];
        assert_eq!(m.description, "只用 GitHub 的 MCP 模式");
        assert_eq!(
            m.allowed_mcp_servers,
            Some(vec!["github".to_string(), "fs".to_string()])
        );
        assert_eq!(m.groups, vec![ToolGroup::Read, ToolGroup::Mcp]);
    }

    #[test]
    fn allowedMcpServers空列表与缺键不同() {
        let base = "customModes:\n  - slug: x\n    name: X\n    roleDefinition: x\n";
        assert_eq!(parse(base).unwrap()[0].allowed_mcp_servers, None);
        let empty = format!("{base}    allowedMcpServers: []\n");
        assert_eq!(
            parse(&empty).unwrap()[0].allowed_mcp_servers,
            Some(Vec::new())
        );
    }

    #[test]
    fn 显式空groups被解析为空集() {
        let text =
            "customModes:\n  - slug: x\n    name: X\n    roleDefinition: x\n    groups: []\n";
        let m = &parse(text).unwrap()[0];
        assert!(m.groups.is_empty());
    }

    #[test]
    fn 未知能力组报错且browser被剔除() {
        let bad = "customModes:\n  - slug: x\n    name: X\n    roleDefinition: x\n    groups: [read, typo]\n";
        assert!(parse(bad).unwrap_err().contains("未知能力组"));
        let legacy = "customModes:\n  - slug: x\n    name: X\n    roleDefinition: x\n    groups: [browser, read]\n";
        assert_eq!(parse(legacy).unwrap()[0].groups, vec![ToolGroup::Read]);
    }

    #[test]
    fn 非法slug被拒绝() {
        let text = "customModes:\n  - slug: bad slug\n    roleDefinition: x\n";
        assert!(parse(text).is_err());
    }

    #[test]
    fn 受限edit组保留能力组与fileRegex() {
        let text = r#"customModes:
  - slug: docs
    name: Docs
    roleDefinition: 只改文档
    groups:
      - read
      - - edit
        - fileRegex: \.(md|mdx)$
          description: Markdown only
      - command
"#;
        let m = &parse(text).unwrap()[0];
        assert_eq!(
            m.groups,
            vec![ToolGroup::Read, ToolGroup::Edit, ToolGroup::Command]
        );
        assert_eq!(m.file_restrictions.len(), 1);
        assert_eq!(m.file_restrictions[0].group, ToolGroup::Edit);
        assert_eq!(m.file_restrictions[0].regex, r"\.(md|mdx)$");
        assert_eq!(m.file_restrictions[0].description, "Markdown only");
    }
}
