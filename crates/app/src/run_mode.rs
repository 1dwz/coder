//! 运行模式（`runs.mode` / `sessions.mode`）：**工作方式 + 能力边界**的载体。
//!
//! 一个模式决定三件事：
//! 1. **工具集**（哪些工具下发、哪些在执行期被拒）——机械保证，不靠提示词自律；
//! 2. **只读性**（写类工具即便在 roster 内也一律禁止）；
//! 3. **专属系统指令**（这个模式「怎么干活」）——注入 context 段，见 [`RunMode::notice`]。
//!
//! 模式的**定义**在 [`crate::modes`]（内置表 + 工作区 `.coder/modes/*.md`）；
//! 本章只负责**解析、持久化字面值与能力判定**。
//!
//! # 解析口径（各不相同，不可混用）
//!
//! | 入口 | 用途 | 未知名 | 内部模式（`plan`） |
//! |---|---|---|---|
//! | [`RunMode::parse_stored`] | **读库**（历史行） | 按默认（老库残留不该让任务半残） | 正常解析（排队/重试/恢复保持原语义） |
//! | [`RunMode::parse_requested`] | **请求**（客户端提交） | 报错 | 报错（不对外提供） |
//!
//! 三条口径各自解决一类问题：读库宽松是为了历史数据，请求严格是为了不静默降级，
//! 内部模式只堵请求是因为「工作区目录不存在 ⇒ 只读」得靠它活着（见 [`RunMode::effective`]）。
//!
//! 请求路径必须走 [`parse_requested`]：静默降级会交付一个**能力与所选不同**的任务
//! （以为是编排者 → 实际全能力直接改文件）。
//!
//! # 会话级锁定
//!
//! 模式在**会话首次提交任务时定死**（落 `sessions.mode`），此后该会话所有轮次都用它。
//! 换模式必须新建会话。理由见 [`crate::modes`] 的文档：中途切模式会让工具集、
//! 历史 `tool_calls` 与提示词三者不同步（业界踩坑集中于此）。
//!
//! # 边界（不得过度声称）
//!
//! 外部 MCP / 插件工具**不在 plan 模式的约束内**（宿主无从判断远端工具是否只读）。
//! 但具名模式的 roster 是**绝对白名单**（含外部工具按名字剔除）；而「根本不该有外部工具」
//! 的模式（极简）另有一条更早的闸：`Mode::external = false` 让外部工具**连装配阶段**
//! 都不参与（见 [`RunMode::external_at`]）。

use std::sync::Arc;

use crate::modes;

/// 一次任务的运行模式（已解析的快照：名字 + 该名字当前的判定）。
///
/// `Mode` 变体携带 `Arc<str>`（工作区模式名是动态字符串，不能是 `&'static str`）；
/// 因此本类型是 `Clone` 而非 `Copy`——判定只看快照内容，不看来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunMode {
    /// 全能力（`None` 落库）。
    Default,
    /// 只读：禁止内置写类工具与命令执行。
    Plan,
    /// 具名模式（内置或工作区定义）：能力由 [`crate::modes::get`] 解析。
    Mode(Arc<str>),
}

/// `plan` 模式在 `runs.mode` / `sessions.mode` 列里的字面值。
pub const PLAN: &str = crate::preset::PLAN;

/// 子代理该用哪个模式：由**父任务的模式**决定（见 [`RunMode::delegation_at`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delegation {
    /// 子代理继承父模式（**默认**；也是「声明了但不可用」时的收敛结果）。
    Inherit,
    /// 子代理改用指定模式（`None` = 默认全能力）。
    Use(Option<String>),
}

impl RunMode {
    /// 模式的字面值（落库 / 回显 / 界面比对用）。`Default` 返回 `None`（不写无信息量的 `"default"`）。
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Default => None,
            Self::Plan => Some(PLAN),
            Self::Mode(n) => Some(n),
        }
    }

    /// 落库值：与 [`RunMode::name`] 同源（`Default` 存 `NULL`）。
    pub fn as_db(&self) -> Option<&str> {
        self.name()
    }

    /// 解析**库里**记的模式值（宽松）：`None` / 空 / 工作区里查不到的名字一律按默认。
    ///
    /// 为什么宽松：模式是新增能力，老库残留的任意字符串（历史上 `mode` 长期无人读）
    /// 不该让任务变成半残。只用于读库——请求路径必须走 [`RunMode::parse_requested`]。
    ///
    /// `cwd` 缺失（空串）时只看内置模式；工作区自定义模式名在无 cwd 场景下按默认处理。
    pub fn parse_stored(cwd: &str, raw: Option<&str>) -> Self {
        let Some(v) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::Default;
        };
        if v == crate::preset::DEFAULT {
            return Self::Default;
        }
        match modes::get(cwd, v) {
            Some(_) => Self::from_name(v),
            None => Self::Default,
        }
    }

    /// 兼容旧调用点（无 cwd 场景，如子代理继承父 run 的 mode 字面值）：
    /// 等价于 [`RunMode::parse_stored`] 但只看内置模式。
    ///
    /// **不要**在请求路径用它——那会漏掉工作区自定义模式并把它们静默降级成默认。
    /// 当前只有测试与「无 cwd 的遗留调用点」用它，故在非测试构建下不报 unused。
    #[allow(dead_code)]
    pub fn parse(raw: Option<&str>) -> Self {
        Self::parse_stored("", raw)
    }

    /// 校验**客户端请求**里的模式值（严格）：命中返回该模式，未命中 / 是内部模式返回人读原因。
    ///
    /// 省略（`None` / 空）等于默认模式。
    ///
    /// **内部模式（`plan`）不接受显式请求**：它的能力（写类工具全禁）由「工作区目录不存在 ⇒
    /// 强制只读」这一宿主判定使用，不提供给人选。提交它会得到 400 并列出真正可用的模式——
    /// 若静默把它当普通模式受理，界面上就会出现一个不由界面提供的模式值。
    pub fn parse_requested(cwd: &str, raw: Option<&str>) -> Result<Self, String> {
        let trimmed = raw.map(str::trim).unwrap_or("");
        if trimmed.is_empty() || trimmed == crate::preset::DEFAULT {
            return Ok(Self::Default);
        }
        match modes::get(cwd, trimmed) {
            // `plan` 有专属变体（`RunMode::Plan`）：它的判定与提示词文案是独立一条，
            // 不随模式表变化。但它已转为**内部模式**，不对客户端开放。
            Some(m) if m.name == PLAN => Err(format!(
                "模式 {trimmed:?} 是宿主内部使用的只读回退（工作区目录不存在时自动套用），\
                 不对客户端提供：mode 只支持省略或 {} 中的名字",
                modes::selectable_names(cwd).join(" / ")
            )),
            Some(m) if m.internal => Err(format!(
                "模式 {trimmed:?} 不对外提供（宿主内部使用）：mode 只支持省略或 {}",
                modes::selectable_names(cwd).join(" / ")
            )),
            Some(m) => Ok(Self::Mode(Arc::from(m.name.as_str()))),
            None => Err(format!(
                "未知模式 {trimmed:?}（mode 取值不合法）：可用模式为 {}",
                modes::selectable_names(cwd).join(" / ")
            )),
        }
    }

    /// 派出的子代理该运行在哪个模式（`None` 字面值 = 默认全能力）。
    ///
    /// 默认**继承本模式**。这是「只读模式不得经一次派发绕过」的实现：父任务被限成
    /// 「不能写文件、不能执行命令」时，子代理若拿默认模式，一次 `spawn_subagent` 就绕过了门禁。
    ///
    /// 例外只有一个：本模式（或工作区里覆盖它的那份 `.md`）显式声明了
    /// [`crate::modes::Mode::subagent_mode`]。那是「**本模式靠派发干活**」的声明——编排者的
    /// roster 里没有任何写类/执行类工具（它不亲自动手），唯一手段就是派发；子代理若也继承
    /// 那套 roster，派出去的子代理同样只能读，任何需要落地的子任务都做不成。
    ///
    /// 两条硬约束（都是**失败收敛为继承**，绝不放宽能力）：
    /// 1. **只读模式一律继承**：`read_only` 是硬边界（`plan` 与工作区目录不存在时的强制回退都在
    ///    此列），声明 `subagent_mode` 也不会让子代理拿到写类工具；
    /// 2. **目标解析不到一律继承**：目标集合要含工作区自定义模式才完整，写错名字时子代理
    ///    退回继承而不是「按默认全能力跑」（后者会让一个笔误变成提权）。
    ///
    /// 注意：工作区目录不存在时子代理**仍然只读**——子代理的 `run_exec` 自己会再走一遍
    /// [`RunMode::effective`]（它用的还是同一个 cwd），与这里无关。
    pub fn delegation_at(&self, cwd: &str) -> Delegation {
        if self.readonly_at(cwd) {
            return Delegation::Inherit;
        }
        let Some(target) = self
            .definition(cwd)
            .and_then(|m| m.subagent_mode)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty() && v != crate::modes::SUBAGENT_INHERIT)
        else {
            return Delegation::Inherit;
        };
        if target == crate::preset::DEFAULT {
            return Delegation::Use(None);
        }
        match crate::modes::get(cwd, &target) {
            // `parse_stored` 把名字归一成落库字面值（default → None，plan → "plan"）。
            Some(m) => Delegation::Use(
                Self::parse_stored(cwd, Some(m.name.as_str()))
                    .as_db()
                    .map(str::to_string),
            ),
            None => {
                // 不静默：名字写错是配置问题，但收敛方向固定为「继承」（不放宽）。
                tracing::warn!(
                    mode = %self.name().unwrap_or(crate::preset::DEFAULT),
                    target = %target,
                    "subagent_mode 指向的模式在本工作区不存在，子代理按继承父模式处理（不放宽能力）"
                );
                Delegation::Inherit
            }
        }
    }

    /// 从**已确认存在**的模式名构造（内部用；不做存在性校验）。
    fn from_name(name: &str) -> Self {
        if name == PLAN {
            Self::Plan
        } else {
            Self::Mode(Arc::from(name))
        }
    }

    /// 本模式当前的定义快照（`cwd` 决定工作区自定义模式能否解析到）。
    ///
    /// `Default` / `Plan` 恒有定义（内置）；`Mode(name)` 解析不到时返回 `None`——
    /// 调用方据此走「全拒」而不是「放行」。
    pub fn definition(&self, cwd: &str) -> Option<modes::Mode> {
        match self {
            Self::Default => modes::get(cwd, crate::preset::DEFAULT),
            Self::Plan => modes::get(cwd, PLAN),
            Self::Mode(n) => modes::get(cwd, n),
        }
    }

    /// 本模式是否只读。
    ///
    /// **解析不到定义时按只读处理**（`Mode(name)` 指向一个已被删掉的模式）：
    /// 宁可少给能力，也不静默放行。
    pub fn readonly_at(&self, cwd: &str) -> bool {
        match self.definition(cwd) {
            Some(m) => m.read_only,
            None => !matches!(self, Self::Default),
        }
    }

    /// 本模式对工具集合的限制（唯一判据源：下发侧与执行侧都从这里派生）。
    ///
    /// 解析不到定义 → `allow_only(空)` = **全拒**（绝不静默放行）。
    pub fn restriction_at(&self, cwd: &str) -> crate::tools::restriction::ToolRestriction {
        match self.definition(cwd) {
            Some(m) => m.restriction(),
            None => match self {
                // 默认模式即便定义缺失（模式表被用户改坏）也不该全拒：它是「无模式」的语义。
                Self::Default => crate::tools::restriction::ToolRestriction::open(),
                _ => crate::tools::restriction::ToolRestriction::allow_only(Vec::<String>::new()),
            },
        }
    }

    /// 本模式是否加载**外部扩展**（MCP 工具、插件工具与指令、技能清单与 `use_skill`）。
    ///
    /// 判据与 [`RunMode::restriction_at`] 同源（都从模式定义读），因此「不下发外部工具」
    /// 与「不试着连外部服务」「不往上下文里写外部指令段」三件事永远同值。
    ///
    /// 解析不到定义 → `false`（宁可少给能力，也不静默接入外部工具）。
    pub fn external_at(&self, cwd: &str) -> bool {
        match self.definition(cwd) {
            Some(m) => m.external,
            None => false,
        }
    }

    /// 该工具在本模式下是否禁止（`cwd` 版本）。
    pub fn blocked_at(&self, cwd: &str, tool: &str) -> bool {
        !self.restriction_at(cwd).permits(tool)
    }

    /// 执行期拒绝文案（**唯一实现**：`tools::pipeline` 与 `agent::execute_tool_round` 共用）。
    pub fn deny_reason_at(&self, cwd: &str, tool: &str) -> String {
        match self {
            Self::Default => format!("不允许调用 {tool}"),
            Self::Plan => format!(
                "本次任务是只读模式（plan），不允许调用 {tool}（会改变本机状态）。\
                 请改用读类工具完成查证；需要落地改动，由用户以默认模式重新提交该任务"
            ),
            Self::Mode(name) => match self.definition(cwd) {
                Some(m) => format!(
                    "本次任务是模式（{name}）：{}，不允许调用 {tool}。\
                     需要更多能力时由用户新建会话并选择其它模式。",
                    m.description
                ),
                None => format!("不允许调用 {tool}（未知模式 {name}）"),
            },
        }
    }

    /// 提示词里的一句话说明（`None` = 不加）。
    ///
    /// `Default` 返回 `None`：不向模型描述一个不存在的限制（默认模式整段缺席，
    /// 使绝大多数任务的上下文逐字节不变，不吃前缀缓存）。
    pub fn notice_at(&self, cwd: &str) -> Option<String> {
        if matches!(self, Self::Default) {
            return None;
        }
        match self.definition(cwd) {
            Some(m) => m.notice(),
            None => None,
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
    /// 必须同时用在**创建时**（[`crate::runs::RunManager::create_with_mode`]）
    /// 与**执行时**（`agent::run_exec`）。
    pub fn effective(self, cwd: &str) -> Self {
        if crate::workspaces::dir_exists(cwd) {
            self
        } else {
            Self::Plan
        }
    }

    // ——— 无 cwd 的便捷包装（只看内置模式）———
    //
    // 这些方法只为兼容不关心工作区自定义模式的调用点（单元测试）。**任何能拿到 cwd 的
    // 生产路径都应走 `*_at` 版本**——否则工作区自定义模式会被静默当成「不认识」而全拒。
    // 当前仅测试使用，故在非测试构建下不报 unused。

    /// 见 [`RunMode::readonly_at`]（cwd = 空，只看内置）。
    #[allow(dead_code)]
    pub fn readonly(&self) -> bool {
        self.readonly_at("")
    }

    /// 见 [`RunMode::restriction_at`]（cwd = 空，只看内置）。
    #[allow(dead_code)]
    pub fn restriction(&self) -> crate::tools::restriction::ToolRestriction {
        self.restriction_at("")
    }

    /// 见 [`RunMode::blocked_at`]（cwd = 空，只看内置）。
    #[allow(dead_code)]
    pub fn blocked(&self, tool: &str) -> bool {
        self.blocked_at("", tool)
    }

    /// 见 [`RunMode::deny_reason_at`]（cwd = 空，只看内置）。
    #[allow(dead_code)]
    pub fn deny_reason(&self, tool: &str) -> String {
        self.deny_reason_at("", tool)
    }

    /// 见 [`RunMode::notice_at`]（cwd = 空，只看内置）。
    #[allow(dead_code)]
    pub fn notice(&self) -> Option<String> {
        self.notice_at("")
    }
}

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

    /// 内置模式的判定在「无工作区」下必须与旧行为逐字一致。
    const NO_WS: &str = "Z:/__coder_run_mode_不存在的工作区__";

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        crate::test_support::fresh_temp_dir(&format!("runmode-{tag}"))
    }

    /// 删目录：Windows 上会被杀软/搜索索引短暂持有句柄而导致 `PermissionDenied`，
    /// 重试几次（本测试关心的是 `effective` 判定，不是文件系统卫生）。
    fn remove_dir_with_retry(dir: &std::path::Path) {
        for _ in 0..10 {
            if std::fs::remove_dir_all(dir).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // 最终仍失败不让测试红：该目录不在本测试的断言范围内
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 只有plan字面值开启只读() {
        assert_eq!(RunMode::parse_stored(NO_WS, Some("plan")), RunMode::Plan);
        assert!(
            RunMode::parse_stored(NO_WS, Some(" plan ")).readonly(),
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
                RunMode::parse_stored(NO_WS, raw),
                RunMode::Default,
                "未知/缺省取值必须按默认处理: {raw:?}"
            );
        }
    }

    #[test]
    fn 请求里的非法模式必须被拒而不是降级() {
        assert_eq!(
            RunMode::parse_requested(NO_WS, None).unwrap(),
            RunMode::Default
        );
        assert_eq!(
            RunMode::parse_requested(NO_WS, Some("")).unwrap(),
            RunMode::Default
        );
        assert_eq!(
            RunMode::parse_requested(NO_WS, Some("default")).unwrap(),
            RunMode::Default
        );
        // 内部模式 plan：不对外提供 → 报错（并给出真正可用的模式清单）
        assert!(RunMode::parse_requested(NO_WS, Some("plan")).is_err());
        // ptc 是已声明但未实现：报错必须说「未实现」而不是让人去查拼写。
        // ptc 不是模式名，因此这里就是普通的未知模式报错（与模式系统一致）。
        let e = RunMode::parse_requested(NO_WS, Some("ptc")).unwrap_err();
        assert!(e.contains("ptc"), "{e}");
        // 静默降级 = 交付一个能改文件的任务，而客户端以为要的是只读
        for bad in ["PLAN", "Plan", "readonly", "read-only", "随便"] {
            let e = RunMode::parse_requested(NO_WS, Some(bad)).unwrap_err();
            assert!(e.contains(bad), "报错必须回显收到的值: {e}");
        }
        // 首尾空白是传输噪音，不是非法值
        assert_eq!(
            RunMode::parse_requested(NO_WS, Some("  minimal  ")).unwrap(),
            RunMode::Mode(Arc::from("minimal"))
        );
    }

    /// 具名模式（极简 / 编排者）解析、落库往返一致、roster 外工具一律 blocked。
    #[test]
    fn 具名模式解析与roster拦截() {
        let m = RunMode::parse_requested(NO_WS, Some("minimal")).unwrap();
        assert_eq!(m, RunMode::Mode(Arc::from("minimal")));
        assert_eq!(m.as_db(), Some("minimal"));
        assert_eq!(
            RunMode::parse_stored(NO_WS, Some("minimal")),
            m,
            "落库再读回必须一致"
        );
        assert!(m.notice().unwrap().contains("极简"));

        // roster 内：文件读写与列目录（极简能改工作区里的文件）
        for ok in ["read_file", "write_file", "edit_file", "list_dir"] {
            assert!(!m.blocked(ok), "极简必须放行 {ok}");
        }
        // roster 外（含读类的检索工具与其它一切）全部拒绝
        for banned in [
            "search_code",
            "ask_user_question",
            "run_command",
            "run_background",
            "wait_task",
            "get_task_output",
            "kill_task",
            "spawn_subagent",
            "use_skill",
            "mcp_reconnect",
            // 外部工具：roster 是绝对白名单，按名字剔除
            "mcp__github__create_issue",
            "ex__plugin__do_it",
        ] {
            assert!(m.blocked(banned), "极简模式必须拒绝 {banned}");
        }
        assert!(
            !m.readonly(),
            "极简不是只读：roster 里的 write_file / edit_file 必须真能用"
        );
        // 拒绝文案带模式名与工具名
        let reason = m.deny_reason("run_command");
        assert!(
            reason.contains("minimal") && reason.contains("run_command"),
            "{reason}"
        );
    }

    /// 编排者模式：**只调度不亲自动手**——写类 / 执行类必须被 blocked。
    #[test]
    fn 编排者模式拒写类工具() {
        let m = RunMode::parse_requested(NO_WS, Some("orchestrator")).unwrap();
        for banned in [
            "write_file",
            "edit_file",
            "run_command",
            "run_background",
            "kill_task",
            "mcp_reconnect",
        ] {
            assert!(m.blocked(banned), "编排者必须拒 {banned}（那是亲自动手）");
        }
        // 派发与只读侦察必须放行
        for ok in ["spawn_subagent", "update_plan", "finish_task", "read_file"] {
            assert!(!m.blocked(ok), "编排者必须放行 {ok}");
        }
        assert!(!m.readonly(), "编排者不是只读模式");
    }

    /// 子代理模式（[`RunMode::delegation_at`]）的完整判据表。
    ///
    /// 四条各自对应一种失效形态：
    /// - 缺省继承：默认模式与任何未声明的模式都不放宽；
    /// - 声明生效：**编排者**把子代理改派到默认全能力（它的 roster 里没写类工具，
    ///   子代理若也继承就什么也落地不了）；
    /// - 只读压倒声明：只读模式即便声明了目标也不放宽（「父任务不能写、却让子任务替它写」）；
    /// - 目标不存在则收敛为继承：一个笔误不得变成提权。
    #[test]
    fn 子代理模式继承与改派() {
        use crate::modes::SUBAGENT_INHERIT;
        assert_eq!(
            RunMode::parse_stored(NO_WS, None).delegation_at(NO_WS),
            Delegation::Inherit,
            "默认模式不做改派"
        );
        assert_eq!(
            RunMode::parse_requested(NO_WS, Some("orchestrator"))
                .unwrap()
                .delegation_at(NO_WS),
            Delegation::Use(None),
            "编排者必须把子代理改派到默认全能力"
        );
        // 只读模式（含内部回退 plan）逐字不变：声明了也不放宽。
        assert_eq!(RunMode::Plan.delegation_at(NO_WS), Delegation::Inherit);
        let gone = "Z:/__coder_run_mode_不存在的目录__";
        for stored in [RunMode::Default, RunMode::Plan] {
            assert_eq!(
                stored.clone().effective(gone).delegation_at(gone),
                Delegation::Inherit,
                "强制只读（工作区目录不存在）不得改派: {stored:?}"
            );
        }

        // 工作区声明：生效 / 显式 inherit / 目标不存在 / 只读模式声明
        let dir = tmp_dir("delegation");
        let p = dir.join(crate::modes::MODES_DIR);
        std::fs::create_dir_all(&p).unwrap();
        let write = |file: &str, body: &str| std::fs::write(p.join(file), body).unwrap();
        write(
            "to-minimal.md",
            "---\ndescription: 交给极简\nsubagent_mode: minimal\n---\n",
        );
        write(
            "to-inherit.md",
            &format!("---\ndescription: 显式继承\nsubagent_mode: {SUBAGENT_INHERIT}\n---\n"),
        );
        write(
            "to-ghost.md",
            "---\ndescription: 指向不存在的模式\nsubagent_mode: ghost\n---\n",
        );
        write(
            "ro-with-target.md",
            "---\ndescription: 只读却声明了目标\nread_only: true\nsubagent_mode: minimal\n---\n",
        );
        let cwd = dir.to_str().unwrap();
        assert_eq!(
            RunMode::parse_stored(cwd, Some("to-minimal")).delegation_at(cwd),
            Delegation::Use(Some("minimal".to_string()))
        );
        assert_eq!(
            RunMode::parse_stored(cwd, Some("to-inherit")).delegation_at(cwd),
            Delegation::Inherit
        );
        assert_eq!(
            RunMode::parse_stored(cwd, Some("to-ghost")).delegation_at(cwd),
            Delegation::Inherit,
            "目标不存在必须收敛为继承（一个笔误不得变成提权）"
        );
        let ro = RunMode::parse_stored(cwd, Some("ro-with-target"));
        assert!(ro.readonly_at(cwd), "该模式确实是只读");
        assert_eq!(
            ro.delegation_at(cwd),
            Delegation::Inherit,
            "只读模式不得把子代理改派到能写的模式"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 未知名读库宽松变默认，但一旦以 `Mode(name)` 进入判定就全拒——绝不静默放行。
    #[test]
    fn 未知模式读库宽容但判定全拒() {
        assert_eq!(
            RunMode::parse_stored(NO_WS, Some("ghost")),
            RunMode::Default
        );
        let ghost = RunMode::Mode(Arc::from("ghost"));
        assert!(ghost.blocked("read_file"), "未知模式必须连读类也拒");
        assert!(ghost.readonly(), "未知模式按只读处理");
        assert!(RunMode::parse_requested(NO_WS, Some("ghost")).is_err());
    }

    #[test]
    fn 默认模式存NULL不写无意义字面量() {
        assert_eq!(RunMode::Default.as_db(), None);
        assert_eq!(RunMode::Plan.as_db(), Some("plan"));
        // 往返一致：落库再读回必须还是同一个模式
        for m in [RunMode::Default, RunMode::Plan] {
            assert_eq!(RunMode::parse_stored(NO_WS, m.as_db()), m);
        }
    }

    /// 工作区目录不存在 ⇒ 无论库里记的是什么，本轮都只读。
    #[test]
    fn 工作区目录不存在时强制只读() {
        let dir = tmp_dir("effective");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let existing = dir.to_str().unwrap().to_string();

        for stored in [RunMode::Default, RunMode::Plan] {
            assert_eq!(
                stored.clone().effective(&existing),
                stored,
                "目录仍在时不得改变模式: {stored:?}"
            );
        }

        // Windows 上删目录可能因杀软/索引短暂持有句柄而失败；本测试只关心 `effective`
        // 的判定，因此重试几次而不是用 `unwrap()` 把偶发 IO 当成断言失败。
        remove_dir_with_retry(&dir);
        assert!(!crate::workspaces::dir_exists(&existing));
        for stored in [RunMode::Default, RunMode::Plan] {
            assert_eq!(
                stored.clone().effective(&existing),
                RunMode::Plan,
                "目录被删后必须只读: {stored:?}"
            );
        }
        // 空 cwd / 不存在的路径 / 指向普通文件（不是目录）一律按「不可用」
        for bad in ["", "   ", "Z:/__不存在的目录__"] {
            assert!(
                RunMode::Default.clone().effective(bad).readonly(),
                "非目录路径必须强制只读: {bad:?}"
            );
        }
        // 「cwd 指向一个普通文件」：用一个确实不存在的路径 + 新建文件。
        // 不能直接用 `tmp_dir` —— 它建的是**目录**，往目录路径写文件会失败。
        let file = std::env::temp_dir().join(format!("coder-runmode-file-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        assert!(
            RunMode::Default
                .effective(file.to_str().unwrap())
                .readonly(),
            "指向普通文件时工作区不可用（cwd 必须是目录）"
        );
        let _ = std::fs::remove_file(&file);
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

    /// 反向护栏：新加内置工具时必须显式归类，否则测试即红。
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

    /// 工作区自定义模式必须能经 cwd 解析到，且其 roster 生效。
    /// **反向对照**：把 cwd 换成空串（只看内置），同一个名字必须解析不到。
    #[test]
    fn 工作区自定义模式按cwd解析() {
        let dir = tmp_dir("ws-mode");
        let p = dir.join(crate::modes::MODES_DIR).join("mine.md");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            "---
description: 我的
tools: [read_file]
---
只读地看。
",
        )
        .unwrap();
        let cwd = dir.to_str().unwrap();
        let m = RunMode::parse_requested(cwd, Some("mine")).expect("cwd 下应能解析到自定义模式");
        // 必须用 `blocked_at(cwd, ..)`：`blocked`（无 cwd）只会看内置模式，
        // 自定义模式的 roster 靠 cwd 解析，用错版本会把「不认识」误当成「全拒」。
        assert!(
            m.blocked_at(cwd, "edit_file"),
            "自定义模式的 roster 必须生效"
        );
        assert!(!m.blocked_at(cwd, "read_file"));
        assert_eq!(m.notice_at(cwd).as_deref(), Some("只读地看。")); // 反向对照：无 cwd 时解析不到 → 请求被拒
        assert!(RunMode::parse_requested("", Some("mine")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 身份文件**不禁用模式**（见模块文档）：`.coder/system.md` 只替换 system 段的身份，
    /// 模式的专属指令住在 context 段，两者可同时生效。此处保留一条回归：
    /// 工作区有身份文件时，请求路径与读库路径都必须照常工作。
    #[test]
    fn 身份文件不禁用模式() {
        let dir = tmp_dir("identity-ok");
        std::fs::create_dir_all(dir.join(".coder")).unwrap();
        std::fs::write(dir.join(".coder/system.md"), "身份").unwrap();
        let cwd = dir.to_str().unwrap();
        assert_eq!(
            RunMode::parse_requested(cwd, None).unwrap(),
            RunMode::Default
        );
        assert_eq!(
            RunMode::parse_requested(cwd, Some("minimal")).unwrap(),
            RunMode::Mode(Arc::from("minimal"))
        );
        assert_eq!(RunMode::parse_stored(cwd, Some("plan")), RunMode::Plan);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 内部模式（`plan`）不对外提供：请求路径必须 400 并列出真正可用的模式，
    /// 而读库路径照旧解析得到（否则排队 / 重试 / 恢复的只读任务会静默变成全能力）。
    #[test]
    fn 内部模式不接受显式请求() {
        let e = RunMode::parse_requested(NO_WS, Some("plan")).unwrap_err();
        assert!(e.contains("plan"), "报错要回显收到的值: {e}");
        assert!(
            e.contains("minimal") && !e.contains("plan / "),
            "报错只能列出对外提供的模式: {e}"
        );
        // 读库不堵：历史/排队/恢复的 plan 任务保持原语义
        assert_eq!(RunMode::parse_stored(NO_WS, Some("plan")), RunMode::Plan);
        assert_eq!(RunMode::Plan.as_db(), Some("plan"));
        // 对外清单里也不得有它
        assert!(!modes::selectable_names(NO_WS).iter().any(|n| n == PLAN));
    }

    /// 极简不加载外部扩展；默认模式与编排者照常加载；解析不到定义则不加载。
    #[test]
    fn 外部扩展开关按模式判定() {
        assert!(
            RunMode::parse_requested(NO_WS, None)
                .unwrap()
                .external_at(NO_WS),
            "默认模式必须加载外部扩展"
        );
        assert!(
            !RunMode::parse_requested(NO_WS, Some("minimal"))
                .unwrap()
                .external_at(NO_WS),
            "极简必须不加载 MCP / 插件 / 技能"
        );
        assert!(
            RunMode::parse_requested(NO_WS, Some("orchestrator"))
                .unwrap()
                .external_at(NO_WS),
            "编排者靠外部派发干活，必须加载"
        );
        assert!(
            !RunMode::Mode(Arc::from("ghost")).external_at(NO_WS),
            "未知模式不接入外部工具"
        );
    }
}
