//! `/goal` 持久目标系统（移植自 codex `ext/goal`）。
//!
//! # 它解决什么
//!
//! 普通任务发一条消息、跑一轮、结束。目标模式给会话一个**持久目标**：每当一轮结束而目标
//! 仍 `active`，宿主自动开下一轮（续跑提示见 [`prompt`]），直到模型证明完成、用户暂停/清除、
//! 预算耗尽、上游额度用尽或轮次出错。人不需要每轮说「继续」。
//!
//! # 状态机与事实来源
//!
//! 目标是**服务端事实**（`session_goals` 表，一行一个会话），不是提示词里的约定：
//! 前端、工具与自动续跑读的是同一行。状态的合法迁移只在 `db::goals` 一处实现，
//! 本模块只做「什么时候迁移」。
//!
//! # 三条入口（共用同一份状态）
//!
//! | 入口 | 谁能改 | 落点 |
//! |---|---|---|
//! | 模型工具 `create_goal` / `update_goal` / `get_goal` | 模型（`create` 仅限显式要求） | `tool.rs` |
//! | 用户命令 `/goal …` | 用户 | [`Command`] + `routes::goal` |
//! | 宿主判定（预算 / 轮次出错 / 重启恢复） | 系统 | `engine.rs` |
//!
//! # 与 codex 的差异（全部是宿主差异，不是语义削减）
//!
//! - codex 的 `apply_patch` 式上下文注入通道本仓没有：目标正文随续跑提示以
//!   `<objective>` 块下发（见 `prompt.rs` 模块文档）。
//! - codex 的「中断轮在空闲时判定空响应」在本仓由 `finalize_run` 直接看到终态：
//!   用户点停止 = 暂停目标（codex 里停止只中断当前轮，续跑会立刻再来一轮；本仓的
//!   停止按钮是用户唯一能停下任务的入口，让它立刻重启等于按钮失效）。
//! - codex 的 fork 会复制目标；本仓没有会话分叉（见 `docs/DESIGN-codex-parity.md` §1 ⑦）。
//!
//! # 有界性
//!
//! 自动续跑由四道闸收口：目标状态必须 `active`；每轮结束才判一次；同一会话至多一个
//! 活跃 run（`idx_runs_one_active`）；预算/额度/错误任一触发即停下。目标表规模上限 =
//! 会话数。启动恢复只续 `active` 目标（见 [`engine::resume_active_goals`]）。

pub mod engine;
pub mod prompt;
pub mod tool;

use crate::db;

/// 目标总开关（settings 键）。缺省开启：目标只在用户显式设过之后才续跑，
/// 没有目标时开关不产生任何行为。
pub const ENABLED_KEY: &str = "goal_enabled";
/// 单个目标的 token 预算上限（settings 键）。`0` / 空 = 不设上限。
pub const MAX_TOKEN_BUDGET_KEY: &str = "goal_max_token_budget";
/// 目标正文的字符上限。
///
/// codex 是 4,000（那是「一句话目标」的量级）。本仓支持 `/goal` 直接吃工作区里的
/// 规格书文件（`GOAL_FILES`），实测两份真实规格书分别是 10,756 / 10,526 字符——
/// 沿用 4,000 会让「读文件」这条路径 100% 被拒。取 20,000：约为最长真实样本的 1.9 倍。
pub const MAX_OBJECTIVE_CHARS: usize = 20_000;

/// `/goal`（无参数）时按顺序查找的工作区规格书文件（相对会话 cwd）。
///
/// 与 `identity::SYSTEM_FILE` ⇒ `PI_SYSTEM_FILE` 同一层叠约定：`.coder/` 优先，
/// `.pi/` 是兼容层。操作者已在多个工作区手写 `.pi/goal.md`（元信息 + 基线 + 预算 +
/// 验收闸门），那份格式本身就是长程任务规格书。
pub const GOAL_FILES: &[&str] = &[".coder/goal.md", ".pi/goal.md"];

/// 在会话 cwd 下按 [`GOAL_FILES`] 顺序找第一份可读的规格书。
///
/// 读不到（不存在 / 读失败 / 非文本）返回 `None`——**绝不阻塞**，与
/// `identity::read_text` 同一口径：读失败只告警。
/// 编码复用 `encoding::decode_file_bytes`（GBK / UTF-16 自动归一）。
pub fn read_goal_file(cwd: &str) -> Option<(String, std::path::PathBuf)> {
    use std::path::Path;
    for rel in GOAL_FILES {
        let path = Path::new(cwd).join(rel);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                tracing::warn!(path = %path.display(), "读取目标规格书失败，已跳过: {e}");
                continue;
            }
        };
        if crate::text::looks_binary(&bytes) {
            tracing::warn!(path = %path.display(), "目标规格书看起来是二进制，已跳过");
            continue;
        }
        let decoded = crate::encoding::decode_file_bytes(&bytes);
        let text = decoded.text.trim().to_string();
        if text.is_empty() {
            tracing::warn!(path = %path.display(), "目标规格书是空文件，已跳过");
            continue;
        }
        return Some((text, path));
    }
    None
}

/// `messages.kind`：宿主的自动续跑提示（不是用户说的话）。
pub const CONTINUATION_KIND: &str = "goal_continuation";
/// `messages.kind`：用户运行中改写目标时注入的 steering 提示（宿主生成的指令文本，
/// 不是用户气泡；codex 走隐藏通道，本仓让它可见但折叠）。
pub const OBJECTIVE_KIND: &str = "goal_objective";

/// 一条 `/goal` 命令的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// 查看当前目标（`/goal`、`/goal view`）。
    View,
    /// 用户暂停（模型不能主动暂停）。
    Pause,
    /// 用户恢复（预算已耗尽时仍会落成 budget_limited）。
    Resume,
    /// 清除目标。
    Clear,
    /// 设置/替换目标并开一轮。
    Set { objective: String },
    /// 裸 `/goal`（无参数）：工作区里有规格书就按它开跑，没有就退化成 [`Command::View`]。
    ///
    /// 与 `View` 分开而不是让 `View` 自己分支：`/goal view` 是**显式**要求查看，
    /// 任何时候都不该启动任务——把「看目标」变成「跑一轮」是最糟的误触。
    SetFromFile,
}

/// 目标功能是否开启（**唯一解析入口**：工具下发、续跑、用户命令都问它）。
///
/// 缺省开启（与 codex 的 Feature::Goals 现状一致）；读库失败按**关闭**处理：
/// 关闭只会少一个能力，误开会让无人看守的自动续跑在不知情时继续花钱。
pub fn enabled(db: &crate::db::Db) -> bool {
    match db.get_setting(ENABLED_KEY) {
        // 显式的假值才关闭；其它值（含手改的 `true`）按开启——缺省是开，
        // 不能因为一个格式不认识的值把默认能力关掉。
        Ok(Some(raw)) => !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off"
        ),
        Ok(None) => true,
        Err(e) => {
            tracing::warn!(key = ENABLED_KEY, "读取目标开关失败，按关闭处理: {e:#}");
            false
        }
    }
}

/// 单个目标允许的最大 token 预算（`0` / 空 / 解析失败 = 不设上限）。
pub fn max_token_budget(db: &crate::db::Db) -> Option<i64> {
    let raw = match db.get_setting(MAX_TOKEN_BUDGET_KEY) {
        Ok(Some(v)) => v,
        Ok(None) => return None,
        Err(e) => {
            tracing::warn!(key = MAX_TOKEN_BUDGET_KEY, "读取目标预算上限失败: {e:#}");
            return None;
        }
    };
    match raw.trim().parse::<i64>() {
        Ok(n) if n > 0 => Some(n),
        _ => None,
    }
}

/// 校验目标正文（与 codex 同口径：非空、至多 [`MAX_OBJECTIVE_CHARS`] 字符）。
pub fn validate_objective(objective: &str) -> Result<(), String> {
    let trimmed = objective.trim();
    if trimmed.is_empty() {
        return Err("目标正文不能为空".to_string());
    }
    let chars = trimmed.chars().count();
    if chars > MAX_OBJECTIVE_CHARS {
        return Err(format!(
            "目标正文过长：{chars} 字符，上限 {MAX_OBJECTIVE_CHARS} 字符"
        ));
    }
    Ok(())
}

/// 校验 token 预算：给了就必须为正，且不超过设置的上限。
pub fn validate_budget(value: Option<i64>, max: Option<i64>) -> Result<(), String> {
    if let Some(value) = value {
        if value <= 0 {
            return Err("目标 token 预算必须为正数".to_string());
        }
        if let Some(max) = max {
            if value > max {
                return Err(format!(
                    "目标 token 预算 {value} 超过允许的上限 {max}（设置项 {MAX_TOKEN_BUDGET_KEY}）"
                ));
            }
        }
    }
    Ok(())
}

/// 解析一条用户输入：不是 `/goal` 命令时返回 `None`（调用方按普通消息处理）。
///
/// 命令词**逐字匹配且大小写敏感**（与 codex 的斜杠命令一致）：`/goal Pause` 是一个
/// 目标正文而不是命令——否则用户无法把一个恰好以命令词开头的目标写出来。
///
/// 裸 `/goal` 解析成 [`Command::SetFromFile`]：**是否真的有规格书由执行侧判**
/// （它才知道会话 cwd）。解析层不碰文件系统——那样单测就没法在纯文本上跑。
pub fn parse_command(content: &str) -> Option<Command> {
    let text = content.trim_start();
    let rest = text.strip_prefix("/goal")?;
    // `/goalkeeper` 不是命令：`/goal` 后面必须是空白或输入结束。
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let arg = rest.trim();
    match arg {
        "" => Some(Command::SetFromFile),
        "view" => Some(Command::View),
        "pause" => Some(Command::Pause),
        "resume" => Some(Command::Resume),
        "clear" => Some(Command::Clear),
        _ => Some(Command::Set {
            objective: arg.to_string(),
        }),
    }
}

/// 这一轮是不是宿主的自动续跑（`run_dispatch` 据此打 `kind`，前端据此渲染 notice）。
pub fn is_continuation_prompt(content: &str) -> bool {
    content.starts_with(prompt::CONTINUATION_PREFIX)
}

/// 构造一次自动续跑的 user 消息正文（目标必须 `active`）。
pub fn continuation_prompt(goal: &db::SessionGoal) -> String {
    prompt::continuation(goal)
}

/// 把目标的最新状态发给前端（`GoalUpdated` 事件）。
///
/// `goal = None` 表示目标被清除。事件同时会落进 `run_events`（`RunSink::emit` 的统一
/// 出口），因此重放/重连也能拿到最后一条。
pub fn emit_updated(sink: &crate::runs::RunSink, goal: Option<&db::SessionGoal>) {
    let value = match goal {
        Some(goal) => serde_json::to_value(goal).unwrap_or(serde_json::Value::Null),
        None => serde_json::Value::Null,
    };
    let _ = sink.emit(&crate::event::ChatEvent::GoalUpdated { goal: value });
}

#[cfg(test)]
mod tests;
