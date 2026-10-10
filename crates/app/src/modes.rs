//! 模式系统（mode registry）：名称 → 工具 roster + 只读性 + **专属系统指令** + 会话锁定。
//!
//! 与 [`crate::preset`] 的关系：`preset` 是**能力裁剪的判据表**（roster / read_only），
//! 本章在此之上补两样东西，使「模式」成为完整的**工作方式定义**：
//!
//! 1. `prompt`：一段**专属系统指令**——决定这个模式「怎么干活」（某语言模式只讲该语言的纪律）。
//!    它注入到 context 段（[`Priority::High`]），与工具裁剪同源判定。
//! 2. `lock`：该模式是否**会话级锁定**——一旦会话首次提交任务，模式就定死，后续轮次不可改。
//!
//! # 载体（三层，先到先得）
//!
//! ```text
//! 内置（代码声明，唯一来源，不依赖配置文件）
//!   ↓ 被覆盖
//! <数据目录>/modes/*.md          # 全局：可新增自定义模式，也可覆盖同名内置模式
//!   ↓ 被覆盖
//! <工作区>/.coder/modes/*.md     # 项目级（最高优先）：可新增自定义模式，也可覆盖同名内置/全局模式
//! ```
//!
//! 优先级方向与 [`crate::agents`] 一致：**项目级覆盖全局**（工作区那一份最贴近「此刻这个
//! 项目该怎么干活」）。同名以先出现者为准（内置 > 全局 > 项目），实现见 [`collect`]。
//!
//! 每个 `.md` 用 frontmatter 声明 `name` / `description` / `read_only` / `tools` / `lock` /
//! `external`，**正文即专属系统指令**（`prompt`）。frontmatter 解析复用 [`crate::frontmatter`]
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
//! （选了只读却改了文件）。因此本模块的解析分两口：
//! - [`Mode::parse_stored`]：**读库**用，宽松（老库残留值按默认，免得历史任务半残）；
//! - [`Mode::parse_requested`]：**请求**用，严格（未知值 / 被禁用时报错，绝不降级）。

use std::path::Path;

use crate::preset;
use crate::tools::restriction::ToolRestriction;

/// 项目级模式定义目录（相对工作区根）。全局层的落点见 [`crate::paths::modes_dir`]。
pub const MODES_DIR: &str = ".coder/modes";

mod migrate;

pub use migrate::migrate_all;

/// 容器内模式定义的文件名（`<层>/modes/<模式名>/mode.md`）。
///
/// **为什么是固定名而不是 `<模式名>.md`**：目录名已经是模式名，文件再叫一遍毫无信息量；
/// 固定名让「容器」这个概念在磁盘上可见（`modes/rust/` 里一眼就是 `mode.md` + `skills/`），
/// 也让目录改名不会导致「定义还在、解析不到」（定义名从**目录名**取，见 [`parse_file`]）。
pub const MODE_FILE: &str = "mode.md";

/// 容器内模式专属技能目录名（`<层>/modes/<模式名>/skills/`）。
///
/// 每个子目录 = 一个技能，内含 `SKILL.md`，格式与全局技能目录**完全一致**
/// （`<数据目录>/skills/<技能名>/SKILL.md`）——同一个解析器，不引入第二种技能形态。
pub const MODE_SKILLS_DIR: &str = "skills";

/// 单份模式定义正文（专属系统指令）的截断字节（UTF-8 边界安全）。
/// 与身份文件同一量级：32 KiB 足够写清「怎么干活」，再长就该进 `.coder/rules/`。
pub const PER_MODE_PROMPT_MAX_BYTES: usize = 32 * 1024;

/// 模式的技能加载策略（frontmatter 键 `skills`）。
///
/// 与 `tools` 的三态**刻意不同**：`tools` 是「名单外一律不许用」的绝对白名单，
/// 而技能的常见需求是「在全局技能之上再挂一份本模式专用的」——所以缺省是
/// **全都要**（全局 + 模式专属），只有显式写 `none` 或写了数组才收窄。
///
/// | frontmatter | 取值 | 加载 |
/// |---|---|---|
/// | 缺失 / `all` / `true` / `yes` / `on` | [`ModeSkills::All`] | 全局目录 + 模式专属目录 |
/// | `none` / `false` / `no` / `off` | [`ModeSkills::None`] | 一个都不加载 |
/// | 数组，如 `[git, deploy]` | [`ModeSkills::Only`] | 只加载这些名字（来源不限） |
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModeSkills {
    /// 全局 + 模式专属目录里的全部技能。**这是缺省**（`#[default]`）：老定义没有这个键，
    /// 升级后行为必须一字不变。
    #[default]
    All,
    /// 一个都不加载（技能清单段与 `use_skill` 都不出现）。
    None,
    /// 只加载这些名字的技能。
    Only(Vec<String>),
}

impl ModeSkills {
    /// 对外 JSON 形态（API 的 `skills` 字段）：`"all"` / `"none"` / 名字数组。
    ///
    /// 数组用 `Vec<String>` 而非 `serde_json::Value`——前端要按「三种取值分别渲染」
    /// 判断（`Array.isArray`），返回 `null` 或字符串都会让它走进错误分支。
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            ModeSkills::All => serde_json::Value::String("all".into()),
            ModeSkills::None => serde_json::Value::String("none".into()),
            ModeSkills::Only(v) => serde_json::Value::Array(
                v.iter()
                    .map(|s| serde_json::Value::String(s.clone()))
                    .collect(),
            ),
        }
    }

    /// 是否与 `all`（缺省）等价——界面据此把「什么都没写」显示成「全部」。
    #[allow(dead_code)] // 文档化的判定口，当前调用方只有测试与界面语义对照
    pub fn is_all(&self) -> bool {
        matches!(self, ModeSkills::All)
    }
}

/// frontmatter 的 `skills` 键解析（唯一实现，设置页与手写文件同口径）。
///
/// 判定顺序很重要：**先看是不是布尔字面值**（`none`/`false` 要当「不加载」而不是
/// 当成一个名叫 `none` 的技能名），再看是不是列表。两者都不像时按 [`ModeSkills::All`]
/// 处理并告警——与 `modes::scan_dir` 的「坏文件逐项跳过而非整体消失」同一取向：
/// 一个写坏的键不该让整个模式定义作废。
pub fn parse_skills(head: &str) -> ModeSkills {
    let Some(raw) = crate::frontmatter::value(head, "skills") else {
        return ModeSkills::All;
    };
    let v = raw.trim();
    if v.eq_ignore_ascii_case("all") || truthy(v) {
        return ModeSkills::All;
    }
    if v.eq_ignore_ascii_case("none") || falsy(v) {
        return ModeSkills::None;
    }
    // 列表形态：`[a, b]` 与 `a, b` 都支持（frontmatter::list 已统一）。
    let names: Vec<String> = crate::frontmatter::list(head, "skills")
        .into_iter()
        .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if names.is_empty() {
        return ModeSkills::All;
    }
    ModeSkills::Only(names)
}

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
    ///
    /// **与 `skills` 是两条轴、且有先后**：`external = false` 更早——技能连目录都不扫；
    /// `skills` 只在 `external = true` 时起作用，收窄「扫哪些目录、留哪些名字」。
    pub external: bool,
    /// 技能的加载策略（frontmatter 键 `skills`）：全部 / 不加载 / 只要这几个名字。
    ///
    /// 缺省 [`ModeSkills::All`]（全局 + 模式专属目录）。见 [`ModeSkills`] 与
    /// [`crate::skills::resolve_scope`]。
    pub skills: ModeSkills,
    /// 专属系统指令（注入 context 段）。空 = 不注入。
    pub prompt: String,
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
    /// 定义来源层级：内置 / 全局（数据目录）/ 项目级（工作区 `.coder/modes/`）。
    ///
    /// **与 `builtin` 是两件事**：`builtin` 回答「这个名字是不是宿主代码里的保留名」，
    /// `source` 回答「这份定义此刻从哪个 `.md` 读来」（或没有文件 = 内置表）。
    /// 工作区写一份 `minimal.md` 覆盖后 `source = Project` 而 `builtin` 仍为 true。
    pub origin: ModeOrigin,
    /// 该定义所在的**文件**绝对路径（`None` = 内置表，无文件）。
    ///
    /// 用途：算出**模式专属技能目录**（与定义同层的 `<模式名>/skills/`，见
    /// [`crate::skills::mode_skills_dir_of`]）。这是 `origin` 的补充而非替代：`origin` 只说
    /// 层级（全局 / 项目级），而专属目录必须落在**该层到底面的哪个目录**上——
    /// `CODER_DATA_DIR` 可覆盖数据目录，用 `origin` 去猜路径会猜错。
    pub file: Option<String>,
}

/// 模式定义的来源层级。顺序即优先级（内置 < 全局 < 项目级，后者覆盖前者）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeOrigin {
    /// 内置表（代码声明，无文件）。
    Builtin,
    /// 全局：`<数据目录>/modes/*.md`。
    Global,
    /// 项目级：`<工作区>/.coder/modes/*.md`。
    Project,
}

impl ModeOrigin {
    /// 对外字段值（API 的 `source`）——`builtin` / `global` / `workspace`。
    ///
    /// `workspace` 是**项目级的历史字面值**，不改：前端与文档早已按它取值，
    /// 改名会让旧界面与新界面在同一份响应上各判一半。新增的全局层用 `global`。
    pub fn label(self) -> &'static str {
        match self {
            ModeOrigin::Builtin => "builtin",
            ModeOrigin::Global => "global",
            ModeOrigin::Project => "workspace",
        }
    }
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
            skills: ModeSkills::All,
            prompt: String::new(),
            lock: false,
            internal: false,
            builtin: true,
            origin: ModeOrigin::Builtin,
            file: None,
        },
        Mode {
            name: preset::MINIMAL.to_string(),
            description: "极简：文件读写、列目录、执行命令，不加载 MCP、插件与技能".to_string(),
            // 能力边界由 roster 白名单给（它**含写类与执行命令**：极简能读写工作区文件、跑本地命令），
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
            // `external = false` 已经让技能连目录都不扫；这里再写死 `None` 只是把话说死，
            // 使「极简不加载技能」在 `skills` 这条轴上也是显式的（两条轴都指向同一边）。
            skills: ModeSkills::None,
            prompt: MINIMAL_PROMPT.to_string(),
            lock: true,
            internal: false,
            builtin: true,
            origin: ModeOrigin::Builtin,
            file: None,
        },
        Mode {
            name: preset::PLAN.to_string(),
            description: "只读：先摸清现状给出方案，落地由人确认（宿主的强制回退，不对外提供）"
                .to_string(),
            read_only: true,
            tools: None,
            external: true,
            skills: ModeSkills::All,
            prompt: PLAN_PROMPT.to_string(),
            lock: false,
            // 内部模式：不出现在选择器 / `GET /api/modes`，也不接受客户端显式请求。
            // 它由「工作区目录不存在 ⇒ 强制只读」使用（见 `RunMode::effective`）。
            internal: true,
            builtin: true,
            origin: ModeOrigin::Builtin,
            file: None,
        },
    ]
}

/// 极简模式的专属系统指令。
///
/// 与其它模式**互不共享**（每个模式自己一段）：极简的纪律是
/// 「只用文件读写、列目录与执行命令、不加载外部扩展、轮次尽量少」，它不描述别的模式有什么限制。
const MINIMAL_PROMPT: &str =
    "本次任务是**极简模式（minimal）**：只用文件读写、列目录与执行命令干活，不加载 MCP、插件与技能。\n\
    \n\
    可用工具仅：`read_file` / `write_file` / `edit_file` / `list_dir` / `run_command` 与协议工具（`update_plan` / `finish_task`）。\n\
    宿主**没有**给你 `search_code` / `spawn_subagent` / `use_skill`，也没有任何外部工具；\n\
    要看清目录就用 `list_dir` 逐层看，不要靠试错去猜工具名。\n\
    目标是以**最少的轮次**完成：先定准要动的文件与要跑的命令，再直接读/改/执行，不要为了「看全」反复列目录。\n\
    任务收尾照常调用 `finish_task`，在 summary 里写清改了哪些文件、跑了哪些命令。";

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
/// （`default` / `minimal` / `plan` 的 roster 与专属指令被代码与文档引用），
/// 让界面把它整份覆盖掉，等于把「内置模式表」这条唯一来源交给一次误点。
///
/// 手写 `.coder/modes/<内置名>.md` 仍按覆盖生效（[`collect`] 的行为不变）：那是一份**显式**
/// 落盘的声明，且已有用户靠它把内部模式 `plan` 拿回界面（见 `docs/CONFIGURATION.md`），
/// 禁掉会让升级后的行为静默改变。
pub fn is_builtin_name(name: &str) -> bool {
    builtin().iter().any(|m| m.name == name)
}

/// 收集全部模式：内置（可被同名 `.md` 覆盖）+ 全局（数据目录）+ 项目级（工作区）。
///
/// 顺序：内置顺序在前（同名保留内置位置），自定义新增按名称排序追加。
/// 同名以**后加载者为准**，加载序为 **全局 → 项目级**，因此项目级覆盖全局、
/// 二者都覆盖内置（这与子代理「内置不可覆盖」相反——模式是**用户自己的工作方式**，
/// 覆盖内置比新增一个近似的自定义模式更好用）。
///
/// `cwd` 为空时只加载内置 + 全局（没有工作区就没有项目级那一层）。
pub fn collect(cwd: &str) -> Vec<Mode> {
    let mut out = builtin();
    // 全局层（数据目录）先加载：可被项目级同名覆盖。
    let global_dir = crate::paths::modes_dir();
    scan_dir(&global_dir, ModeOrigin::Global, &mut out);
    // 项目级层（工作区，最高优先）。
    if !cwd.trim().is_empty() {
        let dir = Path::new(cwd).join(MODES_DIR);
        scan_dir(&dir, ModeOrigin::Project, &mut out);
    }
    out
}

/// 按名查模式（内置 + 工作区）。`cwd` 为空或目录不存在时退化为只看内置。
///
/// **层叠语义**：同名多层时只返回此刻生效的那一份（项目级 > 全局 > 内置）。
/// 界面要「读某一层在磁盘上的那一份」时必须用 [`get_in`]——否则两层同名时
/// 点全局那份的编辑会加载到项目级的内容（同名时全局那份在 `collect` 里已被覆盖掉）。
pub fn get(cwd: &str, name: &str) -> Option<Mode> {
    collect(cwd).into_iter().find(|m| m.name == name)
}

/// 某一层里**被更高优先层覆盖掉**的那份定义（同名，但不在生效清单里）。
///
/// 为什么需要它：`collect` 是层叠去重的，两层同名时只有生效的那一份进清单
/// （项目级覆盖全局、两者都覆盖内置）。被覆盖的那份**仍在磁盘上**，用户却完全看不到它
/// ——不知道它存在、也就不会去删它，而它会在别的会话（别的 cwd）里突然又生效。
/// 这是本仓反复出现的「静默」类缺陷，因此清单必须能把它如实带出来。
///
/// 只返回**当前层**那一份：往下的层由调用方各查一次（项目级查全局、全局查内置），
/// 这样每个调用点的语义都显式，不必在一个函数里叠三层判据。
pub fn shadowed_in(cwd: &str, name: &str, origin: ModeOrigin) -> Option<Mode> {
    // 只有「生效层比它更高」时它才是被覆盖的：同名的那份必须真的存在于更高层。
    let effective = collect(cwd).into_iter().find(|m| m.name == name)?;
    if effective.origin == origin {
        return None; // 它自己就是生效的那份，没有被覆盖
    }
    get_in(cwd, name, origin)
}

/// 精确读**某一层**的模式定义（不做层叠、不看下层）。
///
/// 与 [`get`] 的分工：`get` 回答「此刻生效的是哪一份」，本函数回答「那一层磁盘上有什么」。
/// 设置页的编辑器按**定义自己所在的层**寻址，必须用本函数——用 `get` 会让两层同名时
/// 点全局那份却加载到项目级的内容，用户既看不到也改不到自己要点的那份。
///
/// `cwd` 为空时项目级那一层不存在（返回 `None`），与 [`collect`] 同判据。
pub fn get_in(cwd: &str, name: &str, origin: ModeOrigin) -> Option<Mode> {
    match origin {
        // 内置表没有文件载体：它「所在的那一层」就是内置表本身，按名在表里找。
        ModeOrigin::Builtin => builtin().into_iter().find(|m| m.name == name),
        ModeOrigin::Global => {
            let dir = crate::paths::modes_dir();
            parse_container(&dir.join(name), ModeOrigin::Global).ok()
        }
        ModeOrigin::Project => {
            if cwd.trim().is_empty() {
                return None;
            }
            let dir = Path::new(cwd).join(MODES_DIR);
            parse_container(&dir.join(name), ModeOrigin::Project).ok()
        }
    }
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

/// 扫描一个模式层目录下的**模式容器**：每个子目录 = 一个模式。
///
/// 布局（两层同形）：
///
/// ```text
/// <层>/modes/<模式名>/mode.md        # 定义（frontmatter + 专属系统指令正文）
/// <层>/modes/<模式名>/skills/<技能>/SKILL.md   # （可选）该模式专属技能
/// ```
///
/// 解析失败（无 `mode.md` / 名字非法 / 疑似二进制）逐个跳过并告警，不影响其余——
/// 逐项独立成败：一个坏容器不得让整个模式清单消失（那会让用户「所有模式突然没了」，
/// 且找不到原因）。
///
/// `origin` 是本目录所属层级，写进每个解析出的 [`Mode::origin`]（同名覆盖时后者赢，见 [`collect`]）。
fn scan_dir(dir: &Path, origin: ModeOrigin, out: &mut Vec<Mode>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    // 目录项顺序不保证稳定（不同文件系统/并发写）；排序后再解析，保证 `collect` 结果确定。
    let mut dirs: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for container in dirs {
        match parse_container(&container, origin) {
            Ok(m) => match out.iter_mut().find(|x| x.name == m.name) {
                Some(slot) => {
                    // 同名覆盖（两层都有同名容器，或容器名与 `name:` 不一致时的偶然重名）。
                    // 保留 `builtin` 标记反映「这个位置来自内置表」，其余字段全部以文件为准。
                    // 正文为空时 prompt 为空，`notice()` 返回 None，不会向模型注入空段。
                    let was_builtin = slot.builtin;
                    *slot = Mode {
                        builtin: was_builtin,
                        ..m
                    };
                }
                None => out.push(m),
            },
            Err(e) => tracing::warn!(
                dir = %container.display(),
                "模式定义解析失败，已跳过: {e}"
            ),
        }
    }
}

/// 解析一个模式容器目录（`<模式名>/mode.md`）。
///
/// `name` 缺省时用**目录名**——目录名就是模式名，容器的身份来自它（文件恒为 `MODE_FILE`）。
/// `origin` 是该容器所属层级，原样写进返回值。
fn parse_container(container: &Path, origin: ModeOrigin) -> Result<Mode, String> {
    let fallback_name = container
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let path = container.join(MODE_FILE);
    if !path.is_file() {
        return Err(format!("容器内缺少 {MODE_FILE}"));
    }
    parse_file(&path, origin, &fallback_name)
}

/// 解析单个模式定义文件。`fallback_name` = 容器目录名（`name:` 缺省时用它）。
fn parse_file(path: &Path, origin: ModeOrigin, fallback_name: &str) -> Result<Mode, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err("疑似二进制".to_string());
    }
    let decoded = crate::tools::encoding::decode_file_bytes(&bytes);
    let fm = crate::frontmatter::split(&decoded.text);
    let name =
        crate::frontmatter::value(fm.head, "name").unwrap_or_else(|| fallback_name.to_string());
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("缺少 name（且目录名也无法作为名字）".to_string());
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
    // `skills`：**缺省 all**（全局 + 模式专属目录）。与 `external` 同为「默认沿用既有行为」
    // 的取舍——老模式定义里没有这个键，升级后技能清单必须一字不变。
    let skills = parse_skills(fm.head);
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
        skills,
        prompt,
        lock,
        // 文件定义一律**对外提供**：同名覆盖 `plan` 时以文件为准（`internal` 就此失效），
        // 想把这个能力拿回界面的人正是要用这种方式显式声明它。
        internal: false,
        builtin: false,
        origin,
        file: Some(path.to_string_lossy().into_owned()),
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

/// 与 [`truthy`] 对称：`false` / `0` / `no` / `off`。仅 `skills` 键需要它
/// （其余键的语义是「写了 true 才开」，缺省即关，不需要显式的假值）。
fn falsy(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "false" | "0" | "no" | "off"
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
