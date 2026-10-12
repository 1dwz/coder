//! 命令机制：**人机双入口**的流程指引（默认模式的 SDD 阶段、用户自定义流程）。
//!
//! # 与技能（[`crate::skills`]）的分工
//!
//! 两者都是「按需读取的 Markdown 指引」，但回答的是不同问题：
//!
//! | | 技能（skills） | 命令（commands） |
//! |---|---|---|
//! | 回答 | **怎么做**某件领域工作（frida 动态分析、PAKE 打包…） | **按什么流程推进**当前任务（specify / plan / tasks / converge…） |
//! | 来源 | **只有磁盘**（不内置任何技能，见 `skills.rs` 模块文档的既定决策） | **内置（随版本发布）+ 磁盘两层** |
//! | 触发 | 模型按清单自行 `use_skill`；用户 `/技能名` | 模型按 `when` 触发条件自行 `use_command`；用户 `/命令名` |
//! | 携带 | 名称 + 描述 | 名称 + 描述 + **`when` 触发条件** |
//!
//! 命令**不是**「内置技能」的别名：技能那条「不内置」的决策针对的是「用户自己的领域工作流」，
//! 而命令表达的是**宿主自己的工作方式**（默认模式的 SDD 阶段就是宿主随版本发布的流程），
//! 二者职责不同。因此本模块独立，不改动技能的任何语义。
//!
//! # 为什么要 `when`（这是「主动」的全部依据）
//!
//! 只有「名称 + 描述」时，模型必须先把用户的话翻译成命令名再去猜该不该加载——它没有依据判断
//! 「用户说『我想添加 xxx』」对应哪一条。`when` 把这件事写成**可判定的触发条件**（用用户
//! 可能说出口的话来描述场景），于是模型能**在没有任何斜杠输入的情况下**自行路由：
//! 命中某个命令的 `when` → 先 `use_command` 读它的完整指引 → 再按指引干活。
//! 人的入口（输入区 `/命令名`）与模型的入口因此共用同一份定义，不存在「两处各写一遍」。
//!
//! # 层叠（三层，读侧逐名取先命中者）
//!
//! ```text
//! crates/app/resources/speckit/commands/*.md   内置（`include_str!` 内嵌，随版本发布）
//!   ↑ 被覆盖
//! <数据目录>/commands/*.md                     全局：这台机器上所有工作区共用
//!   ↑ 被覆盖
//! <工作区>/.coder/commands/*.md                项目级（最高优先）
//! ```
//!
//! 方向与模式 / 子代理一致（越贴近当前项目越优先），文件名（去扩展名）= 命令名。
//! 因此「把内置的 specify 换成本项目自己的写法」只需在项目里放一份同名文件。
//!
//! # 判据唯一：`available`
//!
//! [`available`] 是「本轮有哪些命令」的**唯一实现**，四处消费者共用
//! （工具装配 / 上下文段注入 / `use_command` 执行 / `/命令名` 注入）——各判一次必然漂移，
//! 症状是「清单里列着但调用说没有」，且不报错。
//!
//! **外部扩展闸门在它内部**：`external = false` 的模式（极简）一个命令都拿不到，
//! 与技能、MCP、插件同一条闸（见 [`crate::agent::external_enabled`]）。
//! 内置命令虽是宿主随附，也一并受它管：极简的语义就是「只用文件读写与命令，不加载任何扩展」。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::ExecuteResponse;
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

/// 上下文段的标题（`ContextBuilder` 的段名）。
pub const CONTEXT_TITLE: &str = "可用命令";

/// 模式指令引用本机制的**标记**：指令里出现它才注入清单段。
///
/// 与 spec-kit 快照段、lazy MCP 段同一手法：判据挂在**指令文本**上而不是模式名上——
/// 模式定义可被用户按层覆盖，那时要不要这段只有那份指令自己知道。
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
    /// 是否内置（随版本发布，工作区同名文件可覆盖）。
    pub builtin: bool,
    /// 定义来源文件绝对路径（内置为约定路径，便于排查）。
    pub source: String,
}

/// 内置命令清单：`(命令名, 正文)`。
///
/// 正文即 `crates/app/resources/speckit/commands/*.md`（frontmatter 带 `name` / `description` /
/// `when`）。它们同时是 spec-kit 快照的一部分（会落盘到 `<数据目录>/spec-kit/commands/`），
/// 因此**读侧是内嵌、磁盘副本只是给人看的同一份**——不做「先读盘再回落内嵌」：
/// 那样同一个名字会有两个可能的内容来源，而报错时说不清读的是哪一份。
/// 要换掉某一条，请用层叠覆盖（项目级 `.coder/commands/<名>.md`），语义是显式的。
const BUILTIN: &[(&str, &str)] = &[
    (
        "triage",
        include_str!("../resources/speckit/commands/triage.md"),
    ),
    (
        "constitution",
        include_str!("../resources/speckit/commands/constitution.md"),
    ),
    (
        "specify",
        include_str!("../resources/speckit/commands/specify.md"),
    ),
    (
        "clarify",
        include_str!("../resources/speckit/commands/clarify.md"),
    ),
    (
        "plan",
        include_str!("../resources/speckit/commands/plan.md"),
    ),
    (
        "tasks",
        include_str!("../resources/speckit/commands/tasks.md"),
    ),
    (
        "analyze",
        include_str!("../resources/speckit/commands/analyze.md"),
    ),
    (
        "implement",
        include_str!("../resources/speckit/commands/implement.md"),
    ),
    (
        "converge",
        include_str!("../resources/speckit/commands/converge.md"),
    ),
    (
        "checklist",
        include_str!("../resources/speckit/commands/checklist.md"),
    ),
    (
        "bugfix",
        include_str!("../resources/speckit/commands/bugfix.md"),
    ),
];

/// 内置命令名清单（测试专用：核对「内置表与 spec-kit 快照的 `commands/` 一一对应」）。
#[cfg(test)]
pub fn builtin_names() -> Vec<&'static str> {
    BUILTIN.iter().map(|(n, _)| *n).collect()
}

/// 解析一份命令定义（frontmatter + 正文）。
///
/// frontmatter 键：`name`（缺省用文件名）、`description`、`when`。
/// 复用 [`crate::frontmatter`]：与技能、子代理、模式同一套解析器——第四个解析器必然再踩
/// 「行内 `---` 切在汉字中间」那个线上事故（见该模块文档）。
fn parse(name_fallback: &str, text: &str, builtin: bool, source: &str) -> Option<Command> {
    let fm = crate::frontmatter::split(text);
    let name = crate::frontmatter::value(fm.head, "name")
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
    let description = crate::frontmatter::value(fm.head, "description")
        .map(|s| crate::text::truncate_chars(s.trim(), MAX_DESC_CHARS))
        .unwrap_or_default();
    let when = crate::frontmatter::value(fm.head, "when")
        .map(|s| crate::text::truncate_chars(s.trim(), MAX_WHEN_CHARS))
        .unwrap_or_default();
    Some(Command {
        name,
        description,
        when,
        body: crate::text::truncate_bytes_with_note(
            body_raw,
            MAX_BODY_BYTES,
            "…（命令正文过长，已截断；完整内容请用 read_file 读取该文件）",
        ),
        builtin,
        source: source.to_string(),
    })
}

/// 命令名合法性：与模式 / 子代理 / 技能同一口径（可作文件名、URL 段与 `use_command` 的参数）。
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 全局命令目录（`<数据目录>/commands`）。
pub fn global_dir() -> PathBuf {
    crate::paths::data_dir().join(GLOBAL_DIR)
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
        if crate::text::looks_binary(&bytes) {
            tracing::warn!(path = %path.display(), "命令定义疑似二进制，已跳过");
            continue;
        }
        // 与技能 / 规则 / 身份同一解码口径：GBK / UTF-16 的命令定义也要能读出来
        // （用 read_to_string 会让它们整体静默消失）。
        let text = crate::tools::encoding::decode_file_bytes(&bytes).text;
        let source = path.to_string_lossy().into_owned();
        if let Some(cmd) = parse(&stem, &text, builtin, &source) {
            out.push(cmd);
        }
    }
}

/// 收集全部命令：内置 + 全局 + 项目级。**同名以后加载者为准**（项目级 > 全局 > 内置）。
///
/// 顺序：内置顺序在前（同名保留内置位置），自定义新增按名称排序追加——
/// 与 `modes::collect` 同一口径，使「清单里的排列」不随层数与磁盘枚举顺序抖动。
pub fn collect(cwd: &str) -> Vec<Command> {
    let mut out = Vec::new();
    for (name, text) in BUILTIN {
        // 内置命令的 source 指向约定路径（落盘副本），便于模型与用户按路径 `read_file` 取全文。
        let source = crate::spec_kit::layer_dir()
            .join("commands")
            .join(format!("{name}.md"))
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(cmd) = parse(name, text, true, &source) {
            out.push(cmd);
        }
    }
    // 全局层先加载：可被项目级同名覆盖。
    scan_dir(&global_dir(), false, &mut out);
    if let Some(dir) = project_dir(cwd) {
        scan_dir(&dir, false, &mut out);
    }
    // 同名覆盖：后加载者替换先前的整条定义，但**保留内置标记**（与 `modes::collect` 一致：
    // 该标记回答「这个名字是不是宿主代码里的保留名」，不回答「这份定义此刻从哪读来」）。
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
/// `external = false` 的模式返回空——与技能、MCP、插件同一条闸（见模块文档）。
/// 解析不到模式定义时同样返回空（保守方向：宁可少给，也不静默放行）。
pub fn available(cwd: &str, mode: &crate::run_mode::RunMode) -> Vec<Command> {
    if !crate::agent::external_enabled(cwd, mode) {
        return Vec::new();
    }
    collect(cwd)
}

/// 按名取一条命令（在 [`available`] 的结果里找，**不直接扫目录**）。
///
/// 必须经 `available` 过滤：闸门外的命令要连正文都取不到，否则模型可以拿 `use_command`
/// 读到清单里没列的命令，「不加载外部扩展」就只剩一句提示词（技能那边踩过同一个坑）。
pub fn resolve(cwd: &str, mode: &crate::run_mode::RunMode, name: &str) -> Option<Command> {
    available(cwd, mode).into_iter().find(|c| c.name == name)
}

/// 内置 `use_command` 工具的 `ToolDef` 形态（供工具集合统一装配与策略过滤）。
pub fn tool_def_def() -> common::ToolDef {
    common::ToolDef::from_json(&tool_def())
}

/// `use_command` 工具定义（注册给 LLM）。
///
/// 描述里写清「两条用法」：① 命中 `when` 触发条件时主动加载（**主要用法**，不要求用户打斜杠）；
/// ② 用户显式 `/命令名` 时加载。工具描述随请求 `tools` 字段下发，是模型最可靠的可见面。
pub fn tool_def() -> serde_json::Value {
    serde_json::json!({
        "name": TOOL_NAME,
        "description": "加载某条**命令**（Command）的完整指引文档并按其执行。命令清单见系统提示/首轮上下文（每条带 when 触发条件）。\
    **主要用法：主动路由**——当用户的话命中某条命令的 when 触发条件时（例如用户说「我想添加 xxx」命中 specify、\
    「这个东西报错了」命中 bugfix），先调用本工具读取该命令的完整指引，再严格按其流程推进任务，\
    **不必等用户输入斜杠命令**。② 次要用：用户显式输入 /命令名 时加载它。",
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
pub fn execute(
    cwd: &str,
    mode: &crate::run_mode::RunMode,
    args: &serde_json::Value,
) -> ExecuteResponse {
    let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 name 参数");
    };
    let name = name.trim();
    let list = available(cwd, mode);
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

/// 该模式指令是否引用了命令机制（决定清单段是否注入，见 [`CONTEXT_MARKER`]）。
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
mod tests {
    use super::*;

    /// 测试隔离：本模块经 `paths::data_dir()` 读全局层，复用 `paths::ENV_LOCK` 串行化。
    fn with_data_dir<T>(f: impl FnOnce(&Path) -> T) -> T {
        let _guard = crate::paths::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_DATA_DIR").ok();
        let dir = std::env::temp_dir().join(format!(
            "coder-commands-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("CODER_DATA_DIR", &dir);
        let out = f(&dir);
        match prev {
            Some(v) => std::env::set_var("CODER_DATA_DIR", v),
            None => std::env::remove_var("CODER_DATA_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    /// 内置命令表必须自带 frontmatter 的 `name` / `description` / `when`
    /// （缺 `when` 的命令无法被主动路由，等于退回「必须人工打斜杠」——那正是要修的问题）。
    #[test]
    fn 内置命令都有触发条件() {
        for (stem, text) in BUILTIN {
            let fm = crate::frontmatter::split(text);
            assert_eq!(
                crate::frontmatter::value(fm.head, "name").as_deref(),
                Some(*stem),
                "{stem} 的 name 与文件名不一致"
            );
            let when = crate::frontmatter::value(fm.head, "when").unwrap_or_default();
            assert!(
                !when.trim().is_empty(),
                "{stem} 缺 when（没有触发条件就无法主动路由）"
            );
            assert!(
                !crate::frontmatter::value(fm.head, "description")
                    .unwrap_or_default()
                    .trim()
                    .is_empty(),
                "{stem} 缺 description（清单里会没有一行说明）"
            );
            assert!(!text.contains('\0'), "{stem} 含 NUL");
        }
    }

    /// 内置表与 spec-kit 快照的 `commands/` 目录**一一对应**：
    /// 快照多一份（模型按路径读得到、机制里却没有）或少一份（机制里有、磁盘上没有）都是缺陷。
    #[test]
    fn 内置命令与快照文件一致() {
        let mut snapshot: Vec<String> = crate::spec_kit::embedded_rels()
            .into_iter()
            .filter_map(|rel| rel.strip_prefix("commands/"))
            .filter_map(|n| n.strip_suffix(".md"))
            .map(|n| n.to_string())
            .collect();
        snapshot.sort();
        let mut builtin: Vec<String> = builtin_names().into_iter().map(String::from).collect();
        builtin.sort();
        assert_eq!(
            builtin, snapshot,
            "内置命令表与 spec-kit 快照的 commands/ 不一致（两处必须同步登记）"
        );
    }

    /// 层叠：项目级覆盖全局覆盖内置；同名保留内置标记；坏文件逐项跳过。
    #[test]
    fn 三层覆盖与坏文件跳过() {
        with_data_dir(|data| {
            let cwd = crate::test_support::fresh_temp_dir("commands-ws");
            let ws = cwd.to_string_lossy().to_string();

            // 基线：内置命令齐全。
            let base = collect(&ws);
            assert!(base.iter().any(|c| c.name == "specify"));
            assert!(base.iter().all(|c| c.builtin), "此时应当全是内置");

            // 全局层放一份同名（覆盖内置）+ 一份新增。
            let g = data.join(GLOBAL_DIR);
            std::fs::create_dir_all(&g).unwrap();
            std::fs::write(
                g.join("specify.md"),
                "---\nname: specify\ndescription: 全局改写的说明\nwhen: 全局层触发条件\n---\n全局正文\n",
            )
            .unwrap();
            std::fs::write(
                g.join("only-global.md"),
                "---\ndescription: 只有全局有\nwhen: 任何时候\n---\n全局独有正文\n",
            )
            .unwrap();
            let after_global = collect(&ws);
            let sp = after_global.iter().find(|c| c.name == "specify").unwrap();
            assert_eq!(sp.description, "全局改写的说明");
            assert_eq!(sp.body, "全局正文");
            assert!(sp.builtin, "同名覆盖后仍应保留内置标记（该名字是保留名）");
            assert!(after_global.iter().any(|c| c.name == "only-global"));

            // 项目级再覆盖一次，并放一个坏文件（缺正文）验证逐项跳过。
            let p = project_dir(&ws).unwrap();
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(
                p.join("specify.md"),
                "---\ndescription: 项目级说明\nwhen: 项目级触发条件\n---\n项目正文\n",
            )
            .unwrap();
            std::fs::write(p.join("broken.md"), "---\ndescription: 没有正文\n---\n").unwrap();
            let after_project = collect(&ws);
            let sp = after_project.iter().find(|c| c.name == "specify").unwrap();
            assert_eq!(sp.description, "项目级说明", "项目级应覆盖全局");
            assert_eq!(sp.body, "项目正文");
            assert!(
                !after_project.iter().any(|c| c.name == "broken"),
                "缺正文的命令应被跳过，而不是让整个清单消失"
            );
            // 项目级这一层只放了「一份同名覆盖 + 一份坏文件」，因此条数应与全局层相同：
            // 覆盖不新增条目，坏文件被跳过。多一条或少一条都说明覆盖/跳过语义错了。
            assert_eq!(
                after_project.len(),
                after_global.len(),
                "项目级只覆盖与跳过，不应改变条数"
            );

            let _ = std::fs::remove_dir_all(&cwd);
        });
    }

    /// 闸门：`external = false`（极简）一个命令都拿不到，且**连正文都取不到**。
    #[test]
    fn 极简模式拿不到命令() {
        with_data_dir(|_| {
            let cwd = crate::test_support::fresh_temp_dir("commands-gate");
            let ws = cwd.to_string_lossy().to_string();
            let minimal = crate::run_mode::RunMode::parse_requested(&ws, Some("minimal")).unwrap();
            assert!(
                available(&ws, &minimal).is_empty(),
                "external=false 的模式不得有任何命令"
            );
            assert!(
                resolve(&ws, &minimal, "specify").is_none(),
                "闸门外的命令连正文都不得取到"
            );
            let r = execute(&ws, &minimal, &serde_json::json!({"name": "specify"}));
            assert!(!r.ok, "极简模式下 use_command 必须被拒");
            // 默认模式则拿得到（证明上面的「空」不是恒真）
            let ok = execute(
                &ws,
                &crate::run_mode::RunMode::Default,
                &serde_json::json!({"name": "specify"}),
            );
            assert!(ok.ok, "默认模式应能加载命令: {:?}", ok.error);
            let _ = std::fs::remove_dir_all(&cwd);
        });
    }

    /// 清单段：每条都要带上 `when`（这是主动路由的唯一依据），并给出两条入口。
    #[test]
    fn 清单段必须带触发条件与两条入口() {
        with_data_dir(|_| {
            let cwd = crate::test_support::fresh_temp_dir("commands-catalog");
            let ws = cwd.to_string_lossy().to_string();
            let list = collect(&ws);
            let text = catalog_text(&list);
            assert!(text.contains("use_command"), "要给出模型的入口: {text}");
            assert!(
                text.contains("/命令名") || text.contains('/'),
                "要给出人的入口"
            );
            assert!(
                text.contains("不要等用户输入斜杠"),
                "要点明「主动」: {text}"
            );
            for c in &list {
                assert!(text.contains(&c.name), "清单缺 {}: {text}", c.name);
                assert!(
                    text.contains(&c.when),
                    "清单缺 {} 的触发条件（没有它就无法主动路由）",
                    c.name
                );
            }
            assert_eq!(catalog_text(&[]), "", "空清单不产生段文");
            let _ = std::fs::remove_dir_all(&cwd);
        });
    }

    /// 注入判据挂在指令文本上：引用即注入，不引用即不注入。
    #[test]
    fn 注入判据看模式指令() {
        assert!(wanted_in_context("命中触发条件时先 use_command 读取指引"));
        assert!(!wanted_in_context("你是一名只读模式智能体，只查证不改动"));
        assert!(wanted_in_context(include_str!(
            "../resources/prompt/mode/default.md"
        )));
    }

    /// 「我想添加 xxx」这类用户原话必须能命中某条内置命令的触发条件——
    /// 这正是本次需求的核心场景，不能只靠「描述里看着像」。
    #[test]
    fn 添加类意图有对应触发条件() {
        let list = collect("Z:/__无此工作区__");
        let hit = list
            .iter()
            .filter(|c| c.builtin && !c.when.is_empty())
            .filter(|c| c.when.contains("添加") || c.when.contains("新增"))
            .count();
        assert!(
            hit > 0,
            "没有任何内置命令声明「新增/添加」类触发条件，主动路由就无从发生"
        );
        // 诊断/排障类同理
        assert!(
            list.iter()
                .any(|c| c.name == "bugfix" && !c.when.is_empty()),
            "bugfix 必须带触发条件"
        );
    }

    /// 人的入口（`/命令名`）与模型的入口（`use_command`）共用同一份定义：
    /// 两者读出的正文必须**逐字相同**——否则同一条命令会有两种行为。
    #[test]
    fn 人机双入口读出同一份正文() {
        with_data_dir(|_| {
            let cwd = crate::test_support::fresh_temp_dir("commands-dual");
            let ws = cwd.to_string_lossy().to_string();
            let mode = crate::run_mode::RunMode::Default;

            // 模型入口：`use_command` 的执行结果里包含正文。
            let r = execute(&ws, &mode, &serde_json::json!({"name": "specify"}));
            assert!(r.ok, "默认模式应能加载 specify: {:?}", r.error);
            let out = r.output.unwrap_or_default();

            // 人入口：`/specify` 注入的文本里包含同一份正文。
            let scope = crate::skills::resolve_scope(
                &crate::test_support::open_db(std::path::Path::new(&ws)),
                &ws,
                &mode,
            );
            let injected =
                crate::agent::augment_with_mode(&scope, &mode, &ws, "/specify 我要加个功能");
            let body = resolve(&ws, &mode, "specify").unwrap().body;
            assert!(out.contains(body.trim()), "模型入口应含正文");
            assert!(injected.contains(body.trim()), "人入口应含同一份正文");
            assert!(
                injected.contains("命令调用"),
                "人入口要标明这是一次命令调用: {injected}"
            );
            // 命令名后的文字要保留成任务描述（不被命令吞掉）
            assert!(
                injected.contains("我要加个功能"),
                "命令后的文本要保留: {injected}"
            );
            let _ = std::fs::remove_dir_all(&cwd);
        });
    }

    /// 同名时**技能优先**：用户在项目里放了一份同名技能，意图就是用他那一份。
    /// 反向对照：把 `augment` 里的判定改成「命令优先」，本用例即红。
    #[test]
    fn 同名时技能优先于命令() {
        with_data_dir(|_| {
            let cwd = crate::test_support::fresh_temp_dir("commands-priority");
            let ws = cwd.to_string_lossy().to_string();
            // 放一份名叫 specify 的技能（与内置命令同名）。
            let dir = cwd.join("skills").join("specify");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                "---\nname: specify\ndescription: 我自己的同名技能\n---\n技能正文标记\n",
            )
            .unwrap();
            let scope = crate::skills::Scope {
                dirs: vec![cwd.join("skills")],
                only: None,
            };
            let mode = crate::run_mode::RunMode::Default;
            let injected = crate::agent::augment_with_mode(&scope, &mode, &ws, "/specify 干活");
            assert!(
                injected.contains("技能调用"),
                "同名时应走技能入口: {injected}"
            );
            assert!(injected.contains("技能正文标记"));
            assert!(
                !injected.contains("命令调用"),
                "不得同时走命令入口（否则注入两份指引）: {injected}"
            );
            let _ = std::fs::remove_dir_all(&cwd);
        });
    }
}
