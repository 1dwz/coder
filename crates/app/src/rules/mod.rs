//! 规则系统：自动载入多层规则并注入系统提示词，无人值守全程生效。
//!
//! 规则来源（按固定顺序，全部可选、缺省跳过）：
//! 1. 工作区根目录 `AGENTS.md`（社区通用的 agent 指令约定文件）—— **恒全量**，不解析 frontmatter；
//! 2. 项目宪法 `.specify/memory/constitution.md` —— **恒全量**（见 [`CONSTITUTION_REL`]）；
//! 3. **全局规则** `<数据目录>/rules/`（[`crate::paths::rules_dir`]）；
//! 4. 工作区 `.coder/rules/` 目录下的全部文件（按文件名排序，子目录忽略）。
//!    3 与 4 每条由自己的 frontmatter 决定注入强度（`inject: index`（缺省）只注入介绍 /
//!    `inject: full` 注入正文）。
//!
//! **层叠：内置 < 全局 < 工作区**，同名时**更具体的一层胜出**（全局层里与工作区规则同名的
//! 整条丢弃；内置层里与任一自定义规则同名的整条丢掉，见 [`render_for_prompt`]）。
//! 两层同名却各说一套时模型无从判断该听谁，所以是去重而不是并列注入。
//!
//! 另有**内置规则**（[`builtin`]，`crates/app/resources/rules/*.md`，`include_str!` 编译期内嵌、
//! 随版本发布）：与工作区规则**同一套 frontmatter**（`inject` 区分注入强度），标 `index` 的
//! 只注入介绍行，正文经 [`materialize_builtin_rules`] 落盘到 `<数据目录>/builtin-rules/`
//! 供模型按需 `read_file`。
//!
//! 同模块还负责工作区根目录一层条目清单（[`collect_root_files`]，只列清单不读正文，
//! 由 `agent::inject_workspace_files` 以一次 `list_dir` 工具调用注入）。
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
/// 项目宪法（spec-kit 约定位置，相对工作区根）。
///
/// **只认这一个路径**，不扫整个 `.specify/memory/`：后者会让「往那个目录随手放个文件」
/// 意外变成每轮注入，而那个目录按 spec-kit 语义是放宪法的地方，不是规则目录。
/// 显式单路径使「什么会被每轮注入」保持可枚举、可解释。
pub const CONSTITUTION_REL: &str = ".specify/memory/constitution.md";
/// 宪法在规则清单里的名字（`GET /api/rules` 与渲染小节都用它）。
///
/// 用英文 `constitution` 而不是中文：它与文件名、与 spec-kit 术语一致，
/// 排查时看到这个词就能直接找到文件；来源路径在 `source` 字段里另有完整值。
pub const CONSTITUTION_NAME: &str = "constitution";
/// 单条规则截断字节（UTF-8 边界安全）
pub const PER_RULE_MAX_BYTES: usize = 64 * 1024;
/// 规则条数上限（防目录爆炸）
pub const MAX_RULE_COUNT: usize = 50;
/// 全部规则总体积上限（保护上下文预算）
pub const TOTAL_MAX_BYTES: usize = 256 * 1024;
/// 前端预览截断长度（字符）
pub const PREVIEW_CHARS: usize = 200;

/// 规则的**注入强度**（规则 frontmatter 的 `inject` 键）。
///
/// 与技能的「清单 + `use_skill` 按需取正文」同一思想：默认只把**介绍**（名称 + 描述 + 路径）
/// 注入提示词，标 `full` 才把正文注入。这样规则数量增长时不会线性吃掉上下文。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RuleInject {
    /// 只注入介绍行（缺省）。
    Index,
    /// 注入完整正文。
    Full,
}

impl RuleInject {
    /// 对外字段值（API 的 `inject`）。
    pub fn label(self) -> &'static str {
        match self {
            RuleInject::Index => "index",
            RuleInject::Full => "full",
        }
    }

    /// frontmatter 取值口径：仅 `full` 视为全量，其余（含缺失）一律 index。
    fn parse(v: Option<String>) -> Self {
        match v {
            Some(s) if s.trim().eq_ignore_ascii_case("full") => RuleInject::Full,
            _ => RuleInject::Index,
        }
    }
}

/// 规则所属的**层**。声明顺序即优先级（越靠前越泛，后者覆盖前者）。
///
/// 层只表达「这条规则从哪来」，去重发生在收集与渲染两处：收集期同名时**更具体的一层**
/// 替换低层那条（见 [`read_rule_dir`]），渲染期同名自定义规则压掉内置那条
/// （见 [`render_for_prompt`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RuleLayer {
    /// 内置：宿主随附、随版本发布、不可被工作区修改。
    Builtin,
    /// 全局：`<数据目录>/rules/`，这台机器上所有工作区共用。
    Global,
    /// 项目级：`AGENTS.md`、项目宪法、`<工作区>/.coder/rules/`。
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
    /// 规则名（AGENTS.md 用文件名；工作区规则取 frontmatter `name`，缺省用文件名去扩展名）
    pub name: String,
    /// 一行介绍（工作区规则取 frontmatter `description`，缺省用正文首行）
    pub description: String,
    /// 注入强度（介绍 / 全量）
    pub inject: RuleInject,
    /// 来源文件的绝对路径（便于排查）；内置规则为落盘副本路径（`<数据目录>/builtin-rules/<名>.md`，
    /// 未展开正文的规则要按它 `read_file` 取全文）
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
}

/// 收集工作区规则：根 `AGENTS.md` + 项目宪法 + `.coder/rules/` 下全部文件（按文件名排序）。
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

    // 2) 项目宪法 `.specify/memory/constitution.md`（同样恒全量）。
    //
    // **为什么读在 `.coder/rules/` 之前**：它两重优先——① 不会因工作区规则触到条数/体积上限
    // 而被挤掉（那两个上限是给用户规则用的）；② 渲染顺序与语义层级一致（项目原则先于细则）。
    //
    // **为什么恒全量、不支持 `inject: index`**：那样会出现「宪法存在但内容不进提示词」的状态，
    // 而那正好违背宪法存在的意义。作者要控长度就自己写短。
    if let Some(rule) = read_rule(
        root.join(CONSTITUTION_REL).as_path(),
        CONSTITUTION_NAME,
        true,
        RuleLayer::Project,
    ) {
        total += rule.body.len();
        out.push(rule);
    }

    // 3) 全局规则 `<数据目录>/rules/`（先读：工作区同名的那份覆盖它）
    read_rule_dir(
        &crate::paths::rules_dir(),
        RuleLayer::Global,
        &mut out,
        &mut total,
    );
    // 4) 工作区 `.coder/rules/`（最高优先：同名覆盖全局那条）
    read_rule_dir(
        &root.join(".coder").join("rules"),
        RuleLayer::Project,
        &mut out,
        &mut total,
    );
    if !out.is_empty() {
        tracing::info!(
            "已载入 {} 条规则（AGENTS.md / 宪法 / 全局 / 工作区，共 {} 字节）",
            out.len(),
            total
        );
    }
    out
}

/// 收集一个**自定义规则层**目录（按文件名排序；跳过子目录与隐藏文件），带两个防失控上限。
///
/// **同名跨层覆盖**：本层规则与已在场的低层规则同名时**替换那一条**（位置留在原处），
/// 而不是并列追加——两条同名规则同时注入就是让模型自己挑，用户改了上面那份却发现
/// 下面那份还在生效。位置留在原处是有意的：规则清单的顺序表达层级，不因一次覆盖而抖动。
///
/// 内置规则不经本函数（[`collect`] 不含内置）：「自定义覆盖内置」发生在渲染期，
/// 见 [`render_for_prompt`]。
fn read_rule_dir(dir: &Path, layer: RuleLayer, out: &mut Vec<Rule>, total: &mut usize) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return; // 目录不存在 = 该层无规则，正常情况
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

/// 规则介绍（描述）的字符上限（frontmatter `description` 或正文首行超长时截断）。
pub const MAX_RULE_DESC_CHARS: usize = 120;

/// 读取单条规则文件；缺失返回 None，读取/转码失败 warn 后返回 None。
///
/// `always_full` 为真（`AGENTS.md` 与项目宪法）：**不解析 frontmatter、恒全量**，正文即整份文件。
/// 否则：解析可选的 frontmatter（`name` / `description` / `inject`），正文取 frontmatter 之后的部分。
/// `layer` 原样写进返回值（只影响渲染分组与「谁能覆盖谁」的判据）。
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

            let (name, description, inject, raw_body) = if always_full {
                (file_name.to_string(), String::new(), RuleInject::Full, text)
            } else {
                let fm = crate::frontmatter::split(&text);
                let name = crate::frontmatter::value(fm.head, "name")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| file_stem(file_name));
                let body = fm.body.trim().to_string();
                let description = crate::frontmatter::value(fm.head, "description")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| first_line(&body));
                let inject = RuleInject::parse(crate::frontmatter::value(fm.head, "inject"));
                (name, description, inject, fm.body.to_string())
            };

            let truncated = raw_body.len() > PER_RULE_MAX_BYTES;
            let body = if truncated {
                // 在字符边界处截断，避免切出乱码
                let mut e = PER_RULE_MAX_BYTES;
                while e > 0 && !raw_body.is_char_boundary(e) {
                    e -= 1;
                }
                raw_body[..e].to_string()
            } else {
                raw_body
            };
            let source = path.to_string_lossy().into_owned();
            tracing::debug!(rule = %name, bytes = body.len(), truncated, "载入规则");
            Some(Rule {
                name,
                description,
                inject,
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
/// 每份自带 frontmatter（`name` / `description` / `inject`），与工作区规则同一套解析——
/// 因此「哪些全量、哪些只给介绍」在文件里一眼可见，改一行即可调整。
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
        "how-to-write-mode",
        include_str!("../../resources/rules/how-to-write-mode.md"),
    ),
    (
        "how-to-write-agent",
        include_str!("../../resources/rules/how-to-write-agent.md"),
    ),
];

/// 内置规则的**落盘路径**（`<数据目录>/builtin-rules/<文件名>.md`）。
///
/// 它同时是提示词里给模型的读取路径：`inject: index` 的内置规则只出现介绍行，
/// 正文要按这个路径 `read_file` 取（见 [`materialize_builtin_rules`]）。
pub fn builtin_rule_path(stem: &str) -> std::path::PathBuf {
    crate::paths::builtin_rules_dir().join(format!("{stem}.md"))
}

/// 内置规则（宿主随附，`include_str!` 编译期内嵌、随版本发布、不可被工作区修改）。
///
/// 与工作区规则**同一套 frontmatter**：`inject: full` 注入正文；缺省 `index` 只注入介绍行，
/// 正文由模型按 [`builtin_rule_path`] 的落盘副本按需读取。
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
                .unwrap_or_else(|| first_line(&body));
            Rule {
                name,
                description,
                inject: RuleInject::parse(crate::frontmatter::value(fm.head, "inject")),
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
/// 为什么必须落盘：`inject: index` 的内置规则正文**不在提示词里**，模型要按提示词里给的路径
/// `read_file` 取全文——磁盘上必须有一份与当前版本一致的副本。整体覆盖写：内置规则随版本发布，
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

/// 渲染 `{{project_context}}`：AGENTS.md 全文 → 内置规则 → 工作区规则（介绍行 + `full` 正文）。
///
/// 两类规则同一套口径：**先列全部介绍行**（名称 + 描述 + 路径），再把标 `inject: full` 的正文附上——
/// 未展开的规则模型可用 `read_file` 按路径读全文（与技能清单同思想）。空输入返回空串。
pub fn render_for_prompt(rules: &[Rule]) -> String {
    let mut out = String::new();

    // 1) AGENTS.md（工作区硬约束，恒全量）
    if let Some(agents) = rules.iter().find(|r| r.name == AGENTS_FILE) {
        let body = agents.body.trim();
        if !body.is_empty() {
            out.push_str(body);
            out.push_str("\n\n");
        }
    }

    // 2) 项目宪法（`.specify/memory/constitution.md`，恒全量）
    //
    // 位置在 AGENTS.md 之后、内置规则之前：顺序表达层级——工作区硬约束 → **项目自己的原则**
    // → 宿主随附的通用纪律 → 工作区细则。放在内置规则之前，是因为宪法是本项目的，
    // 应当压过通用纪律（宪法治理条款也是这么写的）。
    if let Some(c) = rules.iter().find(|r| r.name == CONSTITUTION_NAME) {
        let body = c.body.trim();
        if !body.is_empty() {
            out.push_str(&format!("### {CONSTITUTION_NAME}\n{body}\n\n"));
        }
    }

    // 3) 内置规则（宿主随附）：`index` 只给介绍行（正文按落盘路径读），`full` 给正文。
    //
    // **同名自定义规则压掉内置那条**：用户写一条同名规则（全局层或工作区层）即让内置那份
    // 整条消失——两份同名规则同时在场时模型无从判断该听谁，而且「改了上面那份」也不成立。
    let bi: Vec<Rule> = builtin()
        .into_iter()
        .filter(|r| {
            // `collect` 不含内置规则，因此这份自定义清单里本来就不会有内置条目；
            // 显式排除只是把「内置不会被自己的名字压掉」这条意图写进判据。
            let shadowed = rules.iter().any(|c| !c.is_builtin() && c.name == r.name);
            if shadowed {
                tracing::info!(rule = %r.name, "自定义规则与内置规则同名，内置那份已被覆盖");
            }
            !shadowed
        })
        .collect();
    if !bi.is_empty() {
        out.push_str("## 内置规则\n");
        let (intro, full): (Vec<&Rule>, Vec<&Rule>) =
            bi.iter().partition(|r| r.inject == RuleInject::Index);
        if !intro.is_empty() {
            out.push_str("以下内置规则未展开正文，需要时用 read_file 按路径读取全文：\n");
            for r in &intro {
                out.push_str(&format!(
                    "- {}: {}（{}）\n",
                    r.name,
                    r.description,
                    display_path(&r.source)
                ));
            }
            out.push('\n');
        }
        for r in full {
            out.push_str(&format!("### {}\n{}\n\n", r.name, r.body.trim()));
        }
    }

    // 4) 自定义规则：**全局层与工作区层各自成块**（块名即层名），顺序表达层级——
    //    全局是这台机器的通用约定，工作区是本项目的细则；越靠后越具体、同名时越优先。
    //
    // 排除 AGENTS.md 与宪法：它俩已在上面各自成块，再进这里会重复注入一份。
    let global: Vec<&Rule> = rules
        .iter()
        .filter(|r| r.layer == RuleLayer::Global)
        .collect();
    render_rule_block(
        &mut out,
        "## 全局规则",
        "以下规则由数据目录载入（本机所有工作区共用）；未展开正文的用 read_file 按路径读取全文：",
        &global,
    );
    let ws: Vec<&Rule> = rules
        .iter()
        .filter(|r| {
            r.layer == RuleLayer::Project && r.name != AGENTS_FILE && r.name != CONSTITUTION_NAME
        })
        .collect();
    render_rule_block(
        &mut out,
        "## 工作区规则",
        "以下规则由工作区载入；未展开正文的用 read_file 按路径读取全文：",
        &ws,
    );

    out.trim_end().to_string()
}

/// 渲染一个规则块：先列全部介绍行（名称 + 描述 + 路径），再附 `inject: full` 的正文。
///
/// 全局层与工作区层共用它：两块的渲染口径必须一致，各写一份必然漂移，而漂移不报错。
/// 路径用 [`rel_source`]：工作区规则缩成 `.coder/rules/x.md`（可照拄），
/// 全局规则不在 `.coder/` 下，因此保留绝对路径——那是模型唯一能读到它的路径。
fn render_rule_block(out: &mut String, title: &str, intro: &str, items: &[&Rule]) {
    if items.is_empty() {
        return;
    }
    out.push_str(title);
    out.push('\n');
    out.push_str(intro);
    out.push('\n');
    for r in items {
        let rel = rel_source(&r.source);
        if r.description.is_empty() {
            out.push_str(&format!("- {}（{}）\n", r.name, rel));
        } else {
            out.push_str(&format!("- {}: {}（{}）\n", r.name, r.description, rel));
        }
    }
    out.push('\n');
    for r in items.iter().filter(|r| r.inject == RuleInject::Full) {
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

/// 渲染 `{{project_context}}` 的**完整**产物：规则之后追加记忆库介绍行。
///
/// 为什么记忆排在规则之后：规则是「必须怎么做」的硬约束，记忆是「东西是什么样」的事实缓存，
/// 权威性递减；而两者都是**索引**（记忆正文一律不在场，见 [`crate::memory`]）。
/// 装配单点：[`crate::agent::build_system_prompt`] 链只调本函数，不再自己拼两段——
/// 否则「记忆放哪、在不在」就有了第二处判断。
pub fn render_project_context(rules: &[Rule], memory: &[crate::memory::MemoryItem]) -> String {
    let mut out = render_for_prompt(rules);
    let mem = crate::memory::render_for_prompt(memory);
    if !mem.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&mem);
    }
    out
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
