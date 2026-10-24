//! 子代理定义（Agent）：内置两类通用子代理 + 工作区/全局自定义。
//!
//! # 载体
//!
//! 子代理定义是「派发时选哪种子代理」的注册表：
//! - **内置**（始终可用，无需文件，见 [`builtins`]）：
//!   - [`BUILTIN_GENERAL`] `通用子代理`：通用执行者，能读能写能跑命令。
//!   - [`BUILTIN_EXPLORE`] `探索子代理`：**只读**，快速定位「东西在哪」——广度优先、要结论不要过程。
//! - **自定义**：`.coder/agents/<名>.yaml`（工作区优先）与 `<数据目录>/agents/<名>.yaml`（全局兜底）。
//!
//! 内置类型的**专属指令**各有侧重、互不重写：选型靠描述里的分工，而不是靠「哪个都一样」
//! （`agents.rs::tests::内置两类各有专属指令且互不重复` 守着）。
//!
//! # 文件格式（YAML）
//!
//! 一个文件 = 一个类型，`<名>.yaml`：
//!
//! ```yaml
//! name: 数据库迁移专员
//! description: 负责 schema 迁移脚本的编写与验证
//! when_to_use: 需要新增/修改表结构、写迁移脚本时
//! tools: [read_file, write_file, run_command]   # 可选；缺省/空 = 全部工具
//! instructions: |
//!   你是数据库迁移专员……（整段正文即子代理系统指令）
//! ```
//!
//! - `name`：缺省回退文件名（去 `.yaml`）。
//! - `description`：一句话职责，注入主 agent 的可用子代理清单。
//! - `when_to_use`：何时该选用本类型（可选，清单中一并展示，帮助模型选型）。
//! - `tools`：可选工具白名单；缺省/空 = 不限制。**真门禁**：
//!   子代理 `run_exec` 按它裁剪下发集合，执行期同一个 `Pipeline::check` 再拒一次。
//! - `instructions`：**角色指令正文**（必填，空则整份定义被跳过）。
//!
//! # 为什么是 YAML 而不是「frontmatter + markdown 正文」
//!
//! 旧格式把元数据放 frontmatter、正文就是 markdown：于是「指令里含一行 `---`」
//! 就能提前结束头部，而**任何含换行的字段值**都会顶出新键（实测过：
//! `description: "第一行\n第二行"` 读回时哪个生效取决于解析顺序）。
//! 那些缺陷靠 `flat_value` 把值压成单行来绕，代价是用户写在描述里的换行被默默吞掉。
//! YAML 把这些都交给解析器：字符串里可以随便换行，字段边界不再依赖行首记号。
//! 只认 `.yaml`（**不读 `.md`**）：两种格式共存就永远有一条「我改的这份到底生不生效」的分叉。
//!
//! # 容错
//!
//! 目录/文件缺失、YAML 语法错、编码错误一律跳过并 warn，绝不阻塞 agent 循环
//! （与 `rules.rs` 同一策略）。正文不设作者侧长度上限（截断会让「写了什么」与
//! 「实际下发什么」静默分叉），数量上限 [`MAX_AGENT_COUNT`]。
//! **内置类型永远存在**，即便文件系统全空。

use serde::Serialize;
use std::path::Path;

/// 工作区子代理定义目录（相对工作区根）
pub const AGENTS_DIR: &str = ".coder/agents";
/// 子代理定义文件扩展名。**只认这一个**：`.md` 不再读取（见模块文档）。
pub const AGENT_EXT: &str = "yaml";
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
/// `origin` 回答「这份定义此刻从哪个 `.yaml` 读来」（或没有文件 = 内置表）。
/// 与模式不同，子代理的**内置类型不可被文件覆盖**（`scan_dir` 先去重，内置永远在前），
/// 因此这里不会出现「内置名 + 项目级文件」的组合；保留三层枚举是为了与模式同一套读写口径，
/// 界面据此知道该去哪一层编辑/删除。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum AgentOrigin {
    /// 内置表（代码声明，无文件）。
    Builtin,
    /// 全局：`<数据目录>/agents/*.yaml`。
    Global,
    /// 项目级：`<工作区>/.coder/agents/*.yaml`。
    Project,
}

impl AgentOrigin {
    /// 对外字段值（API 的 `source`）——`builtin` / `global` / `workspace`。
    ///
    /// `workspace` 是**项目级的历史字面值**，不改名：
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
    /// 自定义文件里取 YAML `name`（或其文件名回退）。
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
    /// 与旧的模式限制相比，差别只有一处：这里**不叠加 `read_only` 的 deny**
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

/// 内置「通用子代理」的**角色指令**（正文在 `prompt_builtin`，不再有 `.md` 载体）。
/// 它与内置 `explore` 的分工：**只有它动手改东西**。
pub const GENERAL_INSTRUCTIONS: &str = crate::prompt_builtin::GENERAL_INSTRUCTIONS;

/// 内置「探索子代理」的**角色指令**。
///
/// 它是**广度优先、要答案不要分析**的类型（哪个文件、哪一行、叫什么名字）：输出**定位结果**
/// 与**短结论**，不是报告；`tools` 白名单限 read_file / list_dir / search_code。
pub const EXPLORE_INSTRUCTIONS: &str = crate::prompt_builtin::EXPLORE_INSTRUCTIONS;

/// 两个内置子代理定义（顺序即清单展示顺序，也是选型时的默认阅读顺序）。
///
/// **不在此处复述 `finish_task` 的收尾纪律**（「完成后必须调用 finish_task 结束，只输出
/// 正文不会结束任务」）：它是该工具的专属规则，唯一出处是 `finish.rs` 的 `description`。
/// 子代理看到的是**同一份工具定义**——`finish_task` 不在 [`crate::tools::pipeline::MUTATING_TOOLS`]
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

/// 子代理定义文件的 YAML 形状（对外存储契约的唯一声明）。
///
/// 与 [`Agent`] 分开：后者带 `builtin` / `source` / `origin` 这些**运行期字段**，
/// 它们不进文件（手改一个 `builtin: true` 不会让它变成内置类型——那是代码里的名字表）。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentYaml {
    /// 类型名；缺省回退文件名。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// 一句话职责（进主 agent 的可用子代理清单）。
    #[serde(default)]
    pub description: String,
    /// 何时选用（可选，清单中辅助模型选型）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub when_to_use: String,
    /// 工具白名单；**空 = 不限制**。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// 角色指令正文（必填：空则整份定义被跳过）。
    #[serde(default)]
    pub instructions: String,
}

/// 把 YAML 文本解析成定义。语法错→返回 `Err`（调用方 warn 后跳过该文件）。
///
/// `deny_unknown_fields` 是**有意的**：字段名写错（`whenToUse` / `when-to-use`）时，
/// 宽容解析会让用户看着自己写的那行被默默忽略；报错则告诉他「这个键不存在」。
fn parse_agent_yaml(text: &str) -> Result<AgentYaml, String> {
    serde_yaml::from_str::<AgentYaml>(text).map_err(|e| e.to_string())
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
    let parsed = match parse_agent_yaml(&text) {
        Ok(p) => p,
        Err(e) => {
            // **必须 warn 到具体文件与解析错误**：YAML 键名写错时用户只看到「类型不见了」，
            // 而原因（多了一个不认识的键 / 缩进错了）全在解析器的那句话里。
            tracing::warn!("子代理定义 {file_name} 解析失败（YAML），已跳过: {e}");
            return None;
        }
    };
    let fallback = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string());
    let name = if parsed.name.trim().is_empty() {
        fallback
    } else {
        parsed.name.trim().to_string()
    };
    let instructions = parsed.instructions.trim().to_string();
    if instructions.is_empty() {
        tracing::warn!(
            "子代理定义 {} 无 instructions 正文，已跳过: {}",
            name,
            path.display()
        );
        return None;
    }
    // 描述缺省：取正文首个非标题行（作者没写职责时，第一句正文就是最接近职责的东西）
    let description = if parsed.description.trim().is_empty() {
        instructions
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("")
            .chars()
            .take(DESC_MAX_CHARS)
            .collect()
    } else {
        parsed
            .description
            .trim()
            .chars()
            .take(DESC_MAX_CHARS)
            .collect()
    };
    Some(Agent {
        name,
        description,
        when_to_use: parsed
            .when_to_use
            .trim()
            .chars()
            .take(DESC_MAX_CHARS)
            .collect(),
        tools: parsed.tools,
        instructions,
        builtin: false,
        source: path.to_string_lossy().into_owned(),
        origin,
    })
}

/// 子代理类型名的合法性：与模式名同一口径（会变成文件名，必须拒绝路径分隔符这类值）。
///
/// 为什么单独一个函数而不是复用其他定义名的校验：两者的**上限语义不同来源**
/// （模式名上限 64 是模式侧定的，子代理历史上没有上限），将来任一侧调整都不该牵动另一侧。
/// 但**字符集必须一致**：两处都要把它拼进文件路径与 URL 段，字符集不同就会出现
/// 「一个入口收、另一个入口拒」的错位。
///
/// # 为什么额外禁掉点开头的名字（与旧模式定义校验的**有意差异**）
///
/// **写入必须等价于可加载**：`scan_dir` 跳过点开头的文件（那是编辑器与系统留下的
/// `.foo.yaml` / 临时产物所在的一类），因此 `.foo` 经 `PUT` 写出的 `.foo.yaml` **永远不会被读回**。
/// 允许它就会得到一个不报错的静默失败：保存成功、清单里没有、文件却躺在磁盘上。
/// 模式侧不存在这个不对称（旧扫描器不跳点开头的文件，`.foo.md` 照常加载），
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
/// 手写 `.coder/agents/<内置名>.yaml` 仍被忽略（`scan_dir` 先去重，内置永远在前），
/// 因此禁用界面入口不会改变既有的文件侧行为。
pub fn is_builtin_name(name: &str) -> bool {
    builtins().iter().any(|a| a.name == name)
}

/// 一条**被忽略的定义文件**：解析成功，但因与已加载的同名类型冲突而没有生效。
///
/// 为什么需要把它带出来（而不是只 `tracing::warn!`）：子代理的内置类型**不可被文件覆盖**
/// （`collect` 先去重、内置永远在前），因此手写一份 `.coder/agents/general.yaml` 会被
/// **完全忽略且界面上没有任何痕迹**——用户改完那个文件，看到的现象是「一点变化都没有」，
/// 既不知道原因，也不知道该删掉它。日志只在排查时看得到，而用户不会去翻日志。
///
/// 与旧模式定义**刻意相反**：模式定义的同名 `.md` 是覆盖；子代理的内置类型不可被覆盖。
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
            // 跳过点开头（编辑器/系统临时产物）与非 `.yaml`：`.md` 不再读取（见模块文档）。
            !n.starts_with('.') && n.to_ascii_lowercase().ends_with(&format!(".{AGENT_EXT}"))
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
/// 与 [`find`] 的分工：`find` 回答「此刻生效的是哪一份」，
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

/// 短标识（类型名 / 工具名 / 一行提示）的**单行化**。
///
/// YAML 不再用它保证正确性（字段值可含换行），但清单行的短标识仍需归一：
/// 含换行会撑坏列表格式。
pub(crate) fn flat_value(v: &str) -> String {
    v.replace(['\r', '\n'], " ").trim().to_string()
}

/// 把一组字段渲染成子代理定义文件的全文（YAML）。`name` 由调用方保证已过校验。
///
/// 解析与渲染**共用 [`AgentYaml`] 这一个结构**：两处各拼一套键名必然漂移，
/// 而漂移的症状是「存下去那个字段读回来没了」。
///
/// `tools` 只有「不限制（不写该键）」与「白名单」两态，**没有 `[]`=全拒的语义**：
/// 空数组与不写等价（都是不限制）；真要不给任何工具，做法是不给它派任务——
/// 一个「什么都不许做」的子代理类型没有意义。
pub(crate) fn render_agent_file(
    name: &str,
    description: &str,
    when_to_use: &str,
    tools: &[String],
    instructions: &str,
) -> Result<String, String> {
    let description = flat_value(description);
    let description = if description.is_empty() {
        format!("自定义子代理 {name}")
    } else {
        description
    };
    let cleaned: Vec<String> = tools
        .iter()
        .map(|s| flat_value(s))
        .filter(|s| !s.is_empty())
        .collect();
    let doc = AgentYaml {
        name: name.to_string(),
        description,
        // when_to_use 也压成单行：它是清单里的一行提示，不是段落。
        when_to_use: flat_value(when_to_use),
        tools: cleaned,
        // 正文**原样保留**（包括换行与缩进）：那是作者的指令，任何规整都是静默改他的稿。
        instructions: instructions.trim().to_string(),
    };
    serde_yaml::to_string(&doc).map_err(|e| format!("无法序列化子代理定义: {e}"))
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

    /// 测试里手写 YAML 定义（与 `render_agent_file` 同一字段集）。
    fn yaml(name: &str, desc: &str, when: &str, tools: &str, body: &str) -> String {
        let mut s = format!("name: {name}\ndescription: {desc}\n");
        if !when.is_empty() {
            s.push_str(&format!("when_to_use: {when}\n"));
        }
        if !tools.is_empty() {
            s.push_str(&format!("tools: [{tools}]\n"));
        }
        if body.is_empty() {
            s
        } else {
            // 正文用块标量：YAML 里唯一能原样承载多行文本的写法（`|`）。
            let indented: String = body.lines().map(|l| format!("  {l}\n")).collect::<String>();
            format!("{s}instructions: |\n{indented}")
        }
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

    /// 指令正文不设长度上限：手写超长子代理定义读回时不得截断。
    #[test]
    fn 超长指令不被截断() {
        with_empty_data_dir(|| {
            let root = tmp_dir("long-prompt");
            let long = "长".repeat(20_000); // 60 KB UTF-8，超过旧 32 KiB 上限
            write_agent(
                &root,
                "long.yaml",
                &yaml("long", "超长", "", "", &format!("{long}\n")),
            );
            let a = find(&root.to_string_lossy(), "long").expect("超长定义应能解析");
            assert_eq!(
                a.instructions.chars().filter(|c| *c == '长').count(),
                20_000
            );
            assert!(!a.instructions.contains("已截断"), "不得再附截断提示");
        });
    }

    #[test]
    fn 自定义定义解析元数据并追加在内置之后() {
        with_empty_data_dir(|| {
            let root = tmp_dir("custom");
            write_agent(
                &root,
                "db.yaml",
                &yaml(
                    "数据库迁移专员",
                    "写迁移脚本",
                    "改表结构时",
                    "read_file, run_command",
                    "你是数据库迁移专员。",
                ),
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

    /// 字段缺省时的回退：`name` 取文件名、`description` 取正文首个非标题行。
    #[test]
    fn 缺字段回退文件名与首行描述() {
        with_empty_data_dir(|| {
            let root = tmp_dir("nofm");
            write_agent(
                &root,
                "helper.yaml",
                "instructions: |\n  你是助手，随叫随到。\n",
            );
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
            // 正文全空白：解析成功但无指令，必须跳过。
            write_agent(
                &root,
                "a.yaml",
                "name: a\ndescription: x\ninstructions: \"\"\n",
            );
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
            write_agent(&root, "x.yaml", &yaml("general", "冒牌", "", "", "正文。"));
            let (agents, shadowed) = collect_with_shadowed(&root.to_string_lossy());
            // 内置 general 保持不变（先扫者优先），冒牌被忽略
            assert_eq!(
                agents
                    .iter()
                    .filter(|a| a.name.eq_ignore_ascii_case("general"))
                    .count(),
                1
            );
            assert!(agents[0].builtin);
            assert_eq!(shadowed.len(), 1, "被忽略的文件必须可见，不能只打日志");
            assert_eq!(shadowed[0].winner, "builtin");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 工具白名单在 YAML 里是**真数组**（不再需要拆方括号/去引号那套），
    /// 且多段落正文原样保留。
    #[test]
    fn 工具白名单按数组解析且正文保留段落() {
        with_empty_data_dir(|| {
            let root = tmp_dir("toolsfm");
            write_agent(
                &root,
                "t.yaml",
                "name: t\ndescription: d\ntools:\n  - read_file\n  - run_command\n  - use_skill\ninstructions: |\n  正文一。\n\n  正文二。\n",
            );
            let a = &collect(&root.to_string_lossy())[2];
            assert_eq!(a.tools, vec!["read_file", "run_command", "use_skill"]);
            assert!(a.instructions.contains("正文一。"));
            assert!(a.instructions.contains("正文二。"));
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 回归护栏：正文里可以出现 `---`（旧 frontmatter 格式会把它当结束行、腰斩正文）。
    #[test]
    fn 正文含三横线不影响解析() {
        with_empty_data_dir(|| {
            let root = tmp_dir("inlinefm");
            write_agent(
                &root,
                "x.yaml",
                &yaml("x", "d", "", "", "第一行\n---\n第二行"),
            );
            let agents = collect(&root.to_string_lossy());
            assert_eq!(agents.len(), 3);
            assert!(
                agents[2].instructions.contains("第二行"),
                "正文里的 --- 不得截断定义"
            );
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// YAML 键名写错时必须**报错并跳过**（`deny_unknown_fields`），不得宽容地忽略那个键。
    ///
    /// 反向对照：把 `AgentYaml` 上的 `deny_unknown_fields` 去掉，本用例即变红
    /// （`whenToUse` 被默默丢弃，定义照样加载但「何时用」没了）。
    #[test]
    fn 未知键必须报错而不是静默忽略() {
        with_empty_data_dir(|| {
            let root = tmp_dir("unknownkey");
            write_agent(
                &root,
                "u.yaml",
                "name: u\ndescription: d\nwhenToUse: 错的键名\ninstructions: 正文。\n",
            );
            let agents = collect(&root.to_string_lossy());
            assert_eq!(agents.len(), 2, "键名写错的定义必须被跳过并 warn");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 只认 `.yaml`：旧 `.md` 不再被扫描（两种格式共存会造出「改的那份到底生不生效」的分叉）。
    ///
    /// 关键：`.md` 里放的是**合法 YAML**。否则本用例会假绿——旧 frontmatter 文本本身
    /// 就解析不过，于是「被跳过」与扩展名过滤无关（实测过：把扩展名判据改成恒真，
    /// 旧文本版本仍然通过）。
    ///
    /// 反向对照：把 `scan_dir` 的扩展名判据改成恒真，本用例即红（会多出 `old`）。
    #[test]
    fn 旧md定义不再被加载() {
        with_empty_data_dir(|| {
            let root = tmp_dir("legacymd");
            write_agent(&root, "old.md", &yaml("old", "旧格式", "", "", "正文。"));
            write_agent(&root, "new.yaml", &yaml("new", "新格式", "", "", "正文。"));
            let agents = collect(&root.to_string_lossy());
            assert_eq!(agents.len(), 3, "只应载入 .yaml 那一份");
            assert_eq!(agents[2].name, "new");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 渲染与解析共用 `AgentYaml`：写出去的文本必须能原样读回（含多行正文）。
    ///
    /// 这是「存下去那个字段读回来没了」的唯一机械护栏。反向对照：把 `render_agent_file`
    /// 里某个字段去掉（例如不写 `when_to_use`），本用例即红。
    #[test]
    fn 渲染出的yaml能被原样读回() {
        with_empty_data_dir(|| {
            let root = tmp_dir("roundtrip");
            let text = render_agent_file(
                "rt",
                "一句话职责",
                "需要这样时",
                &["read_file".to_string(), "search_code".to_string()],
                "第一段。\n\n第二段。\n含 --- 与 \"引号\"。",
            )
            .expect("渲染不得失败");
            assert!(text.contains("instructions:"), "必须写出正文键");
            write_agent(&root, "rt.yaml", &text);
            let a = find(&root.to_string_lossy(), "rt").expect("自己写的文件必须能读回");
            assert_eq!(a.description, "一句话职责");
            assert_eq!(a.when_to_use, "需要这样时");
            assert_eq!(a.tools, vec!["read_file", "search_code"]);
            assert!(a.instructions.contains("第二段。"));
            assert!(a.instructions.contains("---"));
            assert!(a.instructions.contains('"'));
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// 回归护栏：任意 UTF-8 正文都不得 panic，且正文必须是完整字符。
    #[test]
    fn yaml解析对多字节正文健壮() {
        for tail in ["中", "🙂", "é", "文", "a"] {
            let text = yaml("n", "d", "", "", tail);
            let p = parse_agent_yaml(&text).expect("合法 YAML 必须解析成功");
            assert_eq!(p.name, "n");
            assert_eq!(p.instructions.trim(), tail);
        }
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
                "dup.yaml",
                &yaml("dup", "项目级那份", "", "", "项目级正文"),
            );
            // 全局那一份（数据目录被 with_empty_data_dir 指向空临时目录）
            let global_dir = crate::paths::agents_dir();
            std::fs::create_dir_all(&global_dir).unwrap();
            std::fs::write(
                global_dir.join("dup.yaml"),
                yaml("dup", "全局那份", "", "", "全局正文"),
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
                "onlyproject.yaml",
                &yaml("onlyproject", "只在项目级", "", "", "正文"),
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
