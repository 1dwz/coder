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
//! 2. 宿主层 `<数据目录>/rules/coder-*`（`rules::host` 每次启动整份释放）；
//! 3. 全局层 `<数据目录>/rules/` 的其余文件（这台机器上所有工作区共用）；
//! 4. 工作区层 `<工作区>/.coder/rules/`（子目录递归收集）。
//!
//! **只有工作区根那一份 `AGENTS.md`**：子目录里的 `AGENTS.md` 不被收集（`collect` 只 join
//! 一次根路径），想按子树分组就把规则放进 `.coder/rules/` 的子目录。内置规则
//! `coder-rules-architecture.md` 的路径表按这条写，改这里要同改那里。
//!
//! 层叠 **宿主 < 全局 < 工作区**，同名时更具体的一层胜出（见 [`render_for_prompt`]）。
//! 两层同名却各说一套时模型无从判断该听谁，所以是去重而不是并列注入。
//!
//! # 为什么宿主说明也是规则（2026-11-26 起重构）
//!
//! 它曾经是**另一套机制**：`crates/common/build-in-docs/*.md` → 启动释放到
//! `<数据目录>/docs/` → 扫描成 `<index>` 段。那套机制要单独实现「清单 + 体积 + 触发条件」
//! 的渲染、单独的 API 与测试，而它做的每一件事规则系统都已经在做（frontmatter 的
//! `description` 就是触发条件，「只列介绍行、正文按需 `read_file`」就是 `Description` 档）。
//! 合并后只维护一个载体：**要加一份宿主说明 = 往 `build-in-rules/` 放一个 `.md`**。
//!
//! 只认 `*.md`（Cursor 只认 `.mdc`，纯 markdown 走 `AGENTS.md`；本仓的统一扩展名是 `.md`）。
//! 子目录会被递归收集（与 Cursor 允许 `frontend/components.mdc` 同口径），深度上限
//! [`MAX_RULE_DEPTH`]，规则名仍是文件名去扩展名。
//!
//! 规则在每次 agent 运行时即时读取（同一条
//! `build_system_prompt` 路径），无需任何人工操作；文件有改动自动反映到下一轮对话。
//!
//! 防失控：规则总数设上限 [`MAX_RULE_COUNT`]（防目录爆炸）；**正文不设长度上限**——
//! 作者写多少就注入多少，长度只影响 token 账单。读取失败（权限/编码）跳过并 warn，
//! 绝不阻塞任务执行。

use serde::Serialize;
use std::path::{Path, PathBuf};

/// 宿主自带规则的释放：`crates/common/build-in-rules/coder-*.md` → `<数据目录>/rules/`。
pub mod host;

/// 工作区根级 agent 指令约定文件
pub const AGENTS_FILE: &str = "AGENTS.md";
/// 规则条数上限（防目录爆炸：条数是集合大小，不是正文长度）
pub const MAX_RULE_COUNT: usize = 50;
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
///
/// 宿主层（`coder-*`）与全局层住在同一个目录，但宿主层先载入：用户在全局目录里放一份
/// 同名文件即可覆盖宿主的说法，不必去动内嵌资源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RuleLayer {
    /// 宿主：`<数据目录>/rules/coder-*`，随版本发布、每次启动整份覆盖。
    Host,
    /// 全局：`<数据目录>/rules/` 的其余文件，这台机器上所有工作区共用。
    Global,
    /// 项目级：`AGENTS.md`、`<工作区>/.coder/rules/`。
    Project,
}

impl RuleLayer {
    /// 对外字段值与提示词小标题用的标签。
    pub fn label(self) -> &'static str {
        match self {
            RuleLayer::Host => "宿主",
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
    /// 来源文件的绝对路径（便于排查）
    pub source: String,
    /// 规则正文（逐字，不截断）
    pub body: String,
    /// 所属层（全局 / 工作区）
    pub layer: RuleLayer,
}

impl Rule {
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
                        .any(|g| touched.iter().any(|p| crate::glob::matches(g, p)))
            }
            RuleApply::Description | RuleApply::Manual => false,
        }
    }
}

/// 收集自定义规则：根 `AGENTS.md` + 宿主层 + 全局层 + 工作区层（每层按相对路径排序）。
/// 任何一步失败都跳过（warn），保证 agent 循环不因规则问题中断。
pub fn collect(cwd: &str) -> Vec<Rule> {
    let mut out: Vec<Rule> = Vec::new();
    let root = Path::new(cwd);

    // 1) 根目录 AGENTS.md（**不解析 frontmatter、恒全量**：它是工作区硬约束）
    if let Some(rule) = read_rule(
        root.join(AGENTS_FILE).as_path(),
        AGENTS_FILE,
        true,
        RuleLayer::Project,
    ) {
        out.push(rule);
    }

    // 2) `<数据目录>/rules/` 一个目录装两层：`coder-*` 是宿主层（先载入、最易被覆盖），
    //    其余是用户自己的全局规则。分两遍读同一个目录而不是分两个目录：宿主与用户共处
    //    一处，用户想改宿主的说法只要放一份同名文件，不必知道内嵌资源存在。
    let dir = crate::paths::rules_dir();
    read_rule_dir(&dir, RuleLayer::Host, &mut out);
    read_rule_dir(&dir, RuleLayer::Global, &mut out);
    // 3) 工作区 `.coder/rules/`（最高优先：同名覆盖前面所有层）
    read_rule_dir(
        &root.join(".coder").join("rules"),
        RuleLayer::Project,
        &mut out,
    );
    if !out.is_empty() {
        let bytes: usize = out.iter().map(|r| r.body.len()).sum();
        tracing::info!(
            "已载入 {} 条规则（AGENTS.md / 宿主 / 全局 / 工作区，共 {} 字节）",
            out.len(),
            bytes
        );
    }
    out
}

/// 某一层该收哪些文件。
///
/// 宿主层与全局层是**同一个目录的两次扫描**，只有这条判据能把它们分开：
/// 前缀归宿主、其余归用户。它与 `rules::host::is_host_rule` 是同一个事实，直接复用
/// ——各写一份的漂移形态是「释放到 A 判据、载入到 B 判据」，表现为文件落了盘却永远不生效。
fn belongs_to(name: &str, layer: RuleLayer) -> bool {
    match layer {
        RuleLayer::Host => host::is_host_rule(name),
        RuleLayer::Global => !host::is_host_rule(name),
        RuleLayer::Project => true,
    }
}

/// 递归收集一个**自定义规则层**目录（按相对路径排序；跳过隐藏项与非 `*.md`），
/// 带条数防失控上限（正文不设长度上限）。
///
/// **同名跨层覆盖**：本层规则与已在场的低层规则同名时**替换那一条**（位置留在原处），
/// 而不是并列追加——两条同名规则同时注入就是让模型自己挑，用户改了上面那份却发现
/// 下面那份还在生效。位置留在原处是有意的：规则清单的顺序表达层级，不因一次覆盖而抖动。
fn read_rule_dir(dir: &Path, layer: RuleLayer, out: &mut Vec<Rule>) {
    let mut files: Vec<PathBuf> = Vec::new();
    walk_rule_files(dir, 0, &mut files);
    files.sort();
    let layer_label = layer.label();
    for p in files {
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if !belongs_to(&name, layer) {
            continue;
        }
        let Some(rule) = read_rule(&p, &name, false, layer) else {
            continue;
        };
        if let Some(slot) = out.iter_mut().find(|r| r.name == rule.name) {
            tracing::info!(rule = %rule.name, layer = layer_label, "同名规则覆盖低层那份");
            *slot = rule;
            continue;
        }
        if out.len() >= MAX_RULE_COUNT {
            tracing::warn!("规则数达到上限 {MAX_RULE_COUNT}，忽略 {layer_label} 层剩余文件");
            break;
        }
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
            let text = crate::encoding::decode_file_bytes(&bytes).text;

            let (name, description, globs, always_apply, raw_body) = if always_full {
                (file_name.to_string(), String::new(), Vec::new(), true, text)
            } else {
                let fm = crate::frontmatter::split(&text);
                let name = crate::frontmatter::value(fm.head, "name")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| crate::frontmatter::file_stem(file_name));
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

            // 正文逐字保留：**不设长度上限**，作者写多少就注入多少（长度只影响 token 账单）。
            let body = raw_body;
            let source = path.to_string_lossy().into_owned();
            tracing::debug!(rule = %name, bytes = body.len(), "载入规则");
            Some(Rule {
                name,
                description,
                globs,
                always_apply,
                source,
                body,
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
///
/// **技能（`SKILL.md`）的 `globs` 走同一个函数**（见 [`crate::skills`] 的文件触发自动加载）：
/// 两个载体写同样的字段就得按同样的口径切分，各写一份的差异只会在某天表现为
/// 「规则的 `[a, b]` 能用、技能的不行」而没人知道为什么。
pub(crate) fn parse_globs(head: &str) -> Vec<String> {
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

/// 正文首行作为规则介绍（取首个非空行，超长截断）。
fn first_line(body: &str) -> String {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    crate::text::truncate_chars(line, MAX_RULE_DESC_CHARS)
}

/// 渲染 system 的**规则部分**：`AGENTS.md` 全文 → 宿主规则 → 全局规则 → 工作区规则。
///
/// `touched` 是本轮「上下文里的文件」（相对工作区、正斜杠），用于 `globs` 判定；
/// 传空切片等于「没有文件在上下文里」，`Glob` 档规则退化为只列介绍行。
///
/// 每层**只给未展开正文的规则列介绍行**（名称 + 档位 + 描述 + 路径 + globs），
/// 正文该附的直接附上；介绍行的唯一用途是「按路径 `read_file` 读全文」，
/// 正文已经在场时再列一遍是纯重复。
///
/// **宿主层的自指要说明**：`coder-*` 的介绍行里写的是它自己的绝对路径，不解释一句
/// 「磁盘上那份是副本、改了会被覆盖」的话，第一个失望的用户就是模型自己。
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

    // 2) 三层自定义规则：**各自成块**（块名即层名），顺序表达层级——宿主随版本发布、
    //    全局是本机通用约定、工作区是本项目细则；越靠后越具体、同名时越优先。
    //
    // 排除 AGENTS.md：它已在上面成块，再进这里会重复注入一份。
    let host_rules: Vec<&Rule> = rules
        .iter()
        .filter(|r| r.layer == RuleLayer::Host)
        .collect();
    render_rule_block(
        &mut out,
        "## 宿主自带规则",
        "随程序版本发布，每次启动整份覆盖（磁盘上的 `coder-*.md` 是副本，改了会被盖回）。\
         未展开正文的用 read_file 按给出的路径读取全文：",
        &host_rules,
        touched,
    );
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

/// 渲染**全部规则的正文**（只有「优化指令」用：点一次付一次，宁可多给）。
///
/// 与 [`render_for_prompt`] 的差别只有一处：**每一条规则的正文都展开**，不再按档位
/// （`description` / 未命中的 `globs`）退化成介绍行。块结构与块标题沿用同一套
/// （`AGENTS.md` 全文 → 宿主 → 全局 → 工作区），但引导语去掉——那行说的是
/// 「未展开的用 `read_file` 读」，而这里没有未展开的规则了。
///
/// # 为什么主对话不这么做
///
/// 主对话每个 run 都要付这份 token，polish 是「点一次付一次」，量级完全不同。
/// **这个差异是有意的**，不是两处口径漂移：两条链共用同一份收集结果
/// （[`collect`]），只是渲染档位不同。
///
/// # 顺序必须稳定
///
/// 层顺序固定、层内沿用 [`collect`] 的排序（目录内按路径）。这笔上下文是十万 token
/// 量级，重排一次就是整份 prefill 重算——上游前缀缓存按**逐字节前缀**命中。
pub fn render_full_for_prompt(rules: &[Rule]) -> String {
    let mut out = String::new();
    // 30 万字符量级：按正文总长一次预留，省掉多次扩容与拷贝。
    out.reserve(rules.iter().map(|r| r.body.len() + 64).sum::<usize>());

    // 1) AGENTS.md（工作区硬约束）：仍然单独成块、不套 `###`，与主对话的口径一致。
    if let Some(agents) = rules.iter().find(|r| r.name == AGENTS_FILE) {
        let body = agents.body.trim();
        if !body.is_empty() {
            out.push_str(body);
            out.push_str("\n\n");
        }
    }

    // 2) 三层规则：块标题与 [`render_for_prompt`] 逐字一致（同一层在两种口径下叫同一个名字）。
    for (title, layer) in [
        ("## 宿主自带规则", RuleLayer::Host),
        ("## 全局规则", RuleLayer::Global),
        ("## 工作区规则", RuleLayer::Project),
    ] {
        // 排除 AGENTS.md：它已在上面成块，再进这里会注入两份。
        let items: Vec<&Rule> = rules
            .iter()
            .filter(|r| r.layer == layer && r.name != AGENTS_FILE)
            .collect();
        if items.is_empty() {
            continue;
        }
        out.push_str(title);
        out.push('\n');
        for r in items {
            out.push_str("### ");
            out.push_str(&r.name);
            out.push('\n');
            out.push_str(r.body.trim());
            out.push_str("\n\n");
        }
    }

    out.trim_end().to_string()
}

/// 渲染一个规则块：先给未展开的列介绍行（名称 + 档位 + 描述 + 路径 + globs），再附该给正文的。
///
/// 两个层共用它：口径必须一致，各写一份必然漂移，而漂移不报错。
/// 收 `&[&Rule]` 而不是 `&[Rule]`：两层都是筛出来的引用（不复制整条规则）。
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
    // 只给「本轮不展开正文」的规则列介绍行。全展开时（例如全是 `alwaysApply`）
    // 连引导语一起省掉——那行字只对未展开的规则有意义，否则是同一份内容读两遍。
    let pending: Vec<&Rule> = items
        .iter()
        .filter(|r| !r.wants_body(touched))
        .copied()
        .collect();
    if !pending.is_empty() {
        out.push_str(intro);
        out.push('\n');
        for r in pending {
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
    }
    for r in items.iter().filter(|r| r.wants_body(touched)) {
        out.push_str(&format!("### {}\n{}\n\n", r.name, r.body.trim()));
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
pub fn body_rule_names(cwd: &str, touched: &[String]) -> Vec<String> {
    let mut names: Vec<String> = collect(cwd)
        .iter()
        .filter(|r| r.wants_body(touched))
        .map(|r| r.name.clone())
        .collect();
    names.sort();
    names
}

/// 渲染 system 的**记忆部分**（`memory` 变量）。
///
/// 独立成函数而不是与规则拼成一段：两者在模板里是两个变量、位置由模板作者定。
/// 旧的 `render_project_context`（规则 + 记忆拼接）已删除——那是「装配在 Rust 里」的形态，
/// 与 minijinja 模板化相斥。
pub fn render_memory(memory: &[crate::memory::MemoryItem]) -> String {
    crate::memory::render_for_prompt(memory)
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

/// 规则来源的展示路径：工作区规则归一为正斜杠后从 `/.coder/` 起截取（如
/// `.coder/rules/a.md`，相对 cwd 能解析）；数据目录里的规则给**绝对路径**。
///
/// 为什么两者不同：`read_file` 按**会话 cwd** 解析，而 cwd 是工作区、不是数据目录——
/// 写成 `rules/<名>` 时这条路径必然解析失败（实测 `os error 3`），
/// 「未展开正文的按路径读全文」这句话就成了空头支票。
fn rel_source(source: &str) -> String {
    let norm = display_path(source);
    if let Some(i) = norm.find("/.coder/") {
        return norm[i + 1..].to_string();
    }
    let root = display_path(&crate::paths::rules_dir().to_string_lossy());
    if let Some(rest) = norm.strip_prefix(&format!("{root}/")) {
        return format!("rules/{rest}");
    }
    norm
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
