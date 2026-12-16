//! 角色：一角色一份 Markdown，替换 system 模板里的 `role` 变量。
//!
//! # 它是什么，不是什么
//!
//! 角色只回答「以什么身份答」：正文整份替换 `<role>`，规则 / 记忆 / 能力清单 / 环境照常注入
//! （见 [`crate::prompt::identity`]）。它**不**带完整工具白名单，也不派生协作模式或成员会话；
//! 可选的 `groups` 只裁工作区能力与提问。旧的成员子会话编排已删除，角色是那次删除里被
//! 误伤、随后恢复的独立功能；队友分发（`request_teammate`）走独立会话，也不在此处。
//!
//! # 载体
//!
//! - **内置角色池**（随二进制发布，见 [`BUILTINS`]）：`coder`（默认）、`code`、`ask`、
//!   `orchestrator`、`architect`、`debug`、`full-auto`、`python`、`ahk`、
//!   `system-prompt-for-engineers`、`reviewer`、`researcher`。前十个是**入口角色**
//!   （能在新建会话 / 默认角色里选），最后两个只能靠 `request_teammate(role=…)` 进入——
//!   审查与研究是「被调用的一次性职责」，出现在会话下拉里只会让用户误选一个读不了代码
//!   的身份去写代码。`orchestrator` 与 `ask` 能选**不能派**（见下表三条判据）：前者被派
//!   下来没有队友工具可用，后者没有提问通道。保留别名 `prompt-engineer` 不能作为用户角色
//!   id；手写文件用这个 id 会被跳过并告警。
//! - 用户角色：`<数据目录>/Agents/*.md`，一个文件一个角色，文件名（去扩展名）就是 id。
//!   同一个目录下的 `*.yaml` / `*.yml` 采用 **Zoo-Code `customModes` 导出格式**，一个文件
//!   可含多个模式（`slug` 即 id）。放进去即可，下一次读取生效；没有热重载，也不需要重启。
//!   用户角色都是入口角色。
//!
//! `coder` 的正文就是 [`crate::prompt::builtin::DEFAULT_ROLE`]（`Default.md` + Coder 开篇）；
//! 其余九个住 `prompt/builtin/roles/<id>.md`，格式与用户角色文件**完全一致**——
//! 用户想改就把那份复制到 `<数据目录>/Agents/` 下改（同名会被内置压掉，所以改个 id）。
//!
//! # 三条判据必须分开
//!
//! | 用途 | 函数 | 判据来源 |
//! | --- | --- | --- |
//! | 设置页 / 新建会话选默认角色 | [`selectable_id`] | `entry`（内置 `Builtin::entry`，用户角色恒 true） |
//! | 能不能被 `request_teammate(role=…)` 派成队友 | [`dispatchable`] | 角色文件 frontmatter 的 `dispatchable` |
//! | 「这个 id 存在吗」 | [`exists`] | 清单元数据 |
//!
//! **入口可选与可派发互不蕴含**，两个方向都有现成的反例：内置 `orchestrator` 是入口
//! （能在新建会话里选）却**不可派发**（队友会话不下发队友工具，派它只能拿到一份没人执行的计划）；
//! 专业角色（`architect` / `reviewer` / `researcher`）相反，能派不能选。所以三条判据各自读
//! 自己的来源，谁也不能拿另一条近似。
//!
//! 混成一套的后果两边都错：要么专业角色出现在新建会话下拉里（用户会选），
//! 要么派发时被拒（清单成空承诺），要么把 `orchestrator` 列进派发清单叫模型白跑一轮。
//!
//! # 文件契约
//!
//! ```text
//! ---
//! name: Example
//! description: 一句话说明它适合什么任务
//! ---
//! 角色正文（整份替换 role）
//! ```
//!
//! `name` / `description` / `dispatchable` / `groups` 都可省：前两个缺省分别取文件名与
//! 正文首个非空行，`dispatchable` 缺省 `true`，`groups` 缺省「不限制」（兼容旧角色）；
//! 显式写 `groups:` / `groups: []` 则是「没有工作区能力」——Zoo-Code 的编排者就是这种模式。
//! `allowed_mcp_servers` 缺省 = 全部 MCP server；显式空列表 = 一个都不允许。
//! `groups` 是 Zoo-Code 的能力组语义：`read` / `edit` / `command` / `mcp`，外加本仓的
//! `ask`（是否允许 `ask_user_question`）。它只裁剪**工作区能力与提问**；
//! `finish_task` / `todo_write` / 目标 / 队友这些宿主内在工具永不裁剪（否则一个只读角色
//! 连任务都结不了）。
//! 正文为空、疑似二进制、读失败的文件**逐份跳过并告警**，绝不阻塞其它角色或任务执行。
//!
//! # 生效与锁定
//!
//! - 绑定按会话记在 settings（`session_presets` 键）：并行的两个会话可以各用各的角色。
//! - 没有打开会话时选择的是「新会话的默认值」（`agent_role` 键），不影响已有会话。
//! - 会话发出第一条消息后锁定：system 是请求的第一个 token，历史是在另一个身份下生成的。
//!
//! # 优先级
//!
//! **身份只有这一条来源链**：会话绑定 / 全局默认角色 > 内置默认。工作区身份文件
//! （`.coder/system.md` / `.pi/system.md`）已删除，不再参与这条链。
//!
//! # 不变量
//!
//! - 逐字节稳定：清单按 id 排序，正文读取不做任何改写（KV cache 前缀）。
//! - 编码安全：复用 `crate::platform::encoding::decode_file_bytes`。
//! - 不截断：作者写多少就下发多少。

use std::path::{Path, PathBuf};

use crate::platform::db::Db;

/// 内置默认角色的 id（也是「没有绑定」时实际生效的那个）。
///
/// **id 与显示名是两个东西**：id 是 setting 里存的值、是接口路径参数，也是
/// 「与内置同名的角色文件要被忽略」的判据（[`crate::prompt::roles::list`]）。
/// 2026-12 操作者要求把默认角色整体绑定为 Coder，id 由 `worker` 改为 `coder`。
/// `code` 是独立内置模式，不是别名；唯一保留的别名是 `prompt-engineer` →
/// `system-prompt-for-engineers`（见 [`ALIASES`]）。
pub const DEFAULT_ID: &str = "coder";

/// 内置默认角色的**显示名**。
///
/// 唯一来源：`/api/agents` 的清单与正文两处都用它，不要再写字面量（曾经两处各写一份
/// `"Worker"`，改名时漏一处就会出现「清单叫 Default、点开叫 Worker」）。
/// 与 `DEFAULT_ID` 分开是有意的——见 [`DEFAULT_ID`] 的注释。
///
/// 2026-12 操作者要求默认启动角色整体绑定为 Coder：id 与显示名都是 `Coder`。
pub const DEFAULT_NAME: &str = "Coder";

/// 全局默认角色存放在 settings 里的键（值就是角色 id 本身）。
pub const DEFAULT_KEY: &str = "agent_role";

/// 会话级绑定存放在 settings 里的键（值是 JSON 对象 `{ session_id: agent_id }`）。
pub const BINDINGS_KEY: &str = "session_presets";

/// 一个内置角色。
///
/// 带 `src` 的从 `prompt/builtin/roles/<id>.md` 读（`include_str!`，frontmatter 里写 `name` /
/// `description`）；`src` 为空的那个是 `coder`，正文取 [`crate::prompt::builtin::DEFAULT_ROLE`]——
/// **不另存一份**，否则同一段身份正文会有两个作者。
struct Builtin {
    id: &'static str,
    /// `include_str!` 的整份正文（含 frontmatter）。空串 = 复用内置 Default 身份。
    src: &'static str,
    /// 能否在「新建会话 / 默认角色」里被选中。
    entry: bool,
}

/// Zoo-Code 模式的能力组：只裁剪工作区能力（读写 / 命令 / 外部工具）。
///
/// **不是**工具白名单：`finish_task` / `todo_write` / 目标 / 队友等宿主内在工具
/// 永远下发。角色说「我只读」时，它仍然要能结单、能更新待办，否则任务只能超时。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ToolGroup {
    Read,
    Edit,
    Command,
    Mcp,
    /// Zoo-Code 的 `modes` 组（`new_task` / `switch_mode`）。本仓的队友工具永远下发，
    /// 因此它不参与工具过滤；保留该值只为让真实模式文件能无损导入 / 导出。
    Modes,
    /// 是否允许 `ask_user_question`。Zoo-Code 没有这一组；它对应「绝对自包含、禁止提问」
    /// 那类模式契约——不给这一组，模型只能做工程假设并把假设写进交付，而不是停下来问。
    Ask,
}

impl ToolGroup {
    pub const ALL: &'static [ToolGroup] = &[
        ToolGroup::Read,
        ToolGroup::Edit,
        ToolGroup::Command,
        ToolGroup::Mcp,
        ToolGroup::Ask,
    ];

    /// Zoo-Code 的 `groups` 取值（大小写不敏感）。未知值返回 `None`，由调用方忽略。
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Some(ToolGroup::Read),
            "edit" => Some(ToolGroup::Edit),
            "command" => Some(ToolGroup::Command),
            "mcp" => Some(ToolGroup::Mcp),
            "modes" => Some(ToolGroup::Modes),
            "ask" | "interaction" => Some(ToolGroup::Ask),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ToolGroup::Read => "read",
            ToolGroup::Edit => "edit",
            ToolGroup::Command => "command",
            ToolGroup::Mcp => "mcp",
            ToolGroup::Modes => "modes",
            ToolGroup::Ask => "ask",
        }
    }
}

/// Zoo-Code 的受限能力组：`- - edit` + `fileRegex` 只允许编辑匹配的文件。
///
/// 只挂在 `edit` 上；`read` / `command` / `mcp` 没有路径级限制。没有这条时，真实
/// Zoo-Code 模式里的 `- - edit` 会被解析器当成未知项静默丢掉，模型会突然失去
/// `edit` 能力——看起来像「导入成功但角色不能写文件」，比报错更难查。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRestriction {
    /// 受限的能力组（当前只有 `Edit`）。
    pub group: ToolGroup,
    /// Zoo-Code 的 `fileRegex`（Rust `regex` 语法；常见 JS 写法可直接用）。
    pub regex: String,
    /// 人读说明（Zoo-Code `description`），用于拒绝文案与设置页提示。
    pub description: String,
}

/// Zoo-Code slug 兼容别名。只做**解析层**别名：清单仍只出现规范 id，避免同一角色
/// 在设置页出现两次。
///
/// `code` 不是别名：它是随版本发布的内置模式（与默认 `coder` 并列，正文来自用户
/// 的 Zoo-Code `code.yaml`）。把 `code` 映射到 `coder` 会让用户整套角色里的
/// `code.yaml` 既不能导入、也无法按 Zoo-Code 的 id 选中。
const ALIASES: &[(&str, &str)] = &[("prompt-engineer", "system-prompt-for-engineers")];

/// 把外部 slug 解析成规范 id；未知 id 原样返回（由 [`find`] 决定是否存在）。
fn canonical_id(id: &str) -> String {
    let id = id.trim();
    ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(id))
        .map(|(_, target)| (*target).to_string())
        .unwrap_or_else(|| id.to_string())
}

/// 别名是**保留 slug**：用户不能把它当自己的角色 id。清单与导入共用这条判据。
///
/// 不跳过时会出现「清单里有一行 `prompt-engineer`，点选却落到规范 id」：`find` 走别名
/// 规范化，而 `list` 不做，两处对同一个 id 给出不同答案。
fn is_reserved_alias(id: &str) -> bool {
    ALIASES
        .iter()
        .any(|(alias, _)| alias.eq_ignore_ascii_case(id))
}

/// 内置角色池。
///
/// **id 是契约**：它存在 settings 的 `session_presets` 里、是接口路径参数、也是
/// 「用户文件与内置同名则跳过」的判据。改名等于让已存的绑定全部失效，所以新增只能追加。
///
/// 顺序即清单顺序的基准（`list()` 最终按 id 排序，这里只决定自检与文档的可读顺序）。
const BUILTINS: &[Builtin] = &[
    Builtin {
        id: DEFAULT_ID,
        src: "",
        entry: true,
    },
    Builtin {
        id: "code",
        src: include_str!("builtin/roles/code.md"),
        entry: true,
    },
    Builtin {
        id: "ask",
        src: include_str!("builtin/roles/ask.md"),
        entry: true,
    },
    Builtin {
        id: "orchestrator",
        src: include_str!("builtin/roles/orchestrator.md"),
        entry: true,
    },
    Builtin {
        id: "architect",
        src: include_str!("builtin/roles/architect.md"),
        entry: true,
    },
    Builtin {
        id: "debug",
        src: include_str!("builtin/roles/debug.md"),
        entry: true,
    },
    Builtin {
        id: "full-auto",
        src: include_str!("builtin/roles/full-auto.md"),
        entry: true,
    },
    Builtin {
        id: "python",
        src: include_str!("builtin/roles/python.md"),
        entry: true,
    },
    Builtin {
        id: "ahk",
        src: include_str!("builtin/roles/ahk.md"),
        entry: true,
    },
    Builtin {
        id: "system-prompt-for-engineers",
        src: include_str!("builtin/roles/system-prompt-for-engineers.md"),
        entry: true,
    },
    Builtin {
        id: "reviewer",
        src: include_str!("builtin/roles/reviewer.md"),
        entry: false,
    },
    Builtin {
        id: "researcher",
        src: include_str!("builtin/roles/researcher.md"),
        entry: false,
    },
];

/// `coder` 的 `description`（其余内置角色从各自 frontmatter 里读）。
///
/// 它是「可派发的角色」清单里那一行的人读说明，也是 `/api/agents` 的字段。
/// 写一句「什么时候派它」，不是复述名字。
const DEFAULT_DESC: &str =
    "Coder / 通用执行者：面向工程落地，按最小修改原则实现并自己跑验证，把一件自包含的事做完";

/// `coder` 的完整「何时使用」正文（没有自己的 frontmatter，所以住这里）。
const DEFAULT_WHEN: &str =
    "任何需要直接改代码、跑命令、验证结果的自包含工程任务；单文件或单命令的小活自己收掉，\
     跨写域、需独立复核或方案取舍时先派队友再并行推进。";

/// 外部角色目录里的示例文件：目录为空时写一份，让用户知道格式。
pub const EXAMPLE_FILE: &str = "example.md";

pub const EXAMPLE: &str = r#"---
name: Example
description: 示例角色；复制本文件改名，正文写这个角色该怎么想、怎么说话。
---
# Example

你以 Example 的身份工作：

- 先读上下文再动手；缺信息时写明假设并继续。
- 只做任务要求的事，不扩大范围。
- 完成时给出做了什么、改了哪些文件、如何验证、还有什么没验证。
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub description: String,
    /// 完整「何时使用」正文（Zoo-Code `whenToUse` / frontmatter `when_to_use`）。
    ///
    /// 与 `description` 分开：`description` 是一行选型提示（进能力清单），这一份是
    /// 人读/模型读的完整路由说明（进 `/api/agents` 与角色预览，不进每轮 system）。
    pub when_to_use: String,
    /// 正文（已 trim）。整份替换 `role`。
    pub body: String,
    /// `groups` 键是否被显式写出。
    ///
    /// 这是 Zoo-Code 与旧角色的分界线：**没写** = 不限制（旧 `.md` 兼容），
    /// **写了但为空** = 没有任何工作区能力（Zoo-Code `groups: []` 的真实语义，
    /// orchestrator 就是这种模式）。只靠 `groups.is_empty()` 会把后者误读成
    /// 「不限制」，等于给一个本该只能派活的模式放开全部工具。
    pub groups_declared: bool,
    /// 能力组；`groups_declared == false` 时为空表示不限制，否则空表示禁止全部工作区工具。
    pub groups: Vec<ToolGroup>,
    /// 路径级限制（Zoo-Code `fileRegex`）；只影响 `write_file` / `edit_file`。
    pub file_restrictions: Vec<FileRestriction>,
    /// Zoo-Code `allowedMcpServers`：`None` = 全部 MCP server；`Some([])` = 一个都不允许。
    pub allowed_mcp_servers: Option<Vec<String>>,
    /// 随二进制发布（不在 `<数据目录>/Agents/` 里）。
    pub builtin: bool,
    /// 能否在「新建会话 / 默认角色」里被选中；非入口角色只能靠派发指定。
    pub entry: bool,
    /// 能否被 `request_teammate(role=…)` 派成队友（frontmatter `dispatchable`，缺省 true）。
    ///
    /// 与 `entry` **互不蕴含**：`orchestrator` 能选不能派，reviewer / researcher 能派不能选。
    pub dispatchable: bool,
    pub source: Option<PathBuf>,
}

/// frontmatter `dispatchable` 键的**唯一解析实现**（[`role_at`] 与 [`builtin_roles`] 共用）。
///
/// 只有**显式** `false` 表示「不能作为队友派发」；缺键、写错值（`no` / 空串 / `0`）一律按
/// 可派发处理。两条失败侧的代价不对称：多列一行只是清单多一行，而把一个真能派的角色
/// 静默藏起来，模型就再也不会派它——没有人会发现少了一个选项。
fn dispatchable_of(head: &str) -> bool {
    // YAML 的**行内注释不是值的一部分**（`dispatchable: false # 靠多轮提问…`）。
    // `frontmatter::value` 的单行分支只做 trim + 去成对引号，不剥 `#`，所以不在这里截断的话，
    // 一句注释就让 `false` 变成「不是 false」——保护静默失效，而界面上看不出来（2026-12 评审发现）。
    let raw = crate::platform::frontmatter::value(head, "dispatchable").unwrap_or_default();
    let value = raw.split('#').next().unwrap_or("").trim();
    !value.eq_ignore_ascii_case("false")
}

/// frontmatter `groups` 键的唯一解析实现：`read, edit, command, mcp` 或 `[read, edit]`。
///
/// 空值 = **不限制**（不是「什么都不允许」）。旧角色没有这个键，把它们一夜变成只读是
/// 一次静默的能力回收；「没写」与「写了四个组」必须同义，才能向后兼容。
fn groups_of(head: &str) -> (Vec<ToolGroup>, bool) {
    // 键存在但值为空（`groups:` / `groups: []`）= 显式声明「没有工作区能力」。
    // 键完全不存在 = 旧角色兼容，不限制。
    let Some(raw) = crate::platform::frontmatter::value(head, "groups") else {
        return (Vec::new(), false);
    };
    let value = raw.split('#').next().unwrap_or("").trim();
    let value = value
        .strip_prefix('[')
        .unwrap_or(value)
        .strip_suffix(']')
        .unwrap_or(value);
    let mut groups = Vec::new();
    for token in values(value) {
        // Zoo-Code 已废弃 `browser`，解析层静默剔除（与官方 schema 的 preprocess 一致）。
        if token.eq_ignore_ascii_case("browser") {
            continue;
        }
        match ToolGroup::parse(token) {
            Some(group) => push_group_unique(&mut groups, group),
            None => tracing::warn!(role_key = %token, "角色 groups 含未知能力组，已忽略"),
        }
    }
    (groups, true)
}

/// Zoo-Code `allowedMcpServers` 的 frontmatter 写法（`.md` 角色也支持）：
/// `allowed_mcp_servers: github, fs` / `[github, fs]`。键不存在 = 不限制。
fn allowed_mcp_servers_of(head: &str) -> Option<Vec<String>> {
    let raw = crate::platform::frontmatter::value(head, "allowed_mcp_servers")
        .or_else(|| crate::platform::frontmatter::value(head, "allowedMcpServers"))?;
    let value = raw.split('#').next().unwrap_or("").trim();
    let value = value
        .strip_prefix('[')
        .unwrap_or(value)
        .strip_suffix(']')
        .unwrap_or(value);
    Some(
        values(value)
            .into_iter()
            .map(|s| s.trim_matches('"').trim_matches('\'').to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

fn push_group_unique(groups: &mut Vec<ToolGroup>, group: ToolGroup) {
    if !groups.contains(&group) {
        groups.push(group);
    }
}

/// frontmatter 的 `when_to_use` / Zoo-Code 风格 `whenToUse`。
fn when_to_use_of(head: &str) -> String {
    crate::platform::frontmatter::value(head, "when_to_use")
        .or_else(|| crate::platform::frontmatter::value(head, "whenToUse"))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 逗号 / 空白分隔的一行取值（`read, edit` 与 `[read, edit]` 都吃）。
fn values(raw: &str) -> Vec<&str> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect()
}

/// 从完整模式正文里取一行「何时使用」（README / 设置页只放得下一行）。
fn one_line(text: &str) -> String {
    text.lines()
        .map(|l| l.trim().trim_start_matches('-').trim())
        .find(|l| !l.is_empty())
        .map(|l| crate::platform::text::truncate_chars(l, 160).to_string())
        .unwrap_or_default()
}

/// 外部角色目录：`<数据目录>/Agents`。
pub fn root() -> PathBuf {
    crate::platform::paths::data_dir().join("Agents")
}

fn role_at(path: &Path) -> Option<Role> {
    if !path.is_file()
        || path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("md"))
    {
        return None;
    }
    let id = crate::platform::frontmatter::file_stem(path.file_name()?.to_str()?);
    if id.trim().is_empty() {
        return None;
    }
    let text = read_role_text(path)?;
    let fm = crate::platform::frontmatter::split(&text);
    let body = fm.body.trim();
    if body.is_empty() {
        tracing::warn!(path = %path.display(), "角色正文为空，已跳过");
        return None;
    }
    let name = crate::platform::frontmatter::value(fm.head, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| id.clone());
    let description = crate::platform::frontmatter::value(fm.head, "description")
        .unwrap_or_default()
        .trim()
        .to_string();
    let when_to_use = when_to_use_of(fm.head);
    let (groups, groups_declared) = groups_of(fm.head);
    let allowed_mcp_servers = allowed_mcp_servers_of(fm.head);
    Some(Role {
        id,
        name,
        description: if description.is_empty() {
            one_line(&when_to_use)
        } else {
            description
        },
        when_to_use,
        body: body.to_string(),
        groups_declared,
        groups,
        file_restrictions: Vec::new(),
        allowed_mcp_servers,
        builtin: false,
        // 用户放进去的 `.md` 就是入口：他写了它，就是想能在界面里选到。
        entry: true,
        dispatchable: dispatchable_of(fm.head),
        source: Some(path.to_path_buf()),
    })
}

/// 读一份角色源文件（编码归一 + 二进制拒绝）。失败只告警并返回 `None`。
fn read_role_text(path: &Path) -> Option<String> {
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(path = %path.display(), "读取角色失败，已跳过: {e}");
            return None;
        }
    };
    if crate::platform::text::looks_binary(&raw) {
        tracing::warn!(path = %path.display(), "角色文件疑似二进制，已跳过");
        return None;
    }
    Some(crate::platform::encoding::decode_file_bytes(&raw).text)
}

/// 一个文件可能产出的全部角色：`.md` 一份；Zoo-Code `customModes` YAML 一个文件可含多个。
fn roles_at(path: &Path) -> Vec<Role> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if ext.eq_ignore_ascii_case("md") {
        return role_at(path).into_iter().collect();
    }
    if !(ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")) {
        return Vec::new();
    }
    let Some(text) = read_role_text(path) else {
        return Vec::new();
    };
    let modes = match import::parse(&text) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(path = %path.display(), "Zoo-Code 模式文件解析失败，已跳过: {e}");
            return Vec::new();
        }
    };
    modes
        .into_iter()
        .filter_map(|m| {
            let body = m.render_body();
            if body.trim().is_empty() {
                tracing::warn!(path = %path.display(), slug = %m.slug, "模式正文为空，已跳过");
                return None;
            }
            let description = if !m.description.trim().is_empty() {
                m.description.trim().to_string()
            } else {
                let line = one_line(&m.when_to_use);
                if line.is_empty() {
                    one_line(&m.role_definition)
                } else {
                    line
                }
            };
            Some(Role {
                id: m.slug.clone(),
                name: if m.name.trim().is_empty() {
                    m.slug.clone()
                } else {
                    m.name.clone()
                },
                description,
                when_to_use: m.when_to_use.clone(),
                body,
                // Zoo-Code 的 `groups` 是必填字段：文件里没写/写空都按「没有工作区能力」处理。
                groups_declared: true,
                groups: m.groups.clone(),
                file_restrictions: m.file_restrictions.clone(),
                allowed_mcp_servers: m.allowed_mcp_servers.clone(),
                builtin: false,
                entry: true,
                dispatchable: m.dispatchable,
                source: Some(path.to_path_buf()),
            })
        })
        .collect()
}

/// 内置角色池 → `Role` 列表。
fn builtin_roles() -> Vec<Role> {
    BUILTINS
        .iter()
        .map(|b| {
            if b.src.is_empty() {
                return Role {
                    id: b.id.to_string(),
                    name: DEFAULT_NAME.to_string(),
                    description: DEFAULT_DESC.to_string(),
                    when_to_use: DEFAULT_WHEN.to_string(),
                    body: crate::prompt::builtin::DEFAULT_ROLE.to_string(),
                    groups_declared: true,
                    groups: ToolGroup::ALL.to_vec(),
                    file_restrictions: Vec::new(),
                    allowed_mcp_servers: None,
                    builtin: true,
                    entry: b.entry,
                    // `src` 为空的 `coder` 复用内置 Default 身份，没有自己的 frontmatter：
                    // 通用执行者恒可派发。
                    dispatchable: true,
                    source: None,
                };
            }
            // 与用户角色文件同一套解析：frontmatter 里的 `name` / `description` 是唯一来源，
            // 不在 Rust 里再抄一份文案（抄两份 = 改一处漏一处，而模型与界面各看到一份）。
            let fm = crate::platform::frontmatter::split(b.src);
            let name = crate::platform::frontmatter::value(fm.head, "name")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| b.id.to_string());
            let description = crate::platform::frontmatter::value(fm.head, "description")
                .unwrap_or_default()
                .trim()
                .to_string();
            let when_to_use = when_to_use_of(fm.head);
            let (groups, groups_declared) = groups_of(fm.head);
            let allowed_mcp_servers = allowed_mcp_servers_of(fm.head);
            Role {
                id: b.id.to_string(),
                name,
                description: if description.is_empty() {
                    one_line(&when_to_use)
                } else {
                    description
                },
                when_to_use,
                body: fm.body.trim().to_string(),
                groups_declared,
                groups,
                file_restrictions: Vec::new(),
                allowed_mcp_servers,
                builtin: true,
                entry: b.entry,
                dispatchable: dispatchable_of(fm.head),
                source: None,
            }
        })
        .collect()
}

/// 全部角色（内置角色池 + 用户角色），按 id 排序——目录遍历顺序不影响清单，
/// 清单逐字节稳定是上游前缀缓存的前提。
///
/// 与任一**内置 id** 同名的用户文件会被忽略并告警：内置 id 是回落与派发的锚点，
/// 被外部文件占掉之后「选默认」或「派给 reviewer」就会指向一份可随时删除的正文。
pub fn list() -> Vec<Role> {
    let mut out = builtin_roles();
    let mut user: Vec<Role> = std::fs::read_dir(root())
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|e| roles_at(&e.path()))
        .collect();
    // 目录遍历顺序不稳定：先按 (id, 源文件) 排序再判重，才能保证「同 id 多份文件时留哪份」
    // 与文件系统顺序无关。清单逐字节稳定是上游前缀缓存的前提。
    user.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then_with(|| source_key(a).cmp(&source_key(b)))
    });
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in user {
        if is_reserved_alias(&r.id) {
            tracing::warn!(path = ?r.source, id = %r.id, "外部角色使用了保留别名，已跳过");
            continue;
        }
        // 当前是「内置优先」：用户那份不覆盖内置，只告警。换一种做法的代价（静默改变
        // 派发目标）比「改不了内置角色」严重得多。
        if BUILTINS.iter().any(|b| b.id == r.id) {
            tracing::warn!(path = ?r.source, id = %r.id, "外部角色与内置角色 id 重名，已跳过");
            continue;
        }
        if !seen.insert(r.id.clone()) {
            tracing::warn!(path = ?r.source, id = %r.id, "外部角色 id 重复，保留排序靠前的那份");
            continue;
        }
        out.push(r);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn source_key(role: &Role) -> String {
    role.source
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// 能进「新建会话 / 默认角色」下拉的角色（入口角色），按 id 排序。
pub fn entry_roles() -> Vec<Role> {
    list().into_iter().filter(|r| r.entry).collect()
}

/// 能被 `request_teammate(role=…)` 派成队友的角色，按 id 排序。
///
/// `<capabilities>` 的「可派发的角色」段与 [`crate::engine::subagent::request`] 的拒绝文案都只认它：
/// 清单里出现的东西必须能直接拿去用（见 [`crate::prompt::system::roles_section`]）。
/// 它**不是** [`list`] 的子集过滤器就完了——`list()` 仍要给出全部角色（`/api/agents` 与
/// 会话身份选择都读它），两条消费路径各取所需。
pub fn dispatchable() -> Vec<Role> {
    list().into_iter().filter(|r| r.dispatchable).collect()
}

pub fn find(id: &str) -> Option<Role> {
    let id = canonical_id(id);
    if id.is_empty() {
        return None;
    }
    list().into_iter().find(|r| r.id == id)
}

/// 某角色的正文；`None` = 该 id 不存在（内置默认由调用方回落）。
pub fn body(id: &str) -> Option<String> {
    find(id).map(|r| r.body)
}

/// 选择校验（**只收入口角色**）：返回规范化后的 id，或一句可以直接给用户看的原因。
///
/// 只收空串（= 内置默认）与**入口**角色 id。两种拒绝必须分开说，否则用户不知道是
/// 「写错了」还是「这个角色不能这样进」：
/// - 未知 id → 列出可选内置默认与角色目录；
/// - 非入口角色 → 说清它只能由 `request_teammate` 指定。
///
/// 未知 id 必须报错而不是静默回落——回落会让「我选了 X」在下一轮变成另一个身份，
/// 而界面仍显示 X。
pub fn selectable_id(raw: &str) -> Result<String, String> {
    let id = canonical_id(raw);
    if id.is_empty() {
        return Ok(DEFAULT_ID.to_string());
    }
    match list().into_iter().find(|r| r.id == id) {
        Some(r) if r.entry => Ok(r.id),
        Some(r) => Err(format!(
            "角色 `{id}`（{}）只能由派发指定（`request_teammate(role=\"{id}\")`），\
             不能在新建会话里选；可选：{}",
            r.name,
            entry_roles()
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        )),
        None => Err(format!(
            "角色 `{id}` 不存在：可选内置默认 `{DEFAULT_ID}` 或 {} 下的任一 .md",
            root().display()
        )),
    }
}

/// 全局默认角色 id（新会话从它起步）。缺失或文件已删时回落到内置默认。
pub fn selected_id(db: &Db) -> String {
    // 读失败与「没设置过」必须分开：前者说明库有问题，编一个默认值会让用户以为
    // 「我选的角色丢了」。它只影响本轮用哪个身份，所以告警后回落，不阻塞装配。
    match db.get_setting(DEFAULT_KEY) {
        Ok(Some(v)) => {
            let v = canonical_id(&v);
            // 只认**入口**角色：settings 里的值可能是旧版写的，也可能被人手改过。
            // 拿到一个非入口 id（例如 `reviewer`）就回落默认——全局默认角色是「新会话从哪个
            // 身份起步」，拿一个只能在派发时用的专业角色当默认，会让每个新会话都变成审查员。
            match list().into_iter().find(|r| r.id == v) {
                Some(r) if r.entry => r.id,
                _ => DEFAULT_ID.to_string(),
            }
        }
        Ok(None) => DEFAULT_ID.to_string(),
        Err(e) => {
            tracing::warn!("读取默认角色失败，本轮回落到内置默认: {e:#}");
            DEFAULT_ID.to_string()
        }
    }
}

/// 写全局默认角色。
pub fn select(db: &Db, id: &str) -> anyhow::Result<()> {
    let id = selectable_id(id).map_err(anyhow::Error::msg)?;
    db.set_setting(DEFAULT_KEY, &id)
}

/// 角色能力策略：把 `groups` 翻译成「这个工具能不能用」。
///
/// **只有工作区能力与提问受组约束**。宿主内在工具（结单 / 待办 / 目标 / 队友）永不裁剪：
/// 一个 `groups: read` 的审查员如果连 `finish_task` 都拿不到，任务只能跑到超时；而它
/// 本来也不会写文件。两者不是同一种权限，不能共用一张白名单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicy {
    /// 生效角色 id（只用于拒绝文案，让模型知道「是谁的契约」拒绝了它）。
    role: String,
    /// `groups` 是否被显式声明；false = 旧角色兼容（不限制）。
    groups_declared: bool,
    /// 声明的工作区能力组。
    groups: Vec<ToolGroup>,
    /// Zoo-Code `fileRegex` 限制；空 = 不限制路径。
    file_restrictions: Vec<FileRestriction>,
    /// Zoo-Code `allowedMcpServers`；None = 全部，Some([]) = 一个都不允许。
    allowed_mcp_servers: Option<Vec<String>>,
}

impl ToolPolicy {
    /// 不限制（没有角色上下文 / 角色不存在时的回落）。
    pub fn unrestricted() -> Self {
        Self {
            role: String::new(),
            groups_declared: false,
            groups: Vec::new(),
            file_restrictions: Vec::new(),
            allowed_mcp_servers: None,
        }
    }

    pub fn for_role(role: &Role) -> Self {
        Self {
            role: role.id.clone(),
            groups_declared: role.groups_declared,
            groups: role.groups.clone(),
            file_restrictions: role.file_restrictions.clone(),
            allowed_mcp_servers: role.allowed_mcp_servers.clone(),
        }
    }

    /// Zoo-Code `allowedMcpServers` 的单 server 判定（`None` = 全部；`Some([])` = 全禁）。
    pub fn allows_mcp_server(&self, server: &str) -> bool {
        match &self.allowed_mcp_servers {
            // `*` = 刷新当前已连接的全部 server；只在不限制 MCP 时允许。
            // 有白名单时刷新全部会碰到模式不允许的 server，不能放行。
            None => true,
            Some(_) if server == "*" => false,
            Some(list) => list.iter().any(|s| s.eq_ignore_ascii_case(server)),
        }
    }

    pub fn allows(&self, tool: &str) -> bool {
        if HOST_INTRINSIC.contains(&tool) {
            return true;
        }
        // 旧 `.md` 角色没有 groups 键：保持「不限制」，不能把兼容层变成静默的能力回收。
        if !self.groups_declared {
            return true;
        }
        let Some(group) = tool_group(tool) else {
            // 动态注册工具没有组语义：它们不是工作区能力，默认放行。
            return true;
        };
        if !self.groups.contains(&group) {
            return false;
        }
        if group == ToolGroup::Mcp {
            if let Some(server) = mcp_server_of(tool) {
                return self.allows_mcp_server(&server);
            }
        }
        true
    }

    /// `None` = 放行；`Some(reason)` = 拒绝及人读原因（装配期与执行期共用）。
    pub fn check(&self, tool: &str) -> Option<String> {
        if self.allows(tool) {
            return None;
        }
        // 组已放行、但 `allowedMcpServers` 排除了这个 server：原因必须说清是哪条限制，
        // 不能回报成「缺少 mcp 组」（那会让模型去改一个根本不缺的组）。
        if let Some(server) = mcp_server_of(tool) {
            if self.groups_declared && self.groups.contains(&ToolGroup::Mcp) {
                let allowed = self
                    .allowed_mcp_servers
                    .as_ref()
                    .map(|list| {
                        if list.is_empty() {
                            "（空）".to_string()
                        } else {
                            list.join(", ")
                        }
                    })
                    .unwrap_or_else(|| "全部".to_string());
                return Some(format!(
                    "角色 `{}` 的 `allowedMcpServers` 只允许 [{}]，不包含 server `{}`，因此拒绝调用 `{tool}`。这是角色契约的硬限制；需要该 server 请让操作者换角色。",
                    self.role, allowed, server
                ));
            }
        }
        let group = tool_group(tool)?;
        let allowed = self
            .groups
            .iter()
            .map(|g| g.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "角色 `{}` 的能力组是 [{allowed}]，不含 `{}` 组，因此拒绝调用 `{tool}`。             这是角色契约的硬限制；需要该能力时请让操作者换一个包含 `{}` 的角色，             或把任务拆给具备该能力的队友。",
            self.role,
            group.as_str(),
            group.as_str()
        ))
    }

    /// 路径级限制：`write_file` / `edit_file` 的每个目标路径都要过 `fileRegex`。
    ///
    /// 装配期只能裁到「组」这一层（模型要等参数生成后才知道写哪个文件），因此这里
    /// **执行期必须再判一次**。判定对象是**会话 cwd 相对路径**（绝对路径落在 cwd 下时
    /// 先剥前缀），与 Zoo-Code 把 `fileRegex` 应用在工作区相对路径上的口径一致。
    pub fn check_call(&self, tool: &str, args: &serde_json::Value, cwd: &str) -> Option<String> {
        if let Some(reason) = self.check(tool) {
            return Some(reason);
        }
        // `mcp_reconnect` 是 Mcp 组的宿主入口：组放行后还要看目标 server 是否在
        // `allowedMcpServers` 里。否则模式可以拉起一个它根本不允许使用的 server
        // （工具仍然会被过滤，但子进程/网络副作用已经发生）。
        if tool == "mcp_reconnect" {
            if let Some(server) = args.get("server").and_then(serde_json::Value::as_str) {
                if !self.allows_mcp_server(server.trim()) {
                    let allowed = self
                        .allowed_mcp_servers
                        .as_ref()
                        .map(|list| {
                            if list.is_empty() {
                                "（空）".to_string()
                            } else {
                                list.join(", ")
                            }
                        })
                        .unwrap_or_else(|| "全部".to_string());
                    return Some(format!(
                        "角色 `{}` 的 `allowedMcpServers` 只允许 [{}]，不包含 server `{}`，因此拒绝 `mcp_reconnect`。",
                        self.role, allowed, server.trim()
                    ));
                }
            }
        }
        if self.file_restrictions.is_empty() {
            return None;
        }
        let paths = tool_paths(tool, args);
        if paths.is_empty() {
            return None;
        }
        let bad: Vec<String> = paths
            .into_iter()
            .filter(|p| {
                let rel = normalize_rel(p, cwd);
                !self
                    .file_restrictions
                    .iter()
                    .filter(|r| r.group == ToolGroup::Edit)
                    .any(|r| regex_matches(&r.regex, &rel))
            })
            .collect();
        if bad.is_empty() {
            return None;
        }
        let rules = self
            .file_restrictions
            .iter()
            .filter(|r| r.group == ToolGroup::Edit)
            .map(|r| {
                if r.description.trim().is_empty() {
                    format!("`{}`", r.regex)
                } else {
                    format!("`{}`（{}）", r.regex, r.description)
                }
            })
            .collect::<Vec<_>>()
            .join("、");
        Some(format!(
            "角色 `{}` 的 `edit` 能力允许修改的文件正则是 {rules}；这些路径不匹配：{}。             这是角色契约的硬限制；需要编辑其它文件请让操作者换角色，或把该写域派给别的队友。",
            self.role,
            bad.join("、")
        ))
    }
}

/// 从 MCP 工具全名 `mcp__<server>__<tool>` 取出 server 名；非 MCP 工具返回 None。
fn mcp_server_of(tool: &str) -> Option<String> {
    crate::tools::catalog::split_external_full_name(
        tool,
        crate::integrations::mcp::TOOL_PREFIX,
        crate::integrations::mcp::TOOL_SEPARATOR,
    )
    .map(|(server, _)| server)
}

/// 取 `write_file` / `edit_file` 的目标路径（`edit_file` 支持 `path` 与 `files[]` 两种形态）。
///
/// `@` 前缀是 `edit_file` 的显式相对路径写法，和路径本身一起归一；不是路径的字段不猜。
fn tool_paths(tool: &str, args: &serde_json::Value) -> Vec<String> {
    match tool {
        "write_file" | "edit_file" => {}
        _ => return Vec::new(),
    }
    let mut out = Vec::new();
    if let Some(p) = args.get("path").and_then(serde_json::Value::as_str) {
        out.push(p.trim().trim_start_matches('@').to_string());
    }
    if let Some(files) = args.get("files").and_then(serde_json::Value::as_array) {
        for f in files {
            if let Some(p) = f.get("path").and_then(serde_json::Value::as_str) {
                out.push(p.trim().trim_start_matches('@').to_string());
            }
        }
    }
    out
}

fn normalize_rel(path: &str, cwd: &str) -> String {
    let p = path.trim().replace('\\', "/");
    let base = cwd.trim().replace('\\', "/");
    let base = base.trim_end_matches('/');
    let rel = p.strip_prefix(base).unwrap_or(&p);
    rel.trim_start_matches('/').to_string()
}

fn regex_matches(pattern: &str, path: &str) -> bool {
    match regex::Regex::new(pattern) {
        Ok(re) => re.is_match(path),
        Err(e) => {
            tracing::warn!(pattern, "角色 fileRegex 无效，按不匹配处理: {e}");
            false
        }
    }
}

/// 宿主内在工具：与「改工作区」无关，任何角色都必须保留。
///
/// 名单是**白名单**：新增内置工具默认按工作区能力归类，`pipeline::MUTATING_TOOLS` 与
/// `roles::tests` 的两条清单用例会把「新工具忘了归类」变成红色。
const HOST_INTRINSIC: &[&str] = &[
    "todo_write",
    "finish_task",
    "get_goal",
    "create_goal",
    "update_goal",
    "request_teammate",
    "assign_task",
    "wait_teammate",
    "list_teammates",
    "get_teammate_transcript",
    "dismiss_teammate",
];

/// 工具 → 能力组。`None` = 不是工作区能力（动态工具 / 未知名字）。
fn tool_group(tool: &str) -> Option<ToolGroup> {
    if tool.starts_with(crate::integrations::mcp::TOOL_PREFIX)
        || tool.starts_with(crate::integrations::plugins::TOOL_PREFIX)
        || tool == "mcp_reconnect"
    {
        return Some(ToolGroup::Mcp);
    }
    match tool {
        "read_file" | "list_dir" | "search_code" | "ahk_diagnostics" | "use_skill"
        | "use_command" => Some(ToolGroup::Read),
        "ask_user_question" => Some(ToolGroup::Ask),
        "write_file" | "edit_file" => Some(ToolGroup::Edit),
        "run_command" | "run_background" | "wait_task" | "get_task_output" | "kill_task" => {
            Some(ToolGroup::Command)
        }
        _ => None,
    }
}

/// 角色目录不存在时写入示例文件；目录非空则一字不动。
///
/// 失败只告警：示例是说明书，不是启动前提。
pub fn ensure_example() {
    let dir = root();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), "创建角色目录失败: {e}");
        return;
    }
    let has_files = std::fs::read_dir(&dir)
        .map(|rd| rd.flatten().any(|e| e.path().is_file()))
        .unwrap_or(false);
    if has_files {
        return;
    }
    if let Err(e) =
        crate::platform::text::write_atomic_bytes(&dir.join(EXAMPLE_FILE), EXAMPLE.as_bytes())
    {
        tracing::warn!(dir = %dir.display(), "写入角色示例失败: {e}");
    }
}

/// Zoo-Code `customModes` YAML 的解析（外部模式文件的唯一入口）。
mod import;

/// 角色文件生命周期：导入 / 导出 / 删除。
mod manage;

pub use manage::{delete_user, export_yaml, import_yaml, ManageError};

#[cfg(test)]
mod tests;
