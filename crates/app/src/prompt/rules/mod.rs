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
//! （[`crate::platform::db::Db::tool_touched_paths`]）：`read_file` / `write_file` / `edit_file`
//! 的 `path` 参数。Cursor 的编辑器打开状态在无 IDE 的宿主里不存在，工具访问是同一件事的
//! 可观测代理——模型看过那个文件，规则就该在它眼前。
//!
//! # 来源与层叠
//!
//! 1. 工作区根 `AGENTS.md`（社区通用约定文件）——**恒全量**，不解析 frontmatter；
//! 2. 子目录 `AGENTS.md`——**按子树作用域**：只有本会话在该子树内读写过文件时才注入正文
//!    （`globs = <子树>/**`）；越近的文件越具体，冲突时优先于祖先。
//! 3. 全局层 `<数据目录>/rules/`（这台机器上所有工作区共用）；
//! 4. 工作区层 `<工作区>/.coder/rules/`（子目录递归收集）。
//!
//! 子目录 `AGENTS.md` 是根文件的**增量**，不替代它；两者都不能放宽内置基础规则
//! （`builtin::BASE_SYSTEM_RULES`，先于角色与项目规则下发）。
//!
//! 层叠 **全局 < 工作区**，同名时更具体的一层胜出。
//! 两层同名却各说一套时模型无从判断该听谁，所以是去重而不是并列注入。
//!
//! # 宿主层已经没有规则文件
//!
//! 曾经有一条「随版本发布的宿主规则」：`build-in-rules/coder-*.md` 内嵌进二进制，启动释放到
//! `<数据目录>/rules/`，再按普通规则载入。2026-12 整层删除：那 11 份的内容一部分已住进内置身份
//! 正文（行为条款），一部分是规则 / 记忆的**机制说明**，后者搬成内部变量
//! [`crate::prompt::builtin::MECHANISM`]，不再落盘、也不作为规则文件出现。
//!
//! # 为什么宿主说明曾经也是规则（2026-11-26 重构）
//!
//! 它曾经是**另一套机制**：`crates/common/build-in-docs/*.md` → 启动释放到
//! `<数据目录>/docs/` → 扫描成 `<index>` 段。那套机制要单独实现「清单 + 体积 + 触发条件」
//! 的渲染、单独的 API 与测试，而它做的每一件事规则系统都已经在做（frontmatter 的
//! `description` 就是触发条件，「只列介绍行、正文按需 `read_file`」就是 `Description` 档）。
//! 2026-11-26 合并成了一个载体，2026-12 那个载体也搬走了（见上）。
//!
//! **要加一份宿主说明，按内容性质选落点，不要再找一个 `.md` 目录去放**：
//!
//! | 内容 | 落点 |
//! |---|---|
//! | **基础规则**（优先级 / 执行纪律 / 记忆 / AGENTS.md / 子代理 / 工具）：换任何角色都不许丢 | `crates/app/src/prompt/rules/builtin/base/`（[`builtin::BASE_SYSTEM_RULES`]，**任何角色都在场的 base 段**，改完必须重编部署） |
//! | 身份与人格（这个人是谁、语气、锚定） | `crates/app/src/prompt/builtin/Default.md`（`include_str!` 进 role 段，**改完必须重编部署**） |
//! | 规则 / 记忆的机制怎么工作（写在哪、怎么触发、同名怎么覆盖） | `crates/app/src/prompt/builtin/mechanism.md`（`{{ mechanism }}` 进 `<rules>` 段末尾） |
//! | 只对本工作区生效的行为约束 | 工作区根 `AGENTS.md` 或 `.coder/rules/` 下的 `.md` |
//!
//! **基础规则与人格分居两个载体**（2026-12）：角色文件整份替换 role 段，纪律住在身份正文里
//! 就会跟着角色一起没——那条失败模式是「换人格时把安全边界也换掉了」，而且零反馈。
//!
//! 只认 `*.md`（Cursor 只认 `.mdc`，纯 markdown 走 `AGENTS.md`；本仓的统一扩展名是 `.md`）。
//! 子目录会被递归收集（与 Cursor 允许子目录里的 `.mdc` 同口径），深度上限
//! [`MAX_RULE_DEPTH`]，规则名仍是文件名去扩展名。
//!
//! 规则在每次 agent 运行时即时读取（同一条
//! `build_system_prompt` 路径），无需任何人工操作；文件有改动自动反映到下一轮对话。
//!
//! **条数与正文长度都不设上限**：作者放多少份、每份写多长，就注入多少，两者只影响
//! token 账单。`MAX_RULE_COUNT` 已于 2026-12 整族删除——截断式上限的症状是「写了却不生效」，
//! 改由 [`MAX_RULE_DEPTH`] 守着目录嵌套这一件真会失控的事。读取失败（权限/编码）跳过并 warn，
//! 绝不阻塞任务执行。

use serde::Serialize;
use std::path::{Path, PathBuf};

/// 内置基础规则：任何角色、任何工作区都在场的 `BaseSystemRules`（见
/// [`builtin::BASE_SYSTEM_RULES`]），由 system 的 base 段下发。
pub mod builtin;

/// 工作区根级 agent 指令约定文件
pub const AGENTS_FILE: &str = "AGENTS.md";
/// 前端预览截断长度（字符）
pub const PREVIEW_CHARS: usize = 200;
/// 规则介绍（描述）的字符上限（frontmatter `description` 超长时截断）。
pub const MAX_RULE_DESC_CHARS: usize = 120;
/// 规则目录递归深度上限（子目录是组织手段，不是嵌套无限的理由）。
pub const MAX_RULE_DEPTH: usize = 4;

/// 子目录 `AGENTS.md` 的遍历深度上限：与规则目录同口径，防止在超大仓库里无界下钻。
const AGENTS_MAX_DEPTH: usize = MAX_RULE_DEPTH;

/// 收集子目录 `AGENTS.md` 时**整名跳过**的目录：依赖、构建产物与版本库元数据。
///
/// 这些目录里的 `AGENTS.md` 不是项目指令（它们是别人的包、缓存或产物），而遍历它们
/// 在真实仓库里可能多扫几十万个文件。隐藏目录另由「名字以点开头」统一跳过。
const AGENTS_SKIP_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
    ".cache",
    ".tmp",
];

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
    /// 全局：`<数据目录>/rules/`，这台机器上所有工作区共用。
    Global,
    /// 项目级：`AGENTS.md`、`<工作区>/.coder/rules/`。
    Project,
}

impl RuleLayer {
    /// 对外字段值与提示词小标题用的标签。
    pub fn label(self) -> &'static str {
        match self {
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
                        .any(|g| touched.iter().any(|p| crate::platform::glob::matches(g, p)))
            }
            RuleApply::Description | RuleApply::Manual => false,
        }
    }
}

/// 收集自定义规则：根 `AGENTS.md` + 全局层 + 工作区层（每层按相对路径排序）。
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
    // 1b) 子目录 AGENTS.md：按子树作用域（globs = <子树>/**）增量补充。
    collect_subdir_agents(root, &mut out);

    // 2) `<数据目录>/rules/`：全局层（本机所有工作区共用）
    let dir = crate::platform::paths::rules_dir();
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
            "已载入 {} 条规则（AGENTS.md / 全局 / 工作区，共 {} 字节）",
            out.len(),
            bytes
        );
    }
    out
}

/// 递归收集一个**自定义规则层**目录（按相对路径排序；跳过隐藏项与非 `*.md`）。
///
/// **条数与正文长度都不截断**：目录里的每份规则都要进来，少一份就是「写了却不生效」。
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
        if !is_rule_file(&name) {
            continue;
        }
        let Some(rule) = read_rule(&p, &name, false, layer) else {
            continue;
        };
        // 规则名与根 `AGENTS.md` 重名会把它**顶掉**（下面的同名覆盖按 `name` 比，不区分是谁）：
        // `.coder/rules/x.md` 的 frontmatter 写 `name: AGENTS.md` 时，工作区那份「恒全量硬约束」
        // 就被静默替换了。跳过并点名（宁可这条规则不生效，也不许它偷偷覆盖硬约束）。
        if rule.name == AGENTS_FILE {
            tracing::warn!(
                path = %p.display(),
                "规则名与根 AGENTS.md 冲突（name: AGENTS.md），已忽略该规则"
            );
            continue;
        }
        if let Some(slot) = out.iter_mut().find(|r| r.name == rule.name) {
            tracing::info!(rule = %rule.name, layer = layer_label, "同名规则覆盖低层那份");
            *slot = rule;
            continue;
        }
        out.push(rule);
    }
}

/// 递归收集 `*.md` 规则文件（跳过隐藏文件/目录与深度超限的子树）。
fn walk_rule_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_RULE_DEPTH {
        report_depth_limit(dir, MAX_RULE_DEPTH, is_rule_file, "规则");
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

/// 收集子目录 `AGENTS.md`，每条变成一个**子树作用域**的 Glob 规则。
///
/// - 名字带子树，别于根文件：`AGENTS.md (sub/dir)`；根文件仍叫 `AGENTS.md`。
/// - `globs = [<子树>/**]`：只有本会话在该子树内读写过文件时才注入正文；未命中时
///   只列介绍行（模型知道它存在，按路径读）。
/// - 不解析 frontmatter、正文逐字保留：与根 `AGENTS.md` 同一契约。
/// - 遍历跳过隐藏目录与依赖 / 构建产物目录，深度上限 [`AGENTS_MAX_DEPTH`]。
fn collect_subdir_agents(root: &Path, out: &mut Vec<Rule>) {
    let mut files: Vec<PathBuf> = Vec::new();
    walk_agents_files(root, 0, &mut files);
    files.sort();
    for path in files {
        let Some(parent) = path.parent() else {
            continue;
        };
        let Ok(rel) = parent.strip_prefix(root) else {
            continue;
        };
        // 根目录那一份由 `collect` 单独处理（它是恒全量档，不是子树档）。
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel.is_empty() {
            continue;
        }
        let name = format!("{AGENTS_FILE} ({rel})");
        let Some(mut rule) = read_rule(&path, &name, true, RuleLayer::Project) else {
            continue;
        };
        if rule.body.trim().is_empty() {
            continue;
        }
        rule.description = first_line(&rule.body);
        // 子目录文件是**增量**：不进 Always 档，只在子树被碰过时展开。
        rule.always_apply = false;
        rule.globs = vec![format!("{rel}/**")];
        out.push(rule);
    }
}

/// 递归查找 `AGENTS.md`（不跟随目录链接、跳过隐藏项与 [`AGENTS_SKIP_DIRS`]）。
fn walk_agents_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > AGENTS_MAX_DEPTH {
        report_depth_limit(dir, AGENTS_MAX_DEPTH, is_agents_file, AGENTS_FILE);
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return; // 目录不存在 / 不可读 = 该子树没有项目指令，正常情况
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if AGENTS_SKIP_DIRS
                .iter()
                .any(|d| d.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            walk_agents_files(&e.path(), depth + 1, out);
        } else if ft.is_file() && name == AGENTS_FILE {
            out.push(e.path());
        }
    }
}

/// 名字是不是 `AGENTS.md`（`walk_agents_files` 与深度上限判据共用的同一把尺子）。
fn is_agents_file(name: &str) -> bool {
    name == AGENTS_FILE
}

/// 走到深度上限、准备放弃一个子树时该报什么。
///
/// 它就是 [`report_depth_limit`] 的**告警判据本身**（而不是藏在它里面的一个 `if`）：
/// 判据要能被用例直接审，否则「只在真的漏了文件时才 warn」这条承诺由谁来守？
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepthSignal {
    /// 该子树里**确有一份**本该被载入的文件：warn（用户需要知道的事实）。
    Warn,
    /// 只是走到这里就不再下探：debug（排查「我的规则为什么没生效」时才需要）。
    Debug,
}

/// 走到深度上限、准备放弃一个子树时该报什么级别。
///
/// # 为什么不能无条件 `warn!`
///
/// 这里原先在**每一个**到达上限的目录上打一条 WARN。一个正常仓库里这类目录成百上千
/// （`src/tools/…`、`frontend/features/…`），而它们绝大多数根本没有规则文件。
/// 实测代价（2026-12）：一份 8MB 的 `coder.log` 里 **48107 条 WARN 全是这一句**，
/// 同期真正的告警与错误一共只有 35 条（其中 4 条「工作区被删」、13 条 LLM 重试）
/// ——日志的可读性被这一句吃完，而它一次也没回答过「我的规则为什么没生效」。
///
/// 判据：只有**真的有一份文件因此没被载入**才值得 warn。检查只看一层
/// （一次 `read_dir` 列名字，不为诊断付出真正的递归代价）——更深处的规则不会触发 warn，
/// 但被跳过的目录仍逐条记在 `debug` 里，排查时把日志级别调低就能看到全貌。
fn report_depth_limit(dir: &Path, limit: usize, is_candidate: fn(&str) -> bool, kind: &str) {
    match depth_limit_signal(dir, is_candidate) {
        DepthSignal::Warn => tracing::warn!(
            path = %dir.display(),
            "{kind}超出遍历深度上限 {limit}，此处的文件不会被载入（上移它，或减少目录层级）"
        ),
        DepthSignal::Debug => tracing::debug!(
            path = %dir.display(),
            "{kind}遍历在深度上限 {limit} 处停止下探（该目录没有规则文件）"
        ),
    }
}

/// 深度上限处的告警级别（判据主体；纯文件系统事实，可单独审）。
fn depth_limit_signal(dir: &Path, is_candidate: fn(&str) -> bool) -> DepthSignal {
    if depth_limit_skipped_file(dir, is_candidate) {
        DepthSignal::Warn
    } else {
        DepthSignal::Debug
    }
}

/// 这个被跳过的子目录里是否**直接**有一份本该被载入的文件。
///
/// 跳过的口径与两个 walker 一致：隐藏项不算，条目必须是普通文件。
/// 目录读不出来返回 `false`（读不出来就等于没有——与 walker 自己的容错同口径）。
fn depth_limit_skipped_file(dir: &Path, is_candidate: fn(&str) -> bool) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        !name.starts_with('.')
            && is_candidate(&name)
            && e.file_type().map(|t| t.is_file()).unwrap_or(false)
    })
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
            if crate::platform::text::looks_binary(&bytes) {
                tracing::warn!("规则文件 {file_name} 疑似二进制，已跳过");
                return None;
            }
            // 与 identity.rs 同一解码口径：GBK/UTF-16 等非 UTF-8 规则文件（Windows 常见）
            // 必须正确转码，否则 from_utf8_lossy 会把字节替换成 U+FFFD 乱码注入提示词，
            // 模型拿到的是被静默损坏的指令。
            let text = crate::platform::encoding::decode_file_bytes(&bytes).text;

            let (name, description, globs, always_apply, raw_body) = if always_full {
                (file_name.to_string(), String::new(), Vec::new(), true, text)
            } else {
                let fm = crate::platform::frontmatter::split(&text);
                let name = crate::platform::frontmatter::value(fm.head, "name")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| crate::platform::frontmatter::file_stem(file_name));
                let body = fm.body.trim().to_string();
                let description = crate::platform::frontmatter::value(fm.head, "description")
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| crate::platform::text::truncate_chars(&s, MAX_RULE_DESC_CHARS))
                    .unwrap_or_else(|| first_line(&body));
                let globs = parse_globs(fm.head);
                let always_apply = crate::platform::frontmatter::value(fm.head, "alwaysApply")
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
/// **技能（`SKILL.md`）的 `globs` 走同一个函数**（见 [`crate::prompt::skills`] 的文件触发自动加载）：
/// 两个载体写同样的字段就得按同样的口径切分，各写一份的差异只会在某天表现为
/// 「规则的 `[a, b]` 能用、技能的不行」而没人知道为什么。
pub(crate) fn parse_globs(head: &str) -> Vec<String> {
    crate::platform::frontmatter::value(head, "globs")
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
    crate::platform::text::truncate_chars(line, MAX_RULE_DESC_CHARS)
}

/// 渲染 system 的**规则部分**：`AGENTS.md` 全文 → 全局规则 → 工作区规则。
///
/// `touched` 是本轮「上下文里的文件」（相对工作区、正斜杠），用于 `globs` 判定；
/// 传空切片等于「没有文件在上下文里」，`Glob` 档规则退化为只列介绍行。
///
/// 每层**只给未展开正文的规则列介绍行**（名称 + 档位 + 描述 + 路径 + globs），
/// 正文该附的直接附上；介绍行的唯一用途是「按路径 `read_file` 读全文」，
/// 正文已经在场时再列一遍是纯重复。
pub fn render_for_prompt(rules: &[Rule], touched: &[String]) -> String {
    let mut out = String::new();

    // 内置基础规则**不在这里**：它由 system 模板的 base 段独立下发
    // （`rules::builtin::BASE_SYSTEM_RULES`），先于角色与项目规则。

    // 1) AGENTS.md（工作区硬约束，恒全量）
    if let Some(agents) = rules.iter().find(|r| r.name == AGENTS_FILE) {
        let body = agents.body.trim();
        if !body.is_empty() {
            out.push_str(body);
            out.push_str("\n\n");
        }
    }

    // 2) 两层自定义规则：**各自成块**（块名即层名），顺序表达层级——全局是本机通用约定、
    //    工作区是本项目细则；越靠后越具体、同名时越优先。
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

/// 渲染**全部规则的正文**（只有「优化指令」用：点一次付一次，宁可多给）。
///
/// 与 [`render_for_prompt`] 的差别只有一处：**每一条规则的正文都展开**，不再按档位
/// （`description` / 未命中的 `globs`）退化成介绍行。块结构与块标题沿用同一套
/// （`AGENTS.md` 全文 → 全局 → 工作区），但引导语去掉——那行说的是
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

    // 内置基础规则不在这条链里：优化指令只优化用户草稿，不复制 system 的 base 段。

    // 1) AGENTS.md（工作区硬约束）：仍然单独成块、不套 `###`，与主对话的口径一致。
    if let Some(agents) = rules.iter().find(|r| r.name == AGENTS_FILE) {
        let body = agents.body.trim();
        if !body.is_empty() {
            out.push_str(body);
            out.push_str("\n\n");
        }
    }

    // 2) 两层规则：块标题与 [`render_for_prompt`] 逐字一致（同一层在两种口径下叫同一个名字）。
    for (title, layer) in [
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
pub fn render_memory(memory: &[crate::prompt::memory::MemoryItem]) -> String {
    crate::prompt::memory::render_for_prompt(memory)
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

/// 规则来源的展示路径：**模型照抄它就能 `read_file` 打开那个文件**。
///
/// - 工作区内的规则（含子目录 `AGENTS.md`）归一为正斜杠后从 `/.coder/` 起截取，形如
///   `.coder/rules/<名>.md`：相对 cwd 能解析，短且可照抄。
/// - 工作区外的（`<数据目录>/rules/` 的全局层）给**绝对路径**。
///
/// 为什么必须是绝对路径：`read_file` 按**会话 cwd** 解析，而 cwd 是工作区、不是数据目录。
/// 2026-12 实测缺陷：全局层规则曾渲染成 `rules/<名>.md`，模型照抄得到 `os error 3`
/// ——「未展开正文的按路径读全文」这句承诺在全局层上一直是空头支票，而提示词里
/// 没有任何迹象表明那里读不到（全局层常见的正是「无包不发」这类**必须先读**的规则）。
///
/// 正向护栏（不靠人记）：[`crate::prompt::rules::tests::规则介绍行给出的路径必须能真的读到文件`]
/// 把渲染结果里的路径逐条 `is_file()` 一遍。
fn rel_source(source: &str) -> String {
    let norm = display_path(source);
    if let Some(i) = norm.find("/.coder/") {
        return norm[i + 1..].to_string();
    }
    // 不在工作区的规则**不外推相对路径**：cwd 与它无关，相对形态必然解析到别处。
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
