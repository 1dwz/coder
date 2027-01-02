//! 角色：一角色一份 Markdown，替换 system 模板里的 `role` 变量。
//!
//! # 它是什么，不是什么
//!
//! 角色只回答「以什么身份答」：正文整份替换 `<role>`，规则 / 记忆 / 能力清单 / 环境照常注入
//! （见 [`crate::prompt::identity`]）。它**不**带完整工具白名单，也不派生协作模式或成员会话；
//! frontmatter 的 `tools` 只裁工作区能力与提问，`team_tools` 单独开关队友六工具。旧的成员
//! 子会话编排已删除，角色是那次删除里被误伤、随后恢复的独立功能；队友分发（`request_teammate`）
//! 走独立会话，也不在此处。
//!
//! # 载体
//!
//! - **内置角色池**（随二进制发布，见 [`BUILTINS`]）：`coder`（默认入口）与
//!   `general-purpose`（缺省子代理，可派发）。`coder` 是**入口角色**（能在新建会话 / 默认角色里
//!   选），不作为子代理派发；`general-purpose` 只靠 `request_teammate(role=…)` 进入、不能选中。
//!   `coder` 的 `team_tools: true` 让它可以派队友；子代理缺省（省略 `role`）就是
//!   `general-purpose`。领域专用角色（语言 / 提示词工程等）不内置，需要时由用户在
//!   `<数据目录>/Agents/` 下按需添加。
//! - 用户角色：`<数据目录>/Agents/*.md`，一个文件一个角色，文件名（去扩展名）就是 id；
//!   frontmatter 可选 `id` 键，写了必须与文件名去 `.md` 一致（不一致告警并跳过该文件）。
//!   放进去即可，下一次读取生效；没有热重载，也不需要重启。用户角色都是入口角色。
//!   Zoo-Code `customModes` YAML 载体与导入/导出端点已整份删除：`.yaml` / `.yml` 不再被装载。
//!
//! `coder` 的正文就是 [`crate::prompt::builtin::DEFAULT_ROLE`]（`Default.md` + Coder 开篇）；
//! `general-purpose` 的正文住 `prompt/builtin/roles/general-purpose.md`，格式与用户角色文件
//! **完全一致**——用户想改就把那份复制到 `<数据目录>/Agents/` 下改（同名会被内置压掉，所以改个 id）。
//!
//! # 三条判据必须分开
//!
//! | 用途 | 函数 | 判据来源 |
//! | --- | --- | --- |
//! | 设置页 / 新建会话选默认角色 | [`selectable_id`] | `entry`（内置 `Builtin::entry`，用户角色恒 true） |
//! | 能不能被 `request_teammate(role=…)` 派成队友 | [`dispatchable`] | 角色文件 frontmatter 的 `dispatchable`（缺省 false，仅显式 true 为 true） |
//! | 「这个 id 存在吗」 | [`find`] | 清单元数据 |
//!
//! **入口可选与可派发互不蕴含**：内置 `coder` 是入口角色却**不可派发**（不声明
//! `dispatchable: true`，但它 `team_tools: true`——能派别人，不能作为子代理被派），
//! `general-purpose` 相反：能派不能选。第三个独立开关 `team_tools`（缺省 false，仅显式 true
//! 为 true）控制队友六工具是否下发；子代理会话因深度上限从来拿不到这六个工具。
//! 所以三条判据各自读自己的来源，谁也不能拿另一条近似。
//!
//! 混成一套的后果两边都错：要么非入口角色出现在新建会话下拉里（用户会选），
//! 要么派发时被拒（清单成空承诺）。
//!
//! # 文件契约
//!
//! ```text
//! ---
//! id: my-role              # 可选；写了必须与文件名（去 .md）一致，不一致告警并跳过
//! name: Example
//! description: 一句话说明它适合什么任务
//! when_to_use: 什么时候该用它
//! tools: read, edit        # 能力组；缺省=不限制，显式空=无工作区工具
//! dispatchable: true       # 缺省 false；仅显式 true 可被 request_teammate 派发
//! team_tools: false        # 缺省 false；仅显式 true 下发队友六工具
//! model: big-model         # 可选；队友会话用哪个模型（模型列表里的名字，精确匹配且须可用）
//! ---
//! 角色正文（整份替换 role）
//! ```
//!
//! `id` / `name` / `description` / `when_to_use` / `tools` / `dispatchable` / `team_tools` /
//! `model` / `allowed_mcp_servers` 都可省：`id` 缺省取文件名，`name` 缺省取文件名，`description` 缺省取
//! `when_to_use` 的首行，`tools` 缺省「不限制」（未写这个键的角色仍能用全部工作区工具），
//! 显式写 `tools:` / `tools: []` 则是「没有工作区能力」（只保留宿主内在工具，任何工作区工具
//! 都不给）。`dispatchable` 与 `team_tools` 缺省都是 `false`，只有显式 `true`（行内 `#` 注释
//! 先剥掉再判）才生效。`allowed_mcp_servers` 缺省 = 全部 MCP server；显式空列表 = 一个都不允许。
//! `tools` 取值：`read` / `edit` / `command` / `mcp` / `ask`（是否允许 `ask_user_question`）。
//! 它只裁剪**工作区能力与提问**；`finish_task` / `todo_write` / 目标这些宿主内在工具永不裁剪；
//! 队友六工具由 `team_tools` 单独控制。`model` 省略 = 不写会话级模型（队友跟随父会话回落，其次
//! 全局默认）；写了名字就在 `request_teammate` 建子会话时**精确匹配**模型列表且要求可用（停用 /
//! 不存在则请求当场失败并列可用模型名）。它只作用于**队友**会话（写进该会话的 `session_models`），
//! 入口角色选模型的逻辑不读它。
//! 正文为空、疑似二进制、读失败的文件**逐份跳过并告警**，绝不阻塞其它角色或任务执行。
//!
//! # 示例参考文件
//!
//! `<数据目录>/Agents/example.md` 永远只作示例参考 —— **不作为角色装载**：
//! - 文件名去 `.md` 等于 `example`（大小写不敏感）一律静默跳过（不告警）；
//!   `list()` / `find("example")` / `selectable_id("example")` / `dispatchable()` /
//!   `entry_roles()` 与 `/api/agents` 都不认它。
//! - 每次启动 [`ensure_example`] 都用最新 [`EXAMPLE`] 常量**无条件覆盖**它（目录里另有其它
//!   文件也照写）；用户要新建角色时应先读它、复制成别的 `<id>.md` 再改，不要直接改
//!   `example.md`（下次启动会被覆盖）。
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
/// 当前没有解析层别名（旧 `prompt-engineer` 随领域角色一并删除）。
pub const DEFAULT_ID: &str = "coder";

/// 缺省子代理（`request_teammate` 省略 `role` 时用的那个）的 id。
///
/// 它与 [`DEFAULT_ID`] 是两个角色：`coder` 是入口角色，不作为子代理派发；
/// `general-purpose` 可派发、不能选中。
pub const GENERAL_PURPOSE_ID: &str = "general-purpose";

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

/// 角色的能力组：只裁剪工作区能力（读写 / 命令 / 外部工具）与提问。
///
/// **不是**工具白名单：`finish_task` / `todo_write` / 目标等宿主内在工具
/// 永远下发（队友六工具由 `team_tools` 单独开关）。角色说「我只读」时，它仍然要能结单、
/// 能更新待办，否则任务只能超时。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ToolGroup {
    Read,
    Edit,
    Command,
    Mcp,
    /// 是否允许 `ask_user_question`。对应「绝对自包含、禁止提问」那类角色契约——
    /// 不给这一组，模型只能做工程假设并把假设写进交付，而不是停下来问。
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

    /// frontmatter `tools` 的取值（大小写不敏感）。未知值返回 `None`，由调用方告警后忽略。
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Some(ToolGroup::Read),
            "edit" => Some(ToolGroup::Edit),
            "command" => Some(ToolGroup::Command),
            "mcp" => Some(ToolGroup::Mcp),
            "ask" => Some(ToolGroup::Ask),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ToolGroup::Read => "read",
            ToolGroup::Edit => "edit",
            ToolGroup::Command => "command",
            ToolGroup::Mcp => "mcp",
            ToolGroup::Ask => "ask",
        }
    }
}

/// 把外部 slug 解析成规范 id：当前没有解析层别名，只去首尾空白；未知 id 原样返回
/// （由 [`find`] 决定是否存在）。
fn canonical_id(id: &str) -> String {
    id.trim().to_string()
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
        id: GENERAL_PURPOSE_ID,
        src: include_str!("builtin/roles/general-purpose.md"),
        entry: false,
    },
];

/// `coder` 的 `description`（其余内置角色从各自 frontmatter 里读）。
///
/// 它是 `/api/agents` 的字段；`coder` 是入口角色、`dispatchable=false`（缺省不可派发），
/// 不会进「可派发的角色」清单（该清单只收可派发角色）。写一句它适合什么任务，不是复述名字。
const DEFAULT_DESC: &str =
    "Coder / 通用执行者：面向工程落地，按最小修改原则实现并自己跑验证，把一件自包含的事做完";

/// `coder` 的完整「何时使用」正文（没有自己的 frontmatter，所以住这里）。
const DEFAULT_WHEN: &str =
    "任何需要直接改代码、跑命令、验证结果的自包含工程任务；主会话先按基础规则写组队判定\
     （派 / 不派），越出最小活的活先派队友再并行推进。";

/// 外部角色目录里的示例参考文件名；其 stem（`example`，大小写不敏感）永不作为角色装载，
/// 见模块文档「示例参考文件」。
pub const EXAMPLE_FILE: &str = "example.md";

/// 示例参考文件的完整内容：由 [`ensure_example`] 在每次启动时覆盖写入 `root()` 下的 `EXAMPLE_FILE`；
/// 仅供阅读与照抄骨架，**不作为角色装载**。
pub const EXAMPLE: &str = r#"---
id: example
name: Example
description: 示例角色；复制本文件改名，正文写这个角色该怎么想、怎么说话。
when_to_use: 复制本文件改名后，改成这个角色适合什么任务、什么时候该派它。
tools: read, edit, command, mcp
dispatchable: true
team_tools: false
# model: 模型列表里的名字（可选；省略 = 队友跟随默认模型）
---
# Example

你以 Example 的身份工作：

- 先读上下文再动手；缺信息时写明假设并继续。
- 只做任务要求的事，不扩大范围。
- 完成时给出做了什么、改了哪些文件、如何验证、还有什么没验证。

## 职责边界

- 只做本角色职责范围内的部分；超出范围或需要越权的事写进汇报交回调用方。

## 输入契约

- 派发正文就是全部上下文：目标、范围与只读/可写边界、硬性约束、验收标准与要汇报什么。

## 输出契约

- 给出结论、证据（文件、命令、行号）与未验证项；结论放在最后一段。
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub description: String,
    /// 完整「何时使用」正文（frontmatter `when_to_use` / `whenToUse`）。
    ///
    /// 与 `description` 分开：`description` 是一行选型提示（进能力清单），这一份是
    /// 人读/模型读的完整路由说明（进 `/api/agents` 与角色预览，不进每轮 system）。
    pub when_to_use: String,
    /// 正文（已 trim）。整份替换 `role`。
    pub body: String,
    /// `tools` 键是否被显式写出。
    ///
    /// **没写** = 不限制，**写了但为空** = 没有任何工作区能力
    /// （只派活的角色就是这种模式）。只靠 `tools.is_empty()` 会把后者误读成
    /// 「不限制」，等于给一个本该无工作区工具的角色放开全部工具。
    pub tools_declared: bool,
    /// 能力组；`tools_declared == false` 时为空表示不限制，否则空表示禁止全部工作区工具。
    pub tools: Vec<ToolGroup>,
    /// MCP server 白名单：`None` = 全部 MCP server；`Some([])` = 一个都不允许。
    pub allowed_mcp_servers: Option<Vec<String>>,
    /// 随二进制发布（不在 `<数据目录>/Agents/` 里）。
    pub builtin: bool,
    /// 能否在「新建会话 / 默认角色」里被选中；非入口角色只能靠派发指定。
    pub entry: bool,
    /// 能否被 `request_teammate(role=…)` 派成队友（frontmatter `dispatchable`，缺省 false，
    /// 仅显式 true 为 true）。
    ///
    /// 与 `entry` **互不蕴含**：`coder` 能选不能派，`general-purpose` 能派不能选。
    pub dispatchable: bool,
    /// 是否下发队友六工具（frontmatter `team_tools`，缺省 false，仅显式 true 为 true）。
    ///
    /// 与 `dispatchable` 也是两件事：`coder` 可派队友（`team_tools: true`）却不能被派
    /// （`dispatchable: false`）；`general-purpose` 正相反。
    pub team_tools: bool,
    /// 队友会话使用的模型名（frontmatter `model`，缺省 None）。
    ///
    /// **只作用于队友**：`request_teammate` 建子会话时把它写进该会话的会话级模型
    /// （`session_models`）；入口角色选模型的逻辑不读它。名字对模型列表精确匹配
    /// （大小写敏感）且须可用（Base URL 非空），非法就在建会话之前拒绝。
    pub model: Option<String>,
    pub source: Option<PathBuf>,
}

/// frontmatter 布尔键的唯一解析实现：缺键 / 写错值一律 false，只有**显式 true**
/// （行内 `#` 注释先剥掉）才是 true。
///
/// 两个键（`dispatchable` / `team_tools`）共用它：默认关闭是安全的一侧——
/// 没声明要派发的角色不会被列进派发清单；没声明要队友工具的角色拿不到队友六工具。
fn flag_true(head: &str, key: &str) -> bool {
    // YAML 的**行内注释不是值的一部分**（`team_tools: true # 派队友`）。
    // `frontmatter::value` 的单行分支只做 trim + 去成对引号，不剥 `#`，所以不在这里截断的话，
    // 一句注释就让 `true` 变成「不是 true」——开关静默失效，而界面上看不出来。
    let raw = crate::platform::frontmatter::value(head, key).unwrap_or_default();
    let value = raw.split('#').next().unwrap_or("").trim();
    value.eq_ignore_ascii_case("true")
}

/// frontmatter `dispatchable` 键的**唯一解析实现**（[`role_at`] 与 [`builtin_roles`] 共用）。
fn dispatchable_of(head: &str) -> bool {
    flag_true(head, "dispatchable")
}

/// frontmatter `team_tools` 键的**唯一解析实现**。
fn team_tools_of(head: &str) -> bool {
    flag_true(head, "team_tools")
}

/// frontmatter 可选 `model` 键的**唯一解析实现**（[`role_at`] 与 [`builtin_roles`] 共用）：
/// 缺键 / 空值 / 只剩注释 → None。行内 `#` 注释先剥掉（与 [`flag_true`] 同口径）；
/// 值里的模型名原样保留（匹配是精确且大小写敏感的，不在这里归一）。
fn model_of(head: &str) -> Option<String> {
    let raw = crate::platform::frontmatter::value(head, "model")?;
    let value = raw.split('#').next().unwrap_or("").trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// frontmatter 可选 `id` 的校验：写了必须等于文件名（去 `.md`），否则调用方告警并跳过该文件。
///
/// 返回 `Some(不一致的声明值)` 表示该跳过；未写或一致返回 `None`。
fn id_mismatch(head: &str, stem: &str) -> Option<String> {
    let raw = crate::platform::frontmatter::value(head, "id")?;
    let declared = raw.split('#').next().unwrap_or("").trim();
    if declared.is_empty() || declared == stem {
        None
    } else {
        Some(declared.to_string())
    }
}

/// frontmatter `tools` 键的唯一解析实现：`read, edit, command, mcp, ask` 或 `[read, edit]`。
///
/// 键不存在 = 不限制（未写这个键的角色仍能用全部工作区工具）；键存在但值为空
/// （`tools:` / `tools: []`）= 显式声明「没有工作区能力」。旧键 `groups` 不再识别（无兼容层）。
fn tools_of(head: &str) -> (Vec<ToolGroup>, bool) {
    let Some(raw) = crate::platform::frontmatter::value(head, "tools") else {
        return (Vec::new(), false);
    };
    let value = raw.split('#').next().unwrap_or("").trim();
    let value = value
        .strip_prefix('[')
        .unwrap_or(value)
        .strip_suffix(']')
        .unwrap_or(value);
    let mut tools = Vec::new();
    for token in values(value) {
        match ToolGroup::parse(token) {
            Some(group) => push_group_unique(&mut tools, group),
            None => tracing::warn!(role_key = %token, "角色 tools 含未知能力组，已忽略"),
        }
    }
    (tools, true)
}

/// MCP server 白名单的 frontmatter 写法：
/// `allowed_mcp_servers: github, fs` / `[github, fs]`（camelCase 别名也认）。键不存在 = 不限制。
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

/// frontmatter 的 `when_to_use`（camelCase 别名 `whenToUse` 也认）。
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
    // 常驻示例参考文件（stem 等于 EXAMPLE_FILE 的 stem，大小写不敏感）永远不作为角色装载；
    // 静默跳过（不是用户角色，不给启动日志刷告警）。
    if id.eq_ignore_ascii_case(&crate::platform::frontmatter::file_stem(EXAMPLE_FILE)) {
        return None;
    }
    let text = read_role_text(path)?;
    let fm = crate::platform::frontmatter::split(&text);
    if let Some(declared) = id_mismatch(fm.head, &id) {
        tracing::warn!(
            path = %path.display(),
            file_stem = %id,
            declared_id = %declared,
            "角色 frontmatter id 与文件名不一致，已跳过"
        );
        return None;
    }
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
    let (tools, tools_declared) = tools_of(fm.head);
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
        tools_declared,
        tools,
        allowed_mcp_servers,
        builtin: false,
        // 用户放进去的 `.md` 就是入口：他写了它，就是想能在界面里选到。
        entry: true,
        dispatchable: dispatchable_of(fm.head),
        team_tools: team_tools_of(fm.head),
        model: model_of(fm.head),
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

/// 一个文件产出的角色：只认 `.md`（文件名即 id）。YAML 载体已删除，其它扩展名不装载。
fn roles_at(path: &Path) -> Vec<Role> {
    role_at(path).into_iter().collect()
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
                    tools_declared: true,
                    tools: ToolGroup::ALL.to_vec(),
                    allowed_mcp_servers: None,
                    builtin: true,
                    entry: b.entry,
                    // `src` 为空的 `coder` 复用内置 Default 身份，没有自己的 frontmatter：
                    // 它是入口角色（不作为子代理派发），但开启队友工具（能派队友）。
                    dispatchable: false,
                    team_tools: true,
                    model: None,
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
            let (tools, tools_declared) = tools_of(fm.head);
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
                tools_declared,
                tools,
                allowed_mcp_servers,
                builtin: true,
                entry: b.entry,
                dispatchable: dispatchable_of(fm.head),
                team_tools: team_tools_of(fm.head),
                model: model_of(fm.head),
                source: None,
            }
        })
        .collect()
}

/// 全部角色（内置角色池 + 用户角色），按 id 排序——目录遍历顺序不影响清单，
/// 清单逐字节稳定是上游前缀缓存的前提。
///
/// 与任一**内置 id** 同名的用户文件会被忽略并告警：内置 id 是回落与派发的锚点，
/// 被外部文件占掉之后「选默认」或「派给 general-purpose」就会指向一份可随时删除的正文。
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
    match selected_id_checked(db) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("读取默认角色失败，本轮回落到内置默认: {e:#}");
            DEFAULT_ID.to_string()
        }
    }
}

/// 与 [`selected_id`] 同一判定，但**读库失败上抛**：写库/绑定新会话这类会把结果落成
/// 永久事实的调用方必须用它——一次瞬时读失败被压成默认值再写进绑定，会话就永久钉死了。
pub fn selected_id_checked(db: &Db) -> anyhow::Result<String> {
    match db.get_setting(DEFAULT_KEY)? {
        Some(v) => {
            let v = canonical_id(&v);
            // 只认**入口**角色：settings 里的值可能是旧版写的，也可能被人手改过。
            // 拿到一个非入口 id（例如 `general-purpose`）就回落默认——全局默认角色是「新会话从哪个
            // 身份起步」，拿一个只能在派发时用的专业角色当默认，会让每个新会话都变成审查员。
            match list().into_iter().find(|r| r.id == v) {
                Some(r) if r.entry => Ok(r.id),
                _ => Ok(DEFAULT_ID.to_string()),
            }
        }
        None => Ok(DEFAULT_ID.to_string()),
    }
}

/// 写全局默认角色。
pub fn select(db: &Db, id: &str) -> anyhow::Result<()> {
    let id = selectable_id(id).map_err(anyhow::Error::msg)?;
    db.set_setting(DEFAULT_KEY, &id)
}

/// 创建角色目录，并在**每次启动**无条件用 [`EXAMPLE`] 覆盖写入 [`EXAMPLE_FILE`]（目录里
/// 另有其它文件也照写）；示例只作参考，不作为角色装载。
///
/// 失败只告警：示例是说明书，不是启动前提。
pub fn ensure_example() {
    let dir = root();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), "创建角色目录失败: {e}");
        return;
    }
    if let Err(e) =
        crate::platform::text::write_atomic_bytes(&dir.join(EXAMPLE_FILE), EXAMPLE.as_bytes())
    {
        tracing::warn!(dir = %dir.display(), "写入角色示例失败: {e}");
    }
}

/// 角色能力策略：`tools` / `team_tools` / MCP server 白名单 → 「这个工具能不能用」。
mod policy;

pub use policy::ToolPolicy;

#[cfg(test)]
mod tests;
