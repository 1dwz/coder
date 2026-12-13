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

use super::ToolGroup;

/// 一个 Zoo-Code 自定义模式。字段名与导出 YAML 的 camelCase 一一对应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZooMode {
    pub slug: String,
    pub name: String,
    pub role_definition: String,
    pub when_to_use: String,
    pub custom_instructions: String,
    pub groups: Vec<ToolGroup>,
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
        custom_instructions: String::new(),
        groups: Vec::new(),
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
                // 块列表：`groups:` 之后、缩进更深且以 `- ` 开头的行。
                let mut j = i + 1;
                while j < chunk.len() {
                    let l = chunk[j];
                    if l.trim().is_empty() {
                        j += 1;
                        continue;
                    }
                    let Some(item) = l.trim_start().strip_prefix('-') else {
                        break;
                    };
                    if indent_of(l) <= indent {
                        break;
                    }
                    if let Some(g) = ToolGroup::parse(item) {
                        mode.groups.push(g);
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
            mode.groups = parse_groups(rest);
            i += 1;
            continue;
        }
        let Some((block, next)) = block_value(chunk, i, indent, rest) else {
            // 普通单行值。
            let v = unquote(rest);
            match key_lower.as_str() {
                "name" => mode.name = v,
                "roledefinition" | "role_definition" => mode.role_definition = v,
                "whentouse" | "when_to_use" => mode.when_to_use = v,
                "custominstructions" | "custom_instructions" => mode.custom_instructions = v,
                _ => {}
            }
            i += 1;
            continue;
        };
        match key_lower.as_str() {
            "roledefinition" | "role_definition" => mode.role_definition = block,
            "whentouse" | "when_to_use" => mode.when_to_use = block,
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
    for q in ['"', '\''] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            return v[1..v.len() - 1].to_string();
        }
    }
    v.to_string()
}

fn parse_groups(raw: &str) -> Vec<ToolGroup> {
    let v = raw.trim();
    let v = v.strip_prefix('[').unwrap_or(v);
    let v = v.strip_suffix(']').unwrap_or(v);
    v.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(ToolGroup::parse)
        .collect()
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
    fn 非法slug被拒绝() {
        let text = "customModes:\n  - slug: bad slug\n    roleDefinition: x\n";
        assert!(parse(text).is_err());
    }
}
