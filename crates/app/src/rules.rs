//! 规则系统：自动载入工作区规则并注入系统提示词，无人值守全程生效。
//!
//! 规则来源（按固定顺序，全部可选、缺省跳过）：
//! 1. 工作区根目录 `AGENTS.md`（社区通用的 agent 指令约定文件）
//! 2. 工作区 `.coder/rules/` 目录下的全部文件（按文件名排序，子目录忽略）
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
/// 规则目录（相对工作区根）
pub const RULES_DIR: &str = ".coder/rules";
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
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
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
    let Ok(meta) = std::fs::metadata(path) else { return None };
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
            let text = String::from_utf8_lossy(&bytes);
            let truncated = text.len() > PER_RULE_MAX_BYTES;
            let body = if truncated {
                // 在字符边界处截断，避免切出乱码
                let mut e = PER_RULE_MAX_BYTES;
                while e > 0 && !text.is_char_boundary(e) {
                    e -= 1;
                }
                text[..e].to_string()
            } else {
                text.into_owned()
            };
            let source = path.to_string_lossy().into_owned();
            tracing::debug!(rule = name, bytes = body.len(), truncated, "载入规则");
            Some(Rule { name: name.into(), source, body, truncated })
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 建临时工作区：写根 AGENTS.md 与 .coder/rules/ 规则文件
    fn make_ws(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!("coder-rules-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".coder").join("rules")).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "总是用中文注释。").unwrap();
        std::fs::write(dir.join(".coder").join("rules").join("b-style.md"), "缩进用 4 空格。").unwrap();
        std::fs::write(dir.join(".coder").join("rules").join("a-git.md"), "提交信息用祈使句。").unwrap();
        // 子目录与隐藏文件应被忽略
        std::fs::create_dir_all(dir.join(".coder").join("rules").join("sub")).unwrap();
        std::fs::write(dir.join(".coder").join("rules").join("sub").join("x.md"), "ignore").unwrap();
        std::fs::write(dir.join(".coder").join("rules").join(".hidden.md"), "ignore").unwrap();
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
        std::fs::write(dir.join(".coder").join("rules").join("bin.md"), [0u8, 1, 2, 3]).unwrap();
        assert!(collect(&dir.to_string_lossy()).is_empty());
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
        assert!(rules[0].body.chars().last().unwrap() == '则'); // 未切出乱码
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
}
