//! system 装配：用 minijinja 把**角色 / 规则 / 记忆 / 文档索引 / 能力清单 / 环境**编排成 system 全文。
//!
//! # 为什么是模板引擎
//!
//! 旧实现只做两处 `str::replace`（`{{env}}` / `{{project_context}}`），且**宿主自己决定**
//! 缺段补在末尾。两个后果：① 想加一段新的系统内容就得改 Rust 拼接代码，装配知识散在
//! `agent::render_system` 里；② 「角色 / 规则 / 记忆」三者的相对位置由代码定，作者无法表达。
//!
//! 现在编排只在模板里（[`crate::prompt_builtin::SYSTEM_TEMPLATE`]）：加一段内容 = 加一个
//! 变量并在模板里放位置。Rust 只负责**取值**与**渲染**。
//!
//! # 变量
//!
//! | 变量 | 来源 |
//! |---|---|
//! | `role` | 内置 [`crate::prompt_builtin::DEFAULT_ROLE`]，可被 `.coder/system.md` / `.pi/system.md` 替换 |
//! | `rules` | `AGENTS.md` 全文 + 全局规则 + 工作区规则（按各自档位） |
//! | `memory` | 记忆库介绍行（正文按需 `read_file`） |
//! | `docs_index` / `docs_root` | `<数据目录>/docs/` 的清单与根路径（机制事实已下沉成那里的文档） |
//! | `capabilities` | 技能 / lazy MCP / 命令三份按需清单 |
//! | `env` | 工作目录 + OS/ARCH + 本轮模型事实 |
//!
//! # 项目覆盖只替换角色
//!
//! `.coder/system.md`（或 `.pi/system.md`）**只替换 `role` 这一个变量**，规则 / 记忆 / 环境
//! 照常注入。这是有意的：项目要定制的是「你是什么角色、怎么称呼、怎么交付」，而工作区事实
//! 是工作区自己的职责，把它们一起换掉等于让项目覆盖同时承担「维护事实」的职责——两份必然漂移。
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
    /// 角色定义（内置默认，或项目覆盖）。
    pub role: &'a str,
    /// 角色的来源标签（进 `<role source="…">`）：`builtin` / `project` / `preset`。
    ///
    /// 只影响属性，不改任何正文——`identity::load` 已经决定了「用哪一份」，
    /// 这里只是把它记下来，让模型与排查者看得见「现在生效的是哪一档」。
    pub role_source: &'a str,
    /// 规则段（`AGENTS.md` + 全局 + 工作区）。
    pub rules: &'a str,
    /// 记忆库介绍行。
    pub memory: &'a str,
    /// 记忆库的根目录（进 `<memory path="…">`）——与 [`Self::memory`] **同源**，
    /// 都取 [`crate::memory::root_dir`] 那一份事实。
    pub memory_root: &'a str,
    /// 文档索引（`<数据目录>/docs/` 下的文件清单，一行一份）。
    pub docs_index: &'a str,
    /// 文档索引的根路径（进 `<index path="…">`）。
    pub docs_root: &'a str,
    /// 能力清单（技能 / lazy MCP / 命令）。
    pub capabilities: &'a str,
    /// 环境段（工作目录 / OS / 命令执行口径 / 模型事实）。
    pub env: &'a str,
    /// 环境段的属性值，与 [`env_text`] **同源**（同一处计算出两遍，不各自解析）。
    pub cwd: &'a str,
    /// `std::env::consts::OS`
    pub os: &'a str,
    /// `std::env::consts::ARCH`
    pub arch: &'a str,
    /// 命令执行壳（[`EnvFacts::SHELL`]）：进 `<env shell="…">`。
    pub shell: &'a str,
    /// 当前模型名（未解析到模型时为空串）。
    pub model_name: &'a str,
    /// 是否支持图片输入（`"true"` / `"false"`）。
    pub vision: &'a str,
}

impl<'a> SystemVars<'a> {
    /// 用内置正文填好固定变量（规则 / 记忆 / 文档索引 / 能力 / 环境）。
    ///
    /// 角色来源缺省 `builtin`，环境属性缺省取当前进程常量——调用方只需在
    /// 「真的解析出了模型」时补环境属性。
    pub fn with_builtins(role: &'a str, rules: &'a str, memory: &'a str, env: &'a str) -> Self {
        Self {
            role,
            role_source: "builtin",
            rules,
            memory,
            memory_root: "",
            docs_index: "",
            docs_root: "",
            capabilities: "",
            env,
            cwd: "",
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            shell: EnvFacts::SHELL,
            model_name: "",
            vision: "false",
        }
    }
}

/// 命令执行口径：环境段里的那两行。
///
/// **为什么要写**：`run_command` 没有中间 shell，argv 直传；模型若按 POSIX 习惯写
/// `bash -c "…$VAR…"` 或按老 Windows 习惯嵌套 `powershell -Command "…"`，外层会先把
/// `$` 插值成空串——命令静默跑错比报错更难发现。这两行把「用哪个 shell」与
/// 「`$` 该怎么引」提前说死，省掉每轮临时 `chcp` / 转义的试错。
///
/// 两行都写成**无续行符的单行字面量**：本文件含非 ASCII，反斜杠续行只在行尾恰好是
/// `\` 时生效，一旦跟了空格就把 `\n` 真的塞进提示词。
const SHELL_LINE: &str = "- 命令：默认 pwsh 7（PowerShell Core）—— 由 `pwsh -Command` 直接执行，argv 直传；禁止嵌套 `powershell` / `pwsh -NoProfile -Command \"…\"` 包装（外层会把双引号内的 `$` 插值成空）；含 `$` 的字符串用单引号，串内需引号用反引号转义。";
/// 控制台编码：中文 Windows 下 `run_command` 乱码的高发点，一句话钉死。
const SHELL_ENCODING_LINE: &str =
    "- 编码：控制台默认代码页 GBK；文件一律 UTF-8（无 BOM），勿指望解析器纠错。";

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
/// 模型事实（[`crate::settings::ModelIdentity`]）由调用方传入**当前 run 解析出的那份配置**：
/// 渲染期不查库、不二次解析模型，否则就会出现「系统提示词说 A、实际请求用 B」——
/// 那正是本段要防的失效形态。`None`（未解析到可用模型）时只有前四行。
///
/// **刻意不含当前时间**：分钟级时间戳会让系统提示词每分钟变化一次，击穿上游 KV cache 前缀复用。
pub fn env_text(cwd: &str, model: Option<&crate::settings::ModelIdentity>) -> String {
    let facts = env_facts(cwd, model);
    let mut lines = vec![
        format!("- 工作目录：{}", facts.cwd),
        format!("- 操作系统：{} ({})", facts.os, facts.arch),
        SHELL_LINE.to_string(),
        SHELL_ENCODING_LINE.to_string(),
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
/// 全部从这里取，一条判据一处实现——各算一遍会出现「属性说 A、正文说 B」，
/// 而 `refresh_env` 的热切换只做整段替换、不碰属性。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvFacts {
    /// 工作目录（反斜杠已归一为正斜杠）。
    pub cwd: String,
    /// `std::env::consts::OS`。
    pub os: String,
    /// `std::env::consts::ARCH`。
    pub arch: String,
    /// 命令执行口径里的 shell 名（`shell` 属性用）。
    ///
    /// 目前恒为 `"pwsh"`：`run_command` / `run_background` 固定走 `pwsh`，没有第二个选项。
    /// 将来若真出了别的执行壳，从这里改一处即可——属性与正文同源。
    pub shell: String,
    /// 模型展示名（未解析到模型、或名字为空时为空串）。
    pub model_name: String,
    /// 是否支持图片输入。
    pub vision: bool,
}

impl EnvFacts {
    /// 命令执行壳的名字：`shell` 属性的值。
    ///
    /// 单独抽成常量 + 方法的理由是测试要断言「属性与正文说的是同一个壳」，
    /// 而不是各写一份字面量互相漂移。
    pub const SHELL: &'static str = "pwsh";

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
pub fn env_facts(cwd: &str, model: Option<&crate::settings::ModelIdentity>) -> EnvFacts {
    EnvFacts {
        cwd: cwd.trim().replace('\\', "/"),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        shell: EnvFacts::SHELL.to_string(),
        model_name: model.map(|m| one_line(&m.name)).unwrap_or_default(),
        vision: model.map(|m| m.vision).unwrap_or(false),
    }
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
    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    let out = env
        .template_from_str(fragment)
        .map_err(|e| e.to_string())
        .and_then(|t| {
            t.render(minijinja::context! {
                role => vars.role,
                role_source => vars.role_source,
                rules => vars.rules,
                memory => vars.memory,
                docs_index => vars.docs_index,
                docs_root => vars.docs_root,
                capabilities => vars.capabilities,
                env => vars.env,
                cwd => vars.cwd,
                os => vars.os,
                arch => vars.arch,
                model_name => vars.model_name,
                vision => vars.vision,
            })
            .map_err(|e| e.to_string())
        });
    match out {
        Ok(s) => collapse_blank_runs(&s),
        Err(e) => {
            tracing::warn!("模板片段渲染失败，按原文保留: {e}");
            fragment.trim().to_string()
        }
    }
}

/// 把已渲染的 system 里的**环境段**就地换成新事实（模型热切换用）。
///
/// 只替换 [`env_text`] 的产物，system 的其余部分（角色 / 规则 / 记忆）逐字节不动——
/// 它们的快照语义是「每个 run 取一次」（改文件从下一个任务起生效），本函数不该顺带刷新它们。
///
/// 返回 `Some(新文本)` = 真的换掉了；`None` = 没换（旧环境段不在 `system` 里，或新旧相同）。
/// 调用方对 `None` 要自己拿主意：本函数无法区分这两种情形，而「system 说的模型 ≠ 本轮请求的
/// 模型」是必须避免的（模型会照着旧事实说自己看不了图片）。
pub fn refresh_env(
    system: &str,
    cwd: &str,
    old: Option<&crate::settings::ModelIdentity>,
    new: Option<&crate::settings::ModelIdentity>,
) -> Option<String> {
    let old_env = env_text(cwd, old);
    let new_env = env_text(cwd, new);
    if old_env == new_env || !system.contains(&old_env) {
        return None;
    }
    Some(system.replacen(&old_env, &new_env, 1))
}

/// 折成一行：内部任何空白（含换行 / 制表）压成单个空格——用户填的模型名若含换行，
/// 列表格式会当场散架（与 `mcp::McpServerConfig::when_use_text` 同一手法）。
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 按模板渲染 system 全文。
///
/// 渲染失败**不返回空串**——空 system 会让模型完全失去约束，而这是最难发现的一种故障。
/// 失败时退回「角色 + 规则 + 记忆 + 环境」的固定拼接并 `error!` 告警：顺序与内置模板一致，
/// 作者的自定义编排丢了但内容没丢。
///
/// `auto_escape` 显式关掉：模板没有文件扩展名，minijinja 本不会转义，但把它写成显式设置
/// 是为了防止将来有人给模板起了个 `.html` 名字——那会把提示词里的 `<` `>` 全变成实体。
pub fn render(template: &str, vars: &SystemVars) -> String {
    let mut env = Environment::new();
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::None);
    let rendered = env
        .template_from_str(template)
        .map_err(|e| e.to_string())
        .and_then(|t| {
            t.render(minijinja::context! {
                role => vars.role,
                role_source => vars.role_source,
                rules => vars.rules,
                memory => vars.memory,
                memory_root => vars.memory_root,
                docs_index => vars.docs_index,
                docs_root => vars.docs_root,
                capabilities => vars.capabilities,
                env => vars.env,
                cwd => vars.cwd,
                os => vars.os,
                arch => vars.arch,
                shell => vars.shell,
                model_name => vars.model_name,
                vision => vars.vision,
            })
            .map_err(|e| e.to_string())
        });
    match rendered {
        Ok(out) => collapse_blank_runs(&out),
        Err(e) => {
            tracing::error!("system 模板渲染失败，退回固定拼接: {e}");
            fallback_join(vars)
        }
    }
}

/// 去首尾空白，并把**连续空行压成一个**（三个及以上 `\n` → 两个）。
///
/// 为什么必需：模板里变量之间各有一个空行，某个变量为空时就会留下 `\n\n\n\n`
/// ——提示词里一连串空行既浪费 token，也会让模型以为那里本该有内容（刚被删掉）。
/// 只压「三个以上」，保留正常的段间空行。
fn collapse_blank_runs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut newlines = 0usize;
    for ch in s.trim().chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines > 2 {
                continue;
            }
        } else {
            newlines = 0;
        }
        out.push(ch);
    }
    out
}

/// 模板不可用时的兜底拼接：**带同一套 XML 标签**，顺序与
/// [`crate::prompt_builtin::SYSTEM_TEMPLATE`] 一致。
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
        block(
            "role",
            &format!(" source=\"{}\"", vars.role_source),
            vars.role,
        ),
        block(
            "rules",
            " scope=\"always\" agents=\"AGENTS.md\"",
            vars.rules,
        ),
        block(
            "memory",
            &format!(" scope=\"index\" path=\"{}\"", vars.memory_root),
            vars.memory,
        ),
        block(
            "index",
            &format!(" path=\"{}\"", vars.docs_root),
            vars.docs_index,
        ),
        block("capabilities", "", vars.capabilities),
        block(
            "env",
            &format!(
                " cwd=\"{}\" os=\"{}\" arch=\"{}\" shell=\"{}\" model=\"{}\" vision=\"{}\"",
                vars.cwd, vars.os, vars.arch, vars.shell, vars.model_name, vars.vision
            ),
            vars.env,
        ),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n")
}

#[cfg(test)]
mod tests;
