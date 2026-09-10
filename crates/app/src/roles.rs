//! 角色（Role）：可切换的指令扮演单元，区分「通用指令」与「子代理专属指令」。
//!
//! # 为什么需要
//!
//! 现有指令链路只有一条：`rules.rs`（`AGENTS.md` + `.coder/rules/`）→
//! `system_prompt.rs` 分段组装 → **主 agent 与子代理共用**。这带来两个缺口：
//!
//! 1. 无法让同一个模型在不同任务里「扮演」不同的角色（审查员 / 调研员 / 实现者……）；
//! 2. 无法承载**只该进子代理、不该进主 agent 上下文**的指令（子代理有独立的子会话与
//!    工具预算，其专属纪律若注入主 agent 会污染主上下文、且对主 agent 无意义）。
//!
//! # 载体（两处：工作区优先，全局兜底）
//!
//! ```text
//! <工作区>/.coder/roles/<角色名>.md      # 项目级角色（优先）
//! <数据目录>/roles/<角色名>.md           # 用户级全局角色（%APPDATA%\coder\roles）
//! ---
//! name: 代码审查员            # 缺省回退文件名
//! description: 审查改动找 bug  # 注入主 agent 的清单（仅名称+描述，正文不外泄）
//! ---
//! ## 通用指令
//! 主 agent 采纳该角色时注入；子代理同样注入。
//!
//! ## 子代理专属指令
//! 仅子代理运行该角色时注入；主 agent 永远看不到这一节正文。
//! ```
//!
//! # 两类指令的注入边界（核心不变量）
//!
//! | 指令段 | 主 agent（用户选定该角色） | 子代理（按 `role` 参数匹配） |
//! |---|---|---|
//! | 通用指令 | 注入（**末尾 user 消息**，见下） | 注入（system 段） |
//! | 子代理专属指令 | **不注入**，正文不进上下文 | 注入 |
//! | 角色清单（名称+描述） | 注入 system（供主 agent 决定调哪个角色） | 不注入 |
//!
//! 主 agent 对专属指令的**唯一感知**是系统提示里的角色清单条目（名称 + 一句话描述），
//! 正文既不注入也不落库到主会话——这是「只能被调用的子代理专属指令」的落地方式。
//!
//! # 主 agent 的角色为什么走 user 消息（缓存不变量）
//!
//! system 提示词位于 KV cache 前缀的**最前端**，其中任何字节变化都会让整段前缀失效。
//! 实测（真实网关，prompt≈12.8k）：角色正文放 system 首位 → 切换角色命中率 **0%**；
//! 放 system 末位 → 仍仅 **3%**（上游把 system 视为一个编码单元）；而 system 逐字节不动、
//! 角色作为**末尾 user 消息**追加 → **98.2%**（与「什么都不改」的基线完全一致，零切换代价）。
//!
//! 因此主 agent 采纳角色时不改 system，而是注入一条带标记的 user 消息
//! （[`notice_text`]）。标记 `⟦role:<名>|<指纹>⟧` 让下次运行能判断「当前角色是否已生效」：
//! 指纹取自通用指令正文，因此**改角色文件立即生效**；标记被压缩/硬裁剪折叠掉后，
//! 下次运行自动重注入**最新**定义——角色指令的"有效期"天然到下次压缩为止。
//!
//! # 容错
//!
//! 目录/文件缺失、frontmatter 缺失、编码错误一律跳过并 warn，绝不阻塞 agent 循环
//! （与 `rules.rs` 同一策略）。单条正文截断 [`PER_ROLE_MAX_BYTES`]，
//! 角色数与总体积分别设上限以防目录爆炸。

use serde::Serialize;
use std::path::Path;

/// 角色目录（相对工作区根）
pub const ROLES_DIR: &str = ".coder/roles";
/// 单条角色正文截断字节（UTF-8 边界安全）
pub const PER_ROLE_MAX_BYTES: usize = 32 * 1024;
/// 角色条数上限（防目录爆炸）
pub const MAX_ROLE_COUNT: usize = 50;
/// 角色清单注入主 agent 时的描述截断字符数
pub const DESC_MAX_CHARS: usize = 200;

/// 通用指令段的标题（`## ` 之后的字面标题）
pub const COMMON_HEADING: &str = "通用指令";
/// 子代理专属指令段的标题
pub const SUBAGENT_HEADING: &str = "子代理专属指令";

/// 一个角色：名称、描述、以及两段互斥的指令。
#[derive(Debug, Clone, Serialize)]
pub struct Role {
    /// 角色名（frontmatter `name`，缺省回退文件名去扩展名）
    pub name: String,
    /// 一句话职责（注入主 agent 的角色清单用）
    pub description: String,
    /// 通用指令：主 agent 采纳该角色时注入，子代理运行时同样注入
    pub common: String,
    /// 子代理专属指令：**仅**子代理运行时注入，主 agent 上下文绝不包含
    pub subagent: String,
    /// 来源文件绝对路径（便于排查）
    pub source: String,
}

impl Role {
    /// 子代理运行该角色时应注入的完整指令：通用 + 专属（专属在前，符合「先总则后特别」）。
    pub fn subagent_instructions(&self) -> String {
        let mut out = String::new();
        if !self.common.trim().is_empty() {
            out.push_str(&format!("## {COMMON_HEADING}\n{}\n", self.common.trim()));
        }
        if !self.subagent.trim().is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("## {SUBAGENT_HEADING}\n{}\n", self.subagent.trim()));
        }
        out
    }
}

/// 角色指令消息的标记前缀。标记形如 `⟦role:<名>|<指纹>⟧`，默认身份为 `⟦role:*|-⟧`。
///
/// 用正文前缀标记而非新增 DB 列/新 role 值：零 schema 变更，且消息对上游 LLM
/// 就是一条普通 user 消息——语义上正是「追加一条扮演要求」。
pub const ROLE_MARK_PREFIX: &str = "⟦role:";
/// 上下文段（首轮注入的 user 消息：技能 / 项目规则 / 子代理协作）的标记前缀。
/// 与角色标记一样，仅作「是否已注入」的判据，不引入 DB schema 变更。
pub const CONTEXT_MARK_PREFIX: &str = "⟦ctx⟧";
/// 标记结束符
const ROLE_MARK_END: char = '⟧';
/// 默认身份（未采纳任何角色）在标记中的名字
pub const DEFAULT_ROLE_MARK: &str = "*";

/// 稳定内容指纹（FNV-1a 32 位，8 位十六进制小写）。
///
/// **不能用 `DefaultHasher`**：它不保证跨进程/跨版本稳定，而本指纹要跨重启比对
/// （判断历史里那条角色指令是否还是当前定义）。
pub fn fingerprint(text: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in text.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08x}")
}

/// 角色（或默认身份）在标记中应有的 `(名, 指纹)`。
pub fn notice_mark(role: Option<&Role>) -> (String, String) {
    match role {
        Some(r) => (r.name.clone(), fingerprint(&r.common)),
        None => (DEFAULT_ROLE_MARK.to_string(), "-".to_string()),
    }
}

/// 构造主 agent 的角色指令消息正文（**只含通用指令**，专属指令绝不出现在主上下文）。
pub fn notice_text(role: Option<&Role>) -> String {
    match role {
        Some(r) => {
            let body = if r.common.trim().is_empty() {
                "（该角色未定义通用指令；其子代理专属指令仅在子代理运行时生效。）".to_string()
            } else {
                r.common.trim().to_string()
            };
            format!(
                "{}{}|{}{}\n从现在起以「{}」的身份工作，直到角色变更或下次上下文压缩。\
\n以下为该角色指令，全程遵守:\n\n{}",
                ROLE_MARK_PREFIX,
                r.name,
                fingerprint(&r.common),
                ROLE_MARK_END,
                r.name,
                body
            )
        }
        None => format!(
            "{}{}|-{}\n结束角色扮演，恢复默认身份（Coder）。除非用户另有说明，按默认身份继续工作。",
            ROLE_MARK_PREFIX, DEFAULT_ROLE_MARK, ROLE_MARK_END
        ),
    }
}

/// 从消息正文解析角色标记；非角色消息返回 `None`。
pub fn parse_mark(content: &str) -> Option<(String, String)> {
    let rest = content.strip_prefix(ROLE_MARK_PREFIX)?;
    let end = rest.find(ROLE_MARK_END)?;
    let (name, fp) = rest[..end].split_once('|')?;
    Some((name.to_string(), fp.to_string()))
}

/// 去掉 frontmatter，返回 `(name, description, body)`。
fn parse_frontmatter(text: &str) -> (String, String, &str) {
    let mut name = String::new();
    let mut desc = String::new();
    let trimmed = text.trim_start();
    if !trimmed.starts_with("---") {
        return (name, desc, text);
    }
    // 找结束分隔线（跳过起始那一行）
    let after_open = &trimmed[3..];
    let after_open = after_open.strip_prefix('\r').unwrap_or(after_open);
    let after_open = after_open.strip_prefix('\n').unwrap_or(after_open);
    let end = after_open.find("\n---").map(|i| i + 1);
    let (fm, body) = match end {
        Some(i) => (&after_open[..i], &after_open[i + 4..]),
        None => (after_open, ""),
    };
    for line in fm.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("name:") {
            name = v.trim().trim_matches('"').trim_matches('\'').to_string();
        } else if let Some(v) = t.strip_prefix("description:") {
            desc = v.trim().trim_matches('"').trim_matches('\'').to_string();
        }
    }
    (name, desc, body)
}

/// 按 `## <标题>` 切分正文，取指定段的正文（不含标题行）。
///
/// 认不出任何 `## ` 标题时，整段视为**通用指令**（让最朴素的单段角色文件也能用）。
fn section_body(body: &str, heading: &str) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let mut cur: Option<&str> = None;
    let mut out: Vec<&str> = Vec::new();
    let mut any_heading = false;
    for line in &lines {
        let t = line.trim();
        if let Some(h) = t.strip_prefix("## ") {
            any_heading = true;
            cur = Some(h.trim());
            continue;
        }
        match cur {
            Some(h) if h == heading => out.push(line),
            Some(_) => {}
            // 首个标题之前的引言：计入通用段（角色文件的"开场白"通常就是总则）
            None => {
                if heading == COMMON_HEADING {
                    out.push(line)
                }
            }
        }
    }
    if !any_heading {
        return if heading == COMMON_HEADING {
            body.trim().to_string()
        } else {
            String::new()
        };
    }
    out.join("\n").trim().to_string()
}

/// 截断到字节上限（UTF-8 边界安全）并标注。
fn truncate_bytes(s: String, limit: usize) -> String {
    if s.len() <= limit {
        return s;
    }
    let mut end = limit;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…（角色指令过长，已截断）", &s[..end])
}

/// 解析单个角色文件。文件名用于回退角色名。
fn read_role(path: &Path, file_name: &str) -> Option<Role> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("角色文件读取失败，已跳过: {} ({e})", path.display());
            return None;
        }
    };
    let (fm_name, fm_desc, body) = parse_frontmatter(&text);
    let fallback = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string());
    let name = if fm_name.trim().is_empty() { fallback } else { fm_name.trim().to_string() };
    let common = truncate_bytes(section_body(body, COMMON_HEADING), PER_ROLE_MAX_BYTES);
    let subagent = truncate_bytes(section_body(body, SUBAGENT_HEADING), PER_ROLE_MAX_BYTES);
    if common.is_empty() && subagent.is_empty() {
        // 空角色等于不存在，避免污染角色清单
        tracing::warn!("角色 {} 无任何指令正文，已跳过: {}", name, path.display());
        return None;
    }
    let description = if fm_desc.trim().is_empty() {
        let first = body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("---"))
            .unwrap_or("");
        first.chars().take(DESC_MAX_CHARS).collect()
    } else {
        fm_desc.trim().chars().take(DESC_MAX_CHARS).collect()
    };
    Some(Role {
        name,
        description,
        common,
        subagent,
        source: path.to_string_lossy().into_owned(),
    })
}

/// 扫描单个角色目录，把解析成功的角色追加到 `out`（同名去重，先扫者优先）。
/// 返回本次因上限被截断而跳过的文件数（0 表示未触发上限）。
fn scan_dir(dir: &Path, label: &str, out: &mut Vec<Role>) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0; // 目录不存在 = 无角色，正常情况
    };
    let mut files: Vec<std::path::PathBuf> = rd
        .flatten()
        .filter(|e| {
            let Ok(meta) = e.metadata() else { return false };
            if !meta.is_file() {
                return false;
            }
            let n = e.file_name().to_string_lossy().into_owned();
            !n.starts_with('.') && n.to_ascii_lowercase().ends_with(".md")
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    let mut skipped = 0usize;
    for p in files {
        if out.len() >= MAX_ROLE_COUNT {
            skipped += 1;
            continue;
        }
        let Some(fname) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if let Some(role) = read_role(&p, &fname) {
            if out.iter().any(|r| r.name == role.name) {
                // 先扫的优先：工作区角色已存在时，全局同名角色被忽略
                tracing::warn!("角色名重复，已忽略后者: {} ({})", role.name, role.source);
                continue;
            }
            out.push(role);
        }
    }
    if skipped > 0 {
        tracing::warn!("角色数达到上限 {MAX_ROLE_COUNT}，忽略 {label} 中剩余 {skipped} 个文件");
    }
    skipped
}

/// 扫描角色目录，返回全部角色（按名称排序）。
///
/// 扫描三处（顺序即优先级）：
/// 1. 工作区 `<cwd>/.coder/roles/`（项目级角色，优先）
/// 2. 全局 `<数据目录>/roles/`（用户级角色，如 %APPDATA%\coder\roles）
/// 3. 全局别名 `<数据目录>/role/`（单数历史目录，兼容早期习惯；优先级最低）
///
/// 同名角色以先扫到的为准，后续目录中的被忽略。
pub fn collect(cwd: &str) -> Vec<Role> {
    let mut out: Vec<Role> = Vec::new();
    // 1. 工作区角色（优先）
    let ws_dir = Path::new(cwd).join(ROLES_DIR);
    scan_dir(&ws_dir, ROLES_DIR, &mut out);
    let ws_count = out.len();
    // 2. 全局角色（补充，同名被忽略）
    let global_dir = crate::paths::roles_dir();
    scan_dir(&global_dir, &global_dir.to_string_lossy(), &mut out);
    let global_count = out.len();
    // 3. 全局单数别名目录 role/（兼容早期习惯，优先级最低）
    let alias_dir = crate::paths::roles_dir_alias();
    if alias_dir != global_dir {
        scan_dir(&alias_dir, &alias_dir.to_string_lossy(), &mut out);
    }
    let alias_count = out.len();

    out.sort_by(|a, b| a.name.cmp(&b.name));
    if !out.is_empty() {
        tracing::info!(
            "已载入 {} 个角色（工作区 {} + 全局 {} + 别名 {}）",
            out.len(),
            ws_count,
            global_count - ws_count,
            alias_count - global_count
        );
    }
    out
}
/// 按名称查角色（支持文件名与 frontmatter name 两种写法，忽略大小写与首尾空白）。
pub fn find(cwd: &str, name: &str) -> Option<Role> {
    let want = name.trim();
    if want.is_empty() {
        return None;
    }
    let all = collect(cwd);
    all.into_iter()
        .find(|r| r.name.eq_ignore_ascii_case(want) || r.name == want)
        .or_else(|| {
            let all = collect(cwd);
            all.into_iter().find(|r| {
                Path::new(&r.source)
                    .file_stem()
                    .map(|s| s.to_string_lossy().eq_ignore_ascii_case(want))
                    .unwrap_or(false)
            })
        })
}

/// 渲染「可调用的子代理角色」清单（名称 + 描述）——注入主 agent，
/// **绝不包含专属指令正文**。
pub fn render_catalog(roles: &[Role]) -> String {
    if roles.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "以下是本工作区已定义的子代理角色。调用 `spawn_subagent` 时可通过 `role` 字段指定角色，\n\
         该角色会带着它自己的专属指令运行（这些指令不在你的上下文中，你无需也无法复述它们）。\n\
         仅当任务的职责与某角色高度吻合时才指定；否则留空 `role`，由子代理按任务描述自行执行。\n\n",
    );
    for r in roles {
        out.push_str(&format!("- {}：{}\n", r.name, r.description));
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试隔离：`collect` 会扫描**全局**角色目录（`<数据目录>/roles` 与 `<数据目录>/role`）。
    /// 若机器上真实存在全局角色，会污染断言（数量/名称）。故测试统一把 `CODER_DATA_DIR`
    /// 指向空临时目录；环境变量全局共享，复用 `paths::ENV_LOCK` 与其他模块串行化。
    fn with_empty_data_dir<T>(f: impl FnOnce() -> T) -> T {
        let _guard = crate::paths::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_DATA_DIR").ok();
        let empty = std::env::temp_dir().join(format!("coder-roles-empty-data-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&empty);
        std::env::set_var("CODER_DATA_DIR", &empty);
        let out = f();
        match prev {
            Some(v) => std::env::set_var("CODER_DATA_DIR", v),
            None => std::env::remove_var("CODER_DATA_DIR"),
        }
        let _ = std::fs::remove_dir_all(&empty);
        out
    }

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("coder-roles-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(ROLES_DIR)).unwrap();
        d
    }

    fn write_role(root: &Path, file: &str, content: &str) {
        std::fs::write(root.join(ROLES_DIR).join(file), content).unwrap();
    }

    #[test]
    fn 解析两段指令_通用与专属分离() {
        with_empty_data_dir(|| {
            let root = tmp_dir("split");
            write_role(
                &root,
                "reviewer.md",
                "---\nname: 代码审查员\ndescription: 审查改动找 bug\n---\n\n\
                 ## 通用指令\n保持只读。\n\n## 子代理专属指令\n输出格式：文件:行 → 问题。\n",
            );
            let roles = collect(&root.to_string_lossy());
            assert_eq!(roles.len(), 1);
            let r = &roles[0];
            assert_eq!(r.name, "代码审查员");
            assert_eq!(r.description, "审查改动找 bug");
            assert_eq!(r.common, "保持只读。");
            assert_eq!(r.subagent, "输出格式：文件:行 → 问题。");
            // 专属段绝不能混进通用段
            assert!(!r.common.contains("输出格式"));
            let full = r.subagent_instructions();
            assert!(full.contains("保持只读。"));
            assert!(full.contains("输出格式"));
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 无标题正文整段视为通用指令() {
        with_empty_data_dir(|| {
            let root = tmp_dir("plain");
            write_role(&root, "helper.md", "---\nname: helper\ndescription: 帮手\n---\n随叫随到。");
            let roles = collect(&root.to_string_lossy());
            assert_eq!(roles[0].common, "随叫随到。");
            assert_eq!(roles[0].subagent, "");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 缺_frontmatter_时回退文件名与首行描述() {
        with_empty_data_dir(|| {
            let root = tmp_dir("nofm");
            write_role(&root, "planner.md", "## 通用指令\n先规划再动手。");
            let roles = collect(&root.to_string_lossy());
            assert_eq!(roles[0].name, "planner");
            assert_eq!(roles[0].common, "先规划再动手。");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 空角色被跳过且目录缺失不报错() {
        with_empty_data_dir(|| {
            let root = tmp_dir("empty");
            write_role(&root, "a.md", "---\nname: a\ndescription: x\n---\n\n## 子代理专属指令\n\n");
            assert!(collect(&root.to_string_lossy()).is_empty());
            let missing = root.join("does-not-exist");
            assert!(collect(&missing.to_string_lossy()).is_empty());
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 清单只含名称与描述不含专属正文() {
        with_empty_data_dir(|| {
            let root = tmp_dir("catalog");
            write_role(
                &root,
                "r.md",
                "---\nname: 审查员\ndescription: 找 bug\n---\n## 子代理专属指令\n秘密纪律XYZ。\n",
            );
            let roles = collect(&root.to_string_lossy());
            let cat = render_catalog(&roles);
            assert!(cat.contains("审查员"));
            assert!(cat.contains("找 bug"));
            assert!(!cat.contains("秘密纪律XYZ"), "角色清单泄漏了子代理专属指令正文");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 指纹稳定且对内容敏感() {
        // 稳定性：同输入必同输出（跨进程比对依赖此性质）
        assert_eq!(fingerprint("保持只读。"), fingerprint("保持只读。"));
        assert_eq!(fingerprint("a"), fingerprint("a"));
        // 敏感性：改一个字符即变
        assert_ne!(fingerprint("保持只读。"), fingerprint("保持只读！"));
        assert_eq!(fingerprint("").len(), 8);
    }

    #[test]
    fn 角色标记可往返解析() {
        with_empty_data_dir(|| {
            let root = tmp_dir("mark");
            write_role(
                &root,
                "r.md",
                "---\nname: 审查员\ndescription: 找 bug\n---\n## 通用指令\n保持只读。\n",
            );
            let r = &collect(&root.to_string_lossy())[0];

            let text = notice_text(Some(r));
            assert!(text.starts_with(ROLE_MARK_PREFIX), "标记必须在正文最前");
            let (name, fp) = parse_mark(&text).expect("应能解析标记");
            assert_eq!(name, "审查员");
            assert_eq!(fp, fingerprint(&r.common));
            assert_eq!((name, fp), notice_mark(Some(r)));
            // 正文含通用指令，且绝不含子代理专属段标题
            assert!(text.contains("保持只读。"));
            assert!(!text.contains(SUBAGENT_HEADING));

            // 默认身份的标记与解析
            let d = notice_text(None);
            assert_eq!(parse_mark(&d), Some(("*".to_string(), "-".to_string())));
            // 非角色消息不误判
            assert!(parse_mark("普通用户消息").is_none());
            assert!(parse_mark("⟦role:缺管道符⟧").is_none());
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 改角色文件使指纹变化() {
        with_empty_data_dir(|| {
            let root = tmp_dir("fpchange");
            let cwd = root.to_string_lossy().into_owned();
            write_role(&root, "r.md", "---\nname: R\ndescription: d\n---\n旧指令。");
            let before = notice_mark(find(&cwd, "R").as_ref());
            // 改写文件后重新解析 → 指纹必须变化（否则改动不会生效）
            write_role(&root, "r.md", "---\nname: R\ndescription: d\n---\n新指令。");
            let after = notice_mark(find(&cwd, "R").as_ref());
            assert_ne!(before, after, "角色文件改动后指纹未变化，改动将无法生效");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 无通用指令的角色也有明确正文() {
        with_empty_data_dir(|| {
            let root = tmp_dir("onlysub");
            write_role(
                &root,
                "s.md",
                "---\nname: S\ndescription: d\n---\n## 子代理专属指令\n仅子代理。\n",
            );
            let r = &collect(&root.to_string_lossy())[0];
            let text = notice_text(Some(r));
            assert!(parse_mark(&text).is_some());
            assert!(!text.contains("仅子代理"), "专属指令正文泄漏到主 agent 消息");
            assert!(text.contains("未定义通用指令"));
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 按名称与文件名均能查到角色() {
        with_empty_data_dir(|| {
            let root = tmp_dir("find");
            write_role(&root, "reviewer.md", "---\nname: 代码审查员\ndescription: d\n---\n通用。");
            let cwd = root.to_string_lossy().into_owned();
            assert!(find(&cwd, "代码审查员").is_some());
            assert!(find(&cwd, "reviewer").is_some());
            assert!(find(&cwd, "  reviewer  ").is_some());
            assert!(find(&cwd, "不存在").is_none());
            let _ = std::fs::remove_dir_all(&root);
        });
    }
}
