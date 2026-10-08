//! 模式系统（mode registry）：名称 → 工具 roster + 只读性 + **专属系统指令** + 会话锁定。
//!
//! 与 [`crate::preset`] 的关系：`preset` 是**能力裁剪的判据表**（roster / read_only），
//! 本章在此之上补两样东西，使「模式」成为完整的**工作方式定义**：
//!
//! 1. `prompt`：一段**专属系统指令**——决定这个模式「怎么干活」（编排者只调度不亲自动手、
//!    某语言模式只讲该语言的纪律）。它注入到 context 段（[`Priority::High`]），与工具裁剪同源判定。
//! 2. `lock`：该模式是否**会话级锁定**——一旦会话首次提交任务，模式就定死，后续轮次不可改。
//!
//! # 载体（三层，先到先得）
//!
//! ```text
//! 内置（代码声明，唯一来源，不依赖配置文件）
//!   ↓ 被覆盖
//! <工作区>/.coder/modes/*.md      # 项目级：可新增自定义模式，也可覆盖同名内置模式
//! ```
//!
//! 每个 `.md` 用 frontmatter 声明 `name` / `description` / `read_only` / `tools` / `lock` /
//! `external` / `subagent_mode`，**正文即专属系统指令**（`prompt`）。frontmatter 解析复用 [`crate::frontmatter`]
//! （与技能、子代理同一套，避免第三个解析器再次踩「行内 `---` 切在汉字中间」的线上事故）。
//!
//! # 与身份文件（`.coder/system.md`）的关系：互不冲突，可同时生效
//!
//! 工作区存在 `.coder/system.md`（或 `.pi/system.md`）时，**模式系统照常可用**：
//! 身份文件只替换 **system 段的「身份与目标」**（软内容，见 [`crate::identity::load`]），
//! 而模式的专属指令注入 **context 段的「运行模式」**（见 [`crate::run_mode::RunMode::notice_at`]）——
//! 两者落点不同，因此「默认模式 + 自定义身份」= 用自己的身份干活；
//! 「极简 + 自定义身份」= 用自己的身份、但只用极简那套工具与纪律。
//!
//! 曾有过「工作区有身份文件 ⇒ 模式系统整体禁用」的设计，**已删除**：它把「身份怎么写」与
//! 「任务怎么干」两件正交的事绑在了一起，用户被迫二选一（写了自己的身份就再也选不了模式）。
//!
//! # 为什么禁止「静默降级」
//!
//! 模式决定工具集与行为纪律。一个被静默忽略的模式请求 = 用户拿到一个**与他所选不同**的任务
//! （选了编排者却全能力直写文件、选了只读却改了文件）。因此本模块的解析分两口：
//! - [`Mode::parse_stored`]：**读库**用，宽松（老库残留值按默认，免得历史任务半残）；
//! - [`Mode::parse_requested`]：**请求**用，严格（未知值 / 被禁用时报错，绝不降级）。

use std::path::Path;

use crate::preset;
use crate::tools::restriction::ToolRestriction;

/// 项目级模式定义目录（相对工作区根）。
pub const MODES_DIR: &str = ".coder/modes";

/// 单份模式定义正文（专属系统指令）的截断字节（UTF-8 边界安全）。
/// 与身份文件同一量级：32 KiB 足够写清「怎么干活」，再长就该进 `.coder/rules/`。
pub const PER_MODE_PROMPT_MAX_BYTES: usize = 32 * 1024;

/// `subagent_mode` 的「继承本模式」取值（与不写该字段同义，供手写配置显式表达意图）。
pub const SUBAGENT_INHERIT: &str = "inherit";

/// 拒绝改写内置模式定义时的统一文案（界面与 API 共用同一句话，避免两处各写一版）。
pub fn builtin_readonly_message(name: &str) -> String {
    format!(
        "{name} 是内置模式，其定义不可修改（内置模式由宿主代码声明，是唯一来源）；\
         如需定制，请新建一个模式（模式名不与内置名重名）——\
         手写 .coder/modes/{name}.md 覆盖内置定义的做法仍受支持，但不再由界面与 API 写入"
    )
}

/// 一个模式（内置声明 或 工作区 `.md` 定义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mode {
    /// 模式名（请求 `mode` 字段与 `runs.mode` 列的字面值）。
    pub name: String,
    /// 一行说明（界面下拉展示）。
    pub description: String,
    /// 是否只读：即便工具在 roster 内，写类工具也一律禁止。
    ///
    /// **与 roster 不是一回事**：roster 是「只许用这几个」，`read_only` 是「在这几个里
    /// 再拿掉写类」。极简模式靠 roster 限定能力（它**含** `write_file` / `edit_file`），
    /// 因此它 `read_only = false`；若两者同时开，写类会被 `deny` 掉，只剩读——那不是极简的语义。
    pub read_only: bool,
    /// `None` = 不裁剪（全量）；`Some` = 白名单，名单外不下发也不执行。
    pub tools: Option<Vec<String>>,
    /// 是否加载**外部扩展**：MCP server 工具、插件工具与插件指令、技能清单与 `use_skill`。
    ///
    /// `false` = 本模式只用内置 roster 里的工具，外部来源一概**不接入**（不下发、不注入
    /// 相关上下文段、连「试着连一下」都不做）。极简模式据此表达「不加载 MCP / 插件 / 技能」。
    /// 工作区 `.md` 用 `external: false` 声明；缺省 `true`。
    pub external: bool,
    /// 专属系统指令（注入 context 段）。空 = 不注入。
    pub prompt: String,
    /// 派出的子代理应当运行的模式名；`None` = **继承本模式**（默认）。
    ///
    /// 为什么需要它：有些模式的 roster 表达的是「**本次任务由谁动手**」，而不是能力政策。
    /// 编排者正是这种——它自己不写文件、不跑命令（roster 里没有这些工具），唯一手段是
    /// `spawn_subagent`；若子代理也继承它的 roster，「派发」这条**唯一路径**同样没有写类工具，
    /// 任何需要落地的子任务都做不成，编排者模式价值归零。
    ///
    /// 取值：模式名字面值，或 [`SUBAGENT_INHERIT`]（= 继承，与不写同义）。
    /// 两条硬约束（实现见 [`crate::run_mode::RunMode::delegation_at`]）：
    /// - **只读模式一律继承**：`read_only` 是硬边界，只读模式即便声明了本字段也不放宽
    ///   （否则「父任务不能写、却让子任务替它写」的绕过口又开了）；
    /// - **目标解析不到一律继承**：失败收敛，绝不放宽。
    pub subagent_mode: Option<String>,
    /// true = 该模式**会话级锁定**：会话首次提交后不可再改。
    pub lock: bool,
    /// true = **内部模式**：宿主自己会用，但**不对外提供**——
    /// 不出现在 `GET /api/modes`、不可被客户端显式请求、不进错误文案的模式枚举。
    ///
    /// 唯一内置的内部模式是 `plan`（只读）：它由 [`crate::run_mode::RunMode::effective`]
    /// 在工作区目录不存在时强制套用。读库路径（[`crate::run_mode::RunMode::parse_stored`]）
    /// **仍然解析得到它**，使排队 / 重试 / 重启恢复的历史任务保持原语义（否则一个排队的
    /// 只读任务会在出队时悄悄变成全能力）。
    ///
    /// 工作区 `.coder/modes/plan.md` 同名覆盖后 `internal = false`（以文件为准）——
    /// 想把这个能力拿回界面的人可以用这种方式显式声明。
    pub internal: bool,
    /// 是否内置（界面据此区分「内置」与「自定义」；自定义可被工作区文件覆盖）。
    pub builtin: bool,
}

impl Mode {
    /// 本模式对应的工具限制（allow = roster；read_only 时叠加 deny 写类）。
    ///
    /// 与 [`crate::run_mode::RunMode::restriction`] 同源：`tools: None` 表示**不限 allow**
    /// （不是空白名单）；空 roster 必须用 `Some(vec![])` 表达。
    pub fn restriction(&self) -> ToolRestriction {
        let base = match &self.tools {
            None => ToolRestriction::open(),
            Some(list) => ToolRestriction::allow_only(list.iter().cloned()),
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

    /// 该工具在本模式下是否被禁止。
    #[allow(dead_code)] // 仅测试使用（生产路径走 RunMode::blocked_at）
    pub fn blocked(&self, tool: &str) -> bool {
        !self.restriction().permits(tool)
    }

    /// 提示词里的一句话说明（`None` = 不加，用于默认模式不向模型描述不存在的限制）。
    pub fn notice(&self) -> Option<String> {
        if self.prompt.trim().is_empty() {
            None
        } else {
            Some(self.prompt.trim().to_string())
        }
    }
}

/// 内置模式：声明式表（与协议工具、内置工具同源，不依赖配置文件）。
///
/// 顺序即 `GET /api/modes` 的下拉顺序。`default` 必须排第一（省略 mode 即选它）。
///
/// 每个内置模式的 `prompt` 都必须写清「它与其他模式的区别在哪」——模式的价值就在于
/// **换一种干活方式**，若两段指令只差一句话，那就是同一模式的两个名字。
fn builtin() -> Vec<Mode> {
    vec![
        Mode {
            name: preset::DEFAULT.to_string(),
            description: "全能力：读写文件、执行命令、派发子代理".to_string(),
            read_only: false,
            tools: None,
            external: true,
            prompt: String::new(),
            // 默认模式自己就能动手，子代理照旧继承它（继承 = 现状，最省心的默认）。
            subagent_mode: None,
            lock: false,
            internal: false,
            builtin: true,
        },
        Mode {
            name: ORCHESTRATOR.to_string(),
            description: "编排者：先拆解任务，凡可并行的子任务一律派发，自己不亲自动手".to_string(),
            read_only: false,
            // 编排者**不亲自动手**：读写文件 / 执行命令 / 后台任务一律不下发。
            // 保留派发（spawn_subagent）、计划（update_plan）、提问（ask_user_question）、
            // 收尾（finish_task），以及 use_skill 与子代理结果回收所需的 get_task_output。
            tools: Some(
                ORCHESTRATOR_TOOLS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            ),
            external: true,
            prompt: ORCHESTRATOR_PROMPT.to_string(),
            // **子代理按默认全能力运行**：编排者的 roster 去掉了全部写类/执行类工具，
            // 而它干活的手段只有派发。若子代理也继承这套 roster，派出去的子代理同样不能写文件
            // 也不能跑命令 —— 「只调度不亲自动手」就退化成「谁也不动手」，模式价值归零。
            // 这不是放开门禁：只读性（`plan` / 工作区目录不存在）仍然照旧继承，
            // 见 `RunMode::delegation_at` 的第一条硬约束。
            subagent_mode: Some(preset::DEFAULT.to_string()),
            lock: true,
            internal: false,
            builtin: true,
        },
        Mode {
            name: preset::MINIMAL.to_string(),
            description: "极简：只用文件读写与列目录，不加载 MCP、插件与技能".to_string(),
            // 能力边界由 roster 白名单给（它**含写类**：极简能读写工作区里的文件），
            // 因此这里必须是 false —— `read_only = true` 会把 roster 内的 write_file / edit_file
            // 再 deny 掉，那就成了「又一个只读模式」，与极简的语义相反。
            read_only: false,
            tools: Some(
                preset::MINIMAL_TOOLS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            ),
            external: false,
            prompt: MINIMAL_PROMPT.to_string(),
            // 极简的 roster 里**没有** `spawn_subagent`，派发根本不可用，无需声明子代理模式。
            subagent_mode: None,
            lock: true,
            internal: false,
            builtin: true,
        },
        Mode {
            name: preset::PLAN.to_string(),
            description: "只读：先摸清现状给出方案，落地由人确认（宿主的强制回退，不对外提供）"
                .to_string(),
            read_only: true,
            tools: None,
            external: true,
            prompt: PLAN_PROMPT.to_string(),
            // 只读模式一律按继承处理（硬边界）；写 None 让「没有例外」在数据上也看得见。
            subagent_mode: None,
            lock: false,
            // 内部模式：不出现在选择器 / `GET /api/modes`，也不接受客户端显式请求。
            // 它由「工作区目录不存在 ⇒ 强制只读」使用（见 `RunMode::effective`）。
            internal: true,
            builtin: true,
        },
    ]
}

/// 编排者模式名（与 [`crate::preset::ORCHESTRATOR`] 同源，不另写字面值）。
pub const ORCHESTRATOR: &str = crate::preset::ORCHESTRATOR;

/// 编排者模式的工具 roster（白名单）：只保留「调度」相关工具，去掉一切「亲自动手」的工具。
///
/// - `spawn_subagent`：唯一的执行手段；
/// - `update_plan` / `finish_task`：协议工具，不列即无法正常收尾；
/// - `ask_user_question`：拆解遇到歧义时必须能问人；
/// - `get_task_output` / `wait_task`：取回子代理与后台任务的结果（只读地看结果，不改本机）；
/// - `use_skill`：加载技能以判断该派哪种子代理；
/// - `read_file` / `list_dir` / `search_code`：**只读侦察**——拆解任务前必须能看清现状，
///   否则「凡可并行一律派发」会退化成瞎猜。
///
/// **刻意不含**：`write_file` / `edit_file` / `run_command` / `run_background` / `kill_task` /
/// `mcp_reconnect`。这就是「只调度不亲自动手」的机械保证——不是靠提示词求模型自觉。
pub const ORCHESTRATOR_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "search_code",
    "spawn_subagent",
    "update_plan",
    "finish_task",
    "ask_user_question",
    "get_task_output",
    "wait_task",
    "use_skill",
];

/// 编排者模式的专属系统指令。
///
/// 关键纪律必须**可判定**（不含「尽量/适当」）：先拆解、可并行必派发、自己不写文件、
/// 汇总各子代理结论、最后如实说明哪些子任务未完成。
const ORCHESTRATOR_PROMPT: &str = "本次任务是**编排者模式（orchestrator）**：你的职责是**调度**，不是亲手干活。\n\
    \n\
    必须遵守：\n\
    1. 收到任务后**先用 `update_plan` 拆解**成若干可独立执行的子任务，写清每个子任务的边界与验收标准。\n\
    2. 凡两个及以上**互不依赖**的子任务，必须用 `spawn_subagent` **在同一轮内并发派发**，不得串行一个个做。\n\
    3. **你自己不写文件、不改文件、不执行命令**——这些工具没有下发给你。需要落地改动时，把改动内容写进子任务的描述里，由子代理执行。
    子代理按**默认全能力**运行（它们的工具集不受本模式约束）：因此子任务里必须写清要改哪些文件、
    要跑什么命令、验收标准是什么，否则子代理只能读到现状而无法落地。\n\
    4. 只读侦察（`read_file` / `list_dir` / `search_code`）是为了把子任务写准，不是为了自己动手：读到的结论要转成子任务的输入，而不是自己接着改。\n\
    5. 汇总时以**子代理返回的证据**为准（可验证句柄、文件路径、命令输出）；子代理的自述是未经核实的主张，涉及外部副作用时必须自己核对。\n\
    6. 收尾前逐条对照计划：哪个子任务未派发、哪个失败了，必须如实写进 `finish_task` 的 summary，不得只报成功项。";

/// 极简模式的专属系统指令。
///
/// 与其它模式**互不共享**（每个模式自己一段，见 `各模式专属指令互不重复`）：极简的纪律是
/// 「只用文件读写与列目录、不加载外部扩展、轮次尽量少」，它不描述别的模式有什么限制。
const MINIMAL_PROMPT: &str =
    "本次任务是**极简模式（minimal）**：只用文件读写与列目录干活，不加载 MCP、插件与技能。\n\
    \n\
    可用工具仅：`read_file` / `write_file` / `edit_file` / `list_dir` 与协议工具（`update_plan` / `finish_task`）。\n\
    宿主**没有**给你 `run_command` / `search_code` / `spawn_subagent` / `use_skill`，也没有任何外部工具；\n\
    要看清目录就用 `list_dir` 逐层看，不要靠试错去猜工具名。\n\
    目标是以**最少的轮次**完成：先定准要动的文件，再直接读或改，不要为了「看全」反复列目录。\n\
    任务收尾照常调用 `finish_task`，在 summary 里写清改了哪些文件。";

/// 只读模式的专属系统指令。
///
/// **必须列出被禁工具名**（`write_file` / `run_command` 等）：只写「写类工具」不算说清，
/// 模型会去猜边界在哪。
const PLAN_PROMPT: &str = "本次任务是**只读模式（plan）**：`write_file` / `edit_file` / \
     `run_command` / `run_background` / `kill_task` / `mcp_reconnect` 均不可用，调用了也会被拒绝。\
     需要查证只能用读类工具（`read_file` / `list_dir`）；外部 MCP 与插件工具不受该限制，\
     其副作用由各自提供方决定。\
     只查证、给方案，不改动本机任何状态——把结论与建议写进正文与 `finish_task` 的 summary，\
     需要落地时由用户以默认模式重新提交。";

/// **对外提供**的模式（`GET /api/modes` 的清单、错误文案里的模式枚举）：
/// 全部模式减去 [`Mode::internal`] 那些。
///
/// 为什么要一个专门的函数而不是在路由里 `filter`：可选项清单有**三个**消费者
/// （路由下发、`parse_requested` 的报错枚举、界面），三处各过滤一次就一定会漂移——
/// 而漂移的症状是「报错里列着一个下拉里没有的名字」，用户照着试还是 400。
pub fn selectable(cwd: &str) -> Vec<Mode> {
    collect(cwd).into_iter().filter(|m| !m.internal).collect()
}

/// 对外提供的模式名（按 [`selectable`] 顺序）。
pub fn selectable_names(cwd: &str) -> Vec<String> {
    selectable(cwd).into_iter().map(|m| m.name).collect()
}

/// 全部**内置**模式名（不论工作区是否有同名覆盖文件）。
///
/// 判定「这个名字是不是内置的」必须用**内置表**而不是 `collect` 的结果：工作区放一份
/// `minimal.md` 覆盖后，`Mode::builtin` 仍是 true（[`collect`] 刻意保留该标记），
/// 但按名字去 `collect` 里找会命中那个**工作区定义**，据此判来源就会把内置名认成自定义名。
///
/// 非测试构建下当前无调用方（生产判据一律用 [`is_builtin_name`]），但它是后者的枚举面：
/// 「哪些名字是保留的」需要能整体列出才会被测试逐名逐个覆盖（`routes/modes_admin.rs`
/// 的「内置模式不可通过接口改写」就是逐名跑一遍），删掉就只能手写一份可能漏项的名单。
#[allow(dead_code)]
pub fn builtin_names() -> Vec<String> {
    builtin().into_iter().map(|m| m.name).collect()
}

/// 该名字是否为内置模式的**保留名**（内置表里的名字，当前工作区有无覆盖文件都一样）。
///
/// 用途：**内置模式定义不可被改写**——设置页与 `PUT /api/modes/:name` 一律拒绝写入
/// 同名 `.md`（见 `routes/modes_admin.rs::put_mode`）。内置模式是宿主的既定行为载体
/// （`default` / `orchestrator` / `minimal` / `plan` 的 roster 与专属指令被代码与文档引用），
/// 让界面把它整份覆盖掉，等于把「内置模式表」这条唯一来源交给一次误点。
///
/// 手写 `.coder/modes/<内置名>.md` 仍按覆盖生效（[`collect`] 的行为不变）：那是一份**显式**
/// 落盘的声明，且已有用户靠它把内部模式 `plan` 拿回界面（见 `docs/CONFIGURATION.md`），
/// 禁掉会让升级后的行为静默改变。
pub fn is_builtin_name(name: &str) -> bool {
    builtin().iter().any(|m| m.name == name)
}

/// 收集全部模式：内置（可被工作区同名 `.md` 覆盖）+ 工作区新增。
///
/// 顺序：内置顺序在前（同名保留内置位置），工作区新增按名称排序追加。
/// 同名以**工作区定义为准**（覆盖内置语义），这与子代理「内置不可覆盖」相反——
/// 模式是**用户自己的工作方式**，覆盖内置比新增一个近似的自定义模式更好用。
pub fn collect(cwd: &str) -> Vec<Mode> {
    let mut out = builtin();
    let dir = Path::new(cwd).join(MODES_DIR);
    for m in scan_dir(&dir) {
        match out.iter_mut().find(|x| x.name == m.name) {
            Some(slot) => {
                // 工作区覆盖：保留 `builtin` 标记反映「这个位置来自内置表」，
                // 但描述/工具/prompt 全部以文件为准。名字非法（与内置冲突且空正文）时也覆盖，
                // 让用户能用空文件表达「禁用这个内置模式」——但正文为空时 prompt 为空，
                // notice() 返回 None，不会向模型注入空段。
                let was_builtin = slot.builtin;
                *slot = Mode {
                    builtin: was_builtin,
                    ..m
                };
            }
            None => out.push(m),
        }
    }
    out
}

/// 按名查模式（内置 + 工作区）。`cwd` 为空或目录不存在时退化为只看内置。
pub fn get(cwd: &str, name: &str) -> Option<Mode> {
    collect(cwd).into_iter().find(|m| m.name == name)
}

/// 全部模式名（按 [`collect`] 顺序，**含内部模式**）。
///
/// 判据面（「这个名字认不认识」）用它；给用户看的可选项用 [`selectable_names`]。
///
/// 非测试构建下当前无调用方（生产路径判存在性一律走 [`get`]），但它是该模块
/// 「判据面 vs 对外面」这条区分的一半，删掉会让后者失去参照。
#[allow(dead_code)]
pub fn names(cwd: &str) -> Vec<String> {
    collect(cwd).into_iter().map(|m| m.name).collect()
}

/// 扫描一个目录下的 `*.md` 模式定义。解析失败（无 name / 非法）逐项跳过并告警，不影响其余。
///
/// 逐项独立成败：一个坏文件不得让整个模式清单消失（那会让用户「所有模式突然没了」，
/// 且找不到原因）。
fn scan_dir(dir: &Path) -> Vec<Mode> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return out,
    };
    // 目录项顺序不保证稳定（不同文件系统/并发写）；排序后再解析，保证 `collect` 结果确定。
    let mut paths: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        })
        .collect();
    paths.sort();
    for path in paths {
        match parse_file(&path) {
            Ok(m) => out.push(m),
            Err(e) => tracing::warn!(path = %path.display(), "模式定义解析失败，已跳过: {e}"),
        }
    }
    out
}

/// 解析单个模式定义文件。
///
/// `name` 缺省时用文件名（去扩展名）——这样 `.coder/modes/rust.md` 不写 `name:` 也能用，
/// 少一处必填就少一处写错。
fn parse_file(path: &Path) -> Result<Mode, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err("疑似二进制".to_string());
    }
    let decoded = crate::tools::encoding::decode_file_bytes(&bytes);
    let fm = crate::frontmatter::split(&decoded.text);
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let name = crate::frontmatter::value(fm.head, "name").unwrap_or(fallback_name);
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("缺少 name（且文件名也无法作为名字）".to_string());
    }
    if !valid_name(&name) {
        return Err(format!("非法模式名 {name:?}：只允许字母数字与 - _ ."));
    }
    let description = crate::frontmatter::value(fm.head, "description")
        .unwrap_or_else(|| format!("自定义模式 {name}"));
    let read_only = crate::frontmatter::value(fm.head, "read_only")
        .map(|v| truthy(&v))
        .unwrap_or(false);
    // `tools` 键：**区分「没写」与「写了空」**。没写 = 不裁剪（全量）；写了 `[]` = 全拒。
    let tools = crate::frontmatter::value(fm.head, "tools").map(|_| {
        crate::frontmatter::list(fm.head, "tools")
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<String>>()
    });
    let lock = crate::frontmatter::value(fm.head, "lock")
        .map(|v| truthy(&v))
        .unwrap_or(false);
    // `external`：**缺省 true**（不写 = 照常加载外部扩展）。与 `tools` 的「没写 ≠ 写了空」
    // 同一取舍：默认值要让「什么都没写的模式」与内置默认模式行为一致。
    let external = crate::frontmatter::value(fm.head, "external")
        .map(|v| truthy(&v))
        .unwrap_or(true);
    // `subagent_mode`：**缺省 = 继承本模式**（安全默认：不放宽）。`inherit` 与不写同义。
    // 只做「去空白 + 空值/ inherit 归一」，**不校验目标是否存在**：目标集合只有把内置表与
    // 整个工作区目录合起来才完整，而本函数只看见一个文件；解析处（`RunMode::delegation_at`）
    // 判定未知目标并收敛为继承。大小写不归一：模式名区分大小写，归一反而会指向另一个模式。
    let subagent_mode = crate::frontmatter::value(fm.head, "subagent_mode")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && v != SUBAGENT_INHERIT);
    let prompt = crate::text::truncate_bytes_with_note(
        fm.body.trim(),
        PER_MODE_PROMPT_MAX_BYTES,
        "…（模式指令过长，已截断）",
    );
    Ok(Mode {
        name,
        description,
        read_only,
        tools,
        external,
        prompt,
        subagent_mode,
        lock,
        // 工作区定义一律**对外提供**：同名覆盖 `plan` 时以文件为准（`internal` 就此失效），
        // 想把这个能力拿回界面的人正是要用这种方式显式声明它。
        internal: false,
        builtin: false,
    })
}

/// 模式名合法性：与子代理/技能同一口径（便于当作文件名、URL 段与 DB 字面值）。
///
/// `pub(crate)`：写端点（`routes::modes_admin`）必须在**做任何文件操作之前**用同一口径校验名字——
/// 模式名会变成文件名，`../evil` 这类值必须被拒。两处各写一份校验必然漂移。
///
/// **必须校验的不只是 PUT**：读到本条的人很容易只给「写」加校验，而路由的 `:name` 是
/// **百分号解码后**的原始字符串，`DELETE`/`GET` 同样会拿着 `../../x` 去拼路径——
/// 实测过（审阅者红队）：`DELETE /api/modes/..%2F..%2Fx` 能删掉 `.coder/modes/` 之外的任意 `.md`。
/// 凡把 name 拼进路径的入口都先过这里。
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// frontmatter 布尔值口径：`true` / `1` / `yes` / `on`（大小写不敏感）为真，其余为假。
fn truthy(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "true" | "1" | "yes" | "on"
    )
}

// ---------------------------------------------------------------------------
// 会话级锁定：把「请求模式」与「会话已锁定模式」合成为本轮真正生效的模式
// ---------------------------------------------------------------------------

/// 一次模式解析的结果：本轮生效的模式 + 即将写入会话锁的值（`None` = 不需写）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// 本轮真正生效的模式字面值（`None` = 默认全能力）。
    pub effective: Option<String>,
    /// 本次提交要把会话锁定成的值（`Some(_)` = 本会话首次提交，需要写入）；
    /// `None` = 会话已锁定过，本次不写。
    pub lock_to: Option<Option<String>>,
}

/// 把「请求里的模式」与「会话已锁定的模式」合成为本轮生效的模式。
///
/// 规则（会话级锁定语义）：
/// - 会话**尚未锁定**（`locked = None`）：用请求模式，并把它作为锁定值写回；
/// - 会话**已锁定**：一律用锁定值。请求里带了**不同**的显式模式 → 报错（不静默忽略）：
///   静默忽略会让用户以为切换生效了，而实际整轮都是旧模式。
/// - `locked = Some(m)` 里 `m = None` 表示「锁定为默认全能力」。
///
/// `requested` 为 `None` = 请求未指定模式（省略 `mode` 字段）。
pub fn resolve_with_lock(
    requested: Option<&str>,
    locked: Option<Option<String>>,
) -> Result<Resolved, String> {
    match locked {
        // 已锁定：以锁定值为准；显式请求不同值时报错。
        Some(locked_value) => {
            let requested_norm = requested.map(str::trim).filter(|s| !s.is_empty());
            let requested_db = match requested_norm {
                None => None,
                Some(v) if v == preset::DEFAULT => None,
                Some(v) => Some(v),
            };
            if let Some(req) = requested_db {
                if Some(req.to_string()) != locked_value {
                    return Err(format!(
                        "本会话的模式已在前一个任务时锁定为 {:?}，不能改为 {req:?}；\
                         想要别的模式请新建会话（模式在会话开始前可选、开始后锁定）。",
                        locked_value.as_deref().unwrap_or(preset::DEFAULT)
                    ));
                }
            }
            Ok(Resolved {
                effective: locked_value,
                lock_to: None,
            })
        }
        // 未锁定：取请求模式，并锁定之。
        None => Ok(Resolved {
            effective: requested
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != preset::DEFAULT)
                .map(str::to_string),
            lock_to: Some(
                requested
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != preset::DEFAULT)
                    .map(str::to_string),
            ),
        }),
    }
}

#[cfg(test)]
mod tests;
