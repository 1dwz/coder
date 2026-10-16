//! Skills：自动加载技能目录（全局 `<数据目录>/skills`，可经 settings 的 skills_dir 覆盖）。
//! 每个技能 = 一个子目录，内含 SKILL.md（YAML frontmatter: name/description + 正文）。
//! 技能清单注入 system prompt；LLM 通过内置 `use_skill` 工具按需加载正文。
//!
//! 技能**只来自磁盘**：不内置任何技能。coder 自身的用法说明改由 system 段的固定章节承载，
//! 不占用技能机制——技能是「用户可增删的工作流程」，而程序自身用法属于程序，两者职责不同。
//!
//! # 两个目录来源 × 模式的 `skills` 开关
//!
//! 技能有两类来源，由**运行模式**的 `skills` frontmatter 决定取哪些：
//!
//! | 来源 | 目录 | 何时参与 |
//! |---|---|---|
//! | 全局 | `<数据目录>/skills`（或 `skills_dir` 覆盖的目录） | `skills` 为 `all`（缺省）时 |
//! | 模式专属 | **模式容器内**的 `skills/`，即 `<层>/modes/<模式名>/skills/` | `all` 与 `only` 都参与 |
//!
//! `skills` 三态（见 [`crate::modes::ModeSkills`]）：
//! - 缺省 / `all`：全局 + 模式专属；
//! - `none`：一个都不加载（技能清单段与 `use_skill` 都不出现）；
//! - 数组：**只**加载这些名字（不在名单里的就不加载），来源不限。
//!
//! 两个目录的**同名技能以模式专属那份为准**（[`list_in_dirs`] 的「先出现者获胜」——
//! [`resolve_scope`] 把专属目录排在全局之前）。这是「某个模式下用改造过的同一份技能」
//! 能生效的前提。
//!
//! **判据唯一**：[`resolve_scope`] 是「本轮有哪些技能」的唯一实现，四处消费者
//! （工具装配 / 上下文段注入 / `use_skill` 执行 / `/技能名` 注入）必须共用它——各判一次
//! 必然漂移，症状是「清单里列着但调用被拒」或反之，且都不报错。

use std::path::{Path, PathBuf};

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

impl Scope {
    /// 一个技能都不加载（`skills: none`，或模式解析不到定义时的保守取值）。
    pub fn empty() -> Self {
        Self {
            dirs: Vec::new(),
            only: None,
        }
    }

    /// 本轮是否有任何目录参与（`skills: none` 时为假）。
    ///
    /// 只在测试与断言里用：生产路径不该出现「作用域空了怎么办」这类分支——空作用域
    /// 本身就是正常输入，`list_in_dirs` 对它返回空清单，无需特判。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty()
    }
}

/// 模式专属技能目录：`<模式定义文件同目录>/<模式名>/skills/`。
///
/// 与模式定义**同层**——全局模式的专属技能落全局层、项目级模式的落项目层。不跨层查找：
/// 一份定义写在哪个层，它配套的资源就在哪个层，否则「把模式定义从项目级删掉」会留下
/// 一份全局仍生效的专属技能，用户无从看到它来自哪里。
///
/// `mode_file` 为 `None`（内置模式，无落盘定义）时返回 `None`：内置模式没有自己的容器，
/// 也就没有专属目录。
pub fn mode_skills_dir_of(mode_file: Option<&Path>) -> Option<PathBuf> {
    let f = mode_file?;
    Some(f.parent()?.join(crate::modes::MODE_SKILLS_DIR))
}

/// 算出本轮生效的技能作用域。**唯一实现**（工具装配 / 上下文段 / `use_skill` 执行共用）。
///
/// `cwd` 决定工作区自定义模式能否解析到，因此必须传真实工作区目录。
pub fn resolve_scope(db: &Db, cwd: &str, mode: &crate::run_mode::RunMode) -> Scope {
    // 模式定义解析不到（`Mode(name)` 指向已删除的模式）→ **不加载任何技能**：
    // 与 `RunMode::external_at` 的保守方向一致（宁可少给能力，也不静默放行）。
    let Some(def) = mode.definition(cwd) else {
        return Scope::empty();
    };
    if !crate::agent::external_enabled(cwd, mode) {
        // `external = false`（极简）是比 `skills` 更早的一道闸：外部来源一概不接入。
        return Scope::empty();
    }
    let mode_dir = mode_skills_dir_of(def.file.as_deref().map(Path::new));
    match def.skills {
        crate::modes::ModeSkills::None => Scope::empty(),
        crate::modes::ModeSkills::All => Scope {
            // **专属目录在前**：同名技能以它为准（`list_in_dirs` 先出现者获胜）。
            dirs: ordered_dirs(mode_dir, resolve_dir(db)),
            only: None,
        },
        crate::modes::ModeSkills::Only(names) => Scope {
            dirs: ordered_dirs(mode_dir, resolve_dir(db)),
            only: Some(names),
        },
    }
}
/// 组装参与扫描的目录顺序：**模式专属在前、全局在后**。
///
/// 顺序就是优先级（[`list_in_dirs`] 先出现者获胜），因此它必须只有一处决定——
/// 散在几个分支里手写 `vec![a, b]` 会让「谁覆盖谁」变成每次都要重新推的事。
fn ordered_dirs(mode_dir: Option<PathBuf>, global: PathBuf) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = mode_dir.into_iter().collect();
    dirs.push(global);
    dirs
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
    if body.len() > DEFAULT_BODY_LIMIT {
        let mut end = DEFAULT_BODY_LIMIT;
        while end > 0 && !body.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{}\n…（技能正文过长，已截断；完整文件: 可用 read_file 读取）",
            &body[..end]
        )
    } else {
        body.to_string()
    }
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
pub fn execute_use_skill_global(db: &Db, args: &serde_json::Value) -> ExecuteResponse {
    let scope = Scope {
        dirs: vec![resolve_dir(db)],
        only: None,
    };
    execute_use_skill(&scope, args)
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

    /// 回归护栏：CRLF 行尾的 SKILL.md，frontmatter 闭合后的 `\r` 必须一并跳过，
    /// 正文不得以残留回车开头（旧实现返回 `\r# 正文…`）。
    #[test]
    fn body_crlf_frontmatter_正文不以回车开头() {
        let text = "---\r\nname: demo\r\ndescription: 测试\r\n---\r\n# 正文\r\n内容";
        let b = body(text);
        assert!(
            b.starts_with("# 正文"),
            "CRLF 文件正文应以 # 正文 开头，实际开头: {:?}",
            &b[..b.len().min(20)]
        );
        assert!(
            !b.starts_with('\r'),
            "正文不得以残留回车开头: {:?}",
            &b[..b.len().min(20)]
        );
    }

    /// 无 frontmatter 的文件：正文含 `---`（Markdown 分隔线）不得被误当 frontmatter 剥离。
    #[test]
    fn body_无frontmatter时保留正文分隔线() {
        let text = "# 标题

---

正文段落。";
        let b = body(text);
        assert_eq!(b, text, "无 frontmatter 应原样返回");
    }

    /// 有 frontmatter 但缺闭合分隔线（畸形）：不剥离（宁可保留元数据也不丢正文）。
    #[test]
    fn body_畸形frontmatter不剥离() {
        let text = "---
name: x
# 正文没有闭合行";
        let b = body(text);
        assert!(
            b.contains("name: x"),
            "畸形 frontmatter 不应剥离（保留整段）: {b:?}"
        );
        assert!(b.contains("正文没有闭合行"));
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

    /// GBK 编码的 SKILL.md：既要能被 `list` 列出，也要能通过 `execute_use_skill` 读出正文。
    /// 回归护栏——旧实现 list 用解码器、正文却用 read_to_string，GBK 文件会「列表里有、
    /// 加载正文报错/缺失」。
    #[test]
    fn gbk技能_列表与正文读取一致() {
        let dir = std::env::temp_dir().join(format!("coder-skills-gbk-{}", std::process::id()));
        let sub = dir.join("gbk-skill");
        std::fs::create_dir_all(&sub).unwrap();
        let content =
            "---\nname: gbk-skill\ndescription: 中文技能\n---\n# 正文\n这是 GBK 编码的中文内容。";
        let (gbk, _, _) = encoding_rs::GBK.encode(content);
        std::fs::write(sub.join("SKILL.md"), &gbk).unwrap();

        let skills = list(&dir);
        assert_eq!(skills.len(), 1, "GBK 技能应被列出");
        assert_eq!(skills[0].name, "gbk-skill");

        // 通过一个临时 DB 走 execute_use_skill 路径（skills_dir 指向本临时目录）
        let data = std::env::temp_dir().join(format!("coder-skills-gbk-db-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let db = Db::open(&data).unwrap();
        db.set_setting("skills_dir", dir.to_string_lossy().as_ref())
            .unwrap();
        let r = execute_use_skill_global(&db, &serde_json::json!({ "name": "gbk-skill" }));
        assert!(r.ok, "GBK 技能正文应能读出: {:?}", r.error);
        let out = r.output.unwrap();
        assert!(
            out.contains("这是 GBK 编码的中文内容"),
            "正文应正确解码: {out}"
        );
        assert!(!out.contains('\u{FFFD}'), "不应出现替换字符: {out}");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&data);
    }

    // -----------------------------------------------------------------------
    // 模式作用域（skills 三态 + 模式专属目录）
    // -----------------------------------------------------------------------

    /// 建一个临时技能目录，内含若干技能（每个技能自带一段可辨识的正文）。
    fn make_skill_dir(tag: &str, names: &[&str]) -> PathBuf {
        // 目录名只用 tag + pid：把 `names` 拼进去在 Windows 上是**非法文件名**
        // （`[` `]` `"` 与逗号空格都不允许，实测 `Os { code: 123, InvalidFilename }`）。
        let dir =
            std::env::temp_dir().join(format!("coder-skills-scope-{tag}-{}", std::process::id()));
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

    /// 建一个临时工作区，写入一份模式定义 + 该模式专属技能目录。
    ///
    /// 布局即容器布局：`<cwd>/.coder/modes/<模式名>/mode.md` + `.../skills/<技能>/SKILL.md`。
    fn make_ws(tag: &str, mode_name: &str, frontmatter: &str, mode_skills: &[&str]) -> PathBuf {
        let ws = std::env::temp_dir().join(format!("coder-skills-ws-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        let container = ws.join(crate::modes::MODES_DIR).join(mode_name);
        std::fs::create_dir_all(&container).unwrap();
        std::fs::write(
            container.join(crate::modes::MODE_FILE),
            format!("---\ndescription: 测试模式\n{frontmatter}\n---\n\n正文\n"),
        )
        .unwrap();
        for n in mode_skills {
            let sub = container.join(crate::modes::MODE_SKILLS_DIR).join(n);
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(
                sub.join("SKILL.md"),
                format!("---\nname: {n}\ndescription: 专属 {n}\n---\n专属正文-{n}"),
            )
            .unwrap();
        }
        ws
    }

    /// 建一个 DB，其 `skills_dir` 指向给定全局技能目录。
    fn db_with_skills(tag: &str, dir: &std::path::Path) -> (Db, PathBuf) {
        let data =
            std::env::temp_dir().join(format!("coder-skills-db-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let db = Db::open(&data).unwrap();
        db.set_setting("skills_dir", dir.to_string_lossy().as_ref())
            .unwrap();
        (db, data)
    }

    /// 缺省（不写 `skills`）= 全局 + 模式专属，且**模式专属的同名技能覆盖全局那份**。
    ///
    /// 覆盖方向不能反：用户写一份 `<模式名>-skills/<同名>` 的意图就是「这个模式下用我这份」。
    #[test]
    fn 缺省加载全局与模式专属_专属同名覆盖全局() {
        let global = make_skill_dir("g1", &["shared", "global-only"]);
        let ws = make_ws("d1", "mine", "", &["shared", "own-only"]);
        let cwd = ws.to_str().unwrap();
        let (db, data) = db_with_skills("d1", &global);

        let mode = crate::run_mode::RunMode::parse_stored(cwd, Some("mine"));
        let scope = resolve_scope(&db, cwd, &mode);
        let names: Vec<String> = list_in_dirs(&scope).into_iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            vec!["global-only", "own-only", "shared"],
            "缺省应为全集（全局 + 专属），按名排序"
        );
        // 同名以模式专属那份为准（路径落在专属目录里）
        let shared = list_in_dirs(&scope)
            .into_iter()
            .find(|s| s.name == "shared")
            .unwrap();
        assert!(
            shared.path.contains(crate::modes::MODE_SKILLS_DIR),
            "同名技能应取模式专属那份: {}",
            shared.path
        );
        let body = load_body_in_scope(&scope, "shared").unwrap();
        assert!(body.contains("专属正文-shared"), "{body}");

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `skills: none` = 一个都不加载：作用域为空、清单为空、正文取不到。
    ///
    /// **反向对照**：把 `parse_skills` 里 `falsy` 那一支去掉（`none` 落到 `All`），本用例即红。
    #[test]
    fn skills_none_一个都不加载() {
        let global = make_skill_dir("g2", &["a", "b"]);
        let ws = make_ws("d2", "off", "skills: none", &["own"]);
        let cwd = ws.to_str().unwrap();
        let (db, data) = db_with_skills("d2", &global);

        let mode = crate::run_mode::RunMode::parse_stored(cwd, Some("off"));
        let scope = resolve_scope(&db, cwd, &mode);
        assert!(scope.is_empty(), "skills: none 不参与任何目录");
        assert!(list_in_dirs(&scope).is_empty());
        assert!(load_body_in_scope(&scope, "a").is_none());
        assert!(load_body_in_scope(&scope, "own").is_none());

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `skills: [a]` = 白名单：清单只有它，**其余技能连正文都取不到**。
    ///
    /// 取不到正文这条是关键：若只过滤清单而 `load_body_in_scope` 仍能扫到别处，
    /// 模型仍可用 `use_skill` 读到未列出的技能，「限制」就只剩提示词。
    #[test]
    fn skills_白名单外的技能连正文都取不到() {
        let global = make_skill_dir("g3", &["keep", "drop-me"]);
        let ws = make_ws("d3", "only", "skills: [keep]", &["own-keep", "own-drop"]);
        let cwd = ws.to_str().unwrap();
        let (db, data) = db_with_skills("d3", &global);

        let mode = crate::run_mode::RunMode::parse_stored(cwd, Some("only"));
        let scope = resolve_scope(&db, cwd, &mode);
        let names: Vec<String> = list_in_dirs(&scope).into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["keep"], "白名单外的技能不得出现");
        assert!(load_body_in_scope(&scope, "drop-me").is_none());
        assert!(load_body_in_scope(&scope, "own-drop").is_none());
        // 名单内的照常可读（且来源不限：全局与专属都能被列进名单）
        assert!(load_body_in_scope(&scope, "keep").is_some());

        // execute_use_skill 必须与 list 同源：白名单外的名字要报「不存在」并列出真正可用的
        let r = execute_use_skill(&scope, &serde_json::json!({ "name": "drop-me" }));
        assert!(!r.ok, "白名单外的技能不得被 use_skill 读到");
        assert!(
            r.error.as_deref().unwrap_or("").contains("不存在"),
            "{:?}",
            r.error
        );

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `skills: all` 显式写法与缺省等价（不写该行的老定义升级后行为不变）。
    #[test]
    fn skills_all_与缺省等价() {
        let global = make_skill_dir("g4", &["x"]);
        let ws = make_ws("d4", "explicit-all", "skills: all", &["y"]);
        let cwd = ws.to_str().unwrap();
        let (db, data) = db_with_skills("d4", &global);

        let mode = crate::run_mode::RunMode::parse_stored(cwd, Some("explicit-all"));
        let names: Vec<String> = list_in_dirs(&resolve_scope(&db, cwd, &mode))
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, vec!["x", "y"]);

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `external: false`（极简语义）比 `skills` 更早：技能连目录都不扫。
    #[test]
    fn external_false时技能一律不加载() {
        let global = make_skill_dir("g5", &["a"]);
        let ws = make_ws("d5", "no-ext", "external: false\nskills: all", &["own"]);
        let cwd = ws.to_str().unwrap();
        let (db, data) = db_with_skills("d5", &global);

        let mode = crate::run_mode::RunMode::parse_stored(cwd, Some("no-ext"));
        assert!(resolve_scope(&db, cwd, &mode).is_empty());

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 模式定义解析不到（`Mode(name)` 指向已删除的模式）→ 不加载任何技能（宁可少给）。
    #[test]
    fn 未知模式不加载任何技能() {
        let global = make_skill_dir("g6", &["a"]);
        let (db, data) = db_with_skills("g6", &global);
        let scope = resolve_scope(
            &db,
            "",
            &crate::run_mode::RunMode::Mode(std::sync::Arc::from("ghost")),
        );
        assert!(scope.is_empty());

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 内置模式（`default`，无文件）没有专属目录：只有全局技能。
    /// 反向对照：让 `mode_dir_of` 在无文件时回落某个默认目录，本用例即红。
    #[test]
    fn 内置模式无专属目录() {
        let global = make_skill_dir("g7", &["a"]);
        let ws = std::env::temp_dir().join(format!("coder-skills-ws-d7-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let cwd = ws.to_str().unwrap();
        let (db, data) = db_with_skills("d7", &global);

        let mode = crate::run_mode::RunMode::parse_stored(cwd, Some("default"));
        let names: Vec<String> = list_in_dirs(&resolve_scope(&db, cwd, &mode))
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, vec!["a"], "内置模式只加载全局技能");

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 专属目录落点 = **模式容器内**的 `skills/`（全局模式落全局层、项目级落项目层）。
    #[test]
    fn 专属目录落在模式容器内() {
        let global_mode = PathBuf::from("C:/data/modes/glob/mode.md");
        assert_eq!(
            mode_skills_dir_of(Some(global_mode.as_path())),
            Some(PathBuf::from("C:/data/modes/glob/skills"))
        );
        let project_mode = PathBuf::from("D:/ws/.coder/modes/proj/mode.md");
        assert_eq!(
            mode_skills_dir_of(Some(project_mode.as_path())),
            Some(PathBuf::from("D:/ws/.coder/modes/proj/skills"))
        );
        assert_eq!(mode_skills_dir_of(None), None, "无文件（内置）没有专属目录");
    }
}
