//! Skills：自动加载技能目录（全局 `<数据目录>/skills`，可经 settings 的 skills_dir 覆盖）。
//! 每个技能 = 一个子目录，内含 SKILL.md（YAML frontmatter: name/description + 正文）。
//! 技能清单注入 system prompt；LLM 通过内置 `use_skill` 工具按需加载正文。
//!
//! 技能**只来自磁盘**：不内置任何技能。coder 自身的用法说明改由 system 段的固定章节承载，
//! 不占用技能机制——技能是「用户可增删的工作流程」，而程序自身用法属于程序，两者职责不同。
//!
//! # 来源
//!
//! 技能只有一个来源：全局技能目录（`<数据目录>/skills`，或 `settings.skills_dir` 覆盖）。
//! 模式专属技能容器（`<层>/modes/<模式名>/skills/`）已随模式系统删除。
//!
//! **判据唯一**：[`resolve_scope`] 是「本轮有哪些技能」的唯一实现，四处消费者
//! （工具装配 / 上下文段注入 / `use_skill` 执行 / `/技能名` 注入）必须共用它——各判一次
//! 必然漂移，症状是「清单里列着但调用被拒」或反之，且都不报错。

use std::path::PathBuf;

use common::ExecuteResponse;
use serde::Serialize;

use crate::db::Db;

const DEFAULT_BODY_LIMIT: usize = 30 * 1024;

/// 技能清单进上下文段的条数上限（防技能目录膨胀挤占预算；超出会在段内声明省略数）。
pub const MAX_SKILLS_IN_PROMPT: usize = 40;
/// 技能清单中单条描述的字符上限（超出截断补省略号）。
pub const MAX_SKILL_DESC_CHARS: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// 技能目录（含 SKILL.md 的路径供调试）
    pub path: String,
}

/// 技能目录：settings.skills_dir 优先，默认全局 <数据目录>/skills（%APPDATA%\coder\skills）。
pub fn resolve_dir(db: &Db) -> PathBuf {
    if let Ok(Some(custom)) = db.get_setting("skills_dir") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom.trim());
        }
    }
    crate::paths::skills_dir()
}

// ---------------------------------------------------------------------------
// 模式作用域：本轮到底加载哪些技能（唯一判据）
// ---------------------------------------------------------------------------

/// 本轮生效的技能作用域。
///
/// `dirs` = 参与扫描的目录（全局在前、模式专属在后）；`only` = 需要按名白名单过滤时的名单
/// （`None` = 不过滤）。两者都由 [`resolve_scope`] 从「模式定义 + 目录实况」算出，
/// 不手工拼装——手工拼装正是三处消费者会漂移的地方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// 本轮参与扫描的技能目录（顺序即优先级：同名以**先出现者**为准）。
    pub dirs: Vec<PathBuf>,
    /// 名字白名单（`skills: [a, b]` 那种写法）；`None` = 不按名字过滤。
    pub only: Option<Vec<String>>,
}

/// 算出本轮生效的技能作用域。**唯一实现**（工具装配 / 上下文段 / `use_skill` 执行共用）。
///
/// 单系统之后只有一个来源：全局技能目录。`cwd` 保留在签名里是为了让调用点不必因“将来
/// 可能加工作区级技能”而二次改动；当前实现不读它。
pub fn resolve_scope(db: &Db, _cwd: &str) -> Scope {
    Scope {
        dirs: vec![resolve_dir(db)],
        only: None,
    }
}

/// 从 SKILL.md 提取 frontmatter 的 name/description。
///
/// 与子代理定义（`agents.rs`）共用 [`crate::frontmatter`] —— 两份解析器此前对
/// 「frontmatter 在哪结束」的判定不一致（行内 `---`、CRLF 行尾），此处收敛为唯一实现。
fn parse_frontmatter(text: &str) -> (String, String) {
    let fm = crate::frontmatter::split(text);
    (
        crate::frontmatter::value(fm.head, "name").unwrap_or_default(),
        crate::frontmatter::value(fm.head, "description").unwrap_or_default(),
    )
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
        // 同 rules/identity/agents 的解码口径：GBK 编码的 SKILL.md 若走
        // read_to_string 会被整体静默丢弃（技能凭空消失）。
        let Ok(bytes) = std::fs::read(&md) else {
            continue;
        };
        let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
        let (fm_name, fm_desc) = parse_frontmatter(&text);
        let name = if fm_name.is_empty() {
            path.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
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

/// 按 [`Scope`] 扫描多个目录，得到本轮真正可用的技能清单。
///
/// 三个不可省的语义：
/// 1. **模式专属目录优先**：同名技能以**模式专属那份**为准——用户在某模式下放一份同名技能，
///    意图就是「这个模式下用我这份」（模式自带的覆盖全局的），因此专属目录**先扫**。
///    后出现的同名项整条丢弃，否则清单里会出现两个同名项，而 `use_skill` 只会命中前者——
///    列表与可加载集合当场不一致。
/// 2. **`only` 名单之外的技能不出现**（`skills: [a, b]` 的语义就是「只有这些」）。
/// 3. 结果按名字排序（确定输出，便于测试与缓存键稳定）。
///
/// 目录顺序由 [`resolve_scope`] 保证（专属在前、全局在后），本函数只消费它——
/// **不要在调用方重排**：那会让「谁覆盖谁」散落到多处。
pub fn list_in_dirs(scope: &Scope) -> Vec<Skill> {
    let only = scope.only.as_ref();
    let mut out: Vec<Skill> = Vec::new();
    for dir in &scope.dirs {
        for s in list(dir) {
            if let Some(allow) = only {
                if !allow.iter().any(|n| n == &s.name) {
                    continue;
                }
            }
            if out.iter().any(|e| e.name == s.name) {
                continue; // 先出现者获胜（专属先于全局）
            }
            out.push(s);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 去掉 frontmatter 返回正文，超限截断。
fn body(text: &str) -> String {
    let mut body = text;
    if text.trim_start().starts_with("---") {
        if let Some(end) = text.find("\n---") {
            // 跳过闭合分隔线；CRLF 文件里紧跟的是 `\r\n`，`\r` 必须一并跳过，
            // 否则正文会以残留回车开头（identity/agents 均显式处理 `\r`）。
            let rest = &text[end + 4..];
            body = rest
                .strip_prefix("\r\n")
                .or_else(|| rest.strip_prefix('\n'))
                .unwrap_or(rest);
        }
    }
    let body = body.trim_start_matches('\n');
    crate::text::truncate_bytes_with_note(
        body,
        DEFAULT_BODY_LIMIT,
        "…（技能正文过长，已截断；完整文件: 可用 read_file 读取）",
    )
}

/// 内置 `use_skill` 工具的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
///
/// 与 [`tool_def`] 同源：只在 `tool_def` 之上做一次结构转换，不复制字面量。
pub fn tool_def_def() -> common::ToolDef {
    // 注意：`tool_def()` 直接返回含 name/description/parameters 的对象，
    // 并未像 `ToolSchema` 那样包一层 `function`。
    common::ToolDef::from_json(&tool_def())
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

/// 按本轮 [`Scope`] 加载技能正文：名字必须落在 [`list_in_dirs`] 的结果里。
///
/// **必须经 `list_in_dirs` 过滤**，不能直接扫目录找同名文件：`skills` 白名单之外的技能
/// 必须连正文都取不到（否则模型可以用 `use_skill` 读到清单里没列的技能，
/// 「不加载」就只是一句提示词）。
pub fn load_body_in_scope(scope: &Scope, name: &str) -> Option<String> {
    let skill = list_in_dirs(scope).into_iter().find(|s| s.name == name)?;
    read_body_file(&skill.path).map(|t| body(&t))
}

/// 读取技能正文文件：走 `decode_file_bytes`（同一口径），使 GBK/BOM 的 SKILL.md
/// 也能正确读出——`list` 已用该解码器，若此处用 `read_to_string` 会在 GBK 文件上失败，
/// 造成「列表里有、加载正文却报错/缺失」的不一致（旧实现即如此）。
fn read_body_file(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(crate::tools::encoding::decode_file_bytes(&bytes).text)
}

/// use_skill 执行：按名称查找并返回技能正文。
///
/// `scope` 是本轮生效的技能作用域（[`resolve_scope`] 的产物）。**必须传入**：否则模型
/// 能读到 `skills` 白名单之外的技能正文，而清单里没有它——「限制」就只剩提示词。
///
/// **不收 `db` 参数**：作用域已把「查哪个目录」解析完毕，执行期再去读一次设置就会引入
/// 第二条判据（设置中途被改时，两个来源会给出不同的目录）。作用域是唯一事实源。
pub fn execute_use_skill(scope: &Scope, args: &serde_json::Value) -> ExecuteResponse {
    let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 name 参数");
    };
    let skills = list_in_dirs(scope);
    let Some(skill) = skills.iter().find(|s| s.name == name) else {
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        return ExecuteResponse::err(format!(
            "技能 {name} 不存在。可用技能: {}",
            if names.is_empty() {
                "(无)".into()
            } else {
                names.join(", ")
            }
        ));
    };
    match read_body_file(&skill.path) {
        Some(text) => {
            let b = body(&text);
            ExecuteResponse::ok(format!(
                "# 技能: {}\n{}\n\n（技能目录: {}）",
                skill.name, b, skill.path
            ))
        }
        None => ExecuteResponse::err(format!("读取技能失败: {}", skill.path)),
    }
}

/// 仅按全局目录执行的兼容包装（**测试专用**）。
///
/// 生产路径（`agent` 的工具轮）必须用 [`execute_use_skill`] 并传入本轮作用域。
/// 标 `#[cfg(test)]` 的理由同 [`load_body_in_scope`]：不给「绕开作用域」留一个顺手可用的入口。
#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;

    fn make_skill_dir(tag: &str, names: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("coder-skills-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for n in names {
            let sub = dir.join(n);
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(
                sub.join("SKILL.md"),
                format!("---\nname: {n}\ndescription: {n} 的说明\n---\n正文-{n}"),
            )
            .unwrap();
        }
        dir
    }

    fn db_with_skills(tag: &str, dir: &std::path::Path) -> (Db, PathBuf) {
        let data =
            std::env::temp_dir().join(format!("coder-skills-db-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let db = Db::open(&data).unwrap();
        db.set_setting("skills_dir", dir.to_string_lossy().as_ref())
            .unwrap();
        (db, data)
    }

    #[test]
    fn 全局技能被加载且正文可读() {
        let global = make_skill_dir("all", &["a", "b"]);
        let (db, data) = db_with_skills("all", &global);

        let scope = resolve_scope(&db, "");
        let names: Vec<String> = list_in_dirs(&scope).into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert!(load_body_in_scope(&scope, "a").unwrap().contains("正文-a"));
        assert!(load_body_in_scope(&scope, "missing").is_none());

        let r = execute_use_skill(&scope, &serde_json::json!({"name": "missing"}));
        assert!(!r.ok);
        assert!(
            r.error.as_deref().unwrap_or("").contains("不存在"),
            "{:?}",
            r.error
        );

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn 技能目录不存在时清单为空() {
        let missing =
            std::env::temp_dir().join(format!("coder-skills-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        let (db, data) = db_with_skills("missing", &missing);
        let scope = resolve_scope(&db, "");
        assert!(list_in_dirs(&scope).is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }
}
