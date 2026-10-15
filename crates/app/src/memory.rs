//! 记忆库：跨会话的事实缓存，**三层**（模式 / 工作区 / 全局）。
//!
//! # 为什么必须分三层
//!
//! 会话工作区是**每会话重建**的（`<数据目录>/workspace/<会话 id>/`），所以写进
//! `<工作区>/.coder/memory/` 的记忆会话一结束就丢；而模式容器
//! （`<数据目录>/modes/<模式名>/`）跨会话稳定。分三层是把「这份知识活多久、给谁看」
//! 显式化——原先只有一个工作区目录，于是「跨会话的知识」与「本次任务的草稿」
//! 挤在同一个地方，前者随时可能随工作区一起消失。
//!
//! | 层 | 目录 | 生命周期与适用范围 |
//! |---|---|---|
//! | 模式 | `<模式容器>/.coder/memory/` | 跨会话，只在本模式生效（该模式的约定、踩过的坑） |
//! | 工作区 | `<工作区>/.coder/memory/` | 本工作区（**可能每会话重建**，短命草稿放这里） |
//! | 全局 | `<数据目录>/memory/`（[`crate::paths::memory_dir`]） | 跨会话、跨工作区（这台机器的通用事实） |
//!
//! **优先级：模式 > 工作区 > 全局**（越具体越优先）。同名条目只保留最具体那一层：
//! 两层同名却各说一套时模型无法判断该听谁，所以是去重而不是并列列出。
//! 目录顺序即优先级（先收集者胜出），与技能作用域（`skills::list_in_dirs` 先出现者获胜）
//! 同一取向。
//!
//! # 注入什么：只注入介绍行，正文按需读
//!
//! 与规则的 `inject: index` 同一思想——每条记忆只贡献**一行**（层 + 名称 + 描述 + 可读路径），
//! 正文由模型按路径 `read_file`。因此记忆条数增长不会线性吃掉上下文预算。
//! 守这条性质的用例是 `agent/tests.rs::记忆只注入介绍行正文按需读取`（正文标记不得进 system）。
//!
//! # 收录范围
//!
//! **只收顶层**的 `*.md` / `*.txt`（跳过子目录与 `.` 开头的隐藏文件）：
//! `archive/` 这类历史转录目录因此天然不入索引。与「记忆目录顶层只留当前状态」的口径一致。
//!
//! 防失控：条数上限 [`MAX_MEMORY_ITEMS`]，名称与描述分别按 [`MAX_MEMORY_NAME_CHARS`] /
//! [`MAX_MEMORY_DESC_CHARS`] 截断；二进制与解码失败逐条跳过并 warn，绝不阻塞任务。

use serde::Serialize;
use std::path::{Path, PathBuf};

/// 记忆目录相对各自基准的路径（工作区根 / 模式容器**同形**）。
///
/// 模式容器里也用 `.coder/memory/`（而不是裸 `memory/`）：容器本身就是一个「小工作区」
/// （`mode.md` + `skills/` + `.coder/memory/`），同一个相对路径让「从工作区搬到模式库」
/// 只是换个根，不必记第二套布局。
pub const MEMORY_REL: &str = ".coder/memory";

/// 记忆库条数上限（防目录膨胀挤占上下文）。
pub const MAX_MEMORY_ITEMS: usize = 60;
/// 单条记忆名称的字符上限（超出截断补省略号）。
pub const MAX_MEMORY_NAME_CHARS: usize = 80;
/// 单条记忆描述的字符上限（超出截断补省略号）。
pub const MAX_MEMORY_DESC_CHARS: usize = 120;

/// 记忆所属层级。声明顺序即优先级（越靠前越具体）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MemoryLayer {
    /// 模式层：`<模式容器>/.coder/memory/`。
    Mode,
    /// 工作区层：`<工作区>/.coder/memory/`。
    Workspace,
    /// 全局层：`<数据目录>/memory/`。
    Global,
}

impl MemoryLayer {
    /// 提示词与日志里的层标签。
    pub fn label(self) -> &'static str {
        match self {
            MemoryLayer::Mode => "模式",
            MemoryLayer::Workspace => "工作区",
            MemoryLayer::Global => "全局",
        }
    }
}

/// 一条记忆的**介绍**（正文不在场，模型按 `path` 读）。
#[derive(Debug, Clone)]
pub struct MemoryItem {
    /// 记忆名（frontmatter `name`，缺省用文件名去扩展名）。
    pub name: String,
    /// 一行介绍（frontmatter `description`，缺省用正文首行）。
    pub description: String,
    /// 记忆文件绝对路径（提示词里给模型读的那个路径）。
    pub path: String,
    /// 所属层。
    pub layer: MemoryLayer,
}

/// 收集三层记忆（目录顺序即优先级：模式 → 工作区 → 全局；同名只留最具体那层）。
///
/// `mode_file` 是该模式的定义文件路径（`Mode::file`，内置模式为 `None`）——模式层目录
/// 由**它的父目录**推出，因此定义落在哪一层、记忆就在哪一层，与模式专属技能
/// （`skills::mode_skills_dir_of`）同一口径。`cwd` 为空时不收工作区层（没有工作区）。
pub fn collect(cwd: &str, mode_file: Option<&Path>) -> Vec<MemoryItem> {
    let mut out: Vec<MemoryItem> = Vec::new();
    let mode_dir = mode_file
        .and_then(|f| f.parent())
        .map(|d| d.join(MEMORY_REL));
    let workspace_dir = (!cwd.trim().is_empty()).then(|| Path::new(cwd).join(MEMORY_REL));
    for (dir, layer) in [
        (mode_dir, MemoryLayer::Mode),
        (workspace_dir, MemoryLayer::Workspace),
        (Some(crate::paths::memory_dir()), MemoryLayer::Global),
    ] {
        let Some(dir) = dir else { continue };
        collect_dir(&dir, layer, &mut out);
    }
    out
}

/// 收集一个目录下的记忆文件（只收顶层 `*.md` / `*.txt`，按文件名排序保证确定性）。
fn collect_dir(dir: &Path, layer: MemoryLayer, out: &mut Vec<MemoryItem>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return; // 目录不存在 = 该层没有记忆，正常情况
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.metadata().map(|m| m.is_file()).unwrap_or(false))
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| {
                    let n = n.to_string_lossy();
                    !n.starts_with('.') && has_memory_ext(&n)
                })
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    for p in files {
        if out.len() >= MAX_MEMORY_ITEMS {
            tracing::warn!(
                "记忆条数达到上限 {MAX_MEMORY_ITEMS}，忽略剩余文件: {}",
                dir.display()
            );
            break;
        }
        let Some(file_name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some(item) = read_item(&p, &file_name, layer) else {
            continue;
        };
        // 同名：更具体的那层已在场，本条整条丢弃（两层同名各说一套时模型无从判断听谁）。
        if out.iter().any(|m| m.name == item.name) {
            tracing::debug!(
                name = %item.name,
                layer = item.layer.label(),
                "同名记忆已被更具体的一层提供，跳过本条"
            );
            continue;
        }
        out.push(item);
    }
    if !out.is_empty() {
        tracing::debug!(layer = layer.label(), items = out.len(), "记忆收集完成");
    }
}

/// 记忆文件扩展名白名单（与「记忆 = `.md` / `.txt`」的既有口径一致）。
fn has_memory_ext(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".txt")
}

/// 读一条记忆的**介绍**：frontmatter 取 `name` / `description`，缺省回退文件名与正文首行。
///
/// 二进制（含 NUL）与读取失败返回 `None` 并 warn——与规则同一退路，绝不因一个坏文件中断任务。
/// 解码走 [`crate::tools::encoding::decode_file_bytes`]：中文 Windows 上另存成 GBK 的记忆
/// 不会被 `from_utf8_lossy` 变成 U+FFFD 乱码后写进提示词。
fn read_item(path: &Path, file_name: &str, layer: MemoryLayer) -> Option<MemoryItem> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("读取记忆文件 {file_name} 失败: {e}");
            return None;
        }
    };
    if crate::text::looks_binary(&bytes) {
        tracing::warn!("记忆文件 {file_name} 疑似二进制，已跳过");
        return None;
    }
    let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
    let fm = crate::frontmatter::split(&text);
    let body = fm.body.trim();
    let name = crate::frontmatter::value(fm.head, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| file_stem(file_name));
    let description = crate::frontmatter::value(fm.head, "description")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| first_line(body));
    let name = name.trim().to_string();
    if name.is_empty() {
        return None;
    }
    Some(MemoryItem {
        name: crate::text::truncate_chars(&name, MAX_MEMORY_NAME_CHARS),
        description: crate::text::truncate_chars(description.trim(), MAX_MEMORY_DESC_CHARS),
        path: display_path(&path.to_string_lossy()),
        layer,
    })
}

/// 文件名去扩展名（`key08-note.md` → `key08-note`）；无扩展名则原样。
fn file_stem(file_name: &str) -> String {
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => file_name.to_string(),
    }
}

/// 正文首行作为介绍（取首个非空行）。
fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// 来源路径归一为正斜杠（提示词里的读取路径必须是 Windows 也能照抄的正斜杠形态）。
fn display_path(source: &str) -> String {
    source.replace('\\', "/")
}

/// 渲染记忆库段：只列介绍行，正文留给模型按路径 `read_file`。空清单返回空串（不产生空段）。
pub fn render_for_prompt(items: &[MemoryItem]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut out = String::from("## 记忆库\n");
    out.push_str(
        "以下是已积累的记忆（层 + 名称 + 一句话 + 路径）。**正文未展开**，\
         需要时用 `read_file` 按路径读取——只读与当前任务相关的那几条，不要整库读。\n",
    );
    out.push_str(
        "层级优先级：模式 > 工作区 > 全局（越具体越优先；同名条目只留在最具体的那一层）。\n",
    );
    for m in items {
        if m.description.is_empty() {
            out.push_str(&format!(
                "- [{}] {}（{}）\n",
                m.layer.label(),
                m.name,
                m.path
            ));
        } else {
            out.push_str(&format!(
                "- [{}] {}: {}（{}）\n",
                m.layer.label(),
                m.name,
                m.description,
                m.path
            ));
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests;
