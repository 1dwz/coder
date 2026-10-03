//! 项目级工具开关：`<工作区根>/.coder/tools.json`。
//!
//! 用途：按**项目**粒度决定哪些内置工具与哪些 MCP 工具下发给模型、哪些允许执行。
//! 典型形态是「只让 AI 读写文件」——命令执行、子代理、技能加载、以及大部分 MCP 工具
//! 都要在该项目里显式打开。
//!
//! # 五条设计约束（改动前必读）
//!
//! 1. **内置工具只有一层白名单，MCP 工具是一层「可选静态白名单」**。配置文件里的 `tools`
//!    数组就是该项目启用的内置工具全集；`mcp.static` 为 `true` 时，`mcp.tools` 数组才是
//!    启用的 MCP 工具全集；`static` 为 `false` 时全部已连接 MCP 工具可用。没写这个文件的
//!    工作区用 [`DEFAULT_ENABLED`]（读文件 / 写文件 / 列目录）与
//!    [`DEFAULT_MCP_STATIC`]（静态且清单为空，即**一个 MCP 工具都不可用**）。
//!    内置工具刻意不做黑名单：实测（2026-09-15）黑名单挡不住「能力替代」——只禁
//!    `run_command`，模型会改用 `run_background` + `wait_task` 跑同一条命令。白名单下模型
//!    找不到可执行路径，会如实报告能力缺失。MCP 之所以给「静态开关」而不是纯白名单：MCP 的
//!    工具集合由外部 server **在运行时**决定（实测一个 server 能暴露 103 个），全量罗列既
//!    不现实也不稳定；而默认静态空清单把「不显式打开就没有能力」这条同样落实了。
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

/// 没有配置文件时的启用清单：**读文件 / 写文件 / 列目录**。
///
/// 故意取最小集：工具能力要在该项目里被显式打开，而不是默认全开后靠用户去关
/// （实测提醒：默认全开时用户以为「没勾就是禁了」，实际是反的）。
pub const DEFAULT_ENABLED: &[&str] = &["read_file", "write_file", "list_dir"];

/// MCP 工具的默认选择：**静态白名单开启，且清单为空 = 一个 MCP 工具都不可用**。
///
/// 与 [`DEFAULT_ENABLED`] 同一个道理：MCP server 是外部进程实现的能力面，一个 server 能
/// 暴露几十上百个工具，其中相当一部分会改本机或远端状态（写文件、发请求、跑命令）。
/// 「不显式打开就没有这个能力」比「默认全开、出了事再关」可预期得多。
///
/// 想恢复「全部 MCP 工具可用」的口径：在该工作区的 `.coder/tools.json` 里写
/// `"mcp": { "static": false }`（或在该项目的设置页把「静态 MCP」关掉）。
pub const DEFAULT_MCP_STATIC: bool = true;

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
        "read_file" | "write_file" | "edit_file" | "list_dir" => "文件",
        "run_command" | "run_background" | "wait_task" | "get_task_output" | "kill_task" => "命令",
        _ => "扩展能力",
    }
}

/// 配置来源：项目文件，或「确实没有文件 → 内置最小默认」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `<工作区根>/.coder/tools.json` 存在（不论其中是否有问题）。
    Project(PathBuf),
    /// 该工作区**根本没有**这个文件。注意：文件存在但内容有问题时**不是**这一支——
    /// 报成「无文件」会让界面显示「尚无配置，用内置最小默认」，与用户看到的事实相反，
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
    /// 默认选择：静态 + 空清单（见 [`DEFAULT_MCP_STATIC`]）。
    fn default_selection() -> Self {
        Self {
            static_only: DEFAULT_MCP_STATIC,
            enabled: BTreeSet::new(),
        }
    }

    /// 全部 MCP 工具可用（`static: false`）。**仅测试用**：与 [`ToolPolicy::unrestricted`]
    /// 配套，用来断言「未裁剪时集合逐字不变」。
    #[cfg(test)]
    fn unrestricted() -> Self {
        Self {
            static_only: false,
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
    /// 启用的**内置**工具名（白名单）。外部工具与协议工具不在此表内判定。
    enabled: BTreeSet<String>,
    /// MCP 工具的启用状态。独立一轴：内置白名单管不到外部工具，反之亦然。
    mcp: McpState,
    source: Source,
    /// 读配置时发现的问题（空 = 一切正常）。**必须带出来**，否则失效是静默的。
    problems: Vec<ConfigProblem>,
}

/// 配置文件里的 MCP 段（`{"static": bool, "tools": [...]}`）。
///
/// `static` 等于默认值（`true`）时**不写进文件**：那是默认状态，写出来只是噪音
/// （缺字段时的处理就是默认值）。只有 `static: false` 会被写出——那是「显式放弃
/// 白名单」，必须落盘，否则重启后又回到静态空清单。
///
/// `static: false` 时 `tools` 被**忽略但照样保留**在文件里：那样「临时关掉白名单」再打开时
/// 勾选不会丢。这是有意为之，不是冗余数据。
///
/// 同样**不实现 `Deserialize`**（理由见 [`ConfigFile`]）：读取一律走 [`parse_policy`]。
#[derive(Debug, Clone, Serialize)]
pub struct McpSelection {
    #[serde(rename = "static", skip_serializing_if = "is_default_mcp_static")]
    pub static_only: bool,
    /// 静态模式下放行的 MCP 工具全名。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

/// 静态是默认值 → 不写进文件（写了只是噪音，缺字段时的处理就是它）。
fn is_default_mcp_static(v: &bool) -> bool {
    *v == DEFAULT_MCP_STATIC
}

impl McpSelection {
    pub fn new(static_only: bool, tools: Vec<String>) -> Self {
        Self { static_only, tools }
    }
}

impl Default for McpSelection {
    /// 默认选择：静态 + 空清单（与 [`McpState::default_selection`] 同一口径）。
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
    /// `None` = 文件里没写这个字段 → 按 [`DEFAULT_ENABLED`] 处理，而不是按空集处理。
    /// 这样「写了文件但只改了别的字段」不会把工具一次性全关掉。
    #[serde(default)]
    tools: Option<Vec<String>>,
    /// `None` = 没写 MCP 段 → 默认选择（静态 + 空清单）。
    #[serde(default)]
    mcp: Option<McpSelection>,
}

/// 内置轴的默认集合。
fn default_enabled_set() -> BTreeSet<String> {
    DEFAULT_ENABLED.iter().map(|s| s.to_string()).collect()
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
                 该轴按默认处理（静态白名单 + 空清单）",
                json_type_name(value)
            ),
        ));
        return McpState::default_selection();
    };
    let static_only = match obj.get(MCP_STATIC_KEY) {
        None => DEFAULT_MCP_STATIC,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(other) => {
            problems.push(ConfigProblem::new(
                format!("{MCP_KEY}.{MCP_STATIC_KEY}"),
                format!(
                    "应当是布尔值，实际是 {}；按默认（静态白名单）处理",
                    json_type_name(other)
                ),
            ));
            DEFAULT_MCP_STATIC
        }
    };
    let tools = match obj.get(TOOLS_KEY) {
        None => Vec::new(),
        Some(v) => strings_of(v, &format!("{MCP_KEY}.{TOOLS_KEY}"), problems),
    };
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
/// 不接受「顶层不是 JSON」这种情况的宽容处理：那不是字段写法问题，无从猜意图。
fn parse_policy(path: &Path, raw: &str) -> ToolPolicy {
    let source = Source::Project(path.to_path_buf());
    let mut problems: Vec<ConfigProblem> = Vec::new();

    let value: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            problems.push(ConfigProblem::new(
                "<整个文件>",
                format!(
                    "不是合法 JSON（{e}）。本工作区按内置最小默认处理，只启用：{}",
                    DEFAULT_ENABLED.join(" / ")
                ),
            ));
            return ToolPolicy {
                enabled: default_enabled_set(),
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
                 本工作区按内置最小默认处理",
                json_type_name(&value)
            ),
        ));
        return ToolPolicy {
            enabled: default_enabled_set(),
            mcp: McpState::default_selection(),
            source,
            problems,
        };
    };

    // ---- 内置轴 ----
    let enabled: BTreeSet<String> = match obj.get(TOOLS_KEY) {
        None => {
            // 写了文件但没写 `tools` 字段：等价于「没做裁剪声明」，用最小默认。
            // MCP 段照常解析（用户可以只配 MCP 而不写内置白名单）。
            problems.push(ConfigProblem::new(
                TOOLS_KEY,
                format!(
                    "缺少该字段，内置工具按最小默认处理，只启用：{}",
                    DEFAULT_ENABLED.join(" / ")
                ),
            ));
            default_enabled_set()
        }
        Some(v) => strings_of(v, TOOLS_KEY, &mut problems)
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
    };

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
        enabled,
        mcp,
        source,
        problems,
    }
}

impl ToolPolicy {
    /// 内置最小默认（无配置文件时的取值）。
    pub fn default_minimal() -> Self {
        Self {
            enabled: default_enabled_set(),
            mcp: McpState::default_selection(),
            source: Source::Default,
            problems: Vec::new(),
        }
    }

    /// 读配置时发现的问题（空 = 一切正常）。
    pub fn problems(&self) -> &[ConfigProblem] {
        &self.problems
    }

    /// 全部内置与全部 MCP 工具都启用的策略：**仅测试用**的「未裁剪」基准。
    ///
    /// 生产路径不需要它（未裁剪由 [`ToolPolicy::is_restrictive`] 判定），造出来只为了让
    /// 「全量启用时提示词一个字都不加」和「每个受管辖工具都放行」这两条可断言。
    #[cfg(test)]
    pub fn unrestricted() -> Self {
        Self {
            enabled: gated_names().into_iter().collect(),
            mcp: McpState::unrestricted(),
            source: Source::Default,
            problems: Vec::new(),
        }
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

    /// 当前启用的内置工具名（排序，确定性输出）。
    pub fn enabled(&self) -> Vec<String> {
        self.enabled.iter().cloned().collect()
    }

    /// MCP 轴的启用状态（视图、提示词与端点都要用）。
    pub fn mcp(&self) -> &McpState {
        &self.mcp
    }

    /// 内置工具是否被裁剪（有任何一个受管辖工具没启用）。
    fn builtin_restricted(&self) -> bool {
        gated_names()
            .into_iter()
            .any(|n| !self.enabled.contains(&n))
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
    /// - 其余按白名单查表。未登记过的名字（未来新增而不在此表）按**不放行**处理——
    ///   白名单模式下「不确定即拒绝」比「不确定即放行」更可预期。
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
        self.enabled.contains(name)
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
        let enabled = if self.enabled.is_empty() {
            "（无）".to_string()
        } else {
            self.enabled.iter().cloned().collect::<Vec<_>>().join(", ")
        };
        Some(format!(
            "工具 {name} 在本工作区未启用（白名单见 `.coder/{CONFIG_FILE}`）。当前启用的内置工具：{enabled}。\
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
                "本工作区的**内置**工具受 `.coder/{CONFIG_FILE}` **白名单**约束，当前启用：{}。\
                 未列出的内置工具不会下发给你，调用也会被宿主拒绝——不要靠试错去猜边界。",
                if self.enabled.is_empty() {
                    "（无内置工具）".to_string()
                } else {
                    self.enabled.iter().cloned().collect::<Vec<_>>().join(", ")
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

/// 读取并解析某工作区的策略。**任何异常都回落到最小默认**，决不回落到「全开」：
/// 配置文件损坏时静默放开命令执行，比少给几个工具危险得多。
///
/// 回落是**按轴**的：一处写错只影响它自己（见 [`parse_policy`]），并且问题会记进
/// [`ToolPolicy::problems`] 带到视图上，不让失效变成静默。
pub fn resolve(cwd: &str) -> ToolPolicy {
    let path = config_path(cwd);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %path.display(), "读取项目工具配置失败，按最小默认处理: {e:#}");
            }
            return ToolPolicy::default_minimal();
        }
    };
    // 与 mcp.json / plugins.json 同一解码入口：记事本存出的 UTF-8 BOM / UTF-16 文件
    // 用 `read_to_string` 会当成解析失败，症状是「明明写了 run_command 却用不了」
    // （数据目录的 mcp.json 就因 BOM 整份被静默丢弃过，见 hard_facts 的编码条目）。
    let raw = crate::tools::encoding::decode_file_bytes(&bytes).text;
    parse_policy(&path, &raw)
}

/// 校验并写入某工作区的 `.coder/tools.json`（内置白名单 + MCP 段）。
///
/// 内置名只接受受管辖的内置工具：写进一个不认识的名字在白名单语义下毫无作用，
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

    /// 默认取值是这个改动的**主要交付物**：没写配置的工作区只有三个工具。
    #[test]
    fn 无配置文件时只启用读文件写文件列目录() {
        let dir = temp_dir("default");
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
        assert_eq!(policy.source(), &Source::Default);
        assert!(policy.config_path().is_none());
        assert!(policy.is_allowed("read_file"));
        assert!(policy.is_allowed("write_file"));
        assert!(policy.is_allowed("list_dir"));
        for gated in ["edit_file", "run_command", "use_skill", "spawn_subagent"] {
            assert!(!policy.is_allowed(gated), "{gated} 默认不得启用");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 默认清单就是三个工具() {
        assert_eq!(DEFAULT_ENABLED, &["read_file", "write_file", "list_dir"]);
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

    /// 默认口径：**MCP 静态白名单开启且清单为空**，插件工具不受约束。
    ///
    /// 这是本功能的核心契约，两个方向都要钉住：
    /// - MCP 默认**不放行**（不显式打开就没有远端能力，与内置工具只给三个同一个道理）；
    /// - 插件默认放行（它的开关在 `plugins.json`，本清单管不着）。
    #[test]
    fn 默认不放行任何mcp工具但插件不受约束() {
        let policy = ToolPolicy::default_minimal();
        assert!(
            !policy.is_allowed("mcp__github__list_issues"),
            "默认必须不放行 MCP 工具"
        );
        assert!(policy.is_allowed("ex__myplugin__do_thing"));
        assert!(policy.is_restrictive(), "MCP 静态轴必须计入裁剪判定");
        // 拒绝理由要可读、点名是白名单、并给出下一步（否则模型会以为 server 坏了）
        let reason = policy.deny_reason("mcp__github__list_issues").unwrap();
        assert!(reason.contains("MCP"), "要说明是 MCP 工具: {reason}");
        assert!(reason.contains("白名单"), "要说明是白名单拦的: {reason}");
        assert!(
            reason.contains("静态 MCP"),
            "要给出可执行的下一步: {reason}"
        );
    }

    /// `static: false` = 全部已连接 MCP 工具可用；此时 `mcp.tools` 里的清单**忽略但保留**。
    #[test]
    fn 静态关闭时全部mcp放行() {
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
        // 清单照样留在文件里（切回静态时勾选不丢）
        assert_eq!(policy.mcp().enabled(), vec!["mcp__github__list_issues"]);
        // 文件里必须显式写出 `static: false`——缺字段读回来就是「静态」，那等于没落盘
        let raw = std::fs::read_to_string(config_path(dir.to_str().unwrap())).unwrap();
        assert!(
            raw.contains("\"static\": false"),
            "必须显式落盘 static=false: {raw}"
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

    /// 老配置文件（只有 `tools` 字段）读回来 = MCP 走默认（静态空清单）。
    /// 这是**行为变更的显式记录**：新增字段之前的项目也会失去 MCP 工具。
    #[test]
    fn 老配置只有tools字段时mcp走默认() {
        let dir = temp_dir("mcp-legacy");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(
            dir.join(".coder").join(CONFIG_FILE),
            r#"{"tools":["read_file","run_command"]}"#,
        )
        .unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(policy.enabled(), vec!["read_file", "run_command"]);
        assert!(policy.mcp().is_static(), "缺 mcp 段 → 默认静态");
        assert!(policy.mcp().enabled().is_empty());
        assert!(!policy.is_allowed("mcp__github__x"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 落盘格式对外契约：`mcp.static` 与 `mcp.tools` 的字段名、以及「默认不写 static」。
    #[test]
    fn 落盘格式含mcp段且默认不写static() {
        let dir = temp_dir("mcp-format");
        // 默认（静态）→ 只写 tools，不写 static（写了是噪音，缺字段读回来也是静态）
        save(
            dir.to_str().unwrap(),
            &["read_file".into()],
            &McpSelection::new(true, vec!["mcp__a__b".into()]),
        )
        .unwrap();
        let raw = std::fs::read_to_string(config_path(dir.to_str().unwrap())).unwrap();
        assert!(raw.contains("\"mcp\""), "要有 mcp 段: {raw}");
        assert!(raw.contains("mcp__a__b"), "要写出 MCP 清单: {raw}");
        assert!(
            !raw.contains("\"static\""),
            "静态是默认值，不该写进文件（否则每个项目都多一行噪音）: {raw}"
        );
        let back = resolve(dir.to_str().unwrap());
        assert!(back.mcp().is_static() && back.is_allowed("mcp__a__b"));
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
        // ② MCP 段写错 → 只有该段回落默认（静态 + 空清单），并报出问题
        assert!(policy.mcp().is_static());
        assert!(policy.mcp().enabled().is_empty());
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
    #[test]
    fn 非法json也记下问题() {
        let dir = temp_dir("invalid-json-problem");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), "{ not json").unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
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

    #[test]
    fn 文件里缺tools字段按最小默认但记为项目来源() {
        let dir = temp_dir("missingkey");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), r#"{"other":1}"#).unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
        assert!(policy.config_path().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 损坏配置必须**收紧**而不是放开：回落到全开等于「配置坏掉就能跑命令」。
    #[test]
    fn 损坏的json回落到最小默认而不是全开() {
        let dir = temp_dir("broken");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder").join(CONFIG_FILE), "{ not json").unwrap();
        let policy = resolve(dir.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
        assert!(!policy.is_allowed("run_command"));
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
        let minimal = ToolPolicy::default_minimal();
        assert!(minimal.is_restrictive());
        let n = minimal.notice().unwrap();
        assert!(n.contains(".coder/tools.json"));
        assert!(n.contains("read_file"));
        assert!(n.contains("MCP"));
        let all = ToolPolicy::unrestricted();
        assert!(!all.is_restrictive());
        assert!(all.notice().is_none(), "全量启用时不得描述一个不存在的限制");

        let deny = minimal.deny_reason("run_command").unwrap();
        assert!(deny.contains("run_command"));
        assert!(deny.contains("read_file"), "拒绝理由要列出可用工具");
        assert!(minimal.deny_reason("read_file").is_none());
        // 文案要能读：模型会把它当说明看，出现「。。」或空占位就说明拼接写错了
        for bad in ["。。", "）。。", "：。"] {
            assert!(!deny.contains(bad), "拒绝文案含拼接残留 {bad:?}: {deny}");
        }
        let empty = ToolPolicy {
            enabled: BTreeSet::new(),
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

    /// 反向护栏：`unrestricted()` 必须真的放开每一个受管辖工具，否则「全开」是个假状态，
    /// `is_restrictive` 会永远为真、提示词会永远占上下文。
    #[test]
    fn 受管辖工具在全部启用时全放行() {
        let all = ToolPolicy::unrestricted();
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
        assert_eq!(group_of("run_command"), "命令");
        assert_eq!(group_of("use_skill"), "扩展能力");
    }

    /// 本仓库自己的 `.coder/tools.json` 必须全开。
    ///
    /// 默认只放行三个工具，而自迭代任务要跑 `cargo test` / `build.ps1` / `edit_file`。
    /// 将来新增一个内置工具却忘了登记到这里，本项目会在下一次自迭代时**静默用不上它**，
    /// 症状是「AI 说它不能执行命令」——那种问题最难从测试里回溯，所以在这里钉死。
    #[test]
    fn 本仓配置启用全部受管辖工具() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/app 的上两级是仓库根");
        let file = repo_root.join(".coder").join(CONFIG_FILE);
        assert!(file.exists(), "本仓库必须有工具配置：{}", file.display());
        let policy = resolve(repo_root.to_str().unwrap());
        assert!(
            !policy.is_restrictive(),
            "本仓配置必须全开，缺: {:?}",
            gated_names()
                .into_iter()
                .filter(|n| !policy.is_allowed(n))
                .collect::<Vec<_>>()
        );
        assert!(matches!(policy.source(), Source::Project(_)));
        // MCP 轴也必须全开：本仓的自迭代任务要用 browser / ida-pro / web 等 MCP 工具，
        // 而 MCP 的默认是「静态 + 空清单」。少这一条，下一次自迭代会在**工具门禁**处
        // 静默失败（症状是「AI 说它没有这个工具」），而不是在编译或测试里红。
        assert!(
            !policy.mcp().is_static(),
            "本仓配置必须显式 `mcp.static: false`（否则自迭代任务用不了任何 MCP 工具）"
        );
        assert!(!policy.is_restrictive(), "本仓配置两条轴都必须全开");
    }

    /// 工作区**被删**时 `resolve` 仍必须收敛到最小默认，而不是报错或放开：
    /// 只读判定（`run_mode::RunMode::effective`）与提示词构造都会在目录已消失的会话上
    /// 调用它，这两条路径都不能因为「目录不在」而 panic 或放行全部工具。
    #[test]
    fn 目录不存在时仍收敛到最小默认() {
        let dir = temp_dir("gone-workspace");
        let gone = dir.join("deleted");
        std::fs::create_dir_all(&gone).unwrap();
        assert_eq!(
            resolve(gone.to_str().unwrap()).enabled(),
            vec!["list_dir", "read_file", "write_file"]
        );
        std::fs::remove_dir_all(&gone).unwrap();
        let policy = resolve(gone.to_str().unwrap());
        assert_eq!(
            policy.enabled(),
            vec!["list_dir", "read_file", "write_file"],
            "目录消失后不得放开任何工具"
        );
        assert!(!policy.is_allowed("run_command"));
        assert_eq!(policy.source(), &Source::Default);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
