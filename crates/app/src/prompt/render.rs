//! system 装配：用 minijinja 把**角色 / 规则 / 记忆 / 能力清单 / 环境**编排成 system 全文。
//!
//! # 为什么是模板引擎
//!
//! 旧实现只做两处 `str::replace`（`{{env}}` / `{{project_context}}`），且**宿主自己决定**
//! 缺段补在末尾。两个后果：① 想加一段新的系统内容就得改 Rust 拼接代码，装配知识散在
//! `agent::render_system` 里；② 「角色 / 规则 / 记忆」三者的相对位置由代码定，作者无法表达。
//!
//! 现在编排只在模板里（[`crate::prompt::builtin::SYSTEM_TEMPLATE`]）：加一段内容 = 加一个
//! 变量并在模板里放位置。Rust 只负责**取值**与**渲染**。
//!
//! # 变量
//!
//! | 变量 | 来源 |
//! |---|---|
//! | `base` | [`crate::prompt::rules::builtin::BASE_SYSTEM_RULES`]（内置基础规则，恒在最前） |
//! | `role` | [`crate::prompt::builtin::DEFAULT_ROLE`]（内置 Default），可被角色文件（`Agents/<id>.md`）替换 |
//! | `rules` | `AGENTS.md` 全文 + 全局规则 + 工作区规则（按各自档位） |
//! | `memory` | 记忆库介绍行（正文按需 `read_file`） |
//! | `capabilities` | 技能 / lazy MCP / 命令三份按需清单 |
//! | `env` | 工作目录 + OS/ARCH + 实测命令执行口径 + 本轮模型事实 |
//!
//! # 身份只替换角色
//!
//! 角色文件**只替换 `role` 这一个变量**，规则 / 记忆 / 环境照常注入。这是有意的：角色要定制的
//! 是「你是什么角色、怎么称呼、怎么交付」，而工作区事实是工作区自己的职责，把它们一起换掉
//! 等于让角色同时承担「维护事实」的职责——两份必然漂移。
//!
//! **工作区身份文件 `.coder/system.md` / `.pi/system.md` 已删除**：身份只剩角色一条来源。
//! 项目能改的只有角色选择与 `.coder/append_system.md` 追加段。
//!
//! **行为契约变量 `instructions` 已于 2026-11-20 删除**（连同 `<instructions>` 标签）：
//! 行为要求现在只能住 `AGENTS.md` 与 `.coder/rules/`（经 `rules` 变量下发）。
//!
//! # 空值不留标记
//!
//! 任一变量为空时渲染成空串，模板里多余的换行由末尾 `trim` 收掉。整份结果逐字节稳定
//! （同一输入同一输出）：system 是上游 KV cache 的前缀，任何抖动都要付钱。

use minijinja::Environment;

/// system 模板的变量。
///
/// 全部借字符串：调用方手里已经是 `String`，这里再复制一份没有收益。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemVars<'a> {
    /// 内置基础规则（[`crate::prompt::rules::builtin::BASE_SYSTEM_RULES`]）：恒在最前，任何角色都在场。
    pub base: &'a str,
    /// 角色定义（内置默认，或项目覆盖）。
    pub role: &'a str,
    /// 身份来源标签（进 `<role source="…">`）：项目文件路径 / `内置 Default`。
    ///
    /// 只影响属性，不改任何正文——`identity::load` 已经决定了「用哪一份」，
    /// 这里只是把它记下来，让模型与排查者看得见「现在生效的是哪一档」。
    pub role_source: &'a str,
    /// 规则段（`AGENTS.md` + 全局 + 工作区）。
    pub rules: &'a str,
    /// 规则与记忆的机制说明（[`crate::prompt::builtin::MECHANISM`]）。
    ///
    /// 不是规则文件、也不落盘：它是内部变量，跟着 `<rules>` 段走，因为它是「怎么写规则」
    /// 的那份事实，与规则住同一处读者才找得到。
    pub mechanism: &'a str,
    /// 记忆库介绍行。
    pub memory: &'a str,
    /// 记忆库的根目录（进 `<memory path="…">`）——与 [`Self::memory`] **同源**，
    /// 都取 [`crate::prompt::memory::root_dir`] 那一份事实。
    pub memory_root: &'a str,
    /// 能力清单（技能 / lazy MCP / 命令）。
    pub capabilities: &'a str,
    /// 环境段（工作目录 / OS / 命令执行口径 / 模型事实）。
    pub env: &'a str,
    /// env 段里的**本机认证 token 清单**（`github-pat-<hash>|<展示名>` + 使用说明）。
    ///
    /// 与 [`Self::env`] 是两个变量、同一段：`env` 只由 cwd 与模型事实决定（[`env_text`]，
    /// 它同时是 `refresh_env` 定位环境段的匹配键），token 清单来自另一个来源
    /// （`tokens::prompt_section`）。混进 `env_text` 会让「环境段 = f(cwd, 模型)」凭空多一个
    /// 隐藏输入，而 hot switch 的匹配键正是这段文本。空串 = 这台机器没配 token。
    pub tokens: &'a str,
    /// 环境段的属性值，与 [`env_text`] **同源**（同一处计算出两遍，不各自解析）。
    pub cwd: &'a str,
    /// `std::env::consts::OS`
    pub os: &'a str,
    /// `std::env::consts::ARCH`
    pub arch: &'a str,
    /// 命令执行壳（实测 key，见 [`ShellFacts`]）：进 `<env shell="…">`。
    pub shell: &'a str,
    /// 当前模型名（未解析到模型时为空串）。
    pub model_name: &'a str,
    /// 是否支持图片输入（`"true"` / `"false"`）。
    pub vision: &'a str,
}

impl<'a> SystemVars<'a> {
    /// 用内置正文填好固定变量（基础规则 / 角色 / 规则 / 记忆 / 能力 / 环境）。
    ///
    /// 角色来源缺省 `builtin`，`os` / `arch` 取进程常量；`shell` 缺省空串（由生产路径
    /// 按实测填入），调用方只需在「真的解析出了模型」时补模型相关属性。
    pub fn with_builtins(role: &'a str, rules: &'a str, memory: &'a str, env: &'a str) -> Self {
        Self {
            // 基础规则由生产路径 [`crate::engine::agent::system_assembly::render_system`] 显式填入；
            // 这里留空，避免角色片段（`mention {{ base }}`）把整份基础规则再渲染进 role 段。
            base: "",
            role,
            role_source: "builtin",
            rules,
            mechanism: "",
            memory,
            memory_root: "",
            capabilities: "",
            env,
            tokens: "",
            cwd: "",
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            shell: "",
            model_name: "",
            vision: "false",
        }
    }
}

/// 环境段命令执行口径所需的**实测 shell 事实**（不是写死的假设）。
///
/// `key` 同时进 `<env shell="…">` 属性与命令执行那一行；`flag` 是执行一条命令的参数；
/// `is_powershell` 决定输出编码写哪一种态。生产路径由 `system_assembly::shell_facts`
/// 从进程启动时探测的 `ShellInfo` 构造，测试可任取四套构造。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellFacts {
    /// 实测 shell 的稳定标识（`pwsh` / `powershell` / `bash` / `cmd` / `shell`）。
    pub key: &'static str,
    /// 该 shell 执行一条命令的参数（`-Command` / `-c` / `/C`）。
    pub flag: &'static str,
    /// 是否 PowerShell 系（输出已强制 UTF-8）。
    pub is_powershell: bool,
}

/// 命令执行口径那一行：按实测 shell 生成。
///
/// **为什么要写**：`run_command` 没有中间 shell，argv 直传；模型若按 POSIX 习惯写
/// `bash -c "…$VAR…"` 或按老 Windows 习惯嵌套 `powershell -Command "…"`，外层会先把
/// `$` 插值成空串——命令静默跑错比报错更难发现。这一行把「实测用哪个 shell」与
/// 「`$` 该怎么引」提前说死，省掉每轮临时 `chcp` / 转义的试错。
fn shell_command_line(shell: &ShellFacts) -> String {
    let key = shell.key;
    let flag = shell.flag;
    if shell.is_powershell {
        format!(
            "- 命令：实测 shell = {key}（PowerShell 系）—— 由 {key} {flag} 直接执行，argv 直传；\
             禁止嵌套 powershell / pwsh -NoProfile -Command 包装（跑仓库脚本用 pwsh -File 脚本文件 不在此列）；\
             含 $ 的串用单引号，串内引号用反引号转义；\
             再嵌一层别的 shell（adb shell / ssh / su -c）时不要把含 $、引号或管道的脚本直接塞进去 ——\
             先把脚本写成文件、推过去，再 sh 文件 执行。"
        )
    } else if key == "cmd" {
        format!(
            "- 命令：实测 shell = {key} —— 由 {key} {flag} 直接执行，argv 直传；\
             不要嵌套 shell 包装；%变量% 按 cmd 规则。"
        )
    } else {
        format!(
            "- 命令：实测 shell = {key} —— 由 {key} {flag} 直接执行，argv 直传；\
             不要嵌套别的 shell 包装；含 $ 的串用单引号。"
        )
    }
}

/// 输出编码口径那一行：PowerShell 系强制 UTF-8，其余按整段 UTF-8 解码并保留 GBK 回退。
fn shell_encoding_line(shell: &ShellFacts) -> String {
    if shell.is_powershell {
        "- 编码：输出已强制 UTF-8，工具输出按 UTF-8 解码；文件一律 UTF-8（无 BOM）。".to_string()
    } else {
        "- 编码：输出整段按 UTF-8 解码，非法回退 GBK（中文 Windows 控制台）；文件一律 UTF-8（无 BOM）。"
            .to_string()
    }
}

/// 支持图片输入时环境段里的那一行：**能力 + 可执行做法**（能看就别说看不了）。
const IMAGE_SUPPORTED_LINE: &str = "- 图片输入：支持 —— `read_file` 读图片会把图片作为多模态输入\
                                     直接发给你，你能看图（不要说自己看不了图片）";

/// 不支持图片输入时环境段里的那一行：说清哪条路走不通（读图直接报错），并给出出路——
/// 不得靠猜画面内容，需要图像信息就让用户换模型。
const IMAGE_UNSUPPORTED_LINE: &str = "- 图片输入：不支持 —— `read_file` 读图片会直接报错；\
                                      不要声称看过图片，也不要凭文件名或字节数猜测画面内容\
                                      （需要图像内容时告诉用户改用支持图片输入的模型）";

/// 生成 `env` 变量：工作目录（反斜杠归一为正斜杠）+ 操作系统/架构 + 命令执行口径
/// + 当前模型事实。
///
/// 模型事实（[`crate::config::settings::ModelIdentity`]）由调用方传入**当前 run 解析出的那份配置**：
/// 渲染期不查库、不二次解析模型，否则就会出现「系统提示词说 A、实际请求用 B」——
/// 那正是本段要防的失效形态。`None`（未解析到可用模型）时只有前四行。
///
/// **刻意不含当前时间**：分钟级时间戳会让系统提示词每分钟变化一次，击穿上游 KV cache 前缀复用。
pub fn env_text(
    cwd: &str,
    model: Option<&crate::config::settings::ModelIdentity>,
    shell: &ShellFacts,
) -> String {
    let facts = env_facts(cwd, model, shell);
    let mut lines = vec![
        format!("- 工作目录：{}", facts.cwd),
        format!("- 操作系统：{} ({})", facts.os, facts.arch),
        facts.shell_line.clone(),
        facts.encoding_line.clone(),
    ];
    if let Some(m) = model {
        // 名字为空的配置根本解析不出来（`settings::resolve_model` 只认非空名字）；
        // 这道门只是不让一个残缺的「- 模型：」标题行进入提示词。
        if !facts.model_name.is_empty() {
            let upstream = one_line(&m.upstream);
            let ask = "被问到「你是什么模型」时以此为准";
            lines.push(if upstream.is_empty() || upstream == facts.model_name {
                format!("- 模型：{} —— {ask}", facts.model_name)
            } else {
                format!(
                    "- 模型：{}（上游模型 ID：{upstream}；{ask}）",
                    facts.model_name
                )
            });
            lines.push(if facts.vision {
                IMAGE_SUPPORTED_LINE.to_string()
            } else {
                IMAGE_UNSUPPORTED_LINE.to_string()
            });
        }
    }
    lines.join("\n")
}

/// 环境事实：**属性值与正文的唯一来源**。
///
/// `<env cwd="…" os="…" arch="…" shell="…" model="…" vision="…">` 的六个属性与它下面那几行正文
/// 全部从这里取，一条判据一处实现——各算一遍会出现「属性说 A、正文说 B」。
/// 热切换（[`refresh_env`]）也按整段替换：属性与正文一起换，不留半新半旧的段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvFacts {
    /// 工作目录（反斜杠已归一为正斜杠）。
    pub cwd: String,
    /// `std::env::consts::OS`。
    pub os: String,
    /// `std::env::consts::ARCH`。
    pub arch: String,
    /// 实测命令执行壳的 key（`pwsh` / `powershell` / `bash` / `cmd` / `shell`）。
    ///
    /// 同时进 `<env shell="…">` 属性；与 [`Self::shell_line`] 同出一份 [`ShellFacts`]。
    pub shell: String,
    /// 命令执行口径那一行（按实测 shell 生成）。
    pub shell_line: String,
    /// 输出编码口径那一行（PowerShell 系与其它两种态）。
    pub encoding_line: String,
    /// 模型展示名（未解析到模型、或名字为空时为空串）。
    pub model_name: String,
    /// 是否支持图片输入。
    pub vision: bool,
}

impl EnvFacts {
    /// 属性用的字面量：`"true"` / `"false"`。
    pub fn vision_attr(&self) -> &'static str {
        if self.vision {
            "true"
        } else {
            "false"
        }
    }
}

/// 计算环境事实（纯函数：除 `std::env::consts` 外不读任何环境状态）。
///
/// 连 `os` / `arch` 也一起返回，是为了让调用方**只调这一个函数**就拿到属性与正文的全部值。
pub fn env_facts(
    cwd: &str,
    model: Option<&crate::config::settings::ModelIdentity>,
    shell: &ShellFacts,
) -> EnvFacts {
    EnvFacts {
        cwd: cwd.trim().replace('\\', "/"),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        shell: shell.key.to_string(),
        shell_line: shell_command_line(shell),
        encoding_line: shell_encoding_line(shell),
        model_name: model.map(|m| one_line(&m.name)).unwrap_or_default(),
        vision: model.map(|m| m.vision).unwrap_or(false),
    }
}

/// 模板变量集合（**唯一一处**）：`render_vars` 与逐段渲染共用。
///
/// 为什么要抽出来（2026-12）：`/api/prompt` 要按段报体积，于是多了一条「逐段渲染再拼接」
/// 的路径。两条路径若各写一份 `context!`，加一个变量时漏改一侧的表现是「那一段静默变空」。
fn template_context(vars: &SystemVars) -> minijinja::Value {
    minijinja::context! {
        base => vars.base,
        role => vars.role,
        role_source => vars.role_source,
        rules => vars.rules,
        mechanism => vars.mechanism,
        memory => vars.memory,
        memory_root => vars.memory_root,
        capabilities => vars.capabilities,
        env => vars.env,
        tokens => vars.tokens,
        cwd => vars.cwd,
        os => vars.os,
        arch => vars.arch,
        shell => vars.shell,
        model_name => vars.model_name,
        vision => vars.vision,
    }
}

/// 把变量按模板渲染成字符串；**渲染与去空行只此一处**。
///
/// [`render`] 与 [`render_fragment`] 的差别只在「失败怎么办」（整份退回固定拼接 vs
/// 片段按原文保留），失败处理由调用方在自己那条链上做，渲染这半段不该抄两份：
/// 两份副本各自演进时，漏改一侧的表现是「片段里某变量不生效」这种静默缺内容。
/// 变量集合也在这里定义一次——`memory_root` 只有整份模板用得上，片段里取到空串即可。
fn render_vars(template: &str, vars: &SystemVars) -> Result<String, String> {
    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    env.add_filter("xml_attr", |s: String| xml_attr(&s));
    // 未知变量必须**报错**（进 `render_fragment` 的「按原文保留 + 告警」兜底），不能静默渲染成空串：
    // 角色 / 追加文件是用户写的片段，作者写一个本仓不提供的变量名（或只是举个 `{{ … }}` 的例子）时，
    // minijinja 默认的 `Lenient` 会把它抹掉且不告警——文字消失，与「不截断：作者写多少就下发多少」相反。
    // `SemiStrict` 仍允许 `{% if 未知 %}`（判假），只让**打印**未定义值失败。
    env.set_undefined_behavior(minijinja::UndefinedBehavior::SemiStrict);
    let out = env
        .template_from_str(template)
        .map_err(|e| e.to_string())?
        .render(template_context(vars))
        .map_err(|e| e.to_string())?;
    Ok(collapse_blank_runs(&out))
}

/// XML 属性值转义（模板 `| xml_attr` 过滤器与 `fallback_join` 共用同一条实现）。
///
/// 模板关闭了自动转义（正文变量必须按字面保留），属性值若直接插值，模型名 / cwd /
/// 角色来源里的 `"` 与换行就能逃出属性，伪造 `vision="true"` 之类能力声明。
/// 控制字符用数字字符引用保留语义且不破坏属性边界。
pub fn xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c if c.is_control() => out.push_str(&format!("&#{};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 把一个**片段**按变量渲染（不补任何缺失段）。
///
/// 与 [`render`] 的分工：
/// - [`render`] 渲染**整份模板**，失败时退回固定拼接（system 不能为空）；
/// - 本函数渲染**片段**（项目提供的角色段 / 追加段），失败时**按原文返回**并告警——
///   片段写错时丢掉它比丢掉整个 system 代价小得多。
///
/// 为什么要单独一个入口：角色 / 追加文件是用户写的，他们理应能用 `{{ env }}` 这类变量；
/// 而 [`render`] 接收的变量值本身必须按字面保留（否则变量值里的 `{{` 会被意外展开）。
/// 两者不是同一个契约，不能合并。
pub fn render_fragment(fragment: &str, vars: &SystemVars) -> String {
    match render_vars(fragment, vars) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("模板片段渲染失败，按原文保留: {e}");
            fragment.trim().to_string()
        }
    }
}

/// 把已渲染的 system 里的**环境段**就地换成新事实（模型热切换用）。
///
/// 替换的粒度是**整段 `<env …>…</env>`**（属性 + 正文），不是只替换正文：
/// 段里同时住着 `model=` / `vision=` 两个属性与「- 模型：…」那两行，只换正文会留下
/// 「属性说旧模型、正文说新模型」——而「属性与正文同源」正是这一段存在的理由。旧实现
/// 只替换正文，于是热切换后 system 里两种事实并存：模型按 `vision=` 属性判断自己能不能看图，
/// 按正文判断自己是谁，两边给出相反答案。
///
/// 段文本由 [`env_segment`] 用模板里那一份 `env` 片段渲染——**不在 Rust 里拼标签**，
/// 标签只有 `prompt::builtin::SYSTEM_PARTS` 一个作者。
///
/// system 的其余部分（角色 / 规则 / 记忆 / 能力清单）逐字节不动：它们的快照语义是
/// 「每个 run 取一次」（改文件从下一个任务起生效），本函数不该顺带刷新它们。
///
/// 返回 `Some(新文本)` = 真的换掉了；`None` = 没换：旧环境段不在 `system` 里（自定义指令
/// 改过它、或 system 结构被外部改过）、新旧相同、或段渲染失败。调用方对 `None` 要自己拿主意
/// ——本函数无法区分这些情形，而「system 说的模型 ≠ 本轮请求的模型」是必须避免的
/// （模型会照着旧事实说自己看不了图片），所以 `run_loop` 在 `None` 时整份重渲染一次。
pub fn refresh_env(
    system: &str,
    cwd: &str,
    tokens: &str,
    old: Option<&crate::config::settings::ModelIdentity>,
    new: Option<&crate::config::settings::ModelIdentity>,
    shell: &ShellFacts,
) -> Option<String> {
    let old_seg = env_segment(cwd, tokens, old, shell);
    let new_seg = env_segment(cwd, tokens, new, shell);
    if old_seg.is_empty() || old_seg == new_seg || !system.contains(&old_seg) {
        return None;
    }
    Some(system.replacen(&old_seg, &new_seg, 1))
}

/// `<env>` 段的完整文本（**属性 + 正文一起**）：渲染自模板里 `env` 那一份片段。
///
/// 两个消费者：装配路径经 `SYSTEM_PARTS` 整体渲染，本函数只服务 [`refresh_env`] 的
/// 「整段就地替换」。两者共用同一个模板片段，所以段文本逐字节相同——这条由
/// `prompt::render::tests::环境段在整份system里可整段定位` 守着（它先断言
/// `system.contains(env_segment(...))`，替换才可能真的命中）。
///
/// `tokens` 必须传进来而不是留空：段里也有 `{{ tokens }}`，留空会让新段比旧段少一段内容，
/// 替换后的 system 就静默丢掉了凭据清单。
///
/// 渲染失败返回空串（调用方据此退回整份重渲染），不返回半个段。
pub fn env_segment(
    cwd: &str,
    tokens: &str,
    model: Option<&crate::config::settings::ModelIdentity>,
    shell: &ShellFacts,
) -> String {
    let facts = env_facts(cwd, model, shell);
    let env = env_text(cwd, model, shell);
    let mut vars = SystemVars::with_builtins("", "", "", &env);
    vars.tokens = tokens;
    vars.cwd = &facts.cwd;
    vars.os = &facts.os;
    vars.arch = &facts.arch;
    vars.shell = &facts.shell;
    vars.model_name = &facts.model_name;
    vars.vision = facts.vision_attr();
    let Some((_, frag)) = crate::prompt::builtin::SYSTEM_PARTS
        .iter()
        .find(|(name, _)| *name == "env")
    else {
        // 模板里没有 env 段 = 段集合被改坏：让调用方走整份重渲染（那里会点名）。
        tracing::warn!("模板里找不到 env 段，热切换退回整份重渲染");
        return String::new();
    };
    match render_vars(frag, &vars) {
        Ok(seg) => seg,
        Err(e) => {
            tracing::warn!("env 段渲染失败，热切换退回整份重渲染: {e}");
            String::new()
        }
    }
}

/// 折成一行：内部任何空白（含换行 / 制表）压成单个空格——用户填的模型名若含换行，
/// 列表格式会当场散架（与 `mcp::McpServerConfig::when_use_text` 同一手法）。
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 按模板渲染 system 全文。
///
/// 生产路径已改走 [`render_with_sections`]（它要各段体积）；本函数保留为「任意模板」
/// 的整份入口，供片段与模板的对拍、以及未来传自定义模板的调用方使用。
///
/// 渲染失败**不返回空串**——空 system 会让模型完全失去约束，而这是最难发现的一种故障。
/// 失败时退回「角色 + 规则 + 记忆 + 环境」的固定拼接并 `error!` 告警：顺序与内置模板一致，
/// 作者的自定义编排丢了但内容没丢。
#[allow(dead_code)]
pub fn render(template: &str, vars: &SystemVars) -> String {
    match render_vars(template, vars) {
        Ok(out) => out,
        Err(e) => {
            tracing::error!("system 模板渲染失败，退回固定拼接: {e}");
            fallback_join(vars)
        }
    }
}

/// `GET /api/prompt` 的体积读数：某一段在最终 system 里实际占用的字符数。
///
/// **口径是字符而不是字节**：中文段的字节数是字符数的三倍，「贵不贵」看的是 token
/// 近似值，与字符数同量级；报字节数会让「规则段 27.8k」这种读数看上去比实际大得多。
/// 各段之和恒等于 `system.chars().count()`（护栏在 `routes::tests`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct SectionStat {
    /// 段名——与 [`crate::prompt::builtin::SYSTEM_PARTS`] 的段名同源，不另起一套叫法。
    pub name: &'static str,
    /// 该段在最终 system 里保留的字符数（去空行之后的真实值）。
    pub chars: usize,
}

/// 逐段渲染出 system，并给出**每段实际占用的字符数**。
///
/// 与 [`render`] 用同一份模板数据（[`crate::prompt::builtin::SYSTEM_PARTS`]）、同一个变量集合
/// （`template_context`）、同一个去空行实现（`collapse_measured`）；差别只是「按段切一遍，
/// 好知道谁的体积是多少」。**逐段渲染再拼接与整份渲染逐字节相同**，`prompt::render::tests`
/// 有一条对拍守着这件事。
///
/// 失败处理与 [`render`] 一致：退回固定拼接并 `error!`。此时没有分段读数可报，
/// 用一个单段 `skeleton` 顶替——**不许返回空读数组**（前端会把它读成「各段都是 0」，
/// 而真实原因是模板坏了，那是两件完全不同的事）。
pub fn render_with_sections(vars: &SystemVars) -> (String, Vec<SectionStat>) {
    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    env.add_filter("xml_attr", |s: String| xml_attr(&s));
    // 与 `render_vars` 同一口径：模板里出现未定义变量是**错误**，不许静默渲染成空串。
    env.set_undefined_behavior(minijinja::UndefinedBehavior::SemiStrict);
    // **必须保留段尾换行**：段模板以「本段与下一段之间的空行」结尾，而 minijinja 默认会吃掉
    // 模板末尾的一个换行（Jinja2 的 `keep_trailing_newline=False`）。不打开它，逐段拼接出来的
    // system 每个段边界都会少一个换行——功能上无害，但 system 就与整份渲染不是同一份字节，
    // 于是「各段之和 = 全长」这条等式和「两种渲染一致」这条对拍都会红（实测踩到）。
    env.set_keep_trailing_newline(true);
    let ctx = template_context(vars);
    let mut raw = String::new();
    let mut ends: Vec<(&'static str, usize)> = Vec::new();
    for (name, frag) in crate::prompt::builtin::SYSTEM_PARTS {
        match env
            .template_from_str(frag)
            .and_then(|t| t.render(ctx.clone()))
        {
            Ok(piece) => {
                raw.push_str(&piece);
                ends.push((name, raw.len()));
            }
            Err(e) => {
                tracing::error!("system 模板渲染失败，退回固定拼接: {e}");
                let text = fallback_join(vars);
                let chars = text.chars().count();
                return (
                    text,
                    vec![SectionStat {
                        name: "skeleton",
                        chars,
                    }],
                );
            }
        }
    }
    let marks: Vec<usize> = ends.iter().map(|(_, end)| *end).collect();
    let (out, counts) = collapse_measured(&raw, &marks);
    let stats = ends
        .iter()
        .zip(counts)
        .map(|((name, _), chars)| SectionStat { name, chars })
        .collect();
    (out, stats)
}

/// 去首尾空白，并把**连续空行压成一个**（三个及以上 `\n` → 两个）。
///
/// 为什么必需：模板里变量之间各有一个空行，某个变量为空时就会留下 `\n\n\n\n`
/// ——提示词里一连串空行既浪费 token，也会让模型以为那里本该有内容（刚被删掉）。
/// 只压「三个以上」，保留正常的段间空行。
fn collapse_blank_runs(s: &str) -> String {
    collapse_measured(s, &[]).0
}

/// [`collapse_blank_runs`] 的实现，**同时**按 `bounds` 统计各段保留的字符数。
///
/// `bounds[i]` = 第 i 段在 `s` 里结束的**字节**偏移（严格递增）。返回的计数与 `bounds` 等长。
///
/// 为什么一次遍历同时产出文本与计数：分开两遍就是第二份实现，而这条统计的全部意义是
/// 「各段之和等于 system 长度」——两份实现一旦对不上，等式先红，然后没人知道该信哪一边。
fn collapse_measured(s: &str, bounds: &[usize]) -> (String, Vec<usize>) {
    let head = s.len() - s.trim_start().len();
    let kept_end = head + s.trim_start().trim_end().len();
    let mut out = String::with_capacity(s.len());
    let mut counts = vec![0usize; bounds.len()];
    let mut newlines = 0usize;
    let mut seg = 0usize;
    for (idx, ch) in s.char_indices() {
        while seg < bounds.len() && idx >= bounds[seg] {
            seg += 1;
        }
        if idx < head || idx >= kept_end {
            continue;
        }
        if ch == '\n' {
            newlines += 1;
            if newlines > 2 {
                continue;
            }
        } else {
            newlines = 0;
        }
        out.push(ch);
        if let Some(c) = counts.get_mut(seg) {
            *c += 1;
        }
    }
    (out, counts)
}

/// 模板不可用时的兜底拼接：**带同一套 XML 标签**，顺序与
/// [`crate::prompt::builtin::SYSTEM_TEMPLATE`] 一致。
///
/// 为什么兜底也要带标签：不带的话，一次模板故障就会让模型看到「两种形态的 system」
/// （标签没了、层级也乱了），而排查者只看到一条 error 日志。两套形态并存比没有兜底更难查。
fn fallback_join(vars: &SystemVars) -> String {
    let block = |tag: &str, attrs: &str, body: &str| -> Option<String> {
        let body = body.trim();
        if body.is_empty() {
            return None;
        }
        Some(format!("<{tag}{attrs}>\n{body}\n</{tag}>"))
    };
    [
        block("base", "", vars.base),
        block(
            "role",
            &format!(" source=\"{}\"", xml_attr(vars.role_source)),
            vars.role,
        ),
        // 与模板保持一致：`<rules>` 段无属性（段内不只 AGENTS.md，声明它只属于
        // AGENTS.md 会让读属性的人误判）。两条渲染路径的属性必须同改。
        block(
            "rules",
            "",
            &[vars.rules.trim(), vars.mechanism.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
        block(
            "memory",
            &format!(" scope=\"index\" path=\"{}\"", xml_attr(vars.memory_root)),
            vars.memory,
        ),
        block("capabilities", "", vars.capabilities),
        block(
            "env",
            &format!(
                " cwd=\"{}\" os=\"{}\" arch=\"{}\" shell=\"{}\" model=\"{}\" vision=\"{}\"",
                xml_attr(vars.cwd),
                xml_attr(vars.os),
                xml_attr(vars.arch),
                xml_attr(vars.shell),
                xml_attr(vars.model_name),
                xml_attr(vars.vision)
            ),
            &[vars.env.trim_end(), vars.tokens.trim_end()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n")
}

#[cfg(test)]
mod tests;
