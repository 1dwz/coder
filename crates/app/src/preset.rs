//! 声明式预设（模式系统）：一个 **名字 → 工具 roster + 只读性 + 提示词档位** 的注册表。
//!
//! 对齐 deepseek-harness 的 agent preset（per-session 能力集）与 `sdk-minimal` profile 的
//! 定位：预设按**任务**裁剪能力，与按**工作区**裁剪的 `.coder/tools.json` 正交，两者取交集。
//! 内置预设由代码声明（与协议工具、内置工具同源，不依赖配置文件），因此不存在
//! 「预设文件解析失败 → 静默全能力」的降级口。
//!
//! 与 [`crate::run_mode::RunMode`] 的分工：`RunMode` 是**持久化与解析**的载体
//! （`runs.mode` 列 / 请求 `mode` 字段），preset 是**判据表**。`RunMode::Preset(name)`
//! 只存名字，每次判定都回查本表——名字非法时按「全拒」处理，绝不静默放行（见 `blocked`）。

/// 默认预设名（等价于请求里省略 `mode`）。
pub const DEFAULT: &str = "default";
/// 极简预设名。
pub const MINIMAL: &str = "minimal";

/// 极简预设的工具 roster（冻结值，`.pi/goal.md` §8 #3 的 A 方案）。
///
/// 只读检索 + 提问 + 协议工具；不含任何写文件 / 执行命令 / 后台任务 / 子代理 / 插件重连。
/// 协议工具必须**显式列入**：roster 是白名单，不列即不可用，而 `finish_task` 不可用会让
/// 任务永远无法正常收尾。
const MINIMAL_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "search_code",
    "ask_user_question",
    "update_plan",
    "finish_task",
];

/// 极简预设的提示词说明。必须与**实际执行**一致：roster 是绝对白名单，
/// 外部 MCP / 插件工具也按名字被剔除（`RunMode::blocked` 对它们不做例外），
/// 不得写成「外部工具不受限」（那是 plan 模式的边界，不是本预设的）。
const MINIMAL_NOTICE: &str = "本次任务是**极简模式（minimal）**：只会下发 `read_file` / \
     `list_dir` / `search_code` / `ask_user_question` 与协议工具（`update_plan` / `finish_task`）。\
     roster 之外的任何工具——包括写文件、执行命令、后台任务、子代理，以及外部 MCP / \
     插件工具——都不会下发，被幻觉调用也会被拒绝。\
     需要落地改动时，把方案与结论写进正文与 `finish_task` 的 summary，由用户切换模式后执行。";

/// 极简预设**必须拒绝**的工具名（一条清单，两处测试共用，避免两份清单漂移）。
///
/// 只在测试编译时存在：它本身不影响运行行为，只是把「拒绝了哪些」的事实钉在一处。
#[cfg(test)]
pub(crate) const BANNED_FOR_MINIMAL: &[&str] = &[
    "write_file",
    "edit_file",
    "run_command",
    "run_background",
    "wait_task",
    "get_task_output",
    "kill_task",
    "spawn_subagent",
    "use_skill",
    "mcp_reconnect",
];

/// 工具面对模型的呈现方式（对齐 deepseek-harness `ToolPresentationMode`）。
///
/// - `Native`：工具各自作为 `tools[]` 条目下发（coder 现状，也是默认）；
/// - `Ptc`：只下发一个 `run_code` 传输工具，其余工具由程序在传输内子分派。
///
/// **边界（不得过度声称）**：本次只交付**声明与切换点**——`Ptc` 会明确报错
/// （见 [`crate::preset::Preset::presentation`] 与 `GET /api/presets` 的 `presentation` 字段），
/// 因为 PTC 需要 run_code 沙箱本体，工程量大于本目标其余部分之和（`.pi/goal.md` §8 #2 已把它列为后续）。
/// 保留它而不是删掉的理由：`Preset` 的呈现方式是声明的**一个维度**，接口先就位、
/// 取值只有一个可用，后续补齐沙箱时不必再改 schema（前端/配置的兼容面不震动）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPresentationMode {
    /// 工具各自作为 `tools[]` 条目下发。
    Native,
    /// 只用 `run_code` 传输（**未实现**，声明它会得到明确报错）。
    Ptc,
}

impl ToolPresentationMode {
    /// 字面值（`GET /api/presets` 与请求体解析共用）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Ptc => "ptc",
        }
    }

    /// 是否已实现（`Ptc` 尚未）。路由与提示词据此如实拒绝，而不是静默降级成 native。
    pub fn is_implemented(self) -> bool {
        matches!(self, Self::Native)
    }
}

/// 一个声明式预设。
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    pub name: &'static str,
    pub description: &'static str,
    /// true = 改动物工具即便在 roster 内也一律禁止（叠加只读语义）。
    pub read_only: bool,
    /// `None` = 不裁剪（全量）；`Some` = 白名单，白名单外一律不下发也不执行。
    pub tools: Option<&'static [&'static str]>,
    /// 追加进系统提示词的一句话（`None` = 不加）。
    pub notice: Option<&'static str>,
}

impl Preset {
    /// 本预设的工具呈现方式（目前所有内置预设都是 [`ToolPresentationMode::Native`]）。
    pub fn presentation(&self) -> ToolPresentationMode {
        ToolPresentationMode::Native
    }
    /// 本预设对应的作用域限制（`allow` = roster；`read_only` 时额外 deny 写类）。
    ///
    /// 与 [`crate::run_mode::RunMode::restriction`] 同源：这里的 `tools: None` 表示
    /// **不限 allow**（不是空白名单），空 roster 必须用 `Some(&[])` 表达。
    pub fn restriction(&self) -> crate::tools::restriction::ToolRestriction {
        use crate::tools::restriction::ToolRestriction;
        let base = match self.tools {
            None => ToolRestriction::open(),
            Some(list) => ToolRestriction::allow_only(list.iter().map(|s| (*s).to_string())),
        };
        if self.read_only {
            base.and_deny(
                crate::run_mode::MUTATING_TOOLS
                    .iter()
                    .map(|s| (*s).to_string()),
            )
        } else {
            base
        }
    }
}

/// 内置预设表。顺序即 `GET /api/presets` 的顺序。
static BUILTIN: &[Preset] = &[
    Preset {
        name: DEFAULT,
        description: "全能力（等价于省略 mode）",
        read_only: false,
        tools: None,
        notice: None,
    },
    Preset {
        name: MINIMAL,
        description: "极简：只读检索与提问，不写文件、不跑命令、不派子代理",
        read_only: true,
        tools: Some(MINIMAL_TOOLS),
        notice: Some(MINIMAL_NOTICE),
    },
];

/// 全部内置预设。
pub fn builtin() -> &'static [Preset] {
    BUILTIN
}

/// 按名查预设。
pub fn get(name: &str) -> Option<&'static Preset> {
    BUILTIN.iter().find(|p| p.name == name)
}

/// 全部预设名（按声明顺序）。
pub fn names() -> Vec<&'static str> {
    BUILTIN.iter().map(|p| p.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 极简roster冻结且不含写类工具() {
        let p = get(MINIMAL).expect("minimal 必须存在");
        let tools = p.tools.expect("minimal 必须是白名单");
        assert_eq!(
            tools,
            &[
                "read_file",
                "list_dir",
                "search_code",
                "ask_user_question",
                "update_plan",
                "finish_task"
            ]
        );
        let r = p.restriction();
        for banned in BANNED_FOR_MINIMAL {
            assert!(!r.permits(banned), "minimal 不得放行 {banned}");
        }
        assert!(p.read_only);
    }

    #[test]
    fn 默认预设为全量且非只读() {
        let p = get(DEFAULT).unwrap();
        assert!(p.tools.is_none());
        assert!(!p.read_only);
        assert!(p.restriction().permits("write_file"));
    }

    #[test]
    fn 内置预设的呈现方式为native且ptc未实现() {
        for p in builtin() {
            assert_eq!(p.presentation(), ToolPresentationMode::Native);
        }
        assert_eq!(ToolPresentationMode::Native.label(), "native");
        assert!(ToolPresentationMode::Native.is_implemented());
        // ptc 只有声明，没有实现：调用方据此如实拒绝而非静默降级
        assert_eq!(ToolPresentationMode::Ptc.label(), "ptc");
        assert!(!ToolPresentationMode::Ptc.is_implemented());
    }

    #[test]
    fn 名字枚举与查找() {
        assert_eq!(names(), vec![DEFAULT, MINIMAL]);
        assert!(get("nope").is_none());
    }

    /// roster 白名单必须覆盖「受管辖内置工具 + 协议工具」里它能用到的那部分：
    /// 漏列一个本应可用的读类工具，模型就会在极简模式下「查都查不了」。
    #[test]
    fn 极简roster只含真实存在的内置或协议工具() {
        let known: Vec<String> = crate::tools::BuiltinTools::builtin_tool_names()
            .into_iter()
            .chain(["update_plan".to_string(), "finish_task".to_string()])
            .collect();
        for t in get(MINIMAL).unwrap().tools.unwrap() {
            assert!(
                known.contains(&t.to_string()),
                "minimal 列了不存在的工具 {t}"
            );
        }
    }

    /// 提示词不得声称外部 MCP / 插件工具不受限：本预设的 roster 是绝对白名单，
    /// 外部工具同样按名字被剔除。文案与执行不一致就是「如实声明边界」的反面。
    #[test]
    fn 极简notice与roster拦截一致() {
        let p = get(MINIMAL).unwrap();
        let notice = p.notice.unwrap();
        assert!(
            !notice.contains("不受该限制") && !notice.contains("不受本预设约束"),
            "极简 roster 是绝对白名单，不得宣称外部工具不受限: {notice}"
        );
        assert!(notice.contains("MCP"), "必须点名外部工具也被剔除: {notice}");
        let r = p.restriction();
        assert!(!r.permits("mcp__github__search_code"));
        assert!(!r.permits("ex__plugin__do_it"));
    }
}
