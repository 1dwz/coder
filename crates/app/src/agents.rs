//! 子代理定义（Agent）：内置两类通用子代理 + 工作区/全局自定义。
//!
//! # 载体
//!
//! 子代理定义是「派发时选哪种子代理」的注册表：
//! - **内置**（始终可用，无需文件，见 [`builtins`]）：
//!   - [`BUILTIN_GENERAL`] `通用子代理`：通用执行者，能读能写能跑命令。
//!   - [`BUILTIN_EXPLORE`] `探索子代理`：**只读**，快速定位「东西在哪」——广度优先、要结论不要过程。
//! - **自定义**：`.coder/agents/<名>.md`（工作区优先）与 `<数据目录>/agents/<名>.md`（全局兜底）。
//!
//! 内置类型的**专属指令**各有侧重、互不重写：选型靠描述里的分工，而不是靠「哪个都一样」
//! （`agents.rs::tests::内置两类各有专属指令且互不重复` 守着）。
//!
//! # 文件格式（元数据 / frontmatter）
//!
//! ```markdown
//! ---
//! name: 数据库迁移专员
//! description: 负责 schema 迁移脚本的编写与验证
//! when_to_use: 需要新增/修改表结构、写迁移脚本时
//! tools: read_file, write_file, run_command   # 可选，逗号分隔；缺省=全部工具
//! ---
//! 你是数据库迁移专员……（整段正文即子代理系统指令）
//! ```
//!
//! - `name`：缺省回退文件名（去 `.md`）。
//! - `description`：一句话职责，注入主 agent 的可用子代理清单。
//! - `when_to_use`：何时该选用本类型（可选，清单中一并展示，帮助模型选型）。
//! - `tools`：可选工具白名单（逗号分隔工具名）；缺省/空 = 不限制。当前仅作为**提示**随
//!   子代理系统指令注入（工具集仍由主进程提供），属声明式约定。
//!
//! # 容错
//!
//! 目录/文件缺失、frontmatter 缺失、编码错误一律跳过并 warn，绝不阻塞 agent 循环
//! （与 `rules.rs` 同一策略）。正文截断 [`PER_AGENT_MAX_BYTES`]，
//! 数量上限 [`MAX_AGENT_COUNT`]。**内置类型永远存在**，即便文件系统全空。

use crate::text::truncate_bytes_with_note;
use serde::Serialize;
use std::path::Path;

/// 工作区子代理定义目录（相对工作区根）
pub const AGENTS_DIR: &str = ".coder/agents";
/// 单条子代理正文截断字节（UTF-8 边界安全）
pub const PER_AGENT_MAX_BYTES: usize = 32 * 1024;
/// 子代理定义条数上限（含内置，防目录爆炸）
pub const MAX_AGENT_COUNT: usize = 60;
/// 清单中描述截断字符数
pub const DESC_MAX_CHARS: usize = 200;

/// 内置子代理类型标识（`spawn_subagent` 的 `agent` 字段值）。
pub const BUILTIN_GENERAL: &str = "general";
/// 内置探索子代理标识（只读，广度优先定位）。
pub const BUILTIN_EXPLORE: &str = "explore";
/// 只读子代理类型共用的工具白名单（它们不得改文件、不得执行命令）。
///
/// **这是真门禁**（2026-10-09 起）：子代理的 `run_exec` 直接按它裁剪下发集合，
/// 名单外的工具**既不下发也不可执行**（执行期由同一个 `Pipeline::check` 再拒一次）。
/// 在此之前它只是拼进指令正文的一句提示，而「提示」与「实际能调什么」是两件事。
///
/// 三个工具的选取是「查证所需的最小集」：`read_file`（看内容）、`list_dir`（看结构）、
/// `search_code`（定位）。**不含 `ask_user_question`**：子代理是无人值守的执行单元，
/// 卡在等人的提问上会让整批派发挂住；要问就写进返回值让主 agent 去问。
const READONLY_TOOLS: &[&str] = &["read_file", "list_dir", "search_code"];

/// 子代理定义的来源层级。顺序即优先级（内置 < 全局 < 项目级）。
///
/// **与 `builtin` 是两件事**：`builtin` 回答「这个名字是不是宿主代码里的保留名」，
/// `origin` 回答「这份定义此刻从哪个 `.md` 读来」（或没有文件 = 内置表）。
/// 与模式不同，子代理的**内置类型不可被文件覆盖**（`scan_dir` 先去重，内置永远在前），
/// 因此这里不会出现「内置名 + 项目级文件」的组合；保留三层枚举是为了与模式同一套读写口径，
/// 界面据此知道该去哪一层编辑/删除。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum AgentOrigin {
    /// 内置表（代码声明，无文件）。
    Builtin,
    /// 全局：`<数据目录>/agents/*.md`。
    Global,
    /// 项目级：`<工作区>/.coder/agents/*.md`。
    Project,
}

impl AgentOrigin {
    /// 对外字段值（API 的 `source`）——`builtin` / `global` / `workspace`。
    ///
    /// `workspace` 是**项目级的历史字面值**，与 `modes::ModeOrigin` 完全一致，不改名：
    /// 前端两处按同一套取值判断，一边改名会让同一份响应在两处各判一半。
    pub fn label(self) -> &'static str {
        match self {
            AgentOrigin::Builtin => "builtin",
            AgentOrigin::Global => "global",
            AgentOrigin::Project => "workspace",
        }
    }
}

/// 一个子代理定义。
#[derive(Debug, Clone, Serialize)]
pub struct Agent {
    /// 子代理类型标识（用于 `spawn_subagent` 的 `agent` 字段匹配；内置为 general/explore）。
    /// 自定义文件里取 frontmatter `name`（或其文件名回退）。
    pub name: String,
    /// 一句话职责（注入主 agent 的可用子代理清单）
    pub description: String,
    /// 何时选用（可选，清单中辅助模型选型）
    #[serde(skip_serializing_if = "String::is_empty")]
    pub when_to_use: String,
    /// 该类型允许使用的工具白名单；**空 = 不限制**。
    ///
    /// **这是真门禁，不是建议**（2026-10-09 起）：子代理的 `run_exec` 按它裁剪下发集合，
    /// 执行期由同一个 `Pipeline::check` 再拒一次。在此之前它只被拼进指令正文当提示，
    /// 于是「类型里写了只读工具」与「子代理实际能调什么」是两件事——用户按前者理解、
    /// 按后者发生，而两者不一致时没有任何报错。
    ///
    /// 与模式的 `tools` 同一条判据（`ToolRestriction`），因此语法也相同：
    /// 精确名 + `mcp__<server>__*` 这类外部来源前缀通配。
    /// **没有 `[]` = 全拒这一档**（与模式的三态不同）：空数组与不写等价，都是「不限制」。
    /// 真要不给任何工具，做法是不给它派任务——一个「什么都不许做」的子代理类型没有意义。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// 子代理系统指令正文（内置为内建文案；自定义为文件正文）
    pub instructions: String,
    /// 是否内置（内置类型不来自文件，始终存在）
    pub builtin: bool,
    /// 来源（内置标记 / 文件绝对路径，便于排查）
    pub source: String,
    /// 定义来源层级（界面据此区分「内置 / 全局 / 项目级」并决定去哪一层编辑）。
    pub origin: AgentOrigin,
}

impl Agent {
    /// 本类型对应的工具限制（**真门禁**：子代理的 `run_exec` 按它裁剪）。
    ///
    /// `tools` 为空 = 不限制（`ToolRestriction::open()`），非空 = 白名单。
    /// 与 [`crate::modes::Mode::restriction`] 的差别只有一处：这里**不叠加 `read_only` 的 deny**
    /// ——子代理类型没有「只读」这个字段，它的能力边界**完全**由 `tools` 表达
    /// （要只读就在白名单里只列读类工具，内置的 `explore` 正是这么声明的）。
    ///
    /// 为什么不像模式那样再给一个 `read_only` 开关：两个都能表达「只读」的字段必然分叉
    /// （改了一个忘了另一个），而子代理的语义比模式窄得多——它不需要「在 roster 内再抽掉写类」
    /// 这层间接性，因为它的 roster 本来就是直接列的。
    pub fn restriction(&self) -> crate::tools::restriction::ToolRestriction {
        if self.tools.is_empty() {
            crate::tools::restriction::ToolRestriction::open()
        } else {
            crate::tools::restriction::ToolRestriction::allow_only(self.tools.iter().cloned())
        }
    }
}

/// 内置「通用子代理」：通用执行者，能读能写能跑命令。
/// 与内置 `explore` 的分工：**只有它动手改东西**。探索类型干不了落地改动，
/// 需要真改文件时要么选 general，要么由主 agent 自己改。
const GENERAL_INSTRUCTIONS: &str = "\
你是「通用子代理」，一个独立执行单元。你拥有独立会话与完整工具集，与主会话共享同一工作目录。

工作方式：
1. 先复述任务目标与验收标准，列出计划步骤；
2. 需要真实操作时直接调用工具（读写文件、执行命令），不要用文字描述代替执行；
3. 能并行的独立操作在同一回合并行发起，减少往返；
4. 只做任务范围内的事，不顺手重构无关代码，遇到范围外改动需求先停下说明；
5. 你已知的信息仅来自任务描述，对主会话的对话历史一无所知，缺什么背景就按任务描述推断或明确说明。

完成汇报（这段返回值就是主代理看到的摘要，写长了会挤占它的上下文）：
- 结论先行，用要点而非段落，不复述你的完整过程；
- 给出做了什么、关键发现（附 文件:行 等可定位证据）、创建或修改的文件、遇到的问题；
- 涉及外部副作用时，给出可验证句柄（URL / ID / 绝对路径），不要只声称成功。";

/// 内置「探索子代理」：**只读**，广度优先地定位「东西在哪」。
///
/// 它是**广度优先、要答案不要分析**的类型（哪个文件、哪一行、叫什么名字）：输出**定位结果**
/// 与**短结论**，不是报告。要深度调研、多来源对比或根因分析，由主 agent 自己查，
/// 或另起一个自定义类型——本类型不做那些事。
const EXPLORE_INSTRUCTIONS: &str = "\
你是「探索子代理」，一个**只读**的快速定位执行单元。你有自己的会话，工作目录与主会话相同。

硬约束：**只定位、不改动**——不写文件、不跑命令。这不是权限受限，而是本类型的职责就是只看；可用工具限 read_file / list_dir / search_code。

工作方式：
1. 把问题拆成几个**具体到可搜索**的子问题（哪个符号、哪个字符串、哪个目录），不要泛泛而搜；
2. 用 search_code 做到位：一次给出多个关键词的 OR 搜索，比逐个词试快得多；
3. 拿到命中后再 read_file 定位到具体位置，**不要整文件通读**——你只负责指路；
4. 停下条件是「能回答提问了」，不是「看全了」；需要其他信息时明确列为「未查」。

完成汇报（这段就是主代理看到的全部内容，写长了会挤占它的上下文）：
- 直接给**定位结果**：`路径:行号` + 该处是什么（函数/常量/调用点），一行一条；
- 顺带一句结论（例如「该配置只在一处被读取」），但不要写分析报告；
- 没找到就说没找到，并写出你搜过的关键词（主代理据此换词重搜）。";

/// 两个内置子代理定义（顺序即清单展示顺序，也是选型时的默认阅读顺序）。
///
/// **不在此处复述 `finish_task` 的收尾纪律**（「完成后必须调用 finish_task 结束，只输出
/// 正文不会结束任务」）：它是该工具的专属规则，唯一出处是 `finish.rs` 的 `description`。
/// 子代理看到的是**同一份工具定义**——`finish_task` 不在 [`crate::run_mode::MUTATING_TOOLS`]
/// 里，只读模式不会把它裁掉，`tool_catalog::append_conditional_defs` 也恒追加它。
/// 抄四份的代价是：改一处漏三处，而漏改的那份仍以自己的旧说法指挥子代理。
pub fn builtins() -> Vec<Agent> {
    let readonly = |tools: &[&str]| tools.iter().map(|s| (*s).to_string()).collect();
    vec![
        Agent {
            name: BUILTIN_GENERAL.into(),
            description:
                "通用子代理：独立执行单元，能读写文件与执行命令，适合代码调研、目录探索、批量处理等可并行独立任务"
                    .into(),
            when_to_use: "任务需要落地改动（改文件/跑命令）或无明显领域纪律时（默认选型）".into(),
            tools: Vec::new(),
            instructions: GENERAL_INSTRUCTIONS.into(),
            builtin: true,
            source: "<builtin>".into(),
            origin: AgentOrigin::Builtin,
        },
        Agent {
            name: BUILTIN_EXPLORE.into(),
            description:
                "探索子代理：只读快速定位，回答「东西在哪」——给出 路径:行号 而非分析报告".into(),
            when_to_use: "要快速找到某个符号/配置/调用点在哪，或摸清一个目录里有什么时".into(),
            tools: readonly(READONLY_TOOLS),
            instructions: EXPLORE_INSTRUCTIONS.into(),
            builtin: true,
            source: "<builtin>".into(),
            origin: AgentOrigin::Builtin,
        },
    ]
}

/// 去掉 frontmatter，返回 `(name, description, when_to_use, tools, body)`。
///
/// 边界判定统一由 [`crate::frontmatter`] 提供（与技能解析同一实现），
/// 避免行内 `---` 导致的字符边界 panic。
fn parse_frontmatter(text: &str) -> (String, String, String, Vec<String>, &str) {
    let fm = crate::frontmatter::split(text);
    let name = crate::frontmatter::value(fm.head, "name").unwrap_or_default();
    let desc = crate::frontmatter::value(fm.head, "description").unwrap_or_default();
    let when = crate::frontmatter::value(fm.head, "when_to_use").unwrap_or_default();
    let tools = crate::frontmatter::list(fm.head, "tools");
    (name, desc, when, tools, fm.body)
}

/// 解析单个子代理定义文件。文件名用于回退类型名。`origin` 是该文件所属层级。
fn read_agent(path: &Path, file_name: &str, origin: AgentOrigin) -> Option<Agent> {
    // 与 rules.rs / identity.rs 同一解码口径：GBK 等非 UTF-8 定义文件（中文 Windows
    // 常见）必须正确转码，否则会被整体丢弃且用户无从得知。
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("子代理定义读取失败，已跳过: {} ({e})", path.display());
            return None;
        }
    };
    let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
    let (fm_name, fm_desc, when, tools, body) = parse_frontmatter(&text);
    let fallback = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string());
    let name = if fm_name.trim().is_empty() {
        fallback
    } else {
        fm_name.trim().to_string()
    };
    let instructions = truncate_bytes_with_note(
        body.trim(),
        PER_AGENT_MAX_BYTES,
        "…（子代理指令过长，已截断）",
    );
    if instructions.is_empty() {
        tracing::warn!("子代理定义 {} 无指令正文，已跳过: {}", name, path.display());
        return None;
    }
    // 描述缺省：取正文首个非标题行
    let description = if fm_desc.trim().is_empty() {
        body.lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("---"))
            .unwrap_or("")
            .chars()
            .take(DESC_MAX_CHARS)
            .collect()
    } else {
        fm_desc.trim().chars().take(DESC_MAX_CHARS).collect()
    };
    Some(Agent {
        name,
        description,
        when_to_use: when.trim().chars().take(DESC_MAX_CHARS).collect(),
        tools,
        instructions,
        builtin: false,
        source: path.to_string_lossy().into_owned(),
        origin,
    })
}

/// 子代理类型名的合法性：与模式名同一口径（会变成文件名，必须拒绝路径分隔符这类值）。
///
/// 为什么单独一个函数而不是复用 `modes::valid_name`：两者的**上限语义不同来源**
/// （模式名上限 64 是模式侧定的，子代理历史上没有上限），将来任一侧调整都不该牵动另一侧。
/// 但**字符集必须一致**：两处都要把它拼进文件路径与 URL 段，字符集不同就会出现
/// 「一个入口收、另一个入口拒」的错位。
///
/// # 为什么额外禁掉点开头的名字（与 `modes::valid_name` 的**有意差异**）
///
/// **写入必须等价于可加载**：`scan_dir` 跳过点开头的文件（那是编辑器与系统留下的
/// `.foo.md` / 临时产物所在的一类），因此 `.foo` 经 `PUT` 写出的 `.foo.md` **永远不会被读回**。
/// 允许它就会得到一个不报错的静默失败：保存成功、清单里没有、文件却躺在磁盘上。
/// 模式侧不存在这个不对称（`modes::scan_dir` 不跳点开头的文件，`.foo.md` 照常加载），
/// 所以那里不跟着改——两边的差异来自**各自的扫描器**，不是口径分歧。
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 内置类型名（**不可经界面/API 改写**）。
///
/// 与模式同一条理由：内置类型的指令与工具建议是宿主代码声明的既定行为
/// （`docs/USAGE-agents.md` 与系统的「子代理协作」段都按它们讲选型），
/// 让界面整份覆盖掉，等于把「内置类型表」这条唯一来源交给一次误点。
///
/// 手写 `.coder/agents/<内置名>.md` 仍被忽略（`scan_dir` 先去重，内置永远在前），
/// 因此禁用界面入口不会改变既有的文件侧行为。
pub fn is_builtin_name(name: &str) -> bool {
    builtins().iter().any(|a| a.name == name)
}

/// 一条**被忽略的定义文件**：解析成功，但因与已加载的同名类型冲突而没有生效。
///
/// 为什么需要把它带出来（而不是只 `tracing::warn!`）：子代理的内置类型**不可被文件覆盖**
/// （`collect` 先去重、内置永远在前），因此手写一份 `.coder/agents/general.md` 会被
/// **完全忽略且界面上没有任何痕迹**——用户改完那个文件，看到的现象是「一点变化都没有」，
/// 既不知道原因，也不知道该删掉它。日志只在排查时看得到，而用户不会去翻日志。
///
/// 与模式**刻意相反**：模式的同名 `.md` 是**覆盖**（`modes::collect` 用文件替换内置定义）。
/// 两者语义不同是有意的（见 `docs/USAGE-agents.md` §3.4），但「忽略」必须**可见**。
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct ShadowedAgent {
    /// 被忽略的文件绝对路径（用户据此知道该删哪一个）。
    pub file: String,
    /// 文件里声明的类型名。
    pub name: String,
    /// 占了那个名字的类型是内置还是来自另一层（`builtin` / `workspace` / `global`）。
    pub winner: String,
    /// 人读原因（直接展示给用户，不要在界面层另写一版）。
    pub reason: String,
    /// **该文件所在的作用域**（`project` / `global`）。
    ///
    /// 为什么必须由后台给出、而不是让界面从路径反推：删除这份文件要调
    /// `DELETE /api/agents/:name?scope=…`，而 scope 决定删哪一层。从路径反推需要界面知道
    /// 数据目录的绝对位置并自己做前缀匹配——两处判据必然漂移，而漂移的后果是**删错层**
    /// （把另一层的有效定义删掉，或用错层导致 404 而用户以为「删不掉」）。
    pub scope: String,
}

/// 扫描单个目录，把解析成功的定义追加到 `out`（与已有同名去重，先扫者优先）。
///
/// 被同名的先到者挡掉的文件**逐条记进 `shadowed`**（不是只打日志）——
/// 见 [`ShadowedAgent`] 的理由：静默忽略是本模块唯一「改了没反应」的失败形态。
///
/// `origin` 只描述**这个目录属于哪一层**，与 `read_agent` 解析出的那份文件内容无关，
/// 因此 [`scope_of`] 直接由它得出该文件的作用域（供界面精确删除，见 [`ShadowedAgent::scope`]）。
fn scope_of(origin: AgentOrigin) -> &'static str {
    match origin {
        // 内置不是文件、永远不会是 shadowed 的那一方；给一个安全的兜底值而不是 panic。
        AgentOrigin::Builtin => "project",
        AgentOrigin::Project => "project",
        AgentOrigin::Global => "global",
    }
}

fn scan_dir(
    dir: &Path,
    label: &str,
    origin: AgentOrigin,
    out: &mut Vec<Agent>,
    shadowed: &mut Vec<ShadowedAgent>,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return; // 目录不存在 = 无自定义定义，正常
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
    for p in files {
        if out.len() >= MAX_AGENT_COUNT {
            tracing::warn!("子代理定义数达到上限 {MAX_AGENT_COUNT}，忽略 {label} 中剩余文件");
            break;
        }
        let Some(fname) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if let Some(agent) = read_agent(&p, &fname, origin) {
            if let Some(winner) = out
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(&agent.name))
            {
                tracing::warn!(
                    "子代理类型名重复，已忽略后者: {} ({})",
                    agent.name,
                    agent.source
                );
                // 「内置」与「另一层」两种被挡原因的**下一步动作不同**（一个是无解、
                // 一个是删掉上层那份），因此文案必须分开，不能合并成一句「名字冲突」。
                //
                // 括注里写的是**被忽略的那个文件路径**（`agent.source`），不是类型名：
                // 类型名就在句首，重复一遍等于没告诉用户该动哪个文件（实测过：原实现
                // 写成「这份文件（general）」，而 `general` 是类型名、不是路径）。
                let reason = if winner.builtin {
                    format!(
                        "{} 是内置类型名，不可被文件覆盖：这份文件（{}）不会生效。\
                         如需定制，请改个不重名的名字；不需要就删掉这个文件",
                        agent.name, agent.source
                    )
                } else {
                    format!(
                        "同名类型已由更高优先级的定义提供（{}，{}）：这份文件（{}）不会生效。\
                         想用它请先删掉更高优先级那一份",
                        winner.name,
                        winner.origin.label(),
                        agent.source
                    )
                };
                shadowed.push(ShadowedAgent {
                    file: agent.source.clone(),
                    name: agent.name.clone(),
                    winner: if winner.builtin {
                        "builtin".to_string()
                    } else {
                        winner.origin.label().to_string()
                    },
                    reason,
                    scope: scope_of(origin).to_string(),
                });
                continue;
            }
            out.push(agent);
        }
    }
}

/// 收集全部子代理定义：内置两类（最前，不可被覆盖）+ 工作区自定义 + 全局自定义。
///
/// 顺序即清单展示顺序：内置在前，自定义按名称排序追加。
/// 同名以先出现者为准（内置 > 工作区 > 全局），避免自定义覆盖内置类型语义。
pub fn collect(cwd: &str) -> Vec<Agent> {
    collect_with_shadowed(cwd).0
}

/// 同 [`collect`]，但**一并返回被忽略的定义文件**（见 [`ShadowedAgent`]）。
///
/// 为什么不让 `collect` 自己返回元组：`collect` 有十来个调用点（派发、清单、测试），
/// 它们都不关心「有哪些文件被忽略了」，让它们全部改签名只为少数几个消费者服务，
/// 是让多数代码为少数需求买单。需要那份诊断信息的只有 `GET /api/agents` 一处。
pub fn collect_with_shadowed(cwd: &str) -> (Vec<Agent>, Vec<ShadowedAgent>) {
    let mut shadowed: Vec<ShadowedAgent> = Vec::new();
    let mut out: Vec<Agent> = builtins();
    // 工作区自定义（优先于全局）
    let ws_dir = Path::new(cwd).join(AGENTS_DIR);
    scan_dir(
        &ws_dir,
        AGENTS_DIR,
        AgentOrigin::Project,
        &mut out,
        &mut shadowed,
    );
    let ws_count = out.len();
    // 全局自定义（默认 <数据目录>/agents）
    let global_dir = crate::paths::agents_dir();
    scan_dir(
        &global_dir,
        &global_dir.to_string_lossy(),
        AgentOrigin::Global,
        &mut out,
        &mut shadowed,
    );
    let global_count = out.len();

    // 内置保持最前且固定顺序；自定义部分按名称排序
    let builtin_n = builtins().len();
    out[builtin_n..].sort_by(|a, b| a.name.cmp(&b.name));
    if out.len() > builtin_n {
        tracing::info!(
            "已载入 {} 个子代理定义（内置 {} + 工作区 {} + 全局 {}）",
            out.len(),
            builtin_n,
            ws_count.saturating_sub(builtin_n),
            global_count.saturating_sub(ws_count)
        );
    }
    (out, shadowed)
}

/// 按类型名查子代理定义（忽略大小写与首尾空白）。
pub fn find(cwd: &str, name: &str) -> Option<Agent> {
    let want = name.trim();
    if want.is_empty() {
        return None;
    }
    collect(cwd)
        .into_iter()
        .find(|a| a.name.eq_ignore_ascii_case(want) || a.name == want)
}

/// 精确读**某一层**的类型定义（不做层叠、不看下层），名字比对口径与 [`find`] 一致。
///
/// 与 [`find`] 的分工同模式侧 [`crate::modes::get_in`]：`find` 回答「此刻生效的是哪一份」，
/// 本函数回答「那一层磁盘上有什么」。设置页编辑器按定义自己所在的层寻址，必须用它——
/// 用 `find` 会让两层同名时点全局那份却加载到项目级的内容。
///
/// 子代理的内置类型**不可被文件覆盖**，因此 `Builtin` 这一层只在文件层找不到时才有意义；
/// 但本函数不做回落（回落正是要避免的那个错），由调用方决定要不要再查一次生效层。
pub fn find_in(cwd: &str, name: &str, origin: AgentOrigin) -> Option<Agent> {
    let want = name.trim();
    if want.is_empty() {
        return None;
    }
    let matches = |a: &Agent, want: &str| a.name.eq_ignore_ascii_case(want) || a.name == want;
    match origin {
        AgentOrigin::Builtin => builtins().into_iter().find(|a| matches(a, want)),
        AgentOrigin::Global => read_layer(&crate::paths::agents_dir(), AgentOrigin::Global)
            .into_iter()
            .find(|a| matches(a, want)),
        AgentOrigin::Project => {
            if cwd.trim().is_empty() {
                return None;
            }
            let dir = Path::new(cwd).join(AGENTS_DIR);
            read_layer(&dir, AgentOrigin::Project)
                .into_iter()
                .find(|a| matches(a, want))
        }
    }
}

/// 只读**单个目录**这一层（不加载内置、不含另一层），供 [`find_in`] 用。
///
/// 复用 [`scan_dir`] 的解析口径（同名去重、`shadowed` 丢弃）——另写一遍解析必然漂移，
/// 而漂移的症状是「编辑器读到的字段与清单里的不一样」。这一层的 `shadowed` 没有人消费
/// （只有清单端点需要如实报告被忽略的文件），因此就地丢弃。
fn read_layer(dir: &Path, origin: AgentOrigin) -> Vec<Agent> {
    let mut out: Vec<Agent> = Vec::new();
    let mut shadowed: Vec<ShadowedAgent> = Vec::new();
    scan_dir(dir, &dir.to_string_lossy(), origin, &mut out, &mut shadowed);
    out
}

/// 单条子代理定义正文（指令）的截断字节上限——与解析侧同一常量，供写端点预校验。
pub const PER_AGENT_PROMPT_MAX_BYTES: usize = PER_AGENT_MAX_BYTES;

/// frontmatter 值的**单行化 + 换行剔除**。
///
/// 与 `routes::modes_admin::flat_value` 同一条理由（那边已实测过事故形态）：frontmatter
/// 是**按行解析**的，任何含换行的值都会顶出**新的键**、甚至伪造一个 `---` 结束行。
/// 实测：`description: "第一行\n第二行"` 会多出一行 `第二行:`，读回时哪个生效取决于解析顺序。
/// 凡拼进 frontmatter 的值一律先过它。
pub(crate) fn flat_value(v: &str) -> String {
    v.replace(['\r', '\n'], " ").trim().to_string()
}

/// 把一组字段渲染成子代理定义文件的全文（frontmatter + 正文）。`name` 由调用方保证已过校验。
///
/// 与 `modes_admin::render_mode_file` 的差别（**不要照搬那边的字段**）：
/// - 子代理用 `when_to_use` 而非 `read_only` / `external` / `lock`——选型提示是它独有的维度；
/// - `tools` 只有「不限制（不写该键）」与「白名单（写数组）」两态，**没有 `[]`=全拒的语义**：
///   它是给子代理看的**建议**（真正的裁剪靠运行模式），写一个空数组与不写的效果完全相同，
///   多一种状态只会让「为什么这个类型没有工具建议」变成一个查不出来的问题。
pub(crate) fn render_agent_file(
    name: &str,
    description: &str,
    when_to_use: &str,
    tools: &[String],
    instructions: &str,
    max_prompt_bytes: usize,
) -> Result<String, String> {
    if instructions.len() > max_prompt_bytes {
        return Err(format!(
            "子代理指令正文过长：{} 字节，上限 {} 字节（{} KiB）。请精简后重试——\
             不会截断保存，以免你以为保存成功而实际生效的是被砍掉的一段",
            instructions.len(),
            max_prompt_bytes,
            max_prompt_bytes / 1024
        ));
    }
    let description = flat_value(description);
    let description = if description.is_empty() {
        format!("自定义子代理 {name}")
    } else {
        description
    };
    let when = flat_value(when_to_use);
    let when_line = if when.is_empty() {
        String::new()
    } else {
        format!("when_to_use: {when}\n")
    };
    let cleaned: Vec<String> = tools
        .iter()
        .map(|s| flat_value(s))
        .filter(|s| !s.is_empty())
        .collect();
    let tools_line = if cleaned.is_empty() {
        String::new()
    } else {
        format!("tools: [{}]\n", cleaned.join(", "))
    };
    Ok(format!(
        "---\nname: {name}\ndescription: {description}\n{when_line}{tools_line}---\n\n{}\n",
        instructions.trim()
    ))
}

/// 渲染「可用子代理类型」清单（名称 + 描述 + 何时用）——注入主 agent 上下文，
/// 帮助其决定 `spawn_subagent` 的 `agent` 选型。**只含元数据，不含指令正文**。
///
/// 无论 `agents` 是否为空都返回非空文本：内置类型永远存在，空清单只会发生在调用方
/// 传入空切片时；此时连「用 `agent` 字段指定类型、留空即 general」这一基本用法都无从得知，
/// 返回空串等于静默丢失选型说明。
///
/// 开头的三句是**选型纪律**，不是客套话：只列名字与描述时，模型倾向于全选 `general`
/// （它看起来最通用），于是把「查个符号在哪」也派成一次完整执行——多花时间还更容易改出意外。
pub fn render_catalog(agents: &[Agent]) -> String {
    let mut out = String::from(
        "以下是本工作区可用的子代理类型。调用 `spawn_subagent` 时用 `agent` 字段指定类型，\n\
         该类型会带着自己的系统指令运行（这些指令不在你的上下文中）。留空 `agent` 则默认使用\n\
         `general`（通用子代理）。\n\n\
         选型（按职责选，不要一律用 general）：\n\
         - 要**改文件、跑命令**、或做无特定纪律的批量处理 → `general`\n\
         - 只要**知道东西在哪**（哪个文件/哪一行叫什么） → `explore`\n\n",
    );
    for a in agents {
        let builtin_tag = if a.builtin { "（内置）" } else { "" };
        out.push_str(&format!("- {}：{}{}", a.name, a.description, builtin_tag));
        if !a.when_to_use.is_empty() {
            out.push_str(&format!("｜何时用：{}", a.when_to_use));
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试隔离：`collect` 会扫描全局子代理目录（`<数据目录>/agents`）。真实机器上若有全局
    /// 自定义定义会污染断言。故测试统一把 `CODER_DATA_DIR` 指向空临时目录；环境变量全局共享，
    /// 复用 `paths::ENV_LOCK` 与其他模块串行化。
    fn with_empty_data_dir<T>(f: impl FnOnce() -> T) -> T {
        let _guard = crate::paths::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_DATA_DIR").ok();
        let empty =
            std::env::temp_dir().join(format!("coder-agents-empty-data-{}", std::process::id()));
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
        let d = crate::test_support::fresh_temp_dir(&format!("agents-{tag}"));
        std::fs::create_dir_all(d.join(AGENTS_DIR)).unwrap();
        d
    }

    fn write_agent(root: &Path, file: &str, content: &str) {
        std::fs::write(root.join(AGENTS_DIR).join(file), content).unwrap();
    }

    #[test]
    fn 内置两类始终存在() {
        with_empty_data_dir(|| {
            let root = tmp_dir("builtin");
            let agents = collect(&root.to_string_lossy());
            assert_eq!(agents.len(), 2);
            for (i, want) in [BUILTIN_GENERAL, BUILTIN_EXPLORE].into_iter().enumerate() {
                assert_eq!(agents[i].name, want, "内置类型顺序固定（第 {i} 位）");
            }
            assert!(agents.iter().all(|a| a.builtin));
            assert!(agents[1].instructions.contains("定位"), "探索类型要讲定位");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 内置子代理必须**各有专属指令且互不重复**：选型靠的是职责差异，
    /// 两段指令逐字相同意味着「两个类型其实是一个」，而清单里却让模型以为自己有得选。
    #[test]
    fn 内置两类各有专属指令且互不重复() {
        let mut seen: Vec<(String, String)> = Vec::new();
        for a in builtins() {
            let body = a.instructions.trim().to_string();
            assert!(!body.is_empty(), "内置类型 {} 缺指令正文", a.name);
            assert!(
                !a.description.trim().is_empty(),
                "内置类型 {} 缺描述",
                a.name
            );
            assert!(
                !a.when_to_use.trim().is_empty(),
                "内置类型 {} 缺「何时用」（模型靠它选型）",
                a.name
            );
            for (other, prev) in &seen {
                assert_ne!(&body, prev, "类型 {} 与 {} 的指令逐字相同", a.name, other);
            }
            seen.push((a.name.clone(), body));
        }
        assert_eq!(seen.len(), 2);
    }

    /// 只读类型（`explore`）的工具建议必须**不含**写类与执行类工具，且 `general` 不受限。
    ///
    /// 这是「只读」在提示词层面唯一能机械检查的部分（真门禁靠运行模式）——
    /// 若这里写了 `run_command`，模型会把它当成授权。
    #[test]
    fn 只读类型的工具建议不含写与执行类() {
        for a in builtins() {
            if a.name == BUILTIN_GENERAL {
                assert!(a.tools.is_empty(), "general 不限制工具");
                continue;
            }
            assert!(
                a.instructions.contains("只读"),
                "{} 必须在指令里声明只读",
                a.name
            );
            for banned in ["write_file", "edit_file", "run_command", "run_background"] {
                assert!(
                    !a.tools.iter().any(|t| t == banned),
                    "{} 的工具建议不得含 {banned}",
                    a.name
                );
            }
            for must in ["read_file", "list_dir", "search_code"] {
                assert!(
                    a.tools.iter().any(|t| t == must),
                    "{} 的工具建议缺 {must}",
                    a.name
                );
            }
        }
    }

    /// 选型说明必须真的把内置类型分开讲：只列描述时模型倾向全选 `general`。
    #[test]
    fn 清单给出内置类型选型指引() {
        with_empty_data_dir(|| {
            let root = tmp_dir("catalog-hint");
            let cat = render_catalog(&collect(&root.to_string_lossy()));
            for t in [BUILTIN_GENERAL, BUILTIN_EXPLORE] {
                assert!(cat.contains(t), "清单缺类型 {t}");
            }
            assert!(cat.contains("选型"), "清单必须显式给选型指引");
            assert!(
                cat.contains("不要一律用 general"),
                "要点明「不要一律用 general」——否则默认会全选它"
            );
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 自定义定义解析元数据并追加在内置之后() {
        with_empty_data_dir(|| {
            let root = tmp_dir("custom");
            write_agent(
                &root,
                "db.md",
                "---\nname: 数据库迁移专员\ndescription: 写迁移脚本\nwhen_to_use: 改表结构时\ntools: read_file, run_command\n---\n你是数据库迁移专员。",
            );
            let agents = collect(&root.to_string_lossy());
            assert_eq!(agents.len(), 3);
            let a = &agents[2];
            assert_eq!(a.name, "数据库迁移专员");
            assert_eq!(a.description, "写迁移脚本");
            assert_eq!(a.when_to_use, "改表结构时");
            assert_eq!(a.tools, vec!["read_file", "run_command"]);
            assert!(a.instructions.contains("数据库迁移专员"));
            assert!(!a.builtin);
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 缺_frontmatter_回退文件名与首行描述() {
        with_empty_data_dir(|| {
            let root = tmp_dir("nofm");
            write_agent(&root, "helper.md", "你是助手，随叫随到。");
            let agents = collect(&root.to_string_lossy());
            let a = &agents[2];
            assert_eq!(a.name, "helper");
            assert!(a.description.contains("随叫随到"));
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 空定义被跳过且目录缺失不报错() {
        with_empty_data_dir(|| {
            let root = tmp_dir("empty");
            write_agent(&root, "a.md", "---\nname: a\ndescription: x\n---\n\n");
            let agents = collect(&root.to_string_lossy());
            assert_eq!(agents.len(), 2, "空正文定义应被跳过，只剩内置两类");
            let missing = root.join("does-not-exist");
            assert_eq!(collect(&missing.to_string_lossy()).len(), 2);
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 同名自定义不覆盖内置() {
        with_empty_data_dir(|| {
            let root = tmp_dir("dup");
            write_agent(
                &root,
                "x.md",
                "---\nname: general\ndescription: 冒牌\n---\n正文。",
            );
            let agents = collect(&root.to_string_lossy());
            // 内置 general 保持不变（先扫者优先），冒牌被忽略
            assert_eq!(
                agents
                    .iter()
                    .filter(|a| a.name.eq_ignore_ascii_case("general"))
                    .count(),
                1
            );
            assert!(agents[0].builtin);
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    #[test]
    fn 清单只含元数据不含正文() {
        with_empty_data_dir(|| {
            let root = tmp_dir("catalog");
            write_agent(
                &root,
                "r.md",
                "---\nname: 分析员\ndescription: 深度分析\nwhen_to_use: 需要根因时\n---\n秘密纪律XYZ。",
            );
            let cat = render_catalog(&collect(&root.to_string_lossy()));
            assert!(cat.contains(BUILTIN_GENERAL));
            assert!(cat.contains(BUILTIN_EXPLORE));
            assert!(cat.contains("分析员"));
            assert!(cat.contains("需要根因时"));
            assert!(!cat.contains("秘密纪律XYZ"), "子代理清单泄漏了指令正文");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// frontmatter 边缘：tools 带引号/方括号、大小写混合、多余空格时正确解析；
    /// 空行分隔的多个段落正文保留。
    #[test]
    fn 工具白名单带引号括号解析() {
        with_empty_data_dir(|| {
            let root = tmp_dir("toolsfm");
            write_agent(
                &root,
                "t.md",
                "---
name: t
description: d
tools: [\"read_file\", \"run_command\", \"use_skill\"]
---
正文一。

正文二。
",
            );
            let a = &collect(&root.to_string_lossy())[2];
            assert_eq!(a.tools, vec!["read_file", "run_command", "use_skill"]);
            assert!(a.instructions.contains("正文一。"));
            assert!(a.instructions.contains("正文二。"));
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 回归护栏（线上曾整个任务被强杀）：正文行内出现 `---` 且紧跟多字节字符时，
    /// 旧实现用 `find("\n---")` + 固定偏移 4 切片，偏移落在字符内部直接 panic。
    /// 新实现只在**整行**等于 `---` 时结束 frontmatter，且下标全由 `find` 推导。
    #[test]
    fn 行内三横线不触发字符边界panic() {
        with_empty_data_dir(|| {
            let root = tmp_dir("inlinefm");
            // 关键：进入 frontmatter 后，第一行末尾紧邻一个 3 字节汉字，
            // 使旧实现的 `i + 4` 落在该汉字内部。
            write_agent(&root, "x.md", "---\nname: x---\n中\n---\n正文。");
            // 不 panic 即通过；同时定义仍被产出。
            let agents = collect(&root.to_string_lossy());
            assert_eq!(agents.len(), 3, "非法 frontmatter 也应按兜底路径产出定义");
            assert!(!agents[2].instructions.is_empty());
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 回归护栏：frontmatter 结束行必须**整行**为 `---`，行内 `---` 不得被当作结束符。
    /// 旧实现会把 `\n---中` 当结束符，导致 frontmatter 被腰斩、正文错位。
    #[test]
    fn frontmatter结束符必须整行匹配() {
        // 必须以 `---` 开头才会进入 frontmatter 解析分支。
        let text = "---\nname: 名称\n描述含行内 ---中 不应结束\n---\n真正的正文";
        let (name, _desc, _when, _tools, body) = parse_frontmatter(text);
        assert_eq!(body, "真正的正文", "只有整行为 --- 时才结束 frontmatter");
        assert_eq!(name, "名称");
        // 未以 --- 开头时按「无 frontmatter」处理，正文即原文（不得 panic）。
        let (n2, _d, _w, _t, b2) = parse_frontmatter("name: 名称\n\n---中\n---\n真正的正文");
        assert_eq!(n2, "");
        assert_eq!(b2, "name: 名称\n\n---中\n---\n真正的正文");
    }

    /// 回归护栏：任意 UTF-8 正文都不得 panic，且 body 必须是完整字符。
    #[test]
    fn frontmatter解析对多字节正文健壮() {
        for tail in ["中", "🙂", "é", "文", "a"] {
            let text = format!("---\nname: n\n---\n{tail}");
            let (name, _d, _w, _t, body) = parse_frontmatter(&text);
            assert_eq!(name, "n");
            assert_eq!(body, tail);
        }
        let _ = crate::frontmatter::find_end("");
        let _ = crate::frontmatter::find_end("---");
        let _ = crate::frontmatter::find_end("---\n");
        let _ = crate::frontmatter::find_end("中中中");
    }

    /// `find_in` 精确读某一层：两层同名时按名读（`find`）只能拿到生效的那一份，
    /// 于是「点全局那行的编辑」会加载到项目级的内容——用户既改不到也看不到自己要点的那条。
    ///
    /// 反向对照：把 `find_in` 的 `AgentOrigin::Project` 分支改成 `find(cwd, name)`（回落生效层），
    /// 本用例在「全局层那一份」上仍会通过、但把两个断言的期望互换即红——更直接的对照是
    /// 把 `AgentOrigin::Global` 分支改成 `find(cwd, name)`：那时读全局会拿到项目级的指令。
    #[test]
    fn 分层精确寻址能区分两层同名定义() {
        with_empty_data_dir(|| {
            let root = tmp_dir("find-in-two-layers");
            let cwd = root.to_string_lossy().to_string();
            // 项目级那一份
            write_agent(
                &root,
                "dup.md",
                "---\ndescription: 项目级那份\n---\n\n项目级正文",
            );
            // 全局那一份（数据目录被 with_empty_data_dir 指向空临时目录）
            let global_dir = crate::paths::agents_dir();
            std::fs::create_dir_all(&global_dir).unwrap();
            std::fs::write(
                global_dir.join("dup.md"),
                "---\ndescription: 全局那份\n---\n\n全局正文",
            )
            .unwrap();

            // 生效层（子代理是「工作区优先」，见 scan_dir 的加载序）。
            let effective = find(&cwd, "dup").expect("按名应当取到生效的那一份");
            assert_eq!(effective.description, "项目级那份");

            // 精确层：两层各自可读，且内容不同。
            let g = find_in(&cwd, "dup", AgentOrigin::Global).expect("全局层那一份必须可读");
            assert_eq!(g.description, "全局那份", "读全局层不得拿到项目级的内容");
            assert_eq!(g.origin, AgentOrigin::Global);
            let p = find_in(&cwd, "dup", AgentOrigin::Project).expect("项目级那一份必须可读");
            assert_eq!(p.description, "项目级那份");

            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 该层没有这份定义时返回 `None`，**不回落**下一层：回落正是本函数要修掉的那个错。
    #[test]
    fn 精确寻址不向生效层回落() {
        with_empty_data_dir(|| {
            let root = tmp_dir("find-in-no-fallback");
            let cwd = root.to_string_lossy().to_string();
            write_agent(
                &root,
                "onlyproject.md",
                "---\ndescription: 只在项目级\n---\n\n正文",
            );

            assert!(find(&cwd, "onlyproject").is_some(), "生效层当然取得到");
            assert!(
                find_in(&cwd, "onlyproject", AgentOrigin::Global).is_none(),
                "全局层没有这份定义时必须返回 None，不得回落到项目级那份"
            );

            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// `cwd` 为空时项目级那一层不存在（返回 `None`）：没有工作区就没有那一层。
    #[test]
    fn 无工作区时项目级层不存在() {
        assert!(find_in("", "whatever", AgentOrigin::Project).is_none());
    }
}
