//! 规则系统：按 **Cursor 规则模型**载入多层规则并注入系统提示词。
//!
//! # 四档生效方式（Cursor 的 Rule Type）
//!
//! 每条规则由三个 frontmatter 字段决定它何时**正文**进入提示词（判定唯一实现在
//! [`Rule::apply`]）：
//!
//! | `alwaysApply` | `description` | `globs` | 档位 | 行为 |
//! |---|---|---|---|---|
//! | `true` | — | — | [`RuleApply::Always`] | 恒注入正文 |
//! | `false` | — | 有 | [`RuleApply::Glob`] | 本轮上下文里有文件命中 globs 时注入正文 |
//! | `false` | 有 | 无 | [`RuleApply::Description`] | 只列介绍行，模型按需 `read_file` 取正文 |
//! | `false` | 无 | 无 | [`RuleApply::Manual`] | 只列介绍行，且标注「需 @ 提及」 |
//!
//! 「上下文里有文件」在本仓的落地口径 = **本轮会话内工具读写过的文件**
//! （[`crate::db::Db::tool_touched_paths`]）：`read_file` / `write_file` / `edit_file`
//! 的 `path` 参数。Cursor 的编辑器打开状态在无 IDE 的宿主里不存在，工具访问是同一件事的
//! 可观测代理——模型看过那个文件，规则就该在它眼前。
//!
//! # 来源与层叠
//!
//! 1. 工作区根 `AGENTS.md`（社区通用约定文件）——**恒全量**，不解析 frontmatter；
//! 2. 内置规则（[`builtin`]，`crates/app/resources/rules/*.md`，编译期内嵌、随版本发布）；
//! 3. 全局层 `<数据目录>/rules/`（[`crate::paths::rules_dir`]）；
//! 4. 工作区层 `<工作区>/.coder/rules/`。
//!
//! 层叠 **内置 < 全局 < 工作区**，同名时更具体的一层胜出（见 [`render_for_prompt`]）。
//! 两层同名却各说一套时模型无从判断该听谁，所以是去重而不是并列注入。
//!
//! 只认 `*.md`（Cursor 只认 `.mdc`，纯 markdown 走 `AGENTS.md`；本仓的统一扩展名是 `.md`）。
//! 子目录会被递归收集（与 Cursor 允许 `frontend/components.mdc` 同口径），深度上限
//! [`MAX_RULE_DEPTH`]，规则名仍是文件名去扩展名。
//!
//! 规则在每次 agent 运行时即时读取（主 agent、子代理、无人值守任务共用同一条
//! `build_system_prompt` 路径），无需任何人工操作；文件有改动自动反映到下一轮对话。
//!
//! 防失控：单条规则截断 [`PER_RULE_MAX_BYTES`]，规则总数与总体积分别设上限；
//! 读取失败（权限/编码）跳过并 warn，绝不阻塞任务执行。

use serde::Serialize;
use std::path::{Path, PathBuf};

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
/// 规则介绍（描述）的字符上限（frontmatter `description` 超长时截断）。
pub const MAX_RULE_DESC_CHARS: usize = 120;
/// 规则目录递归深度上限（子目录是组织手段，不是嵌套无限的理由）。
pub const MAX_RULE_DEPTH: usize = 4;
/// 唯一认的规则扩展名。
pub const RULE_EXT: &str = "md";

/// 规则的**生效方式**（Cursor 的四档）。判定唯一实现在 [`Rule::apply`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RuleApply {
    /// `alwaysApply: true`：每轮注入正文。
    Always,
    /// 配了 `globs`：上下文命中时注入正文。
    Glob,
    /// 只有 `description`：只列介绍行，模型按需读正文。
    Description,
    /// 三个字段都没有：只在被显式提及时生效。
    Manual,
}

impl RuleApply {
    /// 对外字段值（API 的 `apply`，也是前端徽标文案的依据）。
    pub fn label(self) -> &'static str {
        match self {
            RuleApply::Always => "always",
            RuleApply::Glob => "glob",
            RuleApply::Description => "description",
            RuleApply::Manual => "manual",
        }
    }
}

/// 规则所属的**层**。声明顺序即优先级（越靠前越泛，后者覆盖前者）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RuleLayer {
    /// 内置：宿主随附、随版本发布、不可被工作区修改。
    Builtin,
    /// 全局：`<数据目录>/rules/`，这台机器上所有工作区共用。
    Global,
    /// 项目级：`AGENTS.md`、`<工作区>/.coder/rules/`。
    Project,
}

impl RuleLayer {
    /// 对外字段值与提示词小标题用的标签。
    pub fn label(self) -> &'static str {
        match self {
            RuleLayer::Builtin => "内置",
            RuleLayer::Global => "全局",
            RuleLayer::Project => "工作区",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Rule {
    /// 规则名（AGENTS.md 用文件名；其余取 frontmatter `name`，缺省用文件名去扩展名）
    pub name: String,
    /// 一行介绍（frontmatter `description`，缺省用正文首行）
    pub description: String,
    /// 文件匹配模式（frontmatter `globs`，逗号分隔已拆好；空 = 未配置）
    pub globs: Vec<String>,
    /// frontmatter `alwaysApply`（缺省 false，与 Cursor 一致）
    pub always_apply: bool,
    /// 来源文件的绝对路径（便于排查）；内置规则为落盘副本路径（`<数据目录>/builtin-rules/<名>.md`）
    pub source: String,
    /// 规则正文（已按单条上限截断）
    pub body: String,
    /// 是否因超长被截断
    pub truncated: bool,
    /// 所属层（内置 / 全局 / 工作区）
    pub layer: RuleLayer,
}

impl Rule {
    /// 是否内置规则（宿主随附、不可被工作区修改）。
    pub fn is_builtin(&self) -> bool {
        self.layer == RuleLayer::Builtin
    }

    /// 生效档位（Cursor 的三字段交互表）。
    pub fn apply(&self) -> RuleApply {
        if self.always_apply {
            RuleApply::Always
        } else if !self.globs.is_empty() {
            RuleApply::Glob
        } else if !self.description.trim().is_empty() {
            RuleApply::Description
        } else {
            RuleApply::Manual
        }
    }

    /// 本条规则的正文是否应当进入本轮提示词。
    ///
    /// `touched` 是**相对工作区**（正斜杠）的文件路径集合，由调用方归一后传入
    /// （归一唯一实现 [`rel_path`]）。`Always` 不看它；`Glob` 命中任一模式即算命中。
    pub fn wants_body(&self, touched: &[String]) -> bool {
        match self.apply() {
            RuleApply::Always => true,
            RuleApply::Glob => {
                !touched.is_empty()
                    && self
                        .globs
                        .iter()
                        .any(|g| touched.iter().any(|p| crate::tools::glob::matches(g, p)))
            }
            RuleApply::Description | RuleApply::Manual => false,
        }
    }
}

/// 收集自定义规则：根 `AGENTS.md` + 全局层 + 工作区层（每层按相对路径排序）。
/// 任何一步失败都跳过（warn），保证 agent 循环不因规则问题中断。
pub fn collect(cwd: &str) -> Vec<Rule> {
    let mut out: Vec<Rule> = Vec::new();
    let mut total = 0usize;
    let root = Path::new(cwd);

    // 1) 根目录 AGENTS.md（**不解析 frontmatter、恒全量**：它是工作区硬约束）
    if let Some(rule) = read_rule(
        root.join(AGENTS_FILE).as_path(),
        AGENTS_FILE,
        true,
        RuleLayer::Project,
    ) {
        total += rule.body.len();
        out.push(rule);
    }

    // 2) 全局规则 `<数据目录>/rules/`（先读：工作区同名的那份覆盖它）
    read_rule_dir(
        &crate::paths::rules_dir(),
        RuleLayer::Global,
        &mut out,
        &mut total,
    );
    // 3) 工作区 `.coder/rules/`（最高优先：同名覆盖全局那条）
    read_rule_dir(
        &root.join(".coder").join("rules"),
        RuleLayer::Project,
        &mut out,
        &mut total,
    );
    if !out.is_empty() {
        tracing::info!(
            "已载入 {} 条规则（AGENTS.md / 全局 / 工作区，共 {} 字节）",
            out.len(),
            total
        );
    }
    out
}

/// 递归收集一个**自定义规则层**目录（按相对路径排序；跳过隐藏项与非 `*.md`），
/// 带条数与总体积两个防失控上限。
///
/// **同名跨层覆盖**：本层规则与已在场的低层规则同名时**替换那一条**（位置留在原处），
/// 而不是并列追加——两条同名规则同时注入就是让模型自己挑，用户改了上面那份却发现
/// 下面那份还在生效。位置留在原处是有意的：规则清单的顺序表达层级，不因一次覆盖而抖动。
///
/// 内置规则不经本函数（[`collect`] 不含内置）：「自定义覆盖内置」发生在渲染期，
/// 见 [`render_for_prompt`]。
fn read_rule_dir(dir: &Path, layer: RuleLayer, out: &mut Vec<Rule>, total: &mut usize) {
    let mut files: Vec<PathBuf> = Vec::new();
    walk_rule_files(dir, 0, &mut files);
    files.sort();
    let layer_label = layer.label();
    for p in files {
        if *total >= TOTAL_MAX_BYTES {
            tracing::warn!("规则总体积达到上限 {TOTAL_MAX_BYTES} 字节，忽略后续规则");
            break;
        }
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some(rule) = read_rule(&p, &name, false, layer) else {
            continue;
        };
        if let Some(slot) = out.iter_mut().find(|r| r.name == rule.name) {
            tracing::info!(rule = %rule.name, layer = layer_label, "同名规则覆盖低层那份");
            *total = total.saturating_sub(slot.body.len()) + rule.body.len();
            *slot = rule;
            continue;
        }
        if out.len() >= MAX_RULE_COUNT {
            tracing::warn!("规则数达到上限 {MAX_RULE_COUNT}，忽略 {layer_label} 层剩余文件");
            break;
        }
        *total += rule.body.len();
        out.push(rule);
    }
}

/// 递归收集 `*.md` 规则文件（跳过隐藏文件/目录与深度超限的子树）。
fn walk_rule_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_RULE_DEPTH {
        tracing::warn!("规则目录深度超过 {MAX_RULE_DEPTH}: {}", dir.display());
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return; // 目录不存在 = 该层无规则，正常情况
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            walk_rule_files(&e.path(), depth + 1, out);
        } else if ft.is_file() && is_rule_file(&name) {
            out.push(e.path());
        }
    }
}

/// 只认 `*.md`（Cursor：扩展名决定是否被规则系统识别，别的扩展名一律忽略）。
fn is_rule_file(file_name: &str) -> bool {
    Path::new(file_name)
        .extension()
        .map(|e| e.eq_ignore_ascii_case(RULE_EXT))
        .unwrap_or(false)
}

/// 读取单条规则文件；缺失返回 None，读取/转码失败 warn 后返回 None。
///
/// `always_full` 为真（`AGENTS.md`）：**不解析 frontmatter、恒全量**，正文即整份文件。
/// 否则：解析 frontmatter（`name` / `description` / `globs` / `alwaysApply`），
/// 正文取 frontmatter 之后的部分。
fn read_rule(path: &Path, file_name: &str, always_full: bool, layer: RuleLayer) -> Option<Rule> {
    let Ok(meta) = std::fs::metadata(path) else {
        return None;
    };
    if !meta.is_file() {
        return None;
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            // 二进制文件（含 NUL）不注入，避免污染提示词
            if crate::text::looks_binary(&bytes) {
                tracing::warn!("规则文件 {file_name} 疑似二进制，已跳过");
                return None;
            }
            // 与 identity.rs 同一解码口径：GBK/UTF-16 等非 UTF-8 规则文件（Windows 常见）
            // 必须正确转码，否则 from_utf8_lossy 会把字节替换成 U+FFFD 乱码注入提示词，
            // 模型拿到的是被静默损坏的指令。
            let text = crate::tools::encoding::decode_file_bytes(&bytes).text;

            let (name, description, globs, always_apply, raw_body) = if always_full {
                (file_name.to_string(), String::new(), Vec::new(), true, text)
            } else {
                let fm = crate::frontmatter::split(&text);
                let name = crate::frontmatter::value(fm.head, "name")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| file_stem(file_name));
                let body = fm.body.trim().to_string();
                let description = crate::frontmatter::value(fm.head, "description")
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| crate::text::truncate_chars(&s, MAX_RULE_DESC_CHARS))
                    .unwrap_or_else(|| first_line(&body));
                let globs = parse_globs(fm.head);
                let always_apply = crate::frontmatter::value(fm.head, "alwaysApply")
                    .map(|v| v.trim().eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
                (name, description, globs, always_apply, fm.body.to_string())
            };

            let truncated = raw_body.len() > PER_RULE_MAX_BYTES;
            // 字符边界回退由 `text::truncate_bytes` 唯一实现。
            let body = if truncated {
                crate::text::truncate_bytes(&raw_body, PER_RULE_MAX_BYTES).to_string()
            } else {
                raw_body
            };
            let source = path.to_string_lossy().into_owned();
            tracing::debug!(rule = %name, bytes = body.len(), truncated, "载入规则");
            Some(Rule {
                name,
                description,
                globs,
                always_apply,
                source,
                body,
                truncated,
                layer,
            })
        }
        Err(e) => {
            tracing::warn!("读取规则文件 {file_name} 失败: {e}");
            None
        }
    }
}

/// 解析 `globs`：逗号分隔（Cursor 口径），去掉两端空白与引号，丢空项。
///
/// 也接受 `[a, b]` 中括号形态——手写时很容易顺手写成数组，而写错的后果是
/// 「规则静默不生效」，所以两种都收。
fn parse_globs(head: &str) -> Vec<String> {
    crate::frontmatter::value(head, "globs")
        .map(|raw| {
            raw.trim_matches(['[', ']'])
                .split(',')
                .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 文件名去扩展名（`a-git.md` → `a-git`）；无扩展名则原样。
fn file_stem(file_name: &str) -> String {
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => file_name.to_string(),
    }
}

/// 正文首行作为规则介绍（取首个非空行，超长截断）。
fn first_line(body: &str) -> String {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    crate::text::truncate_chars(line, MAX_RULE_DESC_CHARS)
}

/// 内置规则文件清单：`(文件名（不含扩展名）, 编译期内嵌正文)`。
///
/// 每份自带 frontmatter（`description` / `globs` / `alwaysApply`），与工作区规则同一套解析。
const BUILTIN_RULE_FILES: &[(&str, &str)] = &[
    (
        "working-principles",
        include_str!("../../resources/rules/working-principles.md"),
    ),
    (
        "engineering-facts",
        include_str!("../../resources/rules/engineering-facts.md"),
    ),
    (
        "tool-discipline",
        include_str!("../../resources/rules/tool-discipline.md"),
    ),
    (
        "rule-maintenance",
        include_str!("../../resources/rules/rule-maintenance.md"),
    ),
    (
        "how-to-write-agent",
        include_str!("../../resources/rules/how-to-write-agent.md"),
    ),
];

/// 内置规则的**落盘路径**（`<数据目录>/builtin-rules/<文件名>.md`）。
///
/// 它同时是提示词里给模型的读取路径：正文不在提示词里的内置规则只出现介绍行，
/// 正文要按这个路径 `read_file` 取（见 [`materialize_builtin_rules`]）。
pub fn builtin_rule_path(stem: &str) -> std::path::PathBuf {
    crate::paths::builtin_rules_dir().join(format!("{stem}.md"))
}

/// 内置规则（宿主随附，`include_str!` 编译期内嵌、随版本发布、不可被工作区修改）。
pub fn builtin() -> Vec<Rule> {
    BUILTIN_RULE_FILES
        .iter()
        .map(|(stem, text)| {
            let fm = crate::frontmatter::split(text);
            let name = crate::frontmatter::value(fm.head, "name")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| (*stem).to_string());
            let body = fm.body.trim().to_string();
            let description = crate::frontmatter::value(fm.head, "description")
                .filter(|s| !s.trim().is_empty())
                .map(|s| crate::text::truncate_chars(&s, MAX_RULE_DESC_CHARS))
                .unwrap_or_else(|| first_line(&body));
            Rule {
                name,
                description,
                globs: parse_globs(fm.head),
                always_apply: crate::frontmatter::value(fm.head, "alwaysApply")
                    .map(|v| v.trim().eq_ignore_ascii_case("true"))
                    .unwrap_or(false),
                source: builtin_rule_path(stem).to_string_lossy().into_owned(),
                body,
                truncated: false,
                layer: RuleLayer::Builtin,
            }
        })
        .collect()
}

/// 把内置规则**落盘**到 [`crate::paths::builtin_rules_dir`]（启动时调用一次，幂等覆盖写）。
///
/// 为什么必须落盘：正文不进提示词的内置规则，模型要按提示词里给的路径 `read_file` 取全文
/// ——磁盘上必须有一份与当前版本一致的副本。整体覆盖写：内置规则随版本发布，
/// 不承接用户修改（改了会在下次启动被覆盖回去）。
///
/// 失败只 warn（退化为「只有介绍行」），绝不阻塞启动。返回成功写入的文件数。
pub fn materialize_builtin_rules() -> usize {
    let dir = crate::paths::builtin_rules_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("内置规则目录创建失败: {} ({e})", dir.display());
        return 0;
    }
    let mut written = 0;
    for (stem, text) in BUILTIN_RULE_FILES {
        match std::fs::write(builtin_rule_path(stem), text.as_bytes()) {
            Ok(()) => written += 1,
            Err(e) => tracing::warn!("内置规则落盘失败: {stem} ({e})"),
        }
    }
    written
}

/// 渲染 `{{project_context}}` 的规则部分：AGENTS.md 全文 → 内置规则 → 全局规则 → 工作区规则。
///
/// `touched` 是本轮「上下文里的文件」（相对工作区、正斜杠），用于 `globs` 判定；
/// 传空切片等于「没有文件在上下文里」，`Glob` 档规则退化为只列介绍行。
///
/// 每层**先列全部介绍行**（名称 + 档位 + 描述 + 路径 + globs），再把该给正文的附上——
/// 未展开的规则模型可用 `read_file` 按路径读全文。
pub fn render_for_prompt(rules: &[Rule], touched: &[String]) -> String {
    let mut out = String::new();

    // 1) AGENTS.md（工作区硬约束，恒全量）
    if let Some(agents) = rules.iter().find(|r| r.name == AGENTS_FILE) {
        let body = agents.body.trim();
        if !body.is_empty() {
            out.push_str(body);
            out.push_str("\n\n");
        }
    }

    // 2) 内置规则（宿主随附）。
    //
    // **同名自定义规则压掉内置那条**：用户写一条同名规则（全局层或工作区层）即让内置那份
    // 整条消失——两份同名规则同时在场时模型无从判断该听谁。
    let bi: Vec<Rule> = builtin()
        .into_iter()
        .filter(|r| {
            let shadowed = rules.iter().any(|c| !c.is_builtin() && c.name == r.name);
            if shadowed {
                tracing::info!(rule = %r.name, "自定义规则与内置规则同名，内置那份已被覆盖");
            }
            !shadowed
        })
        .collect();
    render_rule_block(
        &mut out,
        "## 内置规则",
        "宿主随附、随版本发布。未展开正文的用 read_file 按给出的路径读取全文：",
        &bi.iter().collect::<Vec<&Rule>>(),
        touched,
    );

    // 3) 自定义规则：**全局层与工作区层各自成块**（块名即层名），顺序表达层级——
    //    全局是这台机器的通用约定，工作区是本项目的细则；越靠后越具体、同名时越优先。
    //
    // 排除 AGENTS.md：它已在上面成块，再进这里会重复注入一份。
    let global: Vec<&Rule> = rules
        .iter()
        .filter(|r| r.layer == RuleLayer::Global)
        .collect();
    render_rule_block(
        &mut out,
        "## 全局规则",
        "由数据目录载入（本机所有工作区共用）。未展开正文的用 read_file 按给出的路径读取全文：",
        &global,
        touched,
    );
    let ws: Vec<&Rule> = rules
        .iter()
        .filter(|r| r.layer == RuleLayer::Project && r.name != AGENTS_FILE)
        .collect();
    render_rule_block(
        &mut out,
        "## 工作区规则",
        "由工作区载入。未展开正文的用 read_file 按给出的路径读取全文：",
        &ws,
        touched,
    );

    out.trim_end().to_string()
}

/// 渲染一个规则块：先列介绍行（名称 + 档位 + 描述 + 路径 + globs），再附该给正文的。
///
/// 三个层共用它：口径必须一致，各写一份必然漂移，而漂移不报错。
/// 收 `&[&Rule]` 而不是 `&[Rule]`：三层里两层是筛出来的引用（不复制整条规则）。
fn render_rule_block(
    out: &mut String,
    title: &str,
    intro: &str,
    items: &[&Rule],
    touched: &[String],
) {
    if items.is_empty() {
        return;
    }
    out.push_str(title);
    out.push('\n');
    out.push_str(intro);
    out.push('\n');
    for r in items {
        out.push_str("- ");
        out.push_str(&r.name);
        if !r.description.is_empty() {
            out.push_str(": ");
            out.push_str(&r.description);
        }
        let mut meta: Vec<String> = vec![apply_label_cn(r.apply()).to_string()];
        if !r.globs.is_empty() {
            meta.push(format!("globs: {}", r.globs.join(", ")));
        }
        out.push_str(&format!(
            "（{}；{}）\n",
            meta.join("；"),
            rel_source(&r.source)
        ));
    }
    out.push('\n');
    for r in items.iter().filter(|r| r.wants_body(touched)) {
        if r.truncated {
            out.push_str(&format!(
                "### {}\n（内容超过 {PER_RULE_MAX_BYTES} 字节，已截断；完整内容请用 read_file 读取 {}）\n{}\n\n",
                r.name,
                rel_source(&r.source),
                r.body.trim()
            ));
        } else {
            out.push_str(&format!("### {}\n{}\n\n", r.name, r.body.trim()));
        }
    }
}

/// 档位的中文说明（进提示词，让模型知道这条规则为什么在场 / 为什么只有介绍行）。
fn apply_label_cn(a: RuleApply) -> &'static str {
    match a {
        RuleApply::Always => "恒生效",
        RuleApply::Glob => "按文件匹配",
        RuleApply::Description => "按需读取",
        RuleApply::Manual => "需显式提及",
    }
}

/// 本轮会拿到正文的规则名集合（排序后）。
///
/// 判据与 [`Rule::wants_body`] **同一个**（不自立一套），用途是让调用方比较「本轮命中集合
/// 与上次渲染时一样吗」——只有变了才值得重渲染 system（上游前缀缓存不为稳态付代价）。
/// 内置规则的同名遮蔽在这里同样生效：被自定义规则压掉的那条不算命中。
pub fn body_rule_names(cwd: &str, touched: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let custom = collect(cwd);
    names.extend(
        custom
            .iter()
            .filter(|r| r.wants_body(touched))
            .map(|r| r.name.clone()),
    );
    names.extend(
        builtin()
            .iter()
            .filter(|r| {
                let shadowed = custom.iter().any(|c| !c.is_builtin() && c.name == r.name);
                !shadowed && r.wants_body(touched)
            })
            .map(|r| r.name.clone()),
    );
    names.sort();
    names
}

/// 渲染 `{{project_context}}` 的**完整**产物：规则之后追加记忆库介绍行。
///
/// 为什么记忆排在规则之后：规则是「必须怎么做」的硬约束，记忆是「东西是什么样」的事实缓存，
/// 权威性递减；而两者都是**索引**（记忆正文一律不在场，见 [`crate::memory`]）。
pub fn render_project_context(
    rules: &[Rule],
    memory: &[crate::memory::MemoryItem],
    touched: &[String],
) -> String {
    let mut out = render_for_prompt(rules, touched);
    let mem = crate::memory::render_for_prompt(memory);
    if !mem.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&mem);
    }
    out
}

/// 把任意路径归一为**相对工作区**、正斜杠、无 `./` 前缀的形态，供 globs 匹配。
///
/// 不在工作区内的绝对路径原样（正斜杠）返回：它匹配不上 `src/**` 这类相对模式是正确行为，
/// 而不归一就直接比会让「绝对路径 vs 相对模式」永远不命中。
pub fn rel_path(cwd: &str, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let norm = raw.replace('\\', "/");
    let base = cwd.trim().replace('\\', "/");
    let base = base.trim_end_matches('/');
    let out = match norm.strip_prefix(base) {
        Some(rest) => rest.trim_start_matches('/').to_string(),
        None => norm,
    };
    let out = out.strip_prefix("./").unwrap_or(&out).to_string();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 来源路径归一为正斜杠（提示词里 Windows 反斜杠路径不可直接引用）。
fn display_path(source: &str) -> String {
    source.replace('\\', "/")
}

/// 规则来源的展示路径：归一为正斜杠后，从 `/.coder/` 起截取（如 `.coder/rules/a.md`）。
fn rel_source(source: &str) -> String {
    let norm = display_path(source);
    match norm.find("/.coder/") {
        Some(i) => norm[i + 1..].to_string(),
        None => norm,
    }
}

/// 工作区根目录清单的条数上限（防超大目录撑爆上下文段）。
pub const MAX_ROOT_ITEMS: usize = 200;
/// 清单中单条名称的字符上限（超长截断补省略号）。
pub const MAX_INDEX_NAME_CHARS: usize = 80;

/// 工作区根目录的**顶层条目**清单（一层：文件与目录都列）。
///
/// 目录以尾随 `/` 标记，与文件名区分（模型据此判断该 `read_file` 还是该 `list_dir` 下一层）。
/// 只给名称不给大小/时间：这两项对「先判断该读哪个文件」几乎没有增量信息，
/// 却会让段体积随条目数线性膨胀。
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
mod tests;
