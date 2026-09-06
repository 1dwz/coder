//! Skills：自动加载 `~/.agents/skills`（可经 settings 的 skills_dir 覆盖）。
//! 每个技能 = 一个子目录，内含 SKILL.md（YAML frontmatter: name/description + 正文）。
//! 技能清单注入 system prompt；LLM 通过内置 `use_skill` 工具按需加载正文。

use std::path::PathBuf;

use common::ExecuteResponse;
use serde::Serialize;

use crate::db::Db;

const DEFAULT_BODY_LIMIT: usize = 30 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// 技能目录（含 SKILL.md 的路径供调试）
    pub path: String,
}

/// 技能目录：settings.skills_dir 优先，默认 %USERPROFILE%\.agents\skills
pub fn resolve_dir(db: &Db) -> PathBuf {
    if let Ok(Some(custom)) = db.get_setting("skills_dir") {
        let p = PathBuf::from(custom.trim());
        if !custom.trim().is_empty() {
            return p;
        }
    }
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(|h| PathBuf::from(h).join(".agents").join("skills"))
        .unwrap_or_else(|_| PathBuf::from(".agents").join("skills"))
}

/// 从 SKILL.md 提取 frontmatter 的 name/description（简版解析：前缀匹配）。
fn parse_frontmatter(text: &str) -> (String, String) {
    let mut name = String::new();
    let mut desc = String::new();
    let mut in_fm = false;
    let mut fm_done = false;
    for line in text.lines() {
        let t = line.trim();
        if t == "---" {
            if in_fm {
                fm_done = true;
                break;
            }
            in_fm = true;
            continue;
        }
        if in_fm {
            if let Some(v) = t.strip_prefix("name:") {
                name = v.trim().trim_matches('"').trim_matches('\'').to_string();
            } else if let Some(v) = t.strip_prefix("description:") {
                desc = v.trim().trim_matches('"').trim_matches('\'').to_string();
            }
        }
    }
    let _ = fm_done;
    (name, desc)
}

/// 扫描技能目录，返回全部技能（目录名缺失时回退 SKILL.md frontmatter 的 name）。
pub fn list(dir: &std::path::Path) -> Vec<Skill> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut skills = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let md = path.join("SKILL.md");
        let Ok(text) = std::fs::read_to_string(&md) else {
            continue;
        };
        let (fm_name, fm_desc) = parse_frontmatter(&text);
        let name = if fm_name.is_empty() {
            path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            fm_name
        };
        skills.push(Skill {
            name,
            description: fm_desc,
            path: md.to_string_lossy().into_owned(),
        });
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// 去掉 frontmatter 返回正文，超限截断。
fn body(text: &str) -> String {
    let mut body = text;
    if text.trim_start().starts_with("---") {
        if let Some(end) = text.find("\n---") {
            if let Some(rest) = text[end + 4..].strip_prefix('\n') {
                body = rest;
            } else {
                body = &text[end + 4..];
            }
        }
    }
    let body = body.trim_start_matches('\n');
    if body.len() > DEFAULT_BODY_LIMIT {
        let mut end = DEFAULT_BODY_LIMIT;
        while end > 0 && !body.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n…（技能正文过长，已截断；完整文件: 可用 read_file 读取）", &body[..end])
    } else {
        body.to_string()
    }
}

/// 内置 use_skill 工具定义（注册给 LLM）。
pub fn tool_def() -> serde_json::Value {
    serde_json::json!({
        "name": "use_skill",
        "description": "加载指定技能（Skill）的完整说明文档。技能清单见系统提示；当任务命中某技能的适用场景时，先调用本工具获取详细工作流程再执行。",
        "parameters": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "技能名称，见系统提示中的技能清单"}
            },
            "required": ["name"]
        }
    })
}

/// 按名称加载技能正文（供 /技能 调用注入用户消息），不存在返回 None。
pub fn load_body(db: &Db, name: &str) -> Option<String> {
    let dir = resolve_dir(db);
    let skills = list(&dir);
    let skill = skills.iter().find(|s| s.name == name)?;
    std::fs::read_to_string(&skill.path).ok().map(|t| body(&t))
}

/// use_skill 执行：按名称查找并返回技能正文。
pub fn execute_use_skill(db: &Db, args: &serde_json::Value) -> ExecuteResponse {
    let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 name 参数");
    };
    let dir = resolve_dir(db);
    let skills = list(&dir);
    let Some(skill) = skills.iter().find(|s| s.name == name) else {
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        return ExecuteResponse::err(format!(
            "技能 {name} 不存在。可用技能: {}",
            if names.is_empty() { "(无)".into() } else { names.join(", ") }
        ));
    };
    match std::fs::read_to_string(&skill.path) {
        Ok(text) => {
            let b = body(&text);
            ExecuteResponse::ok(format!(
                "# 技能: {}\n{}\n\n（技能目录: {}）",
                skill.name, b, skill.path
            ))
        }
        Err(e) => ExecuteResponse::err(format!("读取技能失败: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_and_body() {
        let text = "---\nname: demo\ndescription: 测试技能\n---\n\n# 正文\n内容";
        let (n, d) = parse_frontmatter(text);
        assert_eq!(n, "demo");
        assert_eq!(d, "测试技能");
        let b = body(text);
        assert!(b.starts_with("# 正文"));
        assert!(!b.contains("description:"));
    }

    #[test]
    fn list_skills_from_disk() {
        let dir = std::env::temp_dir().join(format!("coder-skills-test-{}", std::process::id()));
        let sub = dir.join("my-skill");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("SKILL.md"),
            "---\nname: my-skill\ndescription: hello skill\n---\nbody here",
        )
        .unwrap();
        let skills = list(&dir);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "my-skill");
        assert_eq!(skills[0].description, "hello skill");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
