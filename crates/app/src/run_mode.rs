//! 运行模式（`runs.mode`）：`plan`（只读）与声明式预设（如 `minimal` 极简）。
//!
//! 语义（对齐 codex 的 read-only 沙箱思路）：受限模式下 agent 只能**看**不能**改**——
//! 写文件、执行命令全部不可用。用途是「先摸清现状给出方案，落地由人确认」，
//! 以及让不受信任的输入源跑一遍分析而不担心本机被改。
//!
//! 预设（[`crate::preset`]）与 `plan` 共用同一套约束：预设的 roster 是白名单，
//! roster 外的工具既不下发也不能执行。
//!
//! 四条实现约束，缺一条就是假保证：
//! 1. **不下发**：受限工具不出现在请求的 `tools` 数组里——
//!    模型视野里没有它，才不会去试、也不会为它烧轮次。
//! 2. **执行期兜第二道**：模型幻觉出同名调用时明确拒绝并给出原因，绝不静默执行。
//! 3. **子代理继承**：派发子任务时把模式原样传下去，否则一次派发就能绕过限制。
//! 4. **如实声明边界**：外部 MCP / 插件工具**不在**本模式约束内（宿主无从判断某个远端
//!    工具是否只读），提示词与文档都必须这样写，不得宣称「什么都改不了」。

/// 一次任务的运行模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// 全能力（现状）。
    Default,
    /// 只读：禁止内置写类工具与命令执行。
    Plan,
    /// 声明式预设：名字必须能经 [`crate::preset::get`] 解析；名字非法时按「全拒」处理。
    Preset(&'static str),
}

/// `plan` 模式在 `runs.mode` 列里的字面值。
pub const PLAN: &str = "plan";

/// 拒绝一个无法解析的 `mode` 值时的人读原因（唯一实现，测试与路由共用）。
///
/// 特别处理已声明但**未实现**的工具呈现方式：`ptc` 是 `ToolPresentationMode` 的合法取值，
/// 但不是可提交的模式。把它归入「不认识」会让人去查拼写，而真正的原因是「还没实现」——
/// 必须明说，不得静默降级成 native（那会交付一个与请求不符的任务）。
fn mode_reject_reason(v: &str) -> String {
    if v == crate::preset::ToolPresentationMode::Ptc.label() {
        return format!(
            "mode 不支持 {v:?}：ptc（run_code 传输）已声明但未实现\
             （见 docs/DESIGN-tool-registry-and-presets.md），不会静默降级成 native；\
             请省略 mode 或改用 {PLAN} / 预设 {}",
            crate::preset::names().join(" / ")
        );
    }
    format!(
        "mode 不支持 {v:?}：只支持 {PLAN}（只读）、省略/{d}（默认全能力），或预设 {presets} 之一",
        d = crate::preset::DEFAULT,
        presets = crate::preset::names().join(" / "),
    )
}

/// `plan` 模式的提示词说明（从 `notice()` 抽出为常量：预设的 notice 来自 `preset` 表，
/// 这里的文案仍按 `RunMode::Plan` 注入）。
const PLAN_NOTICE: &str = "本次任务是**只读模式（plan）**：`write_file` / `edit_file` / \
     `run_command` / `run_background` / `kill_task` / `mcp_reconnect` 均不可用，调用了也会被拒绝。\
     需要查证只能用读类工具（`read_file` / `list_dir`）；外部 MCP 与插件工具不受该限制，\
     其副作用由各自提供方决定。\
     产出方案而不是改动：把结论写进正文与 `finish_task` 的 summary，不要试图落地。";

impl RunMode {
    /// 解析库里的字面值。**未知值按默认处理**：受限模式是新增能力，老库残留的任意字符串
    /// （历史上 `mode` 长期无人写入，也无人读取）不该让任务变成半残。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(PLAN) => Self::Plan,
            Some(v) => match crate::preset::get(v) {
                Some(p) if p.name != crate::preset::DEFAULT => Self::Preset(p.name),
                _ => Self::Default,
            },
            None => Self::Default,
        }
    }

    /// 校验**客户端请求**里的模式字面值：`None` / 空 / `default` = 默认，`plan` = 只读，
    /// 命中内置预设 = 该预设，其它 = 报错。
    ///
    /// 为什么不与 [`parse`] 共用「未知按默认」的宽松口径：请求里写错 `"readonly"`、`"Plan"`
    /// 时静默降级会交付一个**能改文件**的任务，而客户端以为要的是只读——那种错法比报错危险。
    /// 宽松解析只用于读库（那是历史数据，不是本次意图）。
    pub fn parse_requested(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim) {
            None | Some("") | Some(crate::preset::DEFAULT) => Ok(Self::Default),
            Some(PLAN) => Ok(Self::Plan),
            Some(v) => match crate::preset::get(v) {
                Some(p) if p.name != crate::preset::DEFAULT => Ok(Self::Preset(p.name)),
                _ => Err(mode_reject_reason(v)),
            },
        }
    }

    /// 落库值：默认模式存 `NULL`，不往库里写没有信息量的 `"default"`；预设存其名字。
    pub fn as_db(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Plan => Some(PLAN),
            Self::Preset(name) => Some(name),
        }
    }

    pub fn readonly(self) -> bool {
        match self {
            Self::Plan => true,
            Self::Preset(name) => crate::preset::get(name)
                .map(|p| p.read_only)
                .unwrap_or(true),
            Self::Default => false,
        }
    }

    /// 把「库里记的模式」收敛为**本轮真正生效**的模式。
    ///
    /// 判据只有一条：**会话工作区目录不存在 ⇒ 只读**（判定唯一实现在
    /// [`crate::workspaces::dir_exists`]）。理由不是原则而是实测行为——cwd 是相对路径的
    /// 基准与命令的起始目录，目录被删后两者同时失效，而工具层的表现各不相同：
    ///
    /// - `write_file` 会 `create_dir_all(parent)`，一条相对路径写入就把工作区目录骨架
    ///   **静默重建**出来（用户删掉的目录自己长回来，且新内容落在无人预期的位置）；
    /// - `run_command` 因起始目录不存在直接失败，模型会以为是权限问题而反复换写法试探；
    /// - 绝对路径的读写则完全不受影响——也就是说此时「工作区」这个概念已经不再约束任何东西。
    ///
    /// 必须同时用在**创建时**（[`crate::runs::RunManager::create_with_mode`]）与
    /// **执行时**（`agent::run_exec`）：只判创建时会漏掉「排队中被删」「重启恢复的旧 run」。
    pub fn effective(self, cwd: &str) -> Self {
        if crate::workspaces::dir_exists(cwd) {
            self
        } else {
            Self::Plan
        }
    }

    /// 本模式对工具集合的限制（[`crate::tools::restriction::ToolRestriction`]）。
    ///
    /// **唯一判据源**：`blocked` / `deny_reason` 与下发侧 `apply_pipeline` 都从这里派生，
    /// 因此「预设的 allow 名单」与「plan 的 deny 写类」在语义上合并为一处：
    ///
    /// - `Default` → 不限制；
    /// - `Plan` → deny 掉写类工具（[`MUTATING_TOOLS`]）；
    /// - `Preset(n)` → `allow` 取预设 roster（`tools: None` 则不限）；`read_only` 时
    ///   额外 deny 写类（即「roster ∩ 非写类」）；
    /// - 预设名解析不到 → `allow` 空集 = **全拒**（绝不静默放行）。
    pub fn restriction(self) -> crate::tools::restriction::ToolRestriction {
        use crate::tools::restriction::ToolRestriction;
        match self {
            Self::Default => ToolRestriction::open(),
            Self::Plan => {
                ToolRestriction::deny_only(MUTATING_TOOLS.iter().map(|s| (*s).to_string()))
            }
            Self::Preset(name) => match crate::preset::get(name) {
                Some(p) => p.restriction(),
                None => ToolRestriction::allow_only(Vec::<String>::new()),
            },
        }
    }

    /// 该工具在本模式下是否禁止。
    ///
    /// 判据唯一来自 [`RunMode::restriction`]：`Default` 全放行；`Plan` 拒写类；
    /// `Preset` 拒 roster 外（及只读预设下的写类）；未知预设名**全拒**。
    pub fn blocked(self, tool: &str) -> bool {
        !self.restriction().permits(tool)
    }

    /// 执行期拒绝文案（**唯一实现**：`tools::pipeline` 与 `agent::execute_tool_round` 共用，
    /// 避免两处各写一句、改一处漏一处）。
    pub fn deny_reason(self, tool: &str) -> String {
        match self {
            Self::Plan => format!(
                "本次任务是只读模式（plan），不允许调用 {tool}（会改变本机状态）。\
                 请改用读类工具完成查证；需要落地改动，由用户以默认模式重新提交该任务"
            ),
            Self::Preset(name) => match crate::preset::get(name) {
                Some(p) => format!(
                    "本次任务是预设模式（{name}）：{}，不允许调用 {tool}。\
                     需要更多能力时由用户切换模式后重新提交该任务。",
                    p.description
                ),
                None => format!("不允许调用 {tool}（未知预设 {name}）"),
            },
            Self::Default => format!("不允许调用 {tool}"),
        }
    }

    /// 提示词里的一句话说明。默认模式返回 `None`（不占上下文，也不向模型描述一个不存在的限制）。
    pub fn notice(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Plan => Some(PLAN_NOTICE),
            Self::Preset(name) => crate::preset::get(name).and_then(|p| p.notice),
        }
    }
}

/// 内置工具是否「会改变本机状态」。
///
/// 只按**内置工具的规范名**匹配：外部工具一律带命名空间前缀（`mcp__server__tool` /
/// `ex__插件__工具`），而 `tool_catalog` 已保证外部工具不得占用内置名（影子检测），
/// 因此这里命中的一定是宿主自己实现的那个工具——不存在「远端工具恰好叫 write_file」
/// 这种绕过口。
///
/// 判据用白名单而不是黑名单：新加的内置工具默认按**只读**归类，但
/// `内置工具全部被显式分类` 测试会遍历全部内置工具名，漏分类即红——
/// 既不会悄悄放行写工具，也不会误伤读工具。
/// 「会改变本机状态」的内置工具名（唯一清单）。
///
/// 只列**内置工具的规范名**：外部工具一律带命名空间前缀（`mcp__server__tool` / `ex__插件__工具`），
/// 而 `tool_catalog` 已保证外部工具不得占用内置名（影子检测），因此命中的一定是宿主自己实现的
/// 那个工具——不存在「远端工具恰好叫 write_file」这种绕过口。
///
/// 判据用白名单而不是黑名单：新加的内置工具默认按**只读**归类，但
/// `内置工具全部被显式分类` 测试会遍历全部内置工具名，漏分类即红——
/// 既不会悄悄放行写工具，也不会误伤读工具。
pub const MUTATING_TOOLS: &[&str] = &[
    "write_file",
    "edit_file",
    "run_command",
    "run_background",
    "kill_task",
    "mcp_reconnect",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 只有plan字面值开启只读() {
        assert_eq!(RunMode::parse(Some("plan")), RunMode::Plan);
        assert!(
            RunMode::parse(Some(" plan ")).readonly(),
            "首尾空白不得影响判定"
        );
        for raw in [
            None,
            Some(""),
            Some("   "),
            Some("default"),
            Some("PLAN"),
            Some("随便"),
        ] {
            assert_eq!(
                RunMode::parse(raw),
                RunMode::Default,
                "未知/缺省取值必须按默认处理: {raw:?}"
            );
        }
    }

    #[test]
    fn 请求里的非法模式必须被拒而不是降级() {
        assert_eq!(RunMode::parse_requested(None).unwrap(), RunMode::Default);
        assert_eq!(
            RunMode::parse_requested(Some("")).unwrap(),
            RunMode::Default
        );
        assert_eq!(
            RunMode::parse_requested(Some("default")).unwrap(),
            RunMode::Default
        );
        assert_eq!(
            RunMode::parse_requested(Some("plan")).unwrap(),
            RunMode::Plan
        );
        // 静默降级 = 交付一个能改文件的任务，而客户端以为要的是只读
        for bad in ["PLAN", "Plan", "readonly", "read-only", "随便"] {
            let e = RunMode::parse_requested(Some(bad)).unwrap_err();
            assert!(e.contains(bad), "报错必须回显收到的值: {e}");
        }
        // ptc 是已声明但未实现：报错必须说「未实现」而不是让人去查拼写，
        // 更不能静默降级成 native（那会交付出与请求不符的工具呈现方式）。
        let e = RunMode::parse_requested(Some("ptc")).unwrap_err();
        assert!(e.contains("未实现"), "ptc 的拒绝理由必须说明未实现: {e}");
        // 首尾空白是传输噪音，不是非法值
        assert_eq!(
            RunMode::parse_requested(Some("  plan  ")).unwrap(),
            RunMode::Plan
        );
    }

    /// 预设（极简模式）：请求可选中、落库往返一致、roster 外工具一律 blocked。
    #[test]
    fn 极简预设解析与roster拦截() {
        let m = RunMode::parse_requested(Some("minimal")).unwrap();
        assert_eq!(m, RunMode::Preset(crate::preset::MINIMAL));
        assert_eq!(m.as_db(), Some("minimal"));
        assert_eq!(RunMode::parse(Some("minimal")), m, "落库再读回必须一致");
        assert!(m.readonly(), "极简是只读预设");
        assert!(m.notice().unwrap().contains("极简"));

        // roster 外（含读类之外的写/执行/子代理/后台）全部拒绝
        for banned in crate::preset::BANNED_FOR_MINIMAL {
            assert!(m.blocked(banned), "极简模式必须拒绝 {banned}");
        }
        // roster 内放行（含协议工具，否则任务无法正常收尾）——名单取自声明本身，
        // 不在这里再抄一份（两份清单必然漂移）。
        for allowed in crate::preset::get(crate::preset::MINIMAL)
            .unwrap()
            .tools
            .unwrap()
        {
            assert!(!m.blocked(allowed), "极简模式必须放行 {allowed}");
        }
        // 拒绝文案带预设名与工具名
        let reason = m.deny_reason("write_file");
        assert!(
            reason.contains("minimal") && reason.contains("write_file"),
            "{reason}"
        );
    }

    /// 预设名解析不到（手改库/未来删预设）时：读库宽容变默认，但一旦以 `Preset` 进入判定
    /// 就全拒——绝不静默放行。
    #[test]
    fn 未知预设判定为全拒而读库宽容() {
        assert_eq!(RunMode::parse(Some("ghost")), RunMode::Default);
        let ghost = RunMode::Preset("ghost");
        assert!(ghost.blocked("read_file"), "未知预设必须连读类也拒");
        assert!(ghost.readonly(), "未知预设按只读处理");
        assert!(RunMode::parse_requested(Some("ghost")).is_err());
    }

    #[test]
    fn 默认模式存NULL不写无意义字面量() {
        assert_eq!(RunMode::Default.as_db(), None);
        assert_eq!(RunMode::Plan.as_db(), Some("plan"));
        // 往返一致：落库再读回必须还是同一个模式
        for m in [RunMode::Default, RunMode::Plan] {
            assert_eq!(RunMode::parse(m.as_db()), m);
        }
    }

    /// 工作区目录不存在 ⇒ 无论库里记的是什么，本轮都只读。
    ///
    /// 这是「目录被删的会话只读」这条保证的唯一判据，两个方向都要钉住：
    /// 目录在 → 原模式不动（否则默认模式会被误降级成只读）；目录不在 → 强制只读
    /// （否则 `write_file` 的 `create_dir_all(parent)` 会把删掉的目录静默重建出来）。
    #[test]
    fn 工作区目录不存在时强制只读() {
        let dir = std::env::temp_dir().join(format!("coder-runmode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let existing = dir.to_str().unwrap().to_string();

        for stored in [RunMode::Default, RunMode::Plan] {
            assert_eq!(
                stored.effective(&existing),
                stored,
                "目录仍在时不得改变模式: {stored:?}"
            );
        }

        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!crate::workspaces::dir_exists(&existing));
        for stored in [RunMode::Default, RunMode::Plan] {
            assert_eq!(
                stored.effective(&existing),
                RunMode::Plan,
                "目录被删后必须只读: {stored:?}"
            );
        }
        // 空 cwd / 不存在的路径 / 指向普通文件（不是目录）一律按「不可用」
        for bad in ["", "   ", "Z:/__不存在的目录__"] {
            assert!(
                RunMode::Default.effective(bad).readonly(),
                "非目录路径必须强制只读: {bad:?}"
            );
        }
        let file = std::env::temp_dir().join(format!("coder-runmode-file-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        assert!(
            RunMode::Default
                .effective(file.to_str().unwrap())
                .readonly(),
            "指向普通文件时工作区不可用（cwd 必须是目录）"
        );
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn 默认模式不禁止任何工具() {
        for name in crate::tools::BuiltinTools::builtin_tool_names() {
            assert!(
                !RunMode::Default.blocked(&name),
                "默认模式必须能调用 {name}"
            );
        }
        assert!(!RunMode::Default.blocked("run_command"));
    }

    /// 反向护栏：新加内置工具时必须在此显式归类，否则测试即红。
    ///
    /// 为什么值得钉：只读模式的保证是「写类工具不可用」。一个没被归类的新写工具
    /// 会被静默当成只读放行——那种缺口在测试里看不出来，只在真跑任务时才炸。
    #[test]
    fn 内置工具全部被显式分类() {
        let known = |n: &str| {
            matches!(
                n,
                "read_file"
                    | "list_dir"
                    | "search_code"
                    | "write_file"
                    | "edit_file"
                    | "run_command"
                    | "run_background"
                    | "wait_task"
                    | "get_task_output"
                    | "kill_task"
                    | "ask_user_question"
            )
        };
        for name in crate::tools::BuiltinTools::builtin_tool_names() {
            assert!(known(&name), "内置工具未归类，请补进只读模式的判据: {name}");
        }
    }

    #[test]
    fn 只读模式禁写类与命令但保留读类() {
        let p = RunMode::Plan;
        for name in [
            "write_file",
            "edit_file",
            "run_command",
            "run_background",
            "kill_task",
            "mcp_reconnect",
        ] {
            assert!(p.blocked(name), "只读模式必须禁止: {name}");
        }
        for name in [
            "read_file",
            "list_dir",
            "search_code",
            "wait_task",
            "get_task_output",
            "use_skill",
            "update_plan",
            "finish_task",
            "spawn_subagent",
            // 提问只读地作用于「人的注意力」，不改本机任何状态；只读模式下恰恰最需要它
            // （先摸清现状、把需要拍板的取舍问清楚，再给方案）。
            "ask_user_question",
        ] {
            assert!(!p.blocked(name), "只读模式不应误伤读类/规划类工具: {name}");
        }
        // 外部工具（带命名空间前缀）宿主无法判定读写属性 → 不受限（边界必须如实声明）
        assert!(!p.blocked("mcp__github__create_issue"));
    }

    #[test]
    fn 提示词如实声明边界() {
        assert_eq!(RunMode::Default.notice(), None, "默认模式不得描述限制");
        let n = RunMode::Plan.notice().unwrap();
        assert!(n.contains("只读模式"), "必须点名模式");
        assert!(
            n.contains("write_file") && n.contains("run_command"),
            "必须列出被禁工具"
        );
        assert!(
            n.contains("MCP") && n.contains("不受该限制"),
            "必须如实说明外部工具不在约束内（否则是对保证的过度声称）"
        );
    }
}
