//! 记忆库：跨会话的事实缓存，**两层**（工作区 / 全局）。
//!
//! # 为什么分两层
//!
//! 两层的差别是**适用范围**，不是寿命：关于某个项目的结论只对那个项目有意义，写进全局层
//! 会被所有无关工作区读到；而「工具装在哪 / 哪个端口 / 什么平台陷阱」这类机器事实与项目
//! 无关，写进工作区层则换个工作区又要重学一遍。
//!
//! 宿主自建的临时工作区（`new_workspace` 产出 `<数据目录>/workspace/YYYYMMDD-<六位随机>`，
//! 每次点击独立）背后没有项目，那里的工作区层确实会随目录失效；真实项目目录不存在这个问题。
//!
//! | 层 | 目录 | 适用范围 |
//! |---|---|---|
//! | 工作区 | `<工作区>/.coder/memory/` | 本工作区（**项目事实的默认层**） |
//! | 全局 | `<数据目录>/memory/`（[`crate::paths::memory_dir`]） | 跨工作区（换到别的项目仍成立的机器事实） |
//!
//! **优先级：工作区 > 全局**（越具体越优先）。同名条目只保留最具体那一层：
//! 两层同名却各说一套时模型无法判断该听谁，所以是去重而不是并列列出。
//! 目录顺序即优先级（先收集者胜出），与技能作用域（`skills::list_in_dirs` 先出现者获胜）
//! 同一取向。
//!
//! # 注入什么：只注入介绍行，正文按需读
//!
//! 与规则的 `无 globs 且非 alwaysApply` 同一思想——每条记忆只贡献**一行**（层 + 名称 + 描述 + 可读路径），
//! 正文由模型按路径 `read_file`。因此记忆条数增长不会线性吃掉上下文预算。
//! 守这条性质的用例是 `rules/tests.rs::记忆是独立变量且与规则分开`（正文标记不得进 system）。
//!
//! # 收录范围
//!
//! **只收顶层**的 `*.md` / `*.txt`（跳过子目录与 `.` 开头的隐藏文件）：
//! 子目录因此天然不入索引。与「记忆目录顶层只留当前状态」的口径一致。
//!
//! **条数不设上限**：目录里有多少份就进多少条（`MAX_MEMORY_ITEMS` 已于 2026-12 删除）。
//! 旧实现的超限驱逐是**静默丢东西**：「写进去」不等于「还在索引里」，日志里只有一行 warn。
//! 名称、描述与摘要仍按字符截断（`MAX_MEMORY_NAME_CHARS` / `MAX_MEMORY_DESC_CHARS` /
//! `MAX_MEMORY_SUMMARY_CHARS`）——那是单条的**索引槽宽**，不是集合大小；
//! 二进制与解码失败逐条跳过并 warn，绝不阻塞任务。

use serde::Serialize;
use std::path::{Path, PathBuf};

/// 记忆目录相对各自基准的路径（工作区根）。
pub const MEMORY_REL: &str = ".coder/memory";

/// 单条记忆名称的字符上限（超出截断补省略号）。
pub const MAX_MEMORY_NAME_CHARS: usize = 80;
/// 单条记忆描述的字符上限（超出截断补省略号）。
pub const MAX_MEMORY_DESC_CHARS: usize = 120;

/// 单条记忆正文的**首段摘要**字符上限（进索引，让模型判断“值不值得读正文”）。
///
/// 为什么需要它：只有「名称 + 一句话」时，模型常为了确认内容而 `read_file` 五六条；
/// 给一段 80 字的正文开头，选择成本降一个量级。上限刻意压得很低——它是**索引**，
/// 不是正文；每条多 80 字，一百条就是 8K，已接近一个小规则的体积。
pub const MAX_MEMORY_SUMMARY_CHARS: usize = 80;

/// 记忆所属层级。声明顺序即优先级（越靠前越具体）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MemoryLayer {
    /// 工作区层：`<工作区>/.coder/memory/`。
    Workspace,
    /// 全局层：`<数据目录>/memory/`。
    Global,
}

impl MemoryLayer {
    /// 提示词与日志里的层标签。
    pub fn label(self) -> &'static str {
        match self {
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
    /// 正文首段摘要（frontmatter `summary` 优先，否则取正文前 [`MAX_MEMORY_SUMMARY_CHARS`] 字）。
    pub summary: String,
    /// 记忆文件绝对路径（提示词里给模型读的那个路径）。
    pub path: String,
    /// 所属层。
    pub layer: MemoryLayer,
    /// 文件修改时间（Unix 秒；读不到时为 0）。
    ///
    /// 用于超上限时「保新不保旧」：一条被遗忘的旧记忆比一条刚写的经验价值低。
    pub mtime: u64,
    /// 文件字节数（索引里的「体积」槽；读不到时为 0）。
    ///
    /// 体积槽（KB 一位小数）：让模型不用展开就知道「这份是备忘还是长文」。
    /// **读不到给 0 而不是猜**——猜出来的体积会变成一条看似精确的假事实。
    pub bytes: u64,
}

impl MemoryItem {
    /// 超上限时的取舍分：**层优先级 > 新鲜度**。
    ///
    /// 层级先决（工作区层是本项目的，全局层是通用事实），同层内新的优先。
    /// 不用描述长度之类的内容指标：那是猜测，而「刚写的」是事实。
    fn score(&self) -> (u8, u64) {
        let layer_rank = match self.layer {
            MemoryLayer::Workspace => 1,
            MemoryLayer::Global => 0,
        };
        (layer_rank, self.mtime)
    }
}

/// 收集两层记忆（目录顺序即优先级：工作区 → 全局；同名只留更具体那层）。
///
/// `cwd` 为空时不收工作区层（没有工作区）。
///
/// **超上限时的取舍**：收集结束后按 [`MemoryItem::score`] 降序排序，取前 [`MAX_MEMORY_ITEMS`] 条，
/// 再按名字排回去——输出顺序必须稳定可预测（它进 system，抖动会击穿上游前缀缓存）。
/// 旧实现是在目录遍历中途 `break`：哪个目录先扫完就留哪几条，与「哪些更重要」无关。
pub fn collect(cwd: &str) -> Vec<MemoryItem> {
    let mut out: Vec<MemoryItem> = Vec::new();
    let workspace_dir = (!cwd.trim().is_empty()).then(|| Path::new(cwd).join(MEMORY_REL));
    for (dir, layer) in [
        (workspace_dir, MemoryLayer::Workspace),
        (Some(crate::paths::memory_dir()), MemoryLayer::Global),
    ] {
        let Some(dir) = dir else { continue };
        collect_dir(&dir, layer, &mut out);
    }
    if out.len() > MAX_MEMORY_ITEMS {
        tracing::warn!(
            "记忆共 {} 条，超过上限 {MAX_MEMORY_ITEMS}：按「层优先级 + 新鲜度」保留前 {MAX_MEMORY_ITEMS} 条",
            out.len()
        );
        // 降序取分高的：用 `Reverse` 而不是手写 `b.cmp(a)`——后者会被 clippy 建议改成 sort_by_key，
        // 而 `Reverse` 写法把「降序」这件事写在类型里。
        out.sort_by_key(|m| std::cmp::Reverse(m.score()));
        out.truncate(MAX_MEMORY_ITEMS);
        out.sort_by(|a, b| a.name.cmp(&b.name));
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
/// 解码走 [`crate::encoding::decode_file_bytes`]：中文 Windows 上另存成 GBK 的记忆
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
    let text = crate::encoding::decode_file_bytes(&bytes).text;
    let fm = crate::frontmatter::split(&text);
    let body = fm.body.trim();
    let name = crate::frontmatter::value(fm.head, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::frontmatter::file_stem(file_name));
    let description = crate::frontmatter::value(fm.head, "description")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| first_line(body));
    let name = name.trim().to_string();
    if name.is_empty() {
        return None;
    }
    // 摘要：frontmatter `summary` 优先（作者能控），否则取正文首段——跳过标题行（`# ` 开头），
    // 因为标题通常与 name 重复，对「值不值得读」没有增量信息。
    let summary = crate::frontmatter::value(fm.head, "summary")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| first_paragraph(body));
    let mtime = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    Some(MemoryItem {
        name: crate::text::truncate_chars(&name, MAX_MEMORY_NAME_CHARS),
        description: crate::text::truncate_chars(description.trim(), MAX_MEMORY_DESC_CHARS),
        summary: crate::text::truncate_chars(summary.trim(), MAX_MEMORY_SUMMARY_CHARS),
        path: display_path(&path.to_string_lossy()),
        layer,
        mtime,
        bytes,
    })
}

/// 正文首行作为介绍（取首个非空行）。
fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// 正文首段作为摘要（跳过 yaml 后紧接的 markdown 标题行与空行）。
///
/// 取值口径：从第一个非空、非 `#` 开头的行起，拼到下一个空行为止（行间用空格连接）。
/// 整份正文只有标题时回退到标题文字——总比空串强。
///
/// # 这里的「首行」是**整段的第一行**，不是第一行之后的
///
/// `Iterator::skip_while` 是**消费式**的：`first` 被 `next()` 取走之后，后面的 `for`
/// 从**第二行**接着走，于是「首段」实际只落下了第二行与之后的续行。2026-11-19 实测：
/// 一份 `# 标题 / 空行 / 第一行，/ 第二行。/ 空行 / 第二段` 的记忆，摘要渲染成
/// 「第一行，」（只到逗号）。原先的三条断言全都仍然成立（不跨空行、不跨过第二段、
/// 以首段开头），所以用例一直绿着——**断言的判据比实现弱**，这是最典型的一种假绿。
/// 修法是把首行显式拼回 `parts`，判据同时收紧成「两行都在」。
fn first_paragraph(body: &str) -> String {
    let mut lines = body
        .lines()
        .map(str::trim)
        .skip_while(|l| l.is_empty() || l.starts_with('#'));
    let first = lines.next().unwrap_or("");
    if first.is_empty() {
        // 整份只有标题（或无内容）：用首个非空行，哪怕是标题
        return first_line(body).trim_start_matches('#').trim().to_string();
    }
    // `lines` 已经被 `next()` 推进过一行：首行必须自己放进去，否则首段凭空少一段。
    let mut parts = vec![first];
    for l in lines {
        if l.is_empty() {
            break;
        }
        parts.push(l);
    }
    parts.join(" ")
}

impl MemoryItem {
    /// 该条记忆所在**目录**（正斜杠形态，末尾已去掉分隔符）。
    /// 渲染层用它做「同层共用前缀」，因此这里不做任何 guess：就是 `path` 的父目录。
    pub fn dir(&self) -> String {
        match self.path.rsplit_once('/') {
            Some((d, _)) if !d.is_empty() => d.to_string(),
            _ => String::new(),
        }
    }

    /// 文件名部分（正斜杠形态路径的最后一段）。
    pub fn file_name(&self) -> String {
        match self.path.rsplit_once('/') {
            Some((_, f)) => f.to_string(),
            None => self.path.clone(),
        }
    }
}

/// 来源路径归一为正斜杠（提示词里的读取路径必须是 Windows 也能照抄的正斜杠形态）。
fn display_path(source: &str) -> String {
    source.replace('\\', "/")
}

/// 记忆库的根目录（`<memory scope="index" path="…">` 的属性值）。
///
/// 根路径进属性、文件名进正文：模型照抄正文里的文件名就能读，不必自己拼目录。
///
/// 取最具体那一层的目录（传入顺序已是「工作区 > 全局」）：
/// - 只有一层（绝大多数情况，因为工作区会重建、全局才是长存那层）—— 唯一解；
/// - 两层都在时，路径以属性为基准、**其余层**仍按组头括号逐层给出，不丢信息。
///
/// 空清单返回空串（属性随之为空，不产生空段）。
pub fn root_dir(items: &[MemoryItem]) -> String {
    items.first().map(MemoryItem::dir).unwrap_or_default()
}

/// 渲染记忆索引段：一句导语 + 一行一份 `- 文件名（层）：什么时候读`。
/// 正文留给模型按文件名 `read_file`。空清单返回空串（不产生空段）。
///
/// # 行首只写文件名的理由（2026-10-26 实测，仍成立）
///
/// 实测全库 60 条全部满足 `file_name == name + ".md"`，逐条重复一遍绝对路径是 903 字符
/// （记忆段 8032 的 11%），信息量为零。前缀由 `<memory path="…">` 属性给出（见 [`root_dir`]），
/// 所以行首只写**文件名**：既保留「可直接照抄给 `read_file`」这条性质，又不重复目录。
/// 只有当条目不在本层目录下（`dir` 与组目录不同）时才写完整路径。
///
/// # 层标签为何与体积同占括号位
///
/// 两层记忆可能同名（收集期只留更具体那层，但模型不知道这件事），且「这条是工作区草稿还是
/// 这台机器的通用事实」直接影响可信度与改动代价。放进文档索引的体积位是**有意的排版复用**：
/// 两个索引由此读法一致，而不是各造一套括号语法。
///
/// 只有一层时不必逐行标注（属性已指向那唯一一层），也就没有「（工作区）」这种满屏重复。
pub fn render_for_prompt(items: &[MemoryItem]) -> String {
    if items.is_empty() {
        return String::new();
    }
    // 根路径已在 `<memory path="…">` 属性里，正文不再重复一遍目录。
    let root = root_dir(items);
    let mut out = String::new();
    out.push_str(
        "本目录是跨会话积累的技术记忆（工作区 `.coder/memory/` + 全局 `<数据目录>/memory/`）。\n\
         正文不在这里：先看简介与开头判断相关度，**只读与当前任务相关的那一两条**，\
         用 `read_file` 按文件名读取；名称与文件名不同的那条会显式给出文件名。\n",
    );
    // 按层分组：层顺序 = 传入顺序（收集期已按 工作区 > 全局 排好）
    let mut order: Vec<MemoryLayer> = Vec::new();
    for m in items {
        if !order.contains(&m.layer) {
            order.push(m.layer);
        }
    }
    // 层数在循环前取好（`for` 会按 `into_iter` 消费 `order`，循环体内不能再借它）。
    let multi_layer = order.len() > 1;
    for layer in order {
        let group: Vec<&MemoryItem> = items.iter().filter(|m| m.layer == layer).collect();
        let group_dir = group[0].dir();
        // 只有一层时目录已由 `path` 属性给出，组头不再重复；
        // 两层并存时才写组头括号（否则非基准层那批的目录无处可知）。
        if multi_layer && group_dir != root {
            out.push_str(&format!("\n{}记忆（{group_dir}）：\n", layer.label()));
        } else if multi_layer {
            out.push_str(&format!("\n{}记忆：\n", layer.label()));
        }
        for m in group {
            // 文件名 = 行首给出的可读入参；推不出来时（名称与文件名不一致、或不在组目录下）
            // 就照实写，宁可长一点也不让模型读错地方。
            let rel = if m.dir() != group_dir {
                m.path.clone()
            } else {
                m.file_name()
            };
            // 体积与「层」同占括号位：只有一层时层标签是冗余的，省掉。
            let tag = if multi_layer {
                format!("{}, {}", kb_of(m.bytes), layer.label())
            } else {
                kb_of(m.bytes)
            };
            if m.description.is_empty() {
                // 没写 `description`：照实说缺什么，不编一个描述出来（与文档索引同一句）。
                out.push_str(&format!(
                    "- {rel}（{tag}）：（无 description，按需自行判断）\n"
                ));
            } else if m.summary.is_empty() {
                out.push_str(&format!("- {rel}（{tag}）：{}\n", m.description));
            } else {
                // 简介与开头写在同一行：列表格式不因多一段而变宽（行数不变，只多一段文字）。
                out.push_str(&format!(
                    "- {rel}（{tag}）：{} — {}\n",
                    m.description, m.summary
                ));
            }
        }
    }
    out.trim_end().to_string()
}

/// 渲染**全部记忆的正文**（只有「优化指令」用）。
///
/// 与 [`render_for_prompt`]（索引行：文件名 + 层 + 体积 + 什么时候读）的差别是：
/// 这里真的把每一份记忆的正文读进来。主对话仍走索引 + 按需 `read_file`——它每个 run
/// 都要付这份 token，而 polish 点一次付一次，**差异是有意的**。
///
/// # 三条硬要求（任何一条破了都静默出错）
///
/// 1. **顺序确定化**：按 `path` 字典序输出，**不用** [`MemoryItem::score`]（层 + mtime）。
///    上游前缀缓存按**逐字节前缀**命中，而这笔上下文是十几万 token：顺序随 mtime 抖一次，
///    整份 prefill 重算（实测 20s → 59s）。同一批记忆两次渲染必须逐字相同。
/// 2. **解码走 [`crate::encoding::decode_file_bytes`]**，不用 `String::from_utf8_lossy`：
///    后者会把「无 BOM 的 UTF-16」当成含 NUL 的 UTF-8，整份静默作废（踩过的坑）。
/// 3. **单条失败只跳过这一条**（`warn!` 点名）：一份读不出来的记忆不该让整个按钮报错，
///    与 [`collect`] 的容错口径一致。
///
/// 每条前面写 `# FILE: <文件名>`（两层并存时带层标签）作为分隔，正文原样保留
/// （含 frontmatter：那是作者写的「什么时候该读」，模型看到无妨）。
pub fn render_full_for_prompt(items: &[MemoryItem]) -> String {
    if items.is_empty() {
        return String::new();
    }
    // 按 path 排序：同一批里 path 唯一（一个文件一条），因此稳定排序与不稳定排序同果。
    let mut sorted: Vec<&MemoryItem> = items.iter().collect();
    sorted.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    // 层标签只在两层并存时才写（与索引行同一口径：单层时它由上下文给出）。
    let multi_layer = {
        let first = sorted[0].layer;
        sorted.iter().any(|m| m.layer != first)
    };
    let mut out = String::new();
    for m in sorted {
        let text = match std::fs::read(&m.path) {
            Ok(bytes) => crate::encoding::decode_file_bytes(&bytes).text,
            Err(e) => {
                tracing::warn!(path = %m.path, "读取记忆正文失败，跳过这一条: {e:#}");
                continue;
            }
        };
        let body = text.trim();
        if body.is_empty() {
            continue;
        }
        out.push_str("# FILE: ");
        out.push_str(&m.file_name());
        if multi_layer {
            out.push('（');
            out.push_str(m.layer.label());
            out.push('）');
        }
        out.push('\n');
        out.push_str(body);
        out.push_str("\n\n");
    }
    out.trim_end().to_string()
}

/// 一条记忆的**体积**，与文档索引同一口径（一位小数 KB）。
///
/// 记忆索引里它是「值不值得展开」的第二个信号：一份 12 KB 的记忆与一份 500 字节的备忘
/// 不该用同一种方式读（前者先看摘要再决定，后者直接读全文更省）。字节数取自
/// [`MemoryItem::bytes`]——读不到就是 `0.0 KB`，不猜。
fn kb_of(bytes: u64) -> String {
    format!("{:.1} KB", bytes as f64 / 1024.0)
}

#[cfg(test)]
mod tests;
