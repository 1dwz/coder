//! 角色文件的生命周期：Zoo-Code YAML 导入、导出与外部角色删除。
//!
//! # 为什么需要这一层
//!
//! 只读发现（[`super::list`]）已经能让用户把 YAML 放进 `Agents/`，但界面无法完成
//! 「导出内置模式 → 改一份 → 导入回来」这条 Zoo-Code 最常用的工作流。用户只能手写
//! 文件、猜 slug 冲突规则，出错时也看不到具体原因。本模块把三条动作收敛成可测试的
//! 纯逻辑，路由只负责状态码映射。
//!
//! # 文件契约
//!
//! - 导入的每个模式写成**独立**的 `Agents/<slug>.yaml`。一个文件一个模式，删除才能
//!   精确对应到一个文件；多模式文件仍可被只读发现，但界面不会去改它。
//! - 目标文件已存在时必须显式 `overwrite=true`；否则整批拒绝，不写半个文件。
//! - 写入按 [`crate::platform::text::write_atomic_bytes`] 原子替换；中途失败会把已写入的文件
//!   恢复成导入前的字节，避免「导入两个、成功一个、另一个回滚」的半成品。
//! - slug 只允许 ASCII 字母/数字/`-`/`_`（与解析层同一判据），因此文件名不会穿越目录。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::{canonical_id, import, list, root, FileRestriction, Role, ToolGroup, BUILTINS};

/// 导入正文上限。Zoo-Code 的模式文件是手写配置，不是数据搬运；256 KiB 已经足够
/// 放下一整套模式，同时挡住误粘的日志/二进制。
pub const MAX_IMPORT_BYTES: usize = 256 * 1024;

/// 导入结果：`imported` 是新建的 id，`overwritten` 是覆盖了既有外部文件的 id。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub imported: Vec<String>,
    pub overwritten: Vec<String>,
}

/// 生命周期动作的错误分类。路由按它映射 400 / 403 / 404 / 409 / 500。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManageError {
    /// 请求内容不合法（YAML 语法、非法 slug、空正文）。
    Invalid(String),
    /// 与内置角色/既有角色文件冲突，或需要显式覆盖。
    Conflict(String),
    /// 动作被角色性质禁止（内置角色不可删除）。
    Forbidden(String),
    /// 目标角色不存在。
    NotFound(String),
    /// 磁盘读写失败。
    Io(String),
}

impl ManageError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(m)
            | Self::Conflict(m)
            | Self::Forbidden(m)
            | Self::NotFound(m)
            | Self::Io(m) => m,
        }
    }
}

/// 把一个角色导出为 Zoo-Code `customModes` 单模式 YAML。
///
/// # 为什么先拆段再导出
///
/// 导入时 `roleDefinition` / `whenToUse` / `customInstructions` 会被
/// [`import::ZooMode::render_body`] 拼成带 `## 何时使用` / `## 工作准则` 的正文。若导出时把
/// 整份正文都塞回 `roleDefinition`，再导入就会多出两层标题与重复说明。这里把生成时加进去的
/// 两个段拆回去，**往返后正文逐字不变**；没有这两个段的手写角色则原样放进 roleDefinition。
pub fn export_yaml(role: &Role) -> String {
    let (role_definition, when_to_use, custom_instructions) = split_generated_sections(&role.body);
    let when_to_use = if when_to_use.trim().is_empty() {
        role.when_to_use.trim().to_string()
    } else {
        when_to_use.trim().to_string()
    };

    let mut out = String::from("customModes:\n");
    out.push_str(&format!("  - slug: {}\n", quote(&role.id)));
    out.push_str(&format!("    name: {}\n", quote(&role.name)));
    if !role.description.trim().is_empty() {
        push_block(&mut out, "description", &role.description);
    }
    push_block(&mut out, "roleDefinition", &role_definition);
    if !when_to_use.is_empty() {
        push_block(&mut out, "whenToUse", &when_to_use);
    }
    if !custom_instructions.trim().is_empty() {
        push_block(&mut out, "customInstructions", &custom_instructions);
    }
    push_dispatchable(&mut out, role.dispatchable);
    push_allowed_mcp_servers(&mut out, role.allowed_mcp_servers.as_deref());
    push_groups(
        &mut out,
        role.groups_declared,
        &role.groups,
        &role.file_restrictions,
    );
    out
}

/// 导入一份 Zoo-Code YAML。先完整校验，再落盘；任一模式失败则整批不写。
pub fn import_yaml(text: &str, overwrite: bool) -> Result<ImportReport, ManageError> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(ManageError::Invalid(format!(
            "导入正文 {} 字节，超过上限 {} 字节",
            text.len(),
            MAX_IMPORT_BYTES
        )));
    }
    let modes = import::parse(text).map_err(ManageError::Invalid)?;
    if modes.is_empty() {
        return Err(ManageError::Invalid("没有解析到任何模式".into()));
    }

    let dir = root();
    let existing = list();
    let mut planned: Vec<(String, PathBuf, String, Option<Vec<u8>>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut report = ImportReport {
        imported: Vec::new(),
        overwritten: Vec::new(),
    };

    for mode in &modes {
        let slug = mode.slug.trim().to_string();
        if canonical_id(&slug) != slug {
            return Err(ManageError::Invalid(format!(
                "slug `{slug}` 是保留别名；请换一个 id（别名不会出现在角色清单里）"
            )));
        }
        if !seen.insert(slug.to_ascii_lowercase()) {
            return Err(ManageError::Invalid(format!(
                "同一份导入里有重复 slug `{slug}`（大小写不敏感）"
            )));
        }
        if BUILTINS.iter().any(|b| b.id.eq_ignore_ascii_case(&slug)) {
            return Err(ManageError::Conflict(format!(
                "slug `{slug}` 与内置角色同名；内置 id 是回落与派发的锚点，不能覆盖"
            )));
        }
        for r in &mode.file_restrictions {
            if r.group != ToolGroup::Edit {
                return Err(ManageError::Invalid(format!(
                    "`{slug}` 的 fileRegex 只支持 edit 组（当前是 `{}`）",
                    r.group.as_str()
                )));
            }
            if regex::Regex::new(&r.regex).is_err() {
                return Err(ManageError::Invalid(format!(
                    "`{slug}` 的 fileRegex 不是合法正则：{}",
                    r.regex
                )));
            }
        }

        let target = dir.join(format!("{slug}.yaml"));
        let current = existing.iter().find(|r| r.id.eq_ignore_ascii_case(&slug));
        if let Some(current) = current {
            if current.id != slug {
                return Err(ManageError::Conflict(format!(
                    "角色 `{}` 已存在；`{slug}` 只差大小写，Windows 上会写到同一个文件，请换一个 slug",
                    current.id
                )));
            }
            let same_file = current
                .source
                .as_deref()
                .is_some_and(|p| same_path(p, &target));
            if !same_file {
                let from = current
                    .source
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "内置角色".into());
                return Err(ManageError::Conflict(format!(
                    "角色 `{slug}` 已存在（来源：{from}）。请先删除旧角色，或换一个 slug"
                )));
            }
        }

        let old = std::fs::read(&target).ok();
        if old.is_some() && !overwrite {
            return Err(ManageError::Conflict(format!(
                "`{slug}.yaml` 已存在；勾选「覆盖同名外部角色」后再导入"
            )));
        }
        let yaml = export_mode_yaml(mode);
        planned.push((slug, target, yaml, old));
    }

    if let Err(e) = std::fs::create_dir_all(&dir) {
        return Err(ManageError::Io(format!("创建角色目录失败: {e}")));
    }

    let mut written: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    for (slug, path, yaml, old) in planned {
        if let Err(e) = crate::platform::text::write_atomic_bytes(&path, yaml.as_bytes()) {
            for (p, prev) in written.iter().rev() {
                restore(p, prev.as_deref());
            }
            return Err(ManageError::Io(format!(
                "写入 `{}` 失败: {e}",
                path.display()
            )));
        }
        if old.is_some() {
            report.overwritten.push(slug);
        } else {
            report.imported.push(slug);
        }
        written.push((path, old));
    }
    Ok(report)
}

/// 删除一个**外部**角色。内置角色永远拒绝；多模式 YAML 文件也不在界面里拆。
pub fn delete_user(id: &str) -> Result<(), ManageError> {
    let id = canonical_id(id);
    let role =
        super::find(&id).ok_or_else(|| ManageError::NotFound(format!("角色 {id} 不存在")))?;
    if role.builtin {
        return Err(ManageError::Forbidden(format!(
            "`{id}` 是内置角色，不能删除；想改它请先导出，改成新 slug 再导入"
        )));
    }
    let path = role
        .source
        .clone()
        .ok_or_else(|| ManageError::Forbidden(format!("角色 `{id}` 没有可删除的来源文件")))?;
    if !inside_root(&path) {
        return Err(ManageError::Forbidden(format!(
            "拒绝删除角色目录之外的路径：{}",
            path.display()
        )));
    }
    if is_yaml(&path) {
        let text = super::read_role_text(&path)
            .ok_or_else(|| ManageError::Io(format!("读取 `{}` 失败", path.display())))?;
        let modes = import::parse(&text).map_err(|e| {
            ManageError::Conflict(format!(
                "`{}` 不是可解析的单模式文件（{e}）；请直接编辑文件",
                path.display()
            ))
        })?;
        if modes.len() != 1 || modes[0].slug != id {
            return Err(ManageError::Conflict(format!(
                "`{}` 含 {} 个模式，界面不拆分手写文件；请直接编辑它",
                path.display(),
                modes.len()
            )));
        }
    }
    std::fs::remove_file(&path)
        .map_err(|e| ManageError::Io(format!("删除 `{}` 失败: {e}", path.display())))?;
    Ok(())
}

/// 把一个解析出的模式写回单模式 YAML（导入落盘用）。
fn export_mode_yaml(mode: &import::ZooMode) -> String {
    let mut out = String::from("customModes:\n");
    out.push_str(&format!("  - slug: {}\n", quote(&mode.slug)));
    out.push_str(&format!("    name: {}\n", quote(&mode.name)));
    if !mode.description.trim().is_empty() {
        push_block(&mut out, "description", &mode.description);
    }
    push_block(&mut out, "roleDefinition", &mode.role_definition);
    if !mode.when_to_use.trim().is_empty() {
        push_block(&mut out, "whenToUse", &mode.when_to_use);
    }
    if !mode.custom_instructions.trim().is_empty() {
        push_block(&mut out, "customInstructions", &mode.custom_instructions);
    }
    push_dispatchable(&mut out, mode.dispatchable);
    push_allowed_mcp_servers(&mut out, mode.allowed_mcp_servers.as_deref());
    // 从 Zoo-Code 解析出来的模式一定显式声明 groups（官方 schema 必填），
    // 因此空集必须导出成 `groups: []`，不能省略——省略会被读回成「不限制」。
    push_groups(&mut out, true, &mode.groups, &mode.file_restrictions);
    out
}

/// 写一个 YAML 字面块。内容为空时写 `""`，避免产生一个空块（解析回来是空串，等价）。
fn push_block(out: &mut String, key: &str, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        out.push_str(&format!("    {key}: \"\"\n"));
        return;
    }
    out.push_str(&format!("    {key}: |-\n"));
    for line in value.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str("      ");
            out.push_str(line);
            out.push('\n');
        }
    }
}

fn push_groups(
    out: &mut String,
    declared: bool,
    groups: &[super::ToolGroup],
    restrictions: &[FileRestriction],
) {
    if !declared {
        return;
    }
    if groups.is_empty() {
        // 显式空集：Zoo-Code 的 `groups: []`（只有宿主内在工具，如编排者）。
        out.push_str("    groups: []\n");
        return;
    }
    out.push_str("    groups:\n");
    for group in groups {
        let restricted: Vec<&FileRestriction> =
            restrictions.iter().filter(|r| r.group == *group).collect();
        if restricted.is_empty() {
            out.push_str(&format!("      - {}\n", group.as_str()));
            continue;
        }
        for r in restricted {
            out.push_str(&format!("      - - {}\n", group.as_str()));
            out.push_str(&format!("        - fileRegex: {}\n", quote(&r.regex)));
            if !r.description.trim().is_empty() {
                out.push_str(&format!(
                    "          description: {}\n",
                    quote(&r.description)
                ));
            }
        }
    }
}

/// 本仓扩展 `dispatchable`：只有 false 才写，避免给 Zoo-Code 文件增加无意义噪声。
fn push_dispatchable(out: &mut String, dispatchable: bool) {
    if !dispatchable {
        out.push_str("    dispatchable: false\n");
    }
}

/// Zoo-Code `allowedMcpServers`：None 时整键省略；Some([]) 显式写空列表。
fn push_allowed_mcp_servers(out: &mut String, servers: Option<&[String]>) {
    let Some(servers) = servers else {
        return;
    };
    if servers.is_empty() {
        out.push_str("    allowedMcpServers: []\n");
        return;
    }
    out.push_str("    allowedMcpServers:\n");
    for server in servers {
        out.push_str(&format!("      - {}\n", quote(server)));
    }
}

/// YAML 双引号标量与 JSON 字符串兼容；用 `serde_json` 免去手写转义。
fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// 拆出 `render_body` 生成的 `## 何时使用` / `## 工作准则` 两段。
///
/// 只认**行首**的同名二级标题；正文里引用的字面量不会被误切。两段之外的顺序保持原样。
fn split_generated_sections(body: &str) -> (String, String, String) {
    let when_at = heading_at(body, "## 何时使用");
    let custom_at = heading_at(body, "## 工作准则");
    match (when_at, custom_at) {
        (None, None) => (body.trim().to_string(), String::new(), String::new()),
        (Some(w), None) => (
            body[..w].trim().to_string(),
            body[after_heading(body, w)..].trim().to_string(),
            String::new(),
        ),
        (None, Some(c)) => (
            body[..c].trim().to_string(),
            String::new(),
            body[after_heading(body, c)..].trim().to_string(),
        ),
        (Some(w), Some(c)) if w < c => (
            body[..w].trim().to_string(),
            body[after_heading(body, w)..c].trim().to_string(),
            body[after_heading(body, c)..].trim().to_string(),
        ),
        (Some(w), Some(c)) => (
            body[..c].trim().to_string(),
            body[after_heading(body, w)..].trim().to_string(),
            body[after_heading(body, c)..w].trim().to_string(),
        ),
    }
}

fn heading_at(body: &str, heading: &str) -> Option<usize> {
    body.match_indices(heading)
        .find(|(i, _)| *i == 0 || body[..*i].ends_with('\n'))
        .map(|(i, _)| i)
}

fn after_heading(body: &str, at: usize) -> usize {
    let rest = &body[at..];
    at + rest.find('\n').map(|i| i + 1).unwrap_or(rest.len())
}

fn same_path(a: &Path, b: &Path) -> bool {
    let a = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let b = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    a == b
}

fn inside_root(path: &Path) -> bool {
    let dir = root();
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path.starts_with(dir)
}

fn is_yaml(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
}

fn restore(path: &Path, previous: Option<&[u8]>) {
    match previous {
        Some(bytes) => {
            let _ = crate::platform::text::write_atomic_bytes(path, bytes);
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::pin_data_dir;

    const YAML: &str = r#"customModes:
  - slug: docs-writer
    name: Docs Writer
    roleDefinition: 你只写文档。
    whenToUse: 需要改 Markdown 时。
    customInstructions: |-
      - 只改 docs/。
      - 不碰代码。
    groups:
      - read
      - - edit
        - fileRegex: \.md$
          description: 只改 Markdown
"#;

    #[test]
    fn 导入后能被清单发现且往返导出不重复加标题() {
        let _pin = pin_data_dir("roles-import");
        let report = import_yaml(YAML, false).unwrap();
        assert_eq!(report.imported, vec!["docs-writer"]);
        assert!(report.overwritten.is_empty());

        let role = super::super::find("docs-writer").expect("导入的角色必须能按 id 找到");
        assert_eq!(role.name, "Docs Writer");
        assert_eq!(role.groups.len(), 2);
        assert_eq!(role.file_restrictions.len(), 1);
        assert_eq!(role.file_restrictions[0].regex, r"\.md$");
        assert!(role.body.contains("## 何时使用"));
        assert!(role.body.contains("## 工作准则"));

        let exported = export_yaml(&role);
        let modes = import::parse(&exported).unwrap();
        assert_eq!(modes[0].role_definition, "你只写文档。");
        assert_eq!(modes[0].when_to_use, "需要改 Markdown 时。");
        assert!(modes[0].custom_instructions.contains("不碰代码。"));
        assert_eq!(modes[0].groups.len(), 2);
        assert_eq!(modes[0].file_restrictions.len(), 1);
        assert_eq!(modes[0].file_restrictions[0].description, "只改 Markdown");
    }

    #[test]
    fn 空groups与空mcp列表往返不丢失() {
        let _pin = pin_data_dir("roles-import-empty-groups");
        let yaml = r#"customModes:
  - slug: orchestrator-like
    name: Orchestrator Like
    description: 只派活，不碰工作区
    roleDefinition: 你只负责编排。
    groups: []
    allowedMcpServers: []
    dispatchable: false
"#;
        import_yaml(yaml, false).unwrap();
        let role = super::super::find("orchestrator-like").unwrap();
        assert!(role.groups_declared);
        assert!(role.groups.is_empty());
        assert_eq!(role.allowed_mcp_servers, Some(Vec::new()));
        assert_eq!(role.description, "只派活，不碰工作区");
        assert!(!role.dispatchable, "本仓扩展 dispatchable 必须保留");

        let exported = export_yaml(&role);
        assert!(exported.contains("groups: []"), "{exported}");
        assert!(exported.contains("allowedMcpServers: []"), "{exported}");
        assert!(exported.contains("dispatchable: false"), "{exported}");
        let back = import::parse(&exported).unwrap();
        assert!(back[0].groups.is_empty());
        assert!(!back[0].dispatchable);
        assert_eq!(back[0].allowed_mcp_servers, Some(Vec::new()));
        assert_eq!(back[0].description, "只派活，不碰工作区");
    }

    #[test]
    fn 同名文件必须显式覆盖且失败时不留半成品() {
        let _pin = pin_data_dir("roles-import-conflict");
        import_yaml(YAML, false).unwrap();
        let err = import_yaml(YAML, false).unwrap_err();
        assert!(matches!(err, ManageError::Conflict(_)), "{err:?}");

        let replacement = YAML.replace("你只写文档。", "你只写文档，而且更短。");
        let report = import_yaml(&replacement, true).unwrap();
        assert_eq!(report.overwritten, vec!["docs-writer"]);
        let role = super::super::find("docs-writer").unwrap();
        assert!(role.body.contains("更短"));

        // 同一批里第二个模式冲突时，第一个也不能落盘。
        let batch = replacement.replace("docs-writer", "docs-writer-b")
            + "  - slug: prompt-engineer\n    name: Alias\n    roleDefinition: x\n";
        let before = super::super::find("docs-writer-b");
        assert!(before.is_none());
        let err = import_yaml(&batch, false).unwrap_err();
        assert!(matches!(err, ManageError::Invalid(_)), "{err:?}");
        assert!(
            super::super::find("docs-writer-b").is_none(),
            "整批失败不得留下第一个文件"
        );
    }

    #[test]
    fn 内置角色不能被导入覆盖或删除() {
        let _pin = pin_data_dir("roles-import-builtin");
        let yaml = YAML.replace("docs-writer", "architect");
        let err = import_yaml(&yaml, true).unwrap_err();
        assert!(matches!(err, ManageError::Conflict(_)), "{err:?}");
        let err = delete_user("architect").unwrap_err();
        assert!(matches!(err, ManageError::Forbidden(_)), "{err:?}");
    }

    #[test]
    fn 删除外部角色会移除文件() {
        let _pin = pin_data_dir("roles-delete");
        import_yaml(YAML, false).unwrap();
        let path = root().join("docs-writer.yaml");
        assert!(path.is_file());
        delete_user("docs-writer").unwrap();
        assert!(!path.exists());
        assert!(super::super::find("docs-writer").is_none());
    }

    #[test]
    fn 保留别名不能作为新slug() {
        let _pin = pin_data_dir("roles-alias");
        let yaml = YAML.replace("docs-writer", "prompt-engineer");
        let err = import_yaml(&yaml, false).unwrap_err();
        assert!(matches!(err, ManageError::Invalid(_)), "{err:?}");
    }

    #[test]
    fn 大小写不同的slug在同一批里被拒绝() {
        let _pin = pin_data_dir("roles-case");
        let batch = format!("{YAML}{}", YAML.replace("docs-writer", "DOCS-WRITER"));
        let err = import_yaml(&batch, false).unwrap_err();
        assert!(matches!(err, ManageError::Invalid(_)), "{err:?}");
        assert!(!root().join("docs-writer.yaml").exists());
    }
}
