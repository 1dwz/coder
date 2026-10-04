//! 项目级工具开关：`<工作区根>/.coder/tools.json`。
//!
//! 用途：按**项目**粒度**可选地收窄**哪些内置工具与哪些 MCP 工具下发给模型、哪些允许执行。
//! 典型形态是「这个项目只让 AI 读写文件」——命令执行、子代理、技能加载、以及 MCP 工具
//! 都不该出现在这里。
//!
//! # 默认：不裁剪（两条轴都放开）
//!
//! **没有这个文件、或文件里没声明某一轴 ⇒ 该轴不裁剪**：全部受管辖的内置工具都下发，
//! 全部已连接的 MCP 工具可用，插件工具照样只由 `plugins.json` 决定。
//! `update_plan` / `finish_task` 恒开。
//!
//! 即「能力默认全开，用户**显式**收窄」。想要收窄就写文件：
//!
//! ```json
//! { "tools": ["read_file", "write_file", "list_dir"],
//!   "mcp": { "static": true, "tools": ["mcp__github__list_issues"] } }
//! ```
//!
//! - `tools` 数组 = 该项目启用的内置工具**全集**（写了它才是白名单，**不是**黑名单）；
//! - `mcp.static` 为 `true` 时只有 `mcp.tools` 里的 MCP 工具可用；为 `false`（默认）时
//!   全部已连接的 MCP 工具可用。
//!
//! 为什么内置轴只做白名单、不做黑名单：实测（2026-09-15）黑名单挡不住「能力替代」——只禁
//! `run_command`，模型会改用 `run_background` + `wait_task` 跑同一条命令。白名单下模型
//! 找不到可执行路径，会如实报告能力缺失（这条与「默认为什么全开」无关，是「一旦收窄就按
//! 白名单收窄」的理由）。
//! MCP 之所以给「静态开关」而不是纯白名单：MCP 的工具集合由外部 server **在运行时**决定
//! （实测一个 server 能暴露 103 个），全量罗列既不现实也不稳定。
//!
//! # 五条设计约束（改动前必读）
//!
//! 1. **每条轴各自「声明了才裁剪」**。缺文件、缺 `tools` 字段、缺 `mcp` 段都等于「这条轴
//!    没有收窄声明」→ 该轴全放行；只有真正读到声明才按声明收窄。因此「配置写坏了」的
//!    后果不是「能力被清空」而是「收窄没生效」，并且会经 [`ToolPolicy::problems`] 报到界面。
//!
//! 2. **全局层不存策略、也不参与决策**。全局（数据目录）只提供数据目录与维护任务所需的
//!    路径解析；工具是否可用**只**由该工作区自己的 `.coder/tools.json` 决定——否则
//!    「在设置页改了 A 项目，B 项目跟着变」这类隐式串联无法排查。
//!    曾经有一个「聚合视图 + 工作区选择器」（`tool_policy::overview` +
//!    `GET /api/tools/workspaces`）让用户在设置页挑项目改，**2026-10-04 已删除**：
//!    选择器让「改哪个项目」变成一个可以忘记的状态，用户以为在改当前项目、实际写进了别人的
//!    配置文件（见 `routes::tool_switch` 模块文档）。
//!
//! 3. **不下发 ≠ 不能执行**。执行分发（`agent::execute_tool_round`）只看工具名能否被某个
//!    分支匹配，完全不查询本轮下发了什么。因此下发侧（[`tool_catalog::apply_tool_policy`]）
//!    与执行侧（[`ToolPolicy::deny_reason`]）**必须成对拦截**，只写一边会留下
//!    「模型幻觉出未启用工具名照样执行」的旁路。MCP 侧还有一条额外要求：判定必须用
//!    **模型请求里的原始全名**（`mcp__<server>__<tool>`），因为分发就是按这个名字精确路由的
//!    （见 `agent::execute_tool_round` 的 `call_by_full_name`），把名字归一化后再判会留下绕过口。
//!
//! 4. **这是行为护栏，不是权限沙箱**。它只阻止「按名调用」这条路：`write_file` 一旦放行，
//!    模型仍可改任何文件；插件工具（`ex__*`）的副作用也不受本清单约束（它们的开关在
//!    数据目录 `plugins.json`）。
//!
//! 5. **清单必须能容纳「当前不可见的名字」**。MCP 工具集合随连接状态变化（server 断开时
//!    它的工具不在枚举里），所以读视图必须把「已配置但当前不可用」的名字**原样带出来**，
//!    否则用户一旦在这种状态下保存，那些名字就被静默抹掉了（`GET /api/tools/policy` 的
//!    `mcp_unavailable` 就是为此存在）。
//!
//! # 为什么不套用 mcp.json 的「项目覆盖全局」合并规则
//!
//! 若项目只写 `{"tools":["read_file"]}`，替换语义会得到一个只剩一个工具的空集；合并语义
//! 又会让「关掉一个工具」变成一件要写全清单的事。白名单 + 单层配置把这两条都避开了：
//! 一份文件即完整答案，改动即所见。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// 项目级工具配置文件名（位于 `<工作区根>/.coder/` 下）。
pub const CONFIG_FILE: &str = "tools.json";

/// MCP 轴的默认选择：**不裁剪**（`static: false`，全部已连接的 MCP 工具都可用）。
///
/// 与内置轴同一个口径——**声明了才收窄**。想只放行清单里的 MCP 工具：在该工作区的
/// `.coder/tools.json` 里写 `"mcp": { "static": true, "tools": ["mcp__server__tool"] }`
/// （或在设置页勾上「静态 MCP 白名单」）。
///
/// 注意它与 [`McpSelection`] 的落盘规则联动：等于默认值（`false`）时**不写进文件**，
/// 只有 `static: true` 才会被显式写出。
pub const DEFAULT_MCP_STATIC: bool = false;

/// 配置文件里的数组字段名（内置工具白名单）。
const TOOLS_KEY: &str = "tools";

/// 配置文件里的 MCP 段字段名。
const MCP_KEY: &str = "mcp";

/// MCP 段的「静态」字段名（`static` 是 Rust 关键字，故结构体字段名另取）。
const MCP_STATIC_KEY: &str = "static";

/// 「恒开、不可配置」的协议工具：它们不表达对外部世界的能力，只表达本轮的协议动作。
///
/// - `finish_task`：模型显式声明本轮可以收尾。关掉它任务不会更安全，只会让每次运行都
///   多一轮追问后仍以正文结束（见 `agent::run_exec` 的 `finish_nudge_retried` 分支）。
/// - `update_plan`：结构化任务计划，只写库不写盘。
///
/// 判据用**工具定义本身**而不是字面量，改名不会让这里失配。
pub fn protocol_names() -> Vec<String> {
    vec![
        crate::plan::tool_def_def().name,
        crate::finish::tool_def_def().name,
    ]
}

/// 受本开关管辖的内置工具名（fs/shell 工具集 + 条件性内置）。
///
/// 同样从工具定义取，不写死清单：新增一个内置工具会自动进入开关面，设置页与门禁都会
/// 认得它——避免「新工具因为没登记而默认不可用」这种只有跑真任务才暴露的缺口。
pub fn gated_names() -> Vec<String> {
    let mut names = crate::tools::BuiltinTools::builtin_tool_names();
    names.push(crate::skills::tool_def_def().name);
    names.push(crate::subagent::tool_def_def().name);
    names.push(crate::agent::mcp_reconnect_tool_def_def().name);
    names.sort();
    names.dedup();
    names
}

/// 工具所属类别（设置页分组展示用）。
pub fn group_of(name: &str) -> &'static str {
    match name {
        "read_file" | "write_file" | "edit_file" | "list_dir" | "search_code" => "文件",
        "run_command" | "run_background" | "wait_task" | "get_task_output" | "kill_task" => "命令",
        // 与人交互的工具单独成组：它不改变本机任何状态，能力属性与「文件 / 命令」都不同，
        // 混进「扩展能力」会让用户以为它和 MCP / 技能是一类东西（要不要让它提问，
        // 是一个关于「我是否愿意被打断」的偏好决定）。
        "ask_user_question" => "交互",
        _ => "扩展能力",
    }
}

/// 配置来源：项目文件，或「确实没有文件 → 默认（不裁剪）」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `<工作区根>/.coder/tools.json` 存在（不论其中是否有问题）。
    Project(PathBuf),
    /// 该工作区**根本没有**这个文件。注意：文件存在但内容有问题时**不是**这一支——
    /// 报成「无文件」会让界面显示「尚无配置」，与用户看到的事实相反，
    /// 那正是「我明明改了却没生效」最误导人的一种提示。
    Default,
}

/// 配置文件里的一处问题。
///
/// **为什么要有它**：工具开关的失效方式大多是**静默**的——旧实现整份反序列化，
/// 任一字段写错就整份丢弃、回落到三个工具（实测：某工作区把 MCP 段写成数组
/// `"mcp": []`，于是连写对的 `tools` 也一起不生效了），而用户只会看到
/// 「我把 run_command 加进去了，它还说没有这个工具」。
/// 把问题**原样带到视图与日志**，是让这种静默失效变成可自查的提示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigProblem {
    /// 出问题的字段名（`tools` / `mcp` / `<整个文件>` / 未知键）。
    pub field: String,
    /// 人可读说明：出了什么问题、这一部分被当成什么处理。
    pub detail: String,
}

impl ConfigProblem {
    fn new(field: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            detail: detail.into(),
        }
    }

    /// `字段：说明` 一行式，供日志与界面直接展示。
    pub fn line(&self) -> String {
        format!("{}：{}", self.field, self.detail)
    }
}

/// MCP 工具的启用状态：静态白名单，或「全部可用」。
#[derive(Debug, Clone)]
pub struct McpState {
    /// `true` = 只有 [`McpState::enabled`] 里的 MCP 工具可用（默认）。
    static_only: bool,
    /// 静态模式下放行的 MCP 工具全名（`mcp__<server>__<tool>`）。
    enabled: BTreeSet<String>,
}

impl McpState {
    /// 默认选择：不裁剪（见 [`DEFAULT_MCP_STATIC`]）。
    fn default_selection() -> Self {
        Self {
            static_only: DEFAULT_MCP_STATIC,
            enabled: BTreeSet::new(),
        }
    }

    pub fn is_static(&self) -> bool {
        self.static_only
    }

    /// 当前放行的 MCP 工具名（排序，确定性输出）。
    pub fn enabled(&self) -> Vec<String> {
        self.enabled.iter().cloned().collect()
    }

    /// 某个 MCP 工具是否放行。**只接受全名**（`mcp__<server>__<tool>`）。
    pub fn allows(&self, name: &str) -> bool {
        !self.static_only || self.enabled.contains(name)
    }
}

/// 一份已解析的工具策略（纯数据，便于单测与跨层传递）。
#[derive(Debug, Clone)]
pub struct ToolPolicy {
    /// 内置轴的**收窄声明**：`Some(set)` = 该工作区写了 `tools`，只放行 `set` 里的内置工具；
    /// `None` = **没有声明**（缺文件 / 缺字段）→ 全部受管辖的内置工具都放行。
    ///
    /// 用 `Option` 而不是「空集」表达「不裁剪」：空集是一次**真实**的收窄（只留协议工具），
    /// 两者混为一谈会让「没写配置」与「写了空清单」变得无法区分。
    builtin: Option<BTreeSet<String>>,
    /// MCP 工具的启用状态。独立一轴：内置白名单管不到外部工具，反之亦然。
    mcp: McpState,
    source: Source,
    /// 读配置时发现的问题（空 = 一切正常）。**必须带出来**，否则失效是静默的。
    problems: Vec<ConfigProblem>,
}

/// 配置文件里的 MCP 段（`{"static": bool, "tools": [...]}`）。
///
/// `static` **总是显式落盘**（不得加回 `skip_serializing_if`）：它旁边的 `tools` 是
/// 「`static: false` 时被忽略但保留」的，只写 `tools` 而不写 `static` 的文件在读取端无法区分
/// 「不收窄但留着清单」与「想按清单收窄（漏写了 static）」——而读取端对缺字段的推断是
/// 「有清单即收窄」，于是「收了清单但关着收窄」的配置会在存盘再读回后**自己变成收窄态**。
/// 显式写出来就消除了这个歧义；推断只服务手写文件（见 [`parse_mcp_section`]）。
///
/// `static: false` 时 `tools` 被**忽略但照样保留**在文件里：那样「临时关掉白名单」再打开时
/// 勾选不会丢。这是有意为之，不是冗余数据。
///
/// 同样**不实现 `Deserialize`**（理由见 [`ConfigFile`]）：读取一律走 [`parse_policy`]。
#[derive(Debug, Clone, Serialize)]
pub struct McpSelection {
    /// 是否收窄到 `tools` 清单。落盘总是显式写出（理由见本结构体文档）。
    #[serde(rename = "static")]
    pub static_only: bool,
    /// 静态模式下放行的 MCP 工具全名。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

impl McpSelection {
    pub fn new(static_only: bool, tools: Vec<String>) -> Self {
        Self { static_only, tools }
    }
}

impl Default for McpSelection {
    /// 默认选择：不裁剪（与 [`McpState::default_selection`] 同一口径）。
    fn default() -> Self {
        Self {
            static_only: DEFAULT_MCP_STATIC,
            tools: Vec::new(),
        }
    }
}

/// 落盘用的文件形状（**只用于写**）。
///
/// 故意**不实现 `Deserialize`**：读路径是 [`parse_policy`] 的按轴解析，而只要这个结构
/// 能反序列化，就一定有人会回到「整份反序列化」的写法——那时一个字段类型不符
/// （实测：`"mcp": []`）就会让整份配置连带丢失，而用户只看到「我改了却没生效」。
/// 去掉反序列化后，那个 bug 在编译期就不成立。
#[derive(Serialize)]
struct ConfigFile {
    /// `None` = 文件里没写这个字段 → 该轴**不裁剪**（全部内置工具可用），而不是按空集处理。
    /// 这样「写了文件但只改了别的字段」不会把工具一次性全关掉。
    #[serde(default)]
    tools: Option<Vec<String>>,
    /// `None` = 没写 MCP 段 → 默认选择（静态 + 空清单）。
    #[serde(default)]
    mcp: Option<McpSelection>,
}

/// 内置轴「不裁剪」时的全量集合 = 全部受管辖的内置工具。
///
/// 目前只在测试里用来断言「不裁剪 = 全部放行」；生产路径直接用 `builtin: None` 表达。
#[cfg(test)]
fn all_builtin() -> BTreeSet<String> {
    gated_names().into_iter().collect()
}

/// 把 JSON 数组里能当工具名用的项挑出来；顺带把非字符串项报成问题。
///
/// 不因为「有一个数字」就丢掉整个数组：丢掉整份清单正是「我写了却不生效」的成因。
fn strings_of(
    value: &serde_json::Value,
    field: &str,
    problems: &mut Vec<ConfigProblem>,
) -> Vec<String> {
    let Some(items) = value.as_array() else {
        problems.push(ConfigProblem::new(
            field,
            format!(
                "应当是字符串数组，实际是 {}。该部分按默认处理",
                json_type_name(value)
            ),
        ));
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    let mut skipped = 0usize;
    for item in items {
        match item.as_str() {
            Some(s) => out.push(s.to_string()),
            None => skipped += 1,
        }
    }
    if skipped > 0 {
        problems.push(ConfigProblem::new(
            field,
            format!("有 {skipped} 项不是字符串，已忽略；其余照常生效"),
        ));
    }
    out
}

/// JSON 值的类型名（错误提示里要说清「收到的是什么」）。
fn json_type_name(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "布尔值",
        serde_json::Value::Number(_) => "数字",
        serde_json::Value::String(_) => "字符串",
        serde_json::Value::Array(_) => "数组",
        serde_json::Value::Object(_) => "对象",
    }
}

/// 解析 `mcp` 段（宽容：写错只影响这一轴，并留下问题记录）。
fn parse_mcp_section(value: &serde_json::Value, problems: &mut Vec<ConfigProblem>) -> McpState {
    let Some(obj) = value.as_object() else {
        problems.push(ConfigProblem::new(
            MCP_KEY,
            format!(
                "应当是对象 `{{\"{MCP_STATIC_KEY}\": true, \"tools\": [\"mcp__server__tool\"]}}`，实际是 {}。\
                 该轴按默认处理（不裁剪，全部已连接的 MCP 工具可用）",
                json_type_name(value)
            ),
        ));
        return McpState::default_selection();
    };
    let tools = match obj.get(TOOLS_KEY) {
        None => Vec::new(),
        Some(v) => strings_of(v, &format!("{MCP_KEY}.{TOOLS_KEY}"), problems),
    };
    // `static` 缺字段或写错类型时：**有清单就按清单收窄**（写了清单就是想用清单），否则不裁剪。
    // 两种情况共用这一条推断，免得出现「缺字段一套规则、写错另一套」两处口径。
    let declared = match obj.get(MCP_STATIC_KEY) {
        None => None,
        Some(serde_json::Value::Bool(b)) => Some(*b),
        Some(other) => {
            problems.push(ConfigProblem::new(
                format!("{MCP_KEY}.{MCP_STATIC_KEY}"),
                format!(
                    "应当是布尔值，实际是 {}；按「有清单即收窄」处理",
                    json_type_name(other)
                ),
            ));
            None
        }
    };
    let static_only = declared.unwrap_or(!tools.is_empty());
    // 段内的未知键也点出来：写错键名（如 `enabled`）的人正是不知道它没被读。
    for key in obj.keys() {
        if key != MCP_STATIC_KEY && key != TOOLS_KEY {
            problems.push(ConfigProblem::new(
                format!("{MCP_KEY}.{key}"),
                "未知字段，已忽略（本段只认 static 与 tools）",
            ));
        }
    }
    McpState {
        static_only,
        enabled: tools
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
    }
}

/// 解析一份配置文件文本。
///
/// **两条轴各自独立解析**（而不是整份反序列化）：一处写错只影响它自己，
/// 其余部分照常生效，并留下 [`ConfigProblem`] 供视图与日志展示。
///
/// 旧实现是 `serde_json::from_str` 整份反序列化，任一字段类型不符
/// 就整份丢弃、回落到三个工具。实测（2026-10-04）某个 agent 把 MCP 段写成数组
/// `"mcp": []`，于是连写对的 `tools` 也一起不生效——用户视角是「工具开关生效有问题」。
///
/// 整份不是 JSON 时，本函数的处理与「该轴没声明收窄」一致：**不裁剪 + 记一条问题**。
/// 理由：这个文件的职责只有一个——**收窄**。收窄声明读不出来，结果就是没收窄；
/// 反向选择（清空能力）会让用户撞上一个与「删掉文件」完全不同的行为，而他并没有做任何事。
fn parse_policy(path: &Path, raw: &str) -> ToolPolicy {
    let source = Source::Project(path.to_path_buf());
    let mut problems: Vec<ConfigProblem> = Vec::new();

    let value: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            problems.push(ConfigProblem::new(
                "<整个文件>",
                format!("不是合法 JSON（{e}）。本工作区按未声明收窄处理：内置与 MCP 工具都不裁剪"),
            ));
            return ToolPolicy {
                builtin: None,
                mcp: McpState::default_selection(),
                source,
                problems,
            };
        }
    };

    let Some(obj) = value.as_object() else {
        problems.push(ConfigProblem::new(
            "<整个文件>",
            format!(
                "顶层应当是对象（形如 `{{\"{TOOLS_KEY}\": [...]}}`），实际是 {}。\
                 本工作区按未声明收窄处理",
                json_type_name(&value)
            ),
        ));
        return ToolPolicy {
            builtin: None,
            mcp: McpState::default_selection(),
            source,
            problems,
        };
    };

    // ---- 内置轴 ----
    // 没写 `tools`（`None`）=**不收窄**。这是一份合法的部分配置（例如只想收窄 MCP 轴），
    // 因此不记问题——把它报成「配置有问题」会让界面常驻一条假警告。
    let builtin: Option<BTreeSet<String>> = obj.get(TOOLS_KEY).map(|v| {
        strings_of(v, TOOLS_KEY, &mut problems)
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect()
    });

    // ---- MCP 轴（独立于上一轴）----
    let mcp = match obj.get(MCP_KEY) {
        None => McpState::default_selection(),
        Some(v) => parse_mcp_section(v, &mut problems),
    };

    // 顶层未知键：不阻止任何字段生效，但必须点出来——写错键名的人正是不知道它没被读。
    for key in obj.keys() {
        if key != TOOLS_KEY && key != MCP_KEY {
            problems.push(ConfigProblem::new(
                key.clone(),
                format!("未知的顶层字段，已忽略（本文件只认 {TOOLS_KEY} 与 {MCP_KEY}）"),
            ));
        }
    }

    for p in &problems {
        tracing::warn!(path = %path.display(), "项目工具配置有问题：{}", p.line());
    }

    ToolPolicy {
        builtin,
        mcp,
        source,
        problems,
    }
}

impl ToolPolicy {
    /// 没有配置文件（或该轴未声明）时的取值：**两条轴都不裁剪**。
    ///
    /// 即「能力默认全开，用户显式收窄」：用户不写这个文件时，工具集合就是内置全量；
    /// 想要更小的集合就自己写一份 `tools` 数组。
    pub fn default_open() -> Self {
        Self {
            builtin: None,
            mcp: McpState::default_selection(),
            source: Source::Default,
            problems: Vec::new(),
        }
    }

    /// **仅测试用**：内置轴只放行 `names`、MCP 轴为静态空清单的「已收窄」策略。
    ///
    /// 生产路径不需要它——收窄态一律经 [`save`] + [`resolve`] 从文件读出来，
    /// 造一个假策略只为了让「收窄后集合逐字不变」这类断言不必碰磁盘。
    #[cfg(test)]
    pub fn restricted_to(names: &[&str]) -> Self {
        Self {
            builtin: Some(names.iter().map(|s| s.to_string()).collect()),
            mcp: McpState {
                static_only: true,
                enabled: BTreeSet::new(),
            },
            source: Source::Default,
            problems: Vec::new(),
        }
    }

    /// 读配置时发现的问题（空 = 一切正常）。
    pub fn problems(&self) -> &[ConfigProblem] {
        &self.problems
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// 配置文件路径（若来源是项目文件）。
    pub fn config_path(&self) -> Option<&Path> {
        match &self.source {
            Source::Project(p) => Some(p.as_path()),
            Source::Default => None,
        }
    }

    /// 当前放行的内置工具名（排序，确定性输出）。
    ///
    /// 未裁剪时返回**全部受管辖的内置工具**（不是空集）：界面按它渲染勾选态与计数，
    /// 返回空集会让面板显示「一个都没启用」——与「默认全开」正好相反。
    pub fn enabled(&self) -> Vec<String> {
        match &self.builtin {
            Some(set) => set.iter().cloned().collect(),
            None => {
                let mut all: Vec<String> = gated_names();
                all.sort();
                all.dedup();
                all
            }
        }
    }

    /// MCP 轴的启用状态（视图、提示词与端点都要用）。
    pub fn mcp(&self) -> &McpState {
        &self.mcp
    }

    /// 内置工具轴是否被收窄（写了 `tools` 且漏掉了某个受管辖工具）。
    fn builtin_restricted(&self) -> bool {
        match &self.builtin {
            None => false,
            Some(set) => gated_names().into_iter().any(|n| !set.contains(&n)),
        }
    }

    /// 是否对工具做了任何裁剪（内置或 MCP 任一轴）。
    ///
    /// 决定要不要往系统提示词里写那段说明、以及下发侧要不要过滤：全量启用时一个字都不加，
    /// 描述一个不存在的限制只会让模型分神（与 [`crate::run_mode::RunMode::notice`] 同口径）。
    ///
    /// **MCP 轴必须计入**：否则「内置全开 + MCP 静态空清单」时 `is_restrictive()` 为假，
    /// 下发侧会提前 return，白名单形同不存在（这是本功能最容易漏的一处）。
    pub fn is_restrictive(&self) -> bool {
        self.builtin_restricted() || self.mcp.static_only
    }

    /// 某工具是否放行。
    ///
    /// 四类工具判据不同，必须按前缀与协议名单分流：
    /// - MCP 工具（`mcp__*`）→ 按 [`McpState`] 判定（静态模式下只有清单内放行）；
    /// - 插件工具（`ex__*`）→ 一律放行，开关在 `plugins.json`；
    /// - 协议工具（`finish_task` / `update_plan`）→ 一律放行；
    /// - 其余按内置轴判定：**没有 `tools` 声明（`None`）就一律放行**；有声明则查表。
    ///   未登记的名字在未收窄时放行是有意的：执行分发会回一句准确的「未知工具: xxx」，
    ///   比在这里笼统地说「本工作区未启用」更准确（后者会让模型以为是自己被关了权限，
    ///   于是开始找替代工具）。
    pub fn is_allowed(&self, name: &str) -> bool {
        if Self::is_plugin(name) {
            return true;
        }
        if Self::is_mcp(name) {
            return self.mcp.allows(name);
        }
        if protocol_names().iter().any(|p| p == name) {
            return true;
        }
        match &self.builtin {
            None => true,
            Some(set) => set.contains(name),
        }
    }

    /// MCP 工具（`mcp__<server>__<tool>`）。
    pub fn is_mcp(name: &str) -> bool {
        name.starts_with(crate::mcp::TOOL_PREFIX)
    }

    /// 插件工具（`ex__<plugin>__<tool>`）：不受本清单约束。
    pub fn is_plugin(name: &str) -> bool {
        name.starts_with(crate::plugins::TOOL_PREFIX)
    }

    /// 执行期的拒绝理由（`None` = 放行）。
    ///
    /// 文案要给模型「下一步怎么办」：列出当前可用的工具，否则它只看到一句「未启用」，
    /// 会在同一轮里继续换着花样试。
    pub fn deny_reason(&self, name: &str) -> Option<String> {
        if self.is_allowed(name) {
            return None;
        }
        if Self::is_mcp(name) {
            return Some(self.mcp_deny_reason(name));
        }
        let enabled = self.enabled().join(", ");
        let enabled = if enabled.is_empty() {
            "（无）".to_string()
        } else {
            enabled
        };
        Some(format!(
            "工具 {name} 在本工作区未启用（`.coder/{CONFIG_FILE}` 的 `{TOOLS_KEY}` 数组里没有它）。\
             当前启用的内置工具：{enabled}。\
             请改用已启用的工具完成工作；确实需要更多能力时，如实告知用户由其在设置页的「工具」分区开启，\
             或让用户直接执行该操作。"
        ))
    }

    /// MCP 工具被拒时的说明。
    ///
    /// 必须区别于内置工具那条：模型看到的名字来自外部 server，它需要知道**这是本工作区的
    /// 白名单**（而不是「宿主没有这个 server / 连接坏了」），否则会去试别的 server 或反复重连。
    fn mcp_deny_reason(&self, name: &str) -> String {
        let enabled = if self.mcp.enabled.is_empty() {
            "（无）".to_string()
        } else {
            self.mcp
                .enabled
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            "MCP 工具 {name} 不在本工作区的 MCP 白名单里（`.coder/{CONFIG_FILE}` 的 \
             `{MCP_KEY}.{MCP_STATIC_KEY}` 为 true，只有清单内的 MCP 工具可用）。当前启用的 MCP 工具：{enabled}。\
             请改用已启用的工具完成工作；确实需要它时，如实告知用户由其在「设置 → 工具 → MCP」勾选，\
             或把「静态 MCP」关掉（关掉后已连接 server 的 MCP 工具全部可用）。"
        )
    }

    /// 系统提示词里的能力声明（未裁剪时返回 `None`，一个字都不加）。
    ///
    /// 各段只说各自那一轴：内置白名单、MCP 白名单、插件不受约束。某一轴未裁剪时**不写**那一轴
    /// ——描述一个不存在的限制只会让模型分神。
    pub fn notice(&self) -> Option<String> {
        if !self.is_restrictive() {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        if self.builtin_restricted() {
            parts.push(format!(
                "本工作区的**内置**工具受 `.coder/{CONFIG_FILE}` 的 `{TOOLS_KEY}` 数组收窄，当前启用：{}。\
                 未列出的内置工具不会下发给你，调用也会被宿主拒绝——不要靠试错去猜边界。",
                {
                    let enabled = self.enabled().join(", ");
                    if enabled.is_empty() {
                        "（无内置工具）".to_string()
                    } else {
                        enabled
                    }
                }
            ));
        }
        if self.mcp.static_only {
            parts.push(format!(
                "**MCP 工具**同样受该文件的 `{MCP_KEY}` 段约束（静态白名单），当前启用：{}。\
                 未列出的 MCP 工具不会下发给你，调用也会被拒绝；不要靠试错去猜边界。",
                if self.mcp.enabled.is_empty() {
                    "（无 MCP 工具）".to_string()
                } else {
                    self.mcp
                        .enabled
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ));
        }
        parts.push("插件工具（`ex__` 前缀）不受本清单约束，其副作用由各自提供方决定。".to_string());
        Some(parts.join(""))
    }
}
/// 某工作区的配置文件路径（不论是否存在）。
pub fn config_path(cwd: &str) -> PathBuf {
    Path::new(cwd)
        .join(crate::paths::PROJECT_CONFIG_DIR)
        .join(CONFIG_FILE)
}

/// 本工作区工具配置的**文件指纹**，用于「改过才重建工具集合」的变更检测。
///
/// 与 `mcp.json` / `plugins.json` 的热重载共用同一原语（[`crate::hot_reload::fingerprint_of`]）：
/// 只做一次 `metadata`，**不读盘、不解析**。agent 的每个工具轮都会查它一次，
/// 所以稳态开销必须可忽略；只有指纹真的变了才值得重建下发集合
/// （重建要克隆全部 MCP / 插件定义并序列化缓存键）。
///
/// 判定「变过」用（mtime, 大小）而不是内容 hash：配置文件是几行 JSON，人手动保存、
/// 或经 `POST /api/tools/policy` 落盘，两者都会改动 mtime；不需要知道「变了什么」。
pub fn fingerprint(cwd: &str) -> crate::hot_reload::FileFingerprint {
    crate::hot_reload::fingerprint_of(&config_path(cwd))
}

/// 读取并解析某工作区的策略。**读不到就按「未声明收窄」处理**：
///
/// - 文件不存在（最常见）→ [`ToolPolicy::default_open`]，与「没写配置」同义；
/// - 文件存在但读失败（权限、目录已删除等）→ 同上，并记一条 warn 日志。
///
/// 为什么不再像旧实现那样「回落到只有三个工具」：本文件的职责是**可选地收窄**，而默认状态
/// 本身就是全开。读不到收窄声明 → 就是没收窄；反过来把全部能力清空，会让用户撞上一个
/// 与「删掉文件」截然不同的行为，而他只是写坏了一个字段（问题仍会经
/// [`ToolPolicy::problems`] 报到界面，不会静默）。
pub fn resolve(cwd: &str) -> ToolPolicy {
    let path = config_path(cwd);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %path.display(), "读取项目工具配置失败，按不裁剪处理: {e:#}");
            }
            return ToolPolicy::default_open();
        }
    };
    // 与 mcp.json / plugins.json 同一解码入口：记事本存出的 UTF-8 BOM / UTF-16 文件
    // 用 `read_to_string` 会当成解析失败，症状是「明明写了 run_command 却用不了」
    // （数据目录的 mcp.json 就因 BOM 整份被静默丢弃过，见 hard_facts 的编码条目）。
    let raw = crate::tools::encoding::decode_file_bytes(&bytes).text;
    parse_policy(&path, &raw)
}

/// 校验并写入某工作区的 `.coder/tools.json`（内置清单 + MCP 段）。
///
/// 写入的是一份**当前状态的完整快照**（整份覆盖）：写出来的 `tools` 数组从此成为该项目的
/// 启用清单，将来新增的内置工具**不会**自动包含在内——这是「显式清单」的应有之义，
/// 界面上必须说清。
///
/// 内置名只接受受管辖的内置工具：写进一个不认识的名字在清单语义下毫无作用，
/// 却会让用户以为「我开启了它」。这里直接报错，让错误停在保存那一刻。
/// 插件工具名同理拒绝（它们的开关在 `plugins.json`）。
///
/// MCP 名只校验**前缀**（`mcp__`）：它们的集合由外部 server 在运行时决定，
/// 此刻连不上的 server 的工具也必须能写进去（否则用户在断连状态下一保存就把勾选抹了），
/// 因此这里不做「是否已连接」的存在性校验。
///
/// **调用方必须先确认目录存在**（`routes::tool_switch::require_cwd`）：对不存在的目录写
/// 会凭空造出 `.coder/` 骨架——在「工作区已被删、该会话只读」的状态下那是最不该发生的事。
pub fn save(cwd: &str, tools: &[String], mcp: &McpSelection) -> Result<PathBuf, String> {
    let path = config_path(cwd);
    let gated = gated_names();
    let mut normalized: Vec<String> = Vec::with_capacity(tools.len());
    for name in tools {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if ToolPolicy::is_mcp(name) {
            return Err(format!(
                "{name} 是 MCP 工具，请写进 `{MCP_KEY}.tools`（`tools` 数组只放内置工具）"
            ));
        }
        if ToolPolicy::is_plugin(name) {
            return Err(format!(
                "{name} 是插件工具，不受本清单约束；请在 plugins.json 里启停它"
            ));
        }
        if !gated.iter().any(|g| g == name) {
            return Err(format!(
                "未知工具名 {name}。可开启的内置工具：{}",
                gated.join(", ")
            ));
        }
        normalized.push(name.to_string());
    }
    normalized.sort();
    normalized.dedup();

    let mut mcp_tools: Vec<String> = Vec::with_capacity(mcp.tools.len());
    for name in &mcp.tools {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if !ToolPolicy::is_mcp(name) {
            return Err(format!(
                "MCP 白名单只接受 `mcp__<server>__<tool>` 形式的名字，收到 {name}"
            ));
        }
        mcp_tools.push(name.to_string());
    }
    mcp_tools.sort();
    mcp_tools.dedup();

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    }
    let body = serde_json::to_string_pretty(&ConfigFile {
        tools: Some(normalized),
        mcp: Some(McpSelection::new(mcp.static_only, mcp_tools)),
    })
    .map_err(|e| e.to_string())?;
    // 写临时文件再 rename：本仓的看门狗可能在任意时刻重启进程，半截 JSON 会让下次
    // `resolve` 直接落到最小默认（用户视角是「我勾的全没了」）。
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body.as_bytes())
        .map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换 {} 失败: {e}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("coder-toolpolicy-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 默认取值是这个改动的**主要交付物**：没写配置的工作区**不裁剪**任何工具。
    #[test]
    fn 无配置文件时全部受管辖工具都放行() {
        let dir = temp_dir("default");
        let policy = resolve(dir.to_str().unwrap());
        let mut want = gated_names();
        want.sort();
        assert_eq!(policy.enabled(), want, "缺文件 = 不裁剪");
        assert_eq!(policy.source(), &Source::Default);
        assert!(policy.config_path().is_none());
        for name in gated_names() {
            assert!(policy.is_allowed(&name), "{name} 默认必须放行");
            assert!(policy.deny_reason(&name).is_none());
        }
        assert!(!policy.is_restrictive(), "默认不是收窄态");
        assert!(policy.notice().is_none(), "未裁剪时不得描述任何限制");
        // 未收窄时连不认识的名字也放行：让执行分发回一句准确的「未知工具」，
        // 比在这里笼统地说「本工作区未启用」准确（后者会让模型以为是自己被关了权限）。
        assert!(policy.is_allowed("no_such_tool"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 两条轴的默认值都是「不裁剪」，而且这是**公开契约**（后端视图与前端文案都引用它）。
    #[test]
    fn 两条轴的默认都是不裁剪() {
        assert!(
            !McpSelection::default().static_only,
            "MCP 轴的默认必须是不裁剪（static = false；缺字段也按它处理）"
        );
        let p = ToolPolicy::default_open();
        assert!(!p.is_restrictive(), "默认不是收窄态");
        assert!(p.is_allowed("mcp__任意__工具"), "MCP 默认放行");
        assert!(p.is_allowed("ex__插件__工具"), "插件本就不受本清单约束");
        assert!(p.problems().is_empty(), "默认态不该自带问题记录");
    }

    #[test]
    fn 协议工具恒开() {
        let dir = temp_dir("protocol");
        save(dir.to_str().unwrap(), &[], &McpSelection::default()).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert!(policy.enabled().is_empty());
        for name in protocol_names() {
            assert!(policy.is_allowed(&name), "协议工具 {name} 必须恒开");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 默认口径：**MCP 轴也不裁剪**，插件工具不受本清单约束。
    ///
    /// 两个方向都要钉住：
    /// - MCP 默认**放行**（收窄必须显式写 `mcp.static: true`）；
    /// - 插件默认放行（它的开关在 `plugins.json`，本清单管不着）。
    ///
    /// 收窄态的拒绝文案（「MCP 白名单 / 静态 MCP」那句）在
    /// `静态模式只放行清单内的mcp工具` 里断言。
    #[test]
    fn 默认不裁剪mcp且插件不受约束() {
        let policy = ToolPolicy::default_open();
        for name in ["mcp__github__list_issues", "mcp__browser__navigate"] {
            assert!(policy.is_allowed(name), "默认必须放行 {name}");
            assert!(policy.deny_reason(name).is_none());
        }
        assert!(policy.is_allowed("ex__myplugin__do_thing"));
        assert!(!policy.is_restrictive(), "两条轴都不裁剪");
    }

    /// 不裁剪态的 MCP：清单**忽略但保留**（切回收窄时勾选不丢），且 `static` 必须显式落盘。
    ///
    /// 为什么必须显式写 `false`（实测踩过）：读取端对「`static` 缺字段」的推断是
    /// **有清单即收窄**（服务手写配置），于是「收了清单但关着收窄」的文件存盘再读回后会
    /// 自己变成收窄态——那正是本用例第一版实现过的 bug。
    #[test]
    fn 不裁剪时全部mcp放行且清单仍保留() {
        let dir = temp_dir("mcp-off");
        let sel = McpSelection::new(false, vec!["mcp__github__list_issues".into()]);
        save(dir.to_str().unwrap(), &["read_file".into()], &sel).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert!(!policy.mcp().is_static());
        // 清单里的、没写进清单的、以及将来才存在的 server 的工具，全部放行
        for name in [
            "mcp__github__list_issues",
            "mcp__browser__navigate",
            "mcp__某个以后才会连上的_server__x",
        ] {
            assert!(policy.is_allowed(name), "{name} 应放行");
            assert!(policy.deny_reason(name).is_none());
        }
        // 清单照样留在文件里（切回收窄时勾选不丢），且 `static` 必须显式写出来
        assert_eq!(policy.mcp().enabled(), vec!["mcp__github__list_issues"]);
        let raw = std::fs::read_to_string(config_path(dir.to_str().unwrap())).unwrap();
        assert!(
            raw.contains("\"static\": false"),
            "static 必须显式落盘（否则读回时会被「有清单即收窄」的推断翻成收窄态）: {raw}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 静态模式下：清单内放行、清单外拒绝，且内置白名单与 MCP 白名单互不影响。
    #[test]
    fn 静态模式只放行清单内的mcp工具() {
        let dir = temp_dir("mcp-static");
        let sel = McpSelection::new(true, vec!["mcp__github__list_issues".into()]);
        save(
            dir.to_str().unwrap(),
            &["read_file".into(), "run_command".into()],
            &sel,
        )
        .unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert!(policy.mcp().is_static());
        assert!(policy.is_allowed("mcp__github__list_issues"));
        assert!(!policy.is_allowed("mcp__browser__navigate"));
        assert!(!policy.is_allowed("mcp__github__create_issue"));
        // 两条轴互不影响：内置按内置清单、MCP 按 MCP 清单
        assert!(policy.is_allowed("run_command"));
        assert!(!policy.is_allowed("write_file"));
        // 拒绝文案要列出当前启用的 MCP 工具（模型据此换方案，而不是反复试）
        let reason = policy.deny_reason("mcp__browser__navigate").unwrap();
        assert!(
            reason.contains("mcp__github__list_issues"),
            "要列出可用项: {reason}"
        );
        assert!(!reason.contains("（无）"), "有可用项时不得说「（无）」");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 只裁 MCP、内置全开时，`is_restrictive()` 也必须为真。
    ///
    /// 少了它，下发侧 `apply_tool_policy` 会提前 return，MCP 白名单形同不存在——
    /// 而这也正是「内置没裁过」时最容易漏的一处。
    #[test]
    fn 只裁mcp也算裁剪() {
        let dir = temp_dir("mcp-only");
        let all_builtin: Vec<String> = gated_names();
        save(
            dir.to_str().unwrap(),
            &all_builtin,
            &McpSelection::new(true, Vec::new()),
        )
        .unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert!(!policy.builtin_restricted(), "前提：内置工具全开");
        assert!(policy.is_restrictive(), "MCP 静态空清单必须算作裁剪");
    }

    /// 提示词只说各自那一轴：内置全开时不写内置那段，且**不得**再声称「MCP 不受约束」。
    #[test]
    fn 提示词分轴说明且不再声称mcp不受约束() {
        let dir = temp_dir("mcp-notice");
        // 内置全开 + MCP 静态空清单 → 只应有 MCP 段 + 插件段
        save(
            dir.to_str().unwrap(),
            &gated_names(),
            &McpSelection::new(true, Vec::new()),
        )
        .unwrap();
        let notice = resolve(dir.to_str().unwrap()).notice().unwrap();
        assert!(notice.contains("MCP"), "要点名 MCP 轴: {notice}");
        assert!(
            notice.contains("（无 MCP 工具）"),
            "要如实说当前为空: {notice}"
        );
        assert!(
            !notice.contains("**内置**工具受"),
            "内置未裁剪时不得描述那个限制: {notice}"
        );
        assert!(
            !notice.contains("MCP 与插件工具不受"),
            "旧的『MCP 不受清单约束』说法必须消失（它已不成立）: {notice}"
        );
        assert!(notice.contains("插件工具"), "插件那一句仍要有: {notice}");

        // 两轴都裁 → 两段都在
        save(
            dir.to_str().unwrap(),
            &["read_file".into()],
            &McpSelection::new(true, vec!["mcp__github__list_issues".into()]),
        )
        .unwrap();
        let notice = resolve(dir.to_str().unwrap()).notice().unwrap();
        assert!(notice.contains("**内置**工具受"), "内置段要在: {notice}");
        assert!(
            notice.contains("mcp__github__list_issues"),
            "要列出 MCP 白名单: {notice}"
        );

        // 两轴都不裁 → 一个字都不加
        save(
            dir.to_str().unwrap(),
            &gated_names(),
            &McpSelection::new(false, Vec::new()),
        )
        .unwrap();
        assert!(
            resolve(dir.to_str().unwrap()).notice().is_none(),
            "全不裁时不得描述任何限制"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 老配置文件（只有 `tools` 字段）读回来：内置轴按 `tools` 收窄（语义不变），
    /// MCP 段未声明 → **不裁剪**。
    ///
    /// 这是**行为变更的显式记录**：MCP 默认从「静态空清单（全禁）」翻成「不裁剪（全开）」，
    /// 所以早于本次改动写下的配置会多出一批 MCP 能力；要恢复旧口径就写
    /// `"mcp": { "static": true }`。
    #[test]
    fn 老配置只有tools字段时mcp不裁剪() {
        let dir = temp_dir("mcp-legacy");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(
            dir.join(".coder").join(CONFIG_FILE),
            r#"{"tools":["read_file","run_command"]}"#,
        )
        .unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(policy.enabled(), vec!["read_file", "run_command"]);
        assert!(!policy.mcp().is_static(), "缺 mcp 段 → 不裁剪");
        assert!(policy.mcp().enabled().is_empty());
        assert!(policy.is_allowed("mcp__github__x"));
        // 内置轴确实收窄了（这条是本次未改动的旧语义）
        assert!(!policy.is_allowed("list_dir"));
        assert!(policy.is_restrictive(), "内置轴收窄即算收窄");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 落盘格式对外契约：`static` **两个方向都显式写出**（`false` 与 `true`），
    /// 因为缺字段的含义是「未声明」（读取端会按「有清单即收窄」推断）。
    #[test]
    fn 落盘格式显式写出static两个方向() {
        let dir = temp_dir("mcp-format");
        save(
            dir.to_str().unwrap(),
            &["read_file".into()],
            &McpSelection::new(false, vec!["mcp__a__b".into()]),
        )
        .unwrap();
        let raw = std::fs::read_to_string(config_path(dir.to_str().unwrap())).unwrap();
        assert!(raw.contains("\"mcp\""), "要有 mcp 段: {raw}");
        assert!(raw.contains("mcp__a__b"), "要写出 MCP 清单: {raw}");
        assert!(
            raw.contains("\"static\": false"),
            "不收窄也要显式写出 static=false（否则读回时会被推断成收窄）: {raw}"
        );
        let back = resolve(dir.to_str().unwrap());
        assert!(!back.mcp().is_static() && back.is_allowed("mcp__a__b"));

        // 收窄方向
        save(
            dir.to_str().unwrap(),
            &["read_file".into()],
            &McpSelection::new(true, vec!["mcp__a__b".into()]),
        )
        .unwrap();
        let raw = std::fs::read_to_string(config_path(dir.to_str().unwrap())).unwrap();
        assert!(
            raw.contains("\"static\": true"),
            "收窄必须显式落盘 static=true: {raw}"
        );
        let back = resolve(dir.to_str().unwrap());
        assert!(back.mcp().is_static() && back.is_allowed("mcp__a__b"));
        assert!(!back.is_allowed("mcp__other__x"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 写入校验：MCP 清单只接受 `mcp__` 前缀，内置数组拒绝 MCP 名。
    #[test]
    fn 保存分别校验两条轴的命名空间() {
        let dir = temp_dir("mcp-reject");
        let cwd = dir.to_str().unwrap();
        // 内置数组里写 MCP 名 → 拒绝（并指出该写哪儿）
        let e = save(cwd, &["mcp__github__x".into()], &McpSelection::default()).unwrap_err();
        assert!(e.contains("mcp.tools"), "要指出正确位置: {e}");
        // MCP 清单里写非 mcp__ 前缀 → 拒绝
        for bad in ["read_file", "ex__plugin__x", "github__x"] {
            let e = save(cwd, &[], &McpSelection::new(true, vec![bad.to_string()])).unwrap_err();
            assert!(e.contains("mcp__<server>__<tool>"), "文案: {e}");
        }
        // 被拒时不得留下半截文件
        assert!(!config_path(cwd).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// MCP 清单去重排序（落盘顺序稳定，两次保存同内容不产生 diff）。
    #[test]
    fn mcp清单去重排序() {
        let dir = temp_dir("mcp-norm");
        save(
            dir.to_str().unwrap(),
            &[],
            &McpSelection::new(
                true,
                vec![" mcp__b__x ".into(), "mcp__a__y".into(), "mcp__b__x".into()],
            ),
        )
        .unwrap();
        assert_eq!(
            resolve(dir.to_str().unwrap()).mcp().enabled(),
            vec!["mcp__a__y", "mcp__b__x"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 读取宽容：手改文件时多写一个怪名字不该让整份配置失效（它只会永不匹配）。
    #[test]
    fn 手改的怪名字只影响它自己() {
        let dir = temp_dir("mcp-handwritten");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(
            dir.join(".coder").join(CONFIG_FILE),
            r#"{"tools":["read_file"],"mcp":{"static":true,"tools":["not-an-mcp-name","mcp__a__b"]}}"#,
        )
        .unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(policy.enabled(), vec!["read_file"]);
        assert!(policy.is_allowed("mcp__a__b"));
        assert!(!policy.is_allowed("not-an-mcp-name"));
        assert!(!policy.is_allowed("mcp__other__x"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 回归：**一个字段写错，不得让整份配置失效**。
    ///
    /// 实测来源（2026-10-04，`D:/MyFiles/workspace/go/octopus/.coder/tools.json`）：某个
    /// agent 为了「规避键名不确定」同时写了 `tools` 与 `builtin` 两个键，并把 MCP 段写成
    /// `"mcp": []`（数组）。旧实现整份反序列化，`[]` 无法变成
    /// `Option<McpSelection>` → **整个文件解析失败** → 回落到最小默认（只有三个工具）。
    /// 用户视角就是「我明明把 run_command 加进去了，它还是说没有这个工具」——
    /// 也就是「工具开关生效有问题」。
    ///
    /// 修法：两条轴**各自独立解析**，一处坏只影响它自己，并把问题原样报出来。
    /// 本用例同时钉住三件事：`tools` 生效、未知键被报告、MCP 段的问题被报告。
    #[test]
    fn 一个字段写错不影响另一条轴() {
        let dir = temp_dir("partial-bad");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(
            dir.join(".coder").join(CONFIG_FILE),
            r#"{
  "tools": ["list_dir","read_file","write_file","edit_file","run_command","run_background"],
  "builtin": ["list_dir","read_file"],
  "mcp": []
}"#,
        )
        .unwrap();

        let policy = resolve(dir.to_str().unwrap());
        // ① tools 轴必须照常生效（这是用户的真实意图，不能被 mcp 段带崩）
        assert_eq!(
            policy.enabled(),
            vec![
                "edit_file",
                "list_dir",
                "read_file",
                "run_background",
                "run_command",
                "write_file"
            ],
            "tools 数组必须生效"
        );
        assert!(policy.is_allowed("run_command"), "写进白名单的工具必须可用");
        // ② MCP 段写错 → 只有该段回落默认（不裁剪），并报出问题
        assert!(!policy.mcp().is_static());
        assert!(policy.mcp().enabled().is_empty());
        assert!(policy.is_allowed("mcp__github__x"));
        let problems = policy.problems();
        assert!(
            problems.iter().any(|p| p.field == "mcp"),
            "MCP 段的问题必须被报出来: {problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.field == "builtin"),
            "未知键（builtin）也要点出来，否则用户永远不知道它没被读: {problems:?}"
        );
        // ③ 文件确实存在 → 来源必须是 project（旧实现在这里报 default，
        //    界面显示「尚无文件，用内置最小默认」，与用户看到的事实矛盾）
        assert_eq!(
            policy.source(),
            &Source::Project(config_path(dir.to_str().unwrap())),
            "文件存在就不能报「无配置文件」"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 整份文件不是 JSON 时，同样要报出问题（而不是静默按默认处理）。
    ///
    /// 收窄声明读不出来 → 就是未收窄（与删掉文件同义），而不是把能力清空。
    #[test]
    fn 非法json也记下问题() {
        let dir = temp_dir("invalid-json-problem");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), "{ not json").unwrap();
        let policy = resolve(dir.to_str().unwrap());
        let mut want = gated_names();
        want.sort();
        assert_eq!(policy.enabled(), want, "读不出收窄声明 = 未收窄");
        assert!(!policy.is_restrictive());
        assert!(
            !policy.problems().is_empty(),
            "解析失败必须留下问题记录，否则用户只会看到「没生效」"
        );
        assert_eq!(
            policy.source(),
            &Source::Project(config_path(dir.to_str().unwrap()))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 无文件 / 配置正常时 `problems` 必须为空——否则界面会常驻一条假警告。
    #[test]
    fn 正常配置没有问题记录() {
        let dir = temp_dir("no-problems");
        assert!(
            resolve(dir.to_str().unwrap()).problems().is_empty(),
            "无文件时不该有问题记录"
        );
        save(
            dir.to_str().unwrap(),
            &["read_file".into()],
            &McpSelection::new(false, Vec::new()),
        )
        .unwrap();
        assert!(
            resolve(dir.to_str().unwrap()).problems().is_empty(),
            "自己写出的文件必须能被自己无误解析"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 写了清单就按清单来() {
        let dir = temp_dir("written");
        save(
            dir.to_str().unwrap(),
            &["read_file".into(), "run_command".into()],
            &McpSelection::default(),
        )
        .unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(policy.enabled(), vec!["read_file", "run_command"]);
        assert!(policy.is_allowed("run_command"));
        assert!(!policy.is_allowed("write_file"));
        assert_eq!(
            policy.source(),
            &Source::Project(config_path(dir.to_str().unwrap()))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 落盘格式是这个功能的对外契约，用户会手改，钉住一次防漂移。
    #[test]
    fn 落盘是含tools数组的json() {
        let dir = temp_dir("format");
        let path = save(
            dir.to_str().unwrap(),
            &["list_dir".into()],
            &McpSelection::default(),
        )
        .unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"tools\""));
        assert!(raw.contains("list_dir"));
        assert_eq!(path, config_path(dir.to_str().unwrap()));
        assert_eq!(path.file_name().unwrap(), CONFIG_FILE);
        assert_eq!(path.parent().unwrap().file_name().unwrap(), ".coder");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 文件存在但没写 `tools` 字段 = 该轴**未收窄**（不记问题：这是合法的部分配置，
    /// 例如只想收窄 MCP 轴），且来源仍必须是 project。
    #[test]
    fn 缺tools字段等于未收窄() {
        let dir = temp_dir("missingkey");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), r#"{"other":1}"#).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        let mut want = gated_names();
        want.sort();
        assert_eq!(policy.enabled(), want, "缺 tools 字段 = 该轴未收窄");
        assert!(!policy.is_restrictive());
        assert!(policy.config_path().is_some(), "文件存在就必须报项目来源");
        // 未知键要报出来（写错键名是常见形态），但不影响任何一条轴生效
        assert!(
            policy.problems().iter().any(|p| p.field == "other"),
            "未知键必须上报: {:?}",
            policy.problems()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 配置损坏时**不再清空能力**：本文件的职责只是可选收窄，读不出来就是没收窄，
    /// 并记下问题（界面与日志都能看到）。
    ///
    /// 旧行为（回落到三个工具）会让用户撞上一个与「删掉文件」截然不同的状态，
    /// 而他只是写坏了一个字段。
    #[test]
    fn 损坏的json不裁剪但记下问题() {
        let dir = temp_dir("broken");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), "{ not json").unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert!(!policy.is_restrictive());
        assert!(policy.is_allowed("run_command"));
        assert!(!policy.problems().is_empty(), "不能静默");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 手改配置是最常见的写入口，记事本默认可能加 BOM、甚至存成 UTF-16。
    /// 这类文件必须照常生效——否则症状是「写了 run_command 却用不了」，
    /// 而数据目录的 `mcp.json` 正因为同样的问题被整份静默丢弃过。
    #[test]
    fn 带bom与utf16的配置照常解析() {
        let dir = temp_dir("bom");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        let file = dir.join(".coder").join(CONFIG_FILE);
        let json = r#"{"tools":["read_file","run_command"]}"#;

        let mut utf8bom = vec![0xEF, 0xBB, 0xBF];
        utf8bom.extend(json.as_bytes());
        std::fs::write(&file, &utf8bom).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["read_file", "run_command"],
            "UTF-8 BOM 不得让配置退回最小默认"
        );

        let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
        for unit in json.encode_utf16() {
            utf16.extend(unit.to_le_bytes());
        }
        std::fs::write(&file, &utf16).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["read_file", "run_command"],
            "UTF-16LE 不得让配置退回最小默认"
        );
        assert!(policy.config_path().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 保存拒绝未知工具名与外部工具名() {
        let dir = temp_dir("reject");
        assert!(save(
            dir.to_str().unwrap(),
            &["no_such_tool".into()],
            &McpSelection::default()
        )
        .is_err());
        // MCP 名写进内置 `tools` 数组必须被拒（它该进 `mcp.tools`）
        assert!(save(
            dir.to_str().unwrap(),
            &["mcp__github__x".into()],
            &McpSelection::default()
        )
        .is_err());
        // 被拒时不得留下半截文件
        assert!(!config_path(dir.to_str().unwrap()).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 保存对输入去空白去重并排序() {
        let dir = temp_dir("norm");
        save(
            dir.to_str().unwrap(),
            &[
                " run_command ".into(),
                "read_file".into(),
                "run_command".into(),
            ],
            &McpSelection::default(),
        )
        .unwrap();
        assert_eq!(
            resolve(dir.to_str().unwrap()).enabled(),
            vec!["read_file", "run_command"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 裁剪状态决定提示词与拒绝文案() {
        let minimal = ToolPolicy::restricted_to(&["read_file"]);
        assert!(minimal.is_restrictive());
        let n = minimal.notice().unwrap();
        assert!(n.contains(".coder/tools.json"));
        assert!(n.contains("read_file"));
        assert!(n.contains("MCP"));
        let all = ToolPolicy::default_open();
        assert!(!all.is_restrictive());
        assert!(all.notice().is_none(), "全量启用时不得描述一个不存在的限制");
        assert_eq!(
            all.enabled(),
            all_builtin().into_iter().collect::<Vec<_>>(),
            "不裁剪时 enabled() 必须列出全部受管辖工具（面板按它渲染勾选态）"
        );

        let deny = minimal.deny_reason("run_command").unwrap();
        assert!(deny.contains("run_command"));
        assert!(deny.contains("read_file"), "拒绝理由要列出可用工具");
        assert!(minimal.deny_reason("read_file").is_none());
        // 文案要能读：模型会把它当说明看，出现「。。」或空占位就说明拼接写错了
        for bad in ["。。", "）。。", "：。"] {
            assert!(!deny.contains(bad), "拒绝文案含拼接残留 {bad:?}: {deny}");
        }
        let empty = ToolPolicy {
            builtin: Some(BTreeSet::new()),
            mcp: McpState::default_selection(),
            source: Source::Default,
            problems: Vec::new(),
        };
        let deny_empty = empty.deny_reason("read_file").unwrap();
        assert!(
            deny_empty.contains("（无）"),
            "无可用工具时要如实说明: {deny_empty}"
        );
        for bad in ["。。", "：。"] {
            assert!(
                !deny_empty.contains(bad),
                "拒绝文案含拼接残留 {bad:?}: {deny_empty}"
            );
        }
    }

    /// 反向护栏：`default_open()` 必须真的放开每一个受管辖工具，否则「全开」是个假状态，
    /// `is_restrictive` 会永远为真、提示词会永远占上下文。
    #[test]
    fn 受管辖工具在全部启用时全放行() {
        let all = ToolPolicy::default_open();
        for name in gated_names() {
            assert!(all.is_allowed(&name), "{name} 应被放行");
            assert!(all.deny_reason(&name).is_none());
        }
    }

    /// 受管辖清单必须覆盖每一个内置工具名，且与协议工具互斥。
    /// 新增内置工具而忘了归类，这里就是第一道报警。
    #[test]
    fn 内置工具都被登记且与协议工具不重叠() {
        let gated = gated_names();
        for name in crate::tools::BuiltinTools::builtin_tool_names() {
            assert!(gated.contains(&name), "内置工具 {name} 未登记进开关面");
        }
        for name in protocol_names() {
            assert!(!gated.contains(&name), "协议工具 {name} 不该受开关管辖");
            assert!(!name.is_empty());
        }
        assert!(gated.contains(&"use_skill".to_string()));
        assert!(gated.contains(&"mcp_reconnect".to_string()));
        assert!(gated.contains(&crate::subagent::TOOL_NAME.to_string()));
    }

    #[test]
    fn 分组覆盖全部受管辖工具() {
        for name in gated_names() {
            assert!(!group_of(&name).is_empty(), "{name} 没有分组");
        }
        assert_eq!(group_of("read_file"), "文件");
        assert_eq!(group_of("search_code"), "文件");
        assert_eq!(group_of("run_command"), "命令");
        assert_eq!(group_of("use_skill"), "扩展能力");
        // 交互类单独成组：前端 `GROUP_ORDER` 里也要有它，否则会落到末尾（顺序不稳定）
        assert_eq!(group_of("ask_user_question"), "交互");
    }

    /// 本仓库自己的配置**不得收窄任何受管辖工具**。
    ///
    /// 自迭代任务要跑 `cargo test` / `build.ps1`，要用 `edit_file` / `search_code`，
    /// 还要用 browser / ida-pro / web 等 MCP 工具。将来新增一个内置工具时，若本仓配置是
    /// 「显式清单」且没同步补上它，本项目会在下一次自迭代时**静默用不上它**，
    /// 症状是「AI 说它没有这个工具」——那种问题最难从测试里回溯，所以在这里钉死。
    ///
    /// 默认值已是「不裁剪」，所以删掉这份文件同样能通过；仓库仍保留它作为**显式声明**：
    /// 将来若默认值再次收紧，这里先是红的，而不是下一次自迭代静默失效。
    #[test]
    fn 本仓配置不裁剪任何受管辖工具() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/app 的上两级是仓库根");
        let policy = resolve(repo_root.to_str().unwrap());
        assert!(
            !policy.is_restrictive(),
            "本仓必须全开，缺: {:?}",
            gated_names()
                .into_iter()
                .filter(|n| !policy.is_allowed(n))
                .collect::<Vec<_>>()
        );
        // MCP 轴也不得收窄：自迭代要用 browser / ida-pro / web 等 MCP 工具。
        assert!(
            !policy.mcp().is_static(),
            "本仓配置不得启用静态 MCP 白名单（否则自迭代任务用不了任何 MCP 工具）"
        );
        let file = repo_root.join(".coder").join(CONFIG_FILE);
        if file.exists() {
            // 文件在就必须列全：它的形状是白名单，少一个名字就是少一项能力。
            let mut want = gated_names();
            want.sort();
            want.dedup();
            assert_eq!(
                policy.enabled(),
                want,
                "本仓 {} 必须列全所有受管辖工具（含新加的工具）",
                file.display()
            );
        }
    }

    /// 工作区**被删**时 `resolve` 仍必须可用（不 panic、不报错、不凭空收窄）：
    /// 只读判定（`run_mode::RunMode::effective`）与提示词构造都会在目录已消失的会话上
    /// 调用它。
    ///
    /// 收敛结果就是「不裁剪」——本文件的职责只是可选收窄，目录没了自然读不到收窄声明；
    /// 而那个会话已被只读模式接管（写类工具不下发也不执行），不靠这份清单兜底。
    #[test]
    fn 目录不存在时不panic也不凭空收窄() {
        let dir = temp_dir("gone-workspace");
        let gone = dir.join("deleted");
        std::fs::create_dir_all(&gone).unwrap();
        assert!(
            !resolve(gone.to_str().unwrap()).is_restrictive(),
            "目录在且无文件时不该收窄"
        );
        std::fs::remove_dir_all(&gone).unwrap();
        let policy = resolve(gone.to_str().unwrap());
        assert!(!policy.is_restrictive(), "目录消失后不得凭空收窄");
        assert_eq!(policy.source(), &Source::Default);
        assert!(
            !gone.join(".coder").exists(),
            "只读解析不得凭空造出 .coder/ 骨构"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
