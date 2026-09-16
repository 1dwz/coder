//! 规则系统：自动载入工作区规则并注入系统提示词，无人值守全程生效。
//!
//! 规则来源（按固定顺序，全部可选、缺省跳过）：
//! 1. 工作区根目录 `AGENTS.md`（社区通用的 agent 指令约定文件）
//! 2. 工作区 `.coder/rules/` 目录下的全部文件（按文件名排序，子目录忽略）
//!
//! 同模块还负责两类「只列清单、不读正文」的上下文段内容（供系统提示词注入，
//! 减少模型为摸清目录结构而反复调用 `list_dir`）：
//! - [`collect_memory_index`] / [`collect_memory_files`]：`.coder/memory/` 下的记忆文件
//! - [`collect_root_files`]：工作区根目录的一层条目（文件与目录）
//!
//! 规则在每次 agent 运行时即时读取（主 agent、子代理、无人值守任务共用同一条
//! `build_system_prompt` 路径），无需任何人工操作；文件有改动自动反映到下一轮对话。
//!
//! 防失控：单条规则截断 `PER_RULE_MAX_BYTES`，规则总数与总体积分别设上限；
//! 读取失败（权限/编码）跳过并 warn，绝不阻塞任务执行。

use serde::Serialize;
use std::path::Path;

/// 工作区根级 agent 指令约定文件
pub const AGENTS_FILE: &str = "AGENTS.md";
/// 单条规则截断字节（UTF-8 边界安全）
pub const PER_RULE_MAX_BYTES: usize = 64 * 1024;
/// 规则条数上限（防目录爆炸）
pub const MAX_RULE_COUNT: usize = 50;
/// 全部规则总体积上限（保护上下文预算）
pub const TOTAL_MAX_BYTES: usize = 256 * 1024;
/// 前端预览截断长度（字符）
pub const PREVIEW_CHARS: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub struct Rule {
    /// 规则名（AGENTS.md 或规则文件名，不含目录前缀）
    pub name: String,
    /// 来源文件的绝对路径（便于排查）
    pub source: String,
    /// 规则正文（已按单条上限截断）
    pub body: String,
    /// 是否因超长被截断
    pub truncated: bool,
}

/// 收集工作区规则：根 `AGENTS.md` + `.coder/rules/` 下全部文件（按文件名排序）。
/// 任何一步失败都跳过（warn），保证 agent 循环不因规则问题中断。
pub fn collect(cwd: &str) -> Vec<Rule> {
    let mut out: Vec<Rule> = Vec::new();
    let mut total = 0usize;
    let root = Path::new(cwd);

    // 1) 根目录 AGENTS.md
    if let Some(rule) = read_rule(root.join(AGENTS_FILE).as_path(), AGENTS_FILE) {
        total += rule.body.len();
        out.push(rule);
    }

    // 2) .coder/rules/ 目录（文件名排序；跳过子目录与隐藏文件）
    let dir = root.join(".coder").join("rules");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return out; // 目录不存在 = 无规则，正常情况
    };
    let mut files: Vec<std::path::PathBuf> = rd
        .flatten()
        .filter(|e| {
            let Ok(meta) = e.metadata() else { return false };
            meta.is_file() && !e.file_name().to_string_lossy().starts_with('.')
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    for p in files {
        if out.len() >= MAX_RULE_COUNT {
            tracing::warn!("规则数达到上限 {MAX_RULE_COUNT}，忽略 .coder/rules/ 中剩余文件");
            break;
        }
        if total >= TOTAL_MAX_BYTES {
            tracing::warn!("规则总体积达到上限 {TOTAL_MAX_BYTES} 字节，忽略后续规则");
            break;
        }
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if let Some(rule) = read_rule(&p, &name) {
            total += rule.body.len();
            out.push(rule);
        }
    }
    if !out.is_empty() {
        tracing::info!("已载入 {} 条工作区规则（共 {} 字节）", out.len(), total);
    }
    out
}

/// 读取单条规则文件；缺失返回 None，读取/转码失败 warn 后返回 None。
fn read_rule(path: &Path, name: &str) -> Option<Rule> {
    let Ok(meta) = std::fs::metadata(path) else {
        return None;
    };
    if !meta.is_file() {
        return None;
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            // 二进制文件（含 NUL）不注入，避免污染提示词
            if bytes[..bytes.len().min(8192)].contains(&0) {
                tracing::warn!("规则文件 {name} 疑似二进制，已跳过");
                return None;
            }
            // 与 identity.rs 同一解码口径：GBK/UTF-16 等非 UTF-8 规则文件（Windows 常见）
            // 必须正确转码，否则 from_utf8_lossy 会把字节替换成 U+FFFD 乱码注入提示词，
            // 模型拿到的是被静默损坏的指令。
            let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
            let truncated = text.len() > PER_RULE_MAX_BYTES;
            let body = if truncated {
                // 在字符边界处截断，避免切出乱码
                let mut e = PER_RULE_MAX_BYTES;
                while e > 0 && !text.is_char_boundary(e) {
                    e -= 1;
                }
                text[..e].to_string()
            } else {
                text
            };
            let source = path.to_string_lossy().into_owned();
            tracing::debug!(rule = name, bytes = body.len(), truncated, "载入规则");
            Some(Rule {
                name: name.into(),
                source,
                body,
                truncated,
            })
        }
        Err(e) => {
            tracing::warn!("读取规则文件 {name} 失败: {e}");
            None
        }
    }
}

/// 渲染「项目规则」段正文；无规则返回空串（配合 with_section 的空段跳过）。
/// 每条规则带 `### 名称` 小标题与截断说明，便于模型区分来源。
pub fn render(rules: &[Rule]) -> String {
    if rules.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "以下规则由工作区自动载入，优先级高于你的默认习惯；执行任务（含无人值守场景）时必须遵守：\n",
    );
    for r in rules {
        s.push_str(&format!("\n### {}\n", r.name));
        if r.truncated {
            s.push_str(&format!("（内容超过 {PER_RULE_MAX_BYTES} 字节，已截断；完整内容请用 read_file 读取 {}）\n\n", r.source));
        }
        s.push_str(r.body.trim());
        s.push('\n');
    }
    s
}

/// 工作区记忆目录（相对 cwd）：`.coder/memory/`。
pub const MEMORY_DIR: &str = ".coder/memory";
/// 记忆清单条数上限（防目录爆炸）。
pub const MAX_MEMORY_ITEMS: usize = 60;
/// 记忆清单单条文件名最大长度（字符，超长截断并省略号）。
pub const MAX_MEMORY_NAME_CHARS: usize = 80;

/// 单条记忆清单项：文件名 + 最后修改时间（本地时间）。
#[derive(Debug, Clone, Serialize)]
pub struct MemoryItem {
    pub name: String,
    pub modified: String,
}

/// 收集 `.coder/memory/` 下**顶层**的 `*.md` / `*.txt` 记忆文件（仅文件名 + 最后修改时间，
/// 不含内容），按文件名排序、条数截断。目录/隐藏文件/其它扩展名忽略。
///
/// 只列清单不注入正文：内容可能很大（facts.md 达 ~100KB），模型按需用 `read_file`
/// 读取相关条目即可——与 `.qoder/memory/MEMORY.md` 的「索引 + 单条事实文件」同构。
pub fn collect_memory_index(cwd: &str) -> Vec<MemoryItem> {
    let dir = Path::new(cwd).join(MEMORY_DIR);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new(); // 目录不存在 = 无记忆，正常情况
    };
    let mut items: Vec<MemoryItem> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // 只取 .md / .txt；忽略隐藏文件
            let lower = name.to_lowercase();
            let ok_ext = lower.ends_with(".md") || lower.ends_with(".txt");
            if !ok_ext || name.starts_with('.') {
                return None;
            }
            let Ok(meta) = e.metadata() else { return None };
            if !meta.is_file() {
                return None;
            }
            // 本地时间 "yyyy-MM-dd HH:mm"
            let modified = format_modified(meta.modified().ok());
            Some(MemoryItem {
                name: truncate_name(&name),
                modified,
            })
        })
        .collect();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    if items.len() > MAX_MEMORY_ITEMS {
        tracing::warn!("记忆文件数超过 {MAX_MEMORY_ITEMS}，仅列出前 {MAX_MEMORY_ITEMS} 条");
        items.truncate(MAX_MEMORY_ITEMS);
    }
    items
}

/// 渲染「工作区记忆」段正文（`文件名 — 最后修改时间` 一行一条）；无记忆返回空串。
pub fn render_memory_index(items: &[MemoryItem]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut s = String::from("工作区 `.coder/memory/` 下的记忆文件（文件名 + 最后修改时间；内容按需用 read_file 读取）：\n");
    for it in items {
        s.push_str(&format!("- {} — {}\n", it.name, it.modified));
    }
    s
}

/// 最后修改时间 → "yyyy-MM-dd HH:mm"（本地时区）；取不到（文件系统不支持 mtime）时给 "—"。
fn format_modified(t: Option<std::time::SystemTime>) -> String {
    use chrono::{Local, TimeZone};
    let Some(t) = t else { return "—".into() };
    let Ok(since_epoch) = t.duration_since(std::time::UNIX_EPOCH) else {
        return "—".into();
    };
    let secs = since_epoch.as_secs() as i64;
    // 合理边界：0 .. now + 10 年（防异常 mtime 溢出/荒谬值）
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if secs < 0 || secs > now + 86400 * 365 * 10 {
        return "—".into();
    }
    match Local.timestamp_opt(secs, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => "—".into(),
    }
}

/// 超长文件名截断（UTF-8 边界安全）。
fn truncate_name(name: &str) -> String {
    let mut chars: Vec<char> = name.chars().collect();
    if chars.len() > MAX_MEMORY_NAME_CHARS {
        chars.truncate(MAX_MEMORY_NAME_CHARS - 1);
        chars.push('…');
    }
    chars.into_iter().collect()
}

// ---------------------------------------------------------------------------
// 目录清单段（只列清单、不读正文）
// ---------------------------------------------------------------------------

/// 工作区根目录清单的条数上限（防超大目录撑爆上下文段）。
pub const MAX_ROOT_ITEMS: usize = 200;
/// 记忆目录清单的条数上限（比 [`MAX_MEMORY_ITEMS`] 宽松：这里连非记忆文件也要列出）。
pub const MAX_MEMORY_FILES: usize = 200;
/// 清单中单条名称的字符上限（超长截断补省略号）。
pub const MAX_INDEX_NAME_CHARS: usize = 80;

/// 工作区根目录的**顶层条目**清单（一层：文件与目录都列）。
///
/// 目录以尾随 `/` 标记，与文件名区分（模型据此判断该 `read_file` 还是该 `list_dir` 下一层）。
/// 只给名称不给大小/时间：这两项对「先判断该读哪个文件」几乎没有增量信息，
/// 却会让段体积随条目数线性膨胀。
/// 目录不存在（cwd 已失效）或读取失败 → 空清单；条数超 [`MAX_ROOT_ITEMS`] 截断并 warn。
/// 排序：带点前缀的配置项（`.coder` 等）优先展示，其余按名称升序，
/// 同权内目录排在文件之前（确定性输出，不随文件系统枚举顺序抖动）。
pub fn collect_root_files(cwd: &str) -> Vec<String> {
    let dir = Path::new(cwd);
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new(); // 目录不存在/不可读 = 无清单，正常情况
    };
    let mut entries: Vec<(bool, String)> = rd
        .flatten()
        .map(|e| {
            // 用 file_type() 而非 metadata()：前者不跟随符号链接，
            // 避免 Windows 上目录联接被展开成目标类型。
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let name = e.file_name().to_string_lossy().into_owned();
            let name = if is_dir { format!("{name}/") } else { name };
            (is_dir, name)
        })
        .collect();
    entries.sort_by(|a, b| {
        (rank_name(&a.1), !a.0, a.1.as_str()).cmp(&(rank_name(&b.1), !b.0, b.1.as_str()))
    });
    if entries.len() > MAX_ROOT_ITEMS {
        tracing::warn!(
            "工作区根目录条目数超过 {MAX_ROOT_ITEMS}，仅列出前 {MAX_ROOT_ITEMS} 个: {}",
            dir.display()
        );
        entries.truncate(MAX_ROOT_ITEMS);
    }
    entries
        .into_iter()
        .map(|(_, n)| truncate_index_name(&n))
        .collect()
}

/// 排序权重：带点前缀（`.gitignore`、`.coder` 等配置项，以及 UTF-8 无法解码的文件名
/// 经 `to_string_lossy` 得到的 `\u{FFFD}` 开头项）排在最前，其余按名称升序。
fn rank_name(name: &str) -> u8 {
    if name.starts_with('.') || name.starts_with('\u{FFFD}') {
        0
    } else {
        1
    }
}

/// 记忆目录的**全部顶层条目**名称（含非 md/txt 文件），按名称升序、条数截断。
///
/// 与 [`collect_memory_index`] 的分工：后者给模型「该读哪些记忆」并附修改时间，
/// 本函数如实列出目录里还有哪些**其它**文件（如 `state.json` 等工具产物），
/// 免得模型为确认「某个文件在不在」而反复调用 `list_dir`。
/// 目录不存在或为空 → 空清单。
pub fn collect_memory_files(cwd: &str) -> Vec<String> {
    let dir = Path::new(cwd).join(MEMORY_DIR);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new(); // 目录不存在 = 无记忆目录，正常情况
    };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| (rank_name(a), a.as_str()).cmp(&(rank_name(b), b.as_str())));
    if names.len() > MAX_MEMORY_FILES {
        tracing::warn!("记忆目录条目数超过 {MAX_MEMORY_FILES}，仅列出前 {MAX_MEMORY_FILES} 条");
        names.truncate(MAX_MEMORY_FILES);
    }
    names.into_iter().map(|n| truncate_index_name(&n)).collect()
}

/// 渲染「工作区文件」段正文；无条目返回空串。
pub fn render_root_files(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "工作区根目录下的一层条目（目录以尾随 `/` 标记；需要更深层或文件大小时用 list_dir / read_file）：\n",
    );
    for n in names {
        s.push_str(&format!("- {n}\n"));
    }
    s
}

/// 记忆段正文：`## 工作区记忆` 的补充条目。
///
/// 只在存在「非 md/txt 条目」时产出内容——此时模型光看记忆清单会误判目录构成，
/// 需要知道还有什么（也给「目录里有没有某个文件」一个确定答案，省掉一次 `list_dir` 调用）。
/// 因此只列 md/txt 之外的条目：已被清单列出的记忆文件不重复出现，避免同一段里说两遍。
pub fn render_memory_other_files(all: &[String]) -> String {
    let others: Vec<&str> = all
        .iter()
        .map(String::as_str)
        .filter(|n| !is_memory_file(n))
        .collect();
    if others.is_empty() {
        return String::new();
    }
    let mut s =
        String::from("该目录下还有以下非 `*.md` / `*.txt` 条目（目录或工具产物，非记忆正文）：\n");
    for n in others {
        s.push_str(&format!("- {n}\n"));
    }
    s
}

/// 是否属于「记忆清单」收录范围（`.md` / `.txt`，且非隐藏文件）；与 [`collect_memory_index`] 同口径。
fn is_memory_file(name: &str) -> bool {
    let lower = name.to_lowercase();
    (lower.ends_with(".md") || lower.ends_with(".txt")) && !name.starts_with('.')
}

/// 清单名称截断（UTF-8 边界安全）；字符上限见 [`MAX_INDEX_NAME_CHARS`]。
fn truncate_index_name(name: &str) -> String {
    let mut chars: Vec<char> = name.chars().collect();
    if chars.len() > MAX_INDEX_NAME_CHARS {
        chars.truncate(MAX_INDEX_NAME_CHARS - 1);
        chars.push('…');
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建临时工作区：写根 AGENTS.md 与 .coder/rules/ 规则文件
    fn make_ws(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!("coder-rules-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "总是用中文注释。").unwrap();
        std::fs::write(
            dir.join(".coder").join("rules").join("b-style.md"),
            "缩进用 4 空格。",
        )
        .unwrap();
        std::fs::write(
            dir.join(".coder").join("rules").join("a-git.md"),
            "提交信息用祈使句。",
        )
        .unwrap();
        // 子目录与隐藏文件应被忽略
        std::fs::create_dir_all(dir.join(".coder").join("rules").join("sub")).unwrap();
        std::fs::write(
            dir.join(".coder").join("rules").join("sub").join("x.md"),
            "ignore",
        )
        .unwrap();
        std::fs::write(
            dir.join(".coder").join("rules").join(".hidden.md"),
            "ignore",
        )
        .unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn collect_agents_md_and_sorted_rules() {
        let ws = make_ws("sorted");
        let rules = collect(&ws);
        // AGENTS.md + 2 个规则文件（子目录/隐藏文件忽略），规则按文件名排序 a < b
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0].name, "AGENTS.md");
        assert_eq!(rules[1].name, "a-git.md");
        assert_eq!(rules[2].name, "b-style.md");
        assert!(rules[0].body.contains("中文注释"));
        assert!(!rules.iter().any(|r| r.body == "ignore"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn collect_empty_workspace() {
        let dir = std::env::temp_dir().join("coder-rules-empty");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(collect(&dir.to_string_lossy()).is_empty());
        assert_eq!(render(&[]), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_rule_skipped() {
        let dir = std::env::temp_dir().join("coder-rules-bin");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
        std::fs::write(
            dir.join(".coder").join("rules").join("bin.md"),
            [0u8, 1, 2, 3],
        )
        .unwrap();
        assert!(collect(&dir.to_string_lossy()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：GBK 编码的规则文件（Windows 简体中文环境常见）必须正确转码，
    /// 不得经 from_utf8_lossy 变成 U+FFFD 乱码后注入提示词（identity.rs 已用
    /// decode_file_bytes 处理身份文件，规则文件此前是唯一遗漏的注入来源）。
    #[test]
    fn gbk_rule_decoded_not_mojibake() {
        let dir = std::env::temp_dir().join("coder-rules-gbk");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
        // "总是用中文注释" 的 GBK 字节
        let gbk: Vec<u8> = vec![
            0xD7, 0xDC, 0xCA, 0xC7, 0xD3, 0xC3, 0xD6, 0xD0, 0xCE, 0xC4, 0xD7, 0xA2, 0xCA, 0xCD,
        ];
        std::fs::write(dir.join(".coder").join("rules").join("gbk.md"), &gbk).unwrap();
        let rules = collect(&dir.to_string_lossy());
        assert_eq!(rules.len(), 1, "GBK 规则应被载入");
        assert_eq!(rules[0].body, "总是用中文注释");
        assert!(
            !rules[0].body.contains('\u{FFFD}'),
            "不得含 U+FFFD 乱码: {:?}",
            rules[0].body
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncation_respects_utf8_boundary() {
        let dir = std::env::temp_dir().join("coder-rules-trunc");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
        // 中文每字 3 字节，写超过 PER_RULE_MAX_BYTES 的内容
        let content = "则".repeat(PER_RULE_MAX_BYTES / 3 + 10);
        std::fs::write(dir.join(".coder").join("rules").join("big.md"), &content).unwrap();
        let rules = collect(&dir.to_string_lossy());
        assert_eq!(rules.len(), 1);
        assert!(rules[0].truncated);
        assert!(rules[0].body.len() <= PER_RULE_MAX_BYTES);
        assert!(rules[0].body.ends_with('\u{5219}')); // 未切出乱码
        assert!(render(&rules).contains("已截断"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_contains_names_and_order() {
        let ws = make_ws("render");
        let out = render(&collect(&ws));
        assert!(out.contains("### AGENTS.md"));
        assert!(out.contains("### a-git.md"));
        assert!(out.starts_with("以下规则由工作区自动载入"));
        assert!(out.find("a-git.md").unwrap() < out.find("b-style.md").unwrap());
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// 记忆索引：只认 `.coder/memory/` 顶层 md/txt，目录/隐藏/其它扩展名忽略，按名排序。
    #[test]
    fn memory_index_lists_md_txt_sorted() {
        let dir = std::env::temp_dir().join("coder-mem-idx");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("memory")).unwrap();
        std::fs::write(dir.join(".coder").join("memory").join("b-lessons.md"), "x").unwrap();
        std::fs::write(dir.join(".coder").join("memory").join("a-facts.md"), "y").unwrap();
        std::fs::write(dir.join(".coder").join("memory").join("note.txt"), "z").unwrap();
        // 应忽略：其它扩展名 / 隐藏文件 / 子目录
        std::fs::write(dir.join(".coder").join("memory").join("skip.json"), "{}").unwrap();
        std::fs::write(dir.join(".coder").join("memory").join(".hidden.md"), "h").unwrap();
        std::fs::create_dir_all(dir.join(".coder").join("memory").join("sub")).unwrap();

        let items = collect_memory_index(&dir.to_string_lossy());
        assert_eq!(items.len(), 3, "只应列 md/txt 顶层文件: {items:?}");
        assert_eq!(items[0].name, "a-facts.md");
        assert_eq!(items[1].name, "b-lessons.md");
        assert_eq!(items[2].name, "note.txt");
        // 修改时间格式 yyyy-MM-dd HH:mm
        assert!(items
            .iter()
            .all(|i| i.modified.len() == 16 && i.modified.contains('-')));

        let rendered = render_memory_index(&items);
        assert!(rendered.contains("a-facts.md"));
        assert!(rendered.contains("b-lessons.md"));
        assert!(rendered.contains("note.txt"));
        assert!(rendered.starts_with("工作区 `.coder/memory/`"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 记忆索引：目录不存在 → 空清单 + 空渲染。
    #[test]
    fn memory_index_empty_when_dir_missing() {
        let dir = std::env::temp_dir().join("coder-mem-idx-empty");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(collect_memory_index(&dir.to_string_lossy()).is_empty());
        assert_eq!(render_memory_index(&[]), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 工作区根目录清单：一层条目（文件与目录都列、目录带尾随 `/`）、
    /// 带点前缀的配置项排在最前、其余按名升序（同权内目录在文件前）、
    /// 不存在的目录返回空清单（正常情况，不是错误）。
    #[test]
    fn root_files_sorted_and_dirs_marked() {
        let dir = std::env::temp_dir().join("coder-root-idx");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("crates")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "x").unwrap();
        std::fs::write(dir.join("build.ps1"), "x").unwrap();
        std::fs::write(dir.join(".gitignore"), "x").unwrap();

        let names = collect_root_files(&dir.to_string_lossy());
        // 带点前缀项最前（目录 .git 先于文件 .gitignore），其余按名升序、目录在文件前
        assert_eq!(
            names,
            vec![".git/", ".gitignore", "crates/", "Cargo.toml", "build.ps1"]
        );
        assert!(
            names.contains(&"crates/".to_string()),
            "目录应带尾随 / 列出"
        );

        let rendered = render_root_files(&names);
        assert!(rendered.starts_with("工作区根目录下的一层条目"));
        assert!(rendered.contains("- Cargo.toml"));
        assert!(rendered.contains("- crates/"));
        assert_eq!(render_root_files(&[]), "");

        // 目录不存在 → 空清单（IO 错误不得 panic）
        assert!(collect_root_files(&dir.join("no-such-dir").to_string_lossy()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 记忆目录条目清单：连非 md/txt 条目与子目录一并列出；记忆段补充行只列「非记忆条目」，
    /// 不与 `## 工作区记忆` 清单重复。
    #[test]
    fn memory_files_lists_non_memory_entries_only_once() {
        let dir = std::env::temp_dir().join("coder-mem-files");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("memory")).unwrap();
        std::fs::write(dir.join(".coder").join("memory").join("facts.md"), "x").unwrap();
        std::fs::write(dir.join(".coder").join("memory").join("note.txt"), "y").unwrap();
        std::fs::write(dir.join(".coder").join("memory").join("state.json"), "{}").unwrap();
        std::fs::create_dir_all(dir.join(".coder").join("memory").join("archive")).unwrap();
        let cwd = dir.to_string_lossy().into_owned();

        let all = collect_memory_files(&cwd);
        assert_eq!(all, vec!["archive", "facts.md", "note.txt", "state.json"]);

        let extra = render_memory_other_files(&all);
        assert!(extra.contains("- state.json"), "非 md/txt 应列出: {extra}");
        assert!(extra.contains("- archive"), "子目录应列出: {extra}");
        assert!(!extra.contains("facts.md"), "记忆文件不应重复: {extra}");
        assert!(!extra.contains("note.txt"), "记忆文件不应重复: {extra}");
        // 全为记忆文件时无补充内容（不产生噪音）
        assert_eq!(render_memory_other_files(&["facts.md".into()]), "");

        // 目录不存在 → 空
        assert!(collect_memory_files(&dir.join("no-such-dir").to_string_lossy()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
