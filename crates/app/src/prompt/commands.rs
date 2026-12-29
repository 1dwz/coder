//! 命令机制：**人机双入口**的流程指引（按 `when` 触发条件的用户自定义流程）。
//!
//! # 与技能（[`crate::prompt::skills`]）的分工
//!
//! 两者都是「按需读取的 Markdown 指引」，但回答的是不同问题：
//!
//! | | 技能（skills） | 命令（commands） |
//! |---|---|---|
//! | 回答 | **怎么做**某件领域工作（frida 动态分析、PAKE 打包…） | **按什么流程推进**当前任务（用户自建的流程） |
//! | 来源 | **只有磁盘**（不内置任何技能，见 `skills.rs` 模块文档的既定决策） | **只有磁盘**（宿主不再内置命令；由全局层或项目层提供） |
//! | 触发 | 模型按清单自行 `use_skill`；用户 `/技能名` | 模型按 `when` 触发条件自行 `use_command`；用户 `/命令名` |
//! | 携带 | 名称 + 描述 | 名称 + 描述 + **`when` 触发条件** |
//!
//! 命令**不是**「内置技能」的别名：技能那条「不内置」的决策针对的是「用户自己的领域工作流」，
//! 命令同样不内置——它表达的是**用户自己的流程编排**（宿主只提供机制，不预设流程）。
//! 二者职责不同，因此本模块独立，不改动技能的任何语义。
//!
//! # 为什么要 `when`（这是「主动」的全部依据）
//!
//! 只有「名称 + 描述」时，模型必须先把用户的话翻译成命令名再去猜该不该加载——它没有依据判断
//! 「用户说『我想添加 xxx』」对应哪一条。`when` 把这件事写成**可判定的触发条件**（用用户
//! 可能说出口的话来描述场景），于是模型能**在没有任何斜杠输入的情况下**自行路由：
//! 命中某个命令的 `when` → 先 `use_command` 读它的完整指引 → 再按指引干活。
//! 人的入口（输入区 `/命令名`）与模型的入口因此共用同一份定义，不存在「两处各写一遍」。
//!
//! # 层叠（两层，读侧逐名取先命中者）
//!
//! ```text
//! <数据目录>/commands/*.md                     全局：这台机器上所有工作区共用
//!   ↑ 被覆盖
//! <工作区>/.coder/commands/*.md                项目级（最高优先）
//! ```
//!
//! 方向与技能一致（越贴近当前项目越优先），文件名（去扩展名）= 命令名。
//! 因此「把全局的某条命令换成本项目自己的写法」只需在项目里放一份同名文件。
//!
//! # 判据唯一：`available`
//!
//! [`available`] 是「本轮有哪些命令」的**唯一实现**，四处消费者共用
//! （工具装配 / 上下文段注入 / `use_command` 执行 / `/命令名` 注入）——各判一次必然漂移，
//! 症状是「清单里列着但调用说没有」，且不报错。
//!
//! 单系统之后命令恒可用；目录为空就是空清单。`/命令名` 与 `use_command` 共用同一份定义。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::contracts::ExecuteResponse;
use serde::Serialize;

/// 项目级命令目录（相对工作区根）。
pub const COMMANDS_DIR: &str = ".coder/commands";
/// 全局命令目录名（`<数据目录>/commands`）。
pub const GLOBAL_DIR: &str = "commands";
/// 命令总数上限（防目录爆炸；超出按名字序截断并在清单里说明）。
pub const MAX_COMMANDS: usize = 64;
/// 单条 `description` 的字符上限（进清单，超长截断）。
pub const MAX_DESC_CHARS: usize = 200;
/// 单条 `when` 触发条件的字符上限（进清单；它是路由依据，写太长会把清单撑爆）。
pub const MAX_WHEN_CHARS: usize = 200;
/// 单条命令正文的字节上限（进上下文；超出截断并提示用 `read_file` 读完整文件）。
pub const MAX_BODY_BYTES: usize = 32 * 1024;
/// 上下文段里清单的条目上限（超出在段内声明省略数）。
pub const MAX_ITEMS_IN_PROMPT: usize = 40;

/// 上下文段的标题（`system_prompt::Section` 的段名）。
pub const CONTEXT_TITLE: &str = "可用命令";

/// 命令指令里引用本机制的**标记**：指令文本出现它才注入清单段。
///
/// 与 lazy MCP 段同一手法：判据挂在**指令文本**上而不是某个模式名上——
/// 身份可被角色文件整体替换（`Agents/<id>.md`），项目还可在末尾追加
/// `.coder/append_system.md`，那时要不要这一段只有那份指令自己知道。
pub const CONTEXT_MARKER: &str = "use_command";

/// 工具名（与 `tool_def()` 里的字面值同源，供装配与容错匹配引用）。
pub const TOOL_NAME: &str = "use_command";

/// 一条命令。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Command {
    /// 命令名（`/名字` 与 `use_command(name=...)` 用的字面值；也是文件名去扩展名）。
    pub name: String,
    /// 一行说明（清单展示用）。
    pub description: String,
    /// **触发条件**：什么场景该用这条命令（模型据此主动路由，见模块文档）。
    pub when: String,
    /// 指引正文（已按 [`MAX_BODY_BYTES`] 截断）。
    pub body: String,
    /// 是否内置（宿主内置表已清空，当前恒为 `false`；保留字段以区分未来可能的内置命令）。
    pub builtin: bool,
    /// 定义来源文件绝对路径（内置为约定路径，便于排查）。
    pub source: String,
}

/// 解析一份命令定义（frontmatter + 正文）。
///
/// frontmatter 键：`name`（缺省用文件名）、`description`、`when`。
/// 复用 [`crate::platform::frontmatter`]：与技能、规则、记忆、命令同一套解析器。
fn parse(name_fallback: &str, text: &str, builtin: bool, source: &str) -> Option<Command> {
    let fm = crate::platform::frontmatter::split(text);
    let name = crate::platform::frontmatter::value(fm.head, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| name_fallback.to_string());
    let name = name.trim().to_string();
    if !valid_name(&name) {
        tracing::warn!(name = %name, "命令名非法（只允许字母数字与 - _ .），已跳过");
        return None;
    }
    let body_raw = fm.body.trim();
    if body_raw.is_empty() {
        tracing::warn!(name = %name, "命令正文为空，已跳过");
        return None;
    }
    let description = crate::platform::frontmatter::value(fm.head, "description")
        .map(|s| crate::platform::text::truncate_chars(s.trim(), MAX_DESC_CHARS))
        .unwrap_or_default();
    let when = crate::platform::frontmatter::value(fm.head, "when")
        .map(|s| crate::platform::text::truncate_chars(s.trim(), MAX_WHEN_CHARS))
        .unwrap_or_default();
    Some(Command {
        name,
        description,
        when,
        body: crate::platform::text::truncate_bytes_with_note(
            body_raw,
            MAX_BODY_BYTES,
            "…（命令正文过长，已截断；完整内容请用 read_file 读取该文件）",
        ),
        builtin,
        source: source.to_string(),
    })
}

/// 命令名合法性：与技能同一口径（可作文件名、URL 段与 `use_command` 的参数）。
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 全局命令目录（`<数据目录>/commands`）。
pub fn global_dir() -> PathBuf {
    crate::platform::paths::data_dir().join(GLOBAL_DIR)
}

/// 项目级命令目录（`<工作区>/.coder/commands`）。
pub fn project_dir(cwd: &str) -> Option<PathBuf> {
    if cwd.trim().is_empty() {
        return None;
    }
    Some(Path::new(cwd).join(COMMANDS_DIR))
}

/// 扫描一个目录下的 `*.md` 命令定义（**失败逐项跳过**，不影响其余）。
///
/// 与模式 / 技能同一取向：一个坏文件不该让整个命令清单消失——那会让用户「所有命令突然没了」
/// 且找不到原因。子目录与隐藏文件忽略（同名目录里的东西由各自的机制负责）。
fn scan_dir(dir: &Path, builtin: bool, out: &mut Vec<Command>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| {
            let Ok(meta) = e.metadata() else { return false };
            meta.is_file() && !e.file_name().to_string_lossy().starts_with('.')
        })
        .map(|e| e.path())
        .collect();
    // 目录项顺序不保证稳定；排序后解析，保证 `collect` 结果确定。
    files.sort();
    for path in files {
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            tracing::warn!(path = %path.display(), "读取命令定义失败，已跳过");
            continue;
        };
        if crate::platform::text::looks_binary(&bytes) {
            tracing::warn!(path = %path.display(), "命令定义疑似二进制，已跳过");
            continue;
        }
        // 与技能 / 规则 / 身份同一解码口径：GBK / UTF-16 的命令定义也要能读出来
        // （用 read_to_string 会让它们整体静默消失）。
        let text = crate::platform::encoding::decode_file_bytes(&bytes).text;
        let source = path.to_string_lossy().into_owned();
        if let Some(cmd) = parse(&stem, &text, builtin, &source) {
            out.push(cmd);
        }
    }
}

/// 收集全部命令：全局 + 项目级。**同名以后加载者为准**（项目级 > 全局）。
///
/// 顺序：全局层在前（同名保留先出现的位置），项目级新增按名称排序追加。
pub fn collect(cwd: &str) -> Vec<Command> {
    let mut out = Vec::new();
    // 全局层先加载：可被项目级同名覆盖。
    scan_dir(&global_dir(), false, &mut out);
    if let Some(dir) = project_dir(cwd) {
        scan_dir(&dir, false, &mut out);
    }
    // 同名覆盖：后加载者替换先前的整条定义，但**保留内置标记**（当前内置表为空，
    // 该字段恒为 false：标记回答「这个名字是不是宿主保留名」）。
    let mut merged: BTreeMap<String, Command> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for cmd in out {
        if let Some(slot) = merged.get_mut(&cmd.name) {
            let was_builtin = slot.builtin;
            *slot = Command {
                builtin: was_builtin,
                ..cmd
            };
        } else {
            order.push(cmd.name.clone());
            merged.insert(cmd.name.clone(), cmd);
        }
    }
    let mut list: Vec<Command> = order
        .into_iter()
        .filter_map(|n| merged.remove(&n))
        .collect();
    if list.len() > MAX_COMMANDS {
        tracing::warn!(
            "命令数超过上限 {MAX_COMMANDS}（共 {}），按名称序截断",
            list.len()
        );
        // 内置优先保留，其余按名称序补齐。
        let mut builtin: Vec<Command> = list.iter().filter(|c| c.builtin).cloned().collect();
        let mut rest: Vec<Command> = list.iter().filter(|c| !c.builtin).cloned().collect();
        rest.sort_by(|a, b| a.name.cmp(&b.name));
        builtin.extend(rest);
        builtin.truncate(MAX_COMMANDS);
        list = builtin;
    }
    list
}

/// 本轮**可用**的命令：判据唯一实现（工具装配 / 上下文段 / 执行 / `/命令名` 共用）。
///
/// 单系统之后所有命令恒可用；命令目录为空就是空清单。
pub fn available(cwd: &str) -> Vec<Command> {
    collect(cwd)
}

/// 按名取一条命令（在 [`available`] 的结果里找，**不直接扫目录**）。
pub fn resolve(cwd: &str, name: &str) -> Option<Command> {
    available(cwd).into_iter().find(|c| c.name == name)
}

/// 内置 `use_command` 工具的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
pub fn tool_def_def() -> crate::contracts::ToolDef {
    crate::contracts::ToolDef::from_json(&tool_def())
}

/// `use_command` 工具定义（注册给 LLM）。
///
/// 描述里写清「两条用法」：① 命中 `when` 触发条件时主动加载（**主要用法**，不要求用户打斜杠）；
/// ② 用户显式 `/命令名` 时加载。工具描述随请求 `tools` 字段下发，是模型最可靠的可见面。
pub fn tool_def() -> serde_json::Value {
    serde_json::json!({
        "name": TOOL_NAME,
        "description": "加载某条**命令**（Command）的指引文档并按其执行。命令清单见系统提示的 `<capabilities>` 段「可用命令」（每条带 when 触发条件；未声明 when 的只能由用户显式 /命令名 触发）。\
    **主要用法：主动路由**——当用户的话命中某条命令的 when 触发条件时，先调用本工具读取该命令的指引，\
    再严格按其流程推进任务，**不必等用户输入斜杠命令**。② 次要用：用户显式输入 /命令名 时加载它。",
        "parameters": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "命令名，见可用命令清单"}
            },
            "required": ["name"]
        }
    })
}

/// `use_command` 执行：按名查找并返回命令指引正文。
///
/// 未命中时列出真正可用的名字——与 `use_skill` 同一文案口径（模型据此自我纠正，
/// 而不是换一个名字继续试）。
pub fn execute(cwd: &str, args: &serde_json::Value) -> ExecuteResponse {
    let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 name 参数");
    };
    let name = name.trim();
    let list = available(cwd);
    let Some(cmd) = list.iter().find(|c| c.name == name) else {
        let names: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect();
        return ExecuteResponse::err(format!(
            "命令 {name} 不存在。可用命令: {}",
            if names.is_empty() {
                "(无)".into()
            } else {
                names.join(", ")
            }
        ));
    };
    let mut out = format!("# 命令: {}\n", cmd.name);
    if !cmd.description.is_empty() {
        out.push_str(&format!("{}\n", cmd.description));
    }
    out.push_str(&format!("\n{}\n", cmd.body));
    out.push_str(&format!("\n（命令定义文件: {}）", cmd.source));
    ExecuteResponse::ok(out)
}

/// 该指令是否引用了命令机制（决定清单段是否注入，见 [`CONTEXT_MARKER`]）。
///
/// 判据挂在**指令模板**上而不是某个固定提示词上：指令模板 = 角色正文 + 追加段
/// （`.coder/append_system.md`），两段都拿**未渲染**的原文进来（渲染后的 system 含
/// `AGENTS.md` 与工作区规则，任何一句提到 `use_command` 都会误点亮）。角色或追加段
/// 换成什么指令，这段就跟着走：指令里没提命令机制时默认不注入；文本里写了
/// `use_command` 才注入。
pub fn wanted_in_context(instruction: &str) -> bool {
    instruction.contains(CONTEXT_MARKER)
}

/// 上下文段正文：清单（名称 + 说明 + **触发条件**）+ 两条入口 + 缺席说明。
///
/// 这一段是「主动路由」的**唯一依据**：模型只有看到 `when` 才可能在没有斜杠输入的情况下知道
/// 「用户这句该走哪条命令」。因此每条命令的 `when` 必须出现在这里，不能只写名称。
/// 无 `when` 的自定义命令会被标出来（提醒作者补上触发条件，否则只能靠人打斜杠触发）。
pub fn catalog_text(commands: &[Command]) -> String {
    if commands.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "命中下列任一命令的**触发条件**时，先 `use_command(name=命令名)` 读取它的完整指引，\
再严格按指引推进任务——**不要等用户输入斜杠命令**；用户也可以直接输入 `/命令名` 触发同一条命令。\n",
    );
    let shown = commands.len().min(MAX_ITEMS_IN_PROMPT);
    for c in commands.iter().take(shown) {
        let desc = if c.description.is_empty() {
            String::new()
        } else {
            format!("（{}）", c.description)
        };
        if c.when.is_empty() {
            out.push_str(&format!(
                "- {}：{}【未声明触发条件，只能由用户显式 /{} 触发】\n",
                c.name, desc, c.name
            ));
        } else {
            out.push_str(&format!("- {}：{}触发条件：{}\n", c.name, desc, c.when));
        }
    }
    if commands.len() > shown {
        out.push_str(&format!(
            "（共 {} 条命令，此处仅列前 {shown} 条）\n",
            commands.len()
        ));
    }
    out
}

#[cfg(test)]
mod tests;
