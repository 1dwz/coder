//! `/goal` 持久目标系统（Qoder CN 0.5.18 Goal 系统的逐条复刻）。
//!
//! 逆向文档：`docs/DESIGN-goal-qoder.md`（状态转换表 S1–S13、调度协议、模板原文、参数表）。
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
//! # 与 Qoder 的差异（只有两类，见 `docs/DESIGN-goal-qoder.md` §八 差异报告）
//!
//! 1. **宿主通道**：Qoder 用 `isMeta` 消息 + `modelInjection` 通道注入宿主文本；本仓用
//!    消息前缀判据（[`is_goal_prompt`]）替 `isMeta`，`deny` 后把提示 push 成下一条 user
//!    消息继续同一轮。文本本身逐字一致。
//! 2. **事实来源**：Qoder 每会话一个 JSON 文件 + 内存对象；本仓是 `session_goals` 表
//!    （AGENTS.md「服务器权威」），`refresh()` 等价于读库。
//!
//! # 有界性
//!
//! 自动续跑由四道闸收口：目标状态必须 `active`；每轮结束才判一次；同一会话至多一个
//! 活跃 run（`idx_runs_one_active`）；轮次/额度/错误任一触发即停下。启动恢复**不**自动续跑
//! （与 Qoder 同一结论：见 [`stop::resume_active_goals`]）。

pub mod engine;
pub mod manager;
pub mod prompt;
pub mod state;
pub mod stop;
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
    /// `/goal status`：Qoder 斜杠命令的显式子命令（与裸 `/goal` 同义：只显示状态、不启动任务）。
    Status,
    /// `/goal <objective> [--turns <n>]`：带轮次预算的设置（Qoder `uud` 的逐字对应）。
    ///
    /// `max_turns = None` 时沿用当前设置的默认轮次预算（Qoder `setGoal` 的
    /// `A.maxTurns ?? this.goalMaxTurns`）。
    SetWithTurns {
        objective: String,
        max_turns: Option<i64>,
    },
}

/// Qoder \`setGoalMaxTurns\` 的默认值（设置键 \`chatSession.goalMaxTurns\`，默认 20）。
pub const MAX_TURNS_KEY: &str = "goal_max_turns";

/// Qoder \`$fe\`：\`chatSession.goalMaxTurns\` 允许的取值（\`-1\` = 不限）。
pub const MAX_TURNS_CHOICES: [i64; 7] = [5, 10, 15, 20, 50, 100, crate::db::UNLIMITED_GOAL_TURNS];

/// 校验轮次预算（Qoder \`jct\`）：只接受 \`-1\` 或正整数。返回可直接落库的值。
pub fn validate_max_turns(value: i64) -> Result<i64, String> {
    if value == crate::db::UNLIMITED_GOAL_TURNS || value > 0 {
        Ok(value)
    } else {
        Err(format!(
            "Goal maxTurns must be a positive safe integer or -1, received {value}"
        ))
    }
}

/// 校验 credits 预算（Qoder \`ENn\`）：有限且 > 0。
pub fn validate_credits_budget(value: f64) -> Result<f64, String> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(format!(
            "Goal creditsBudget must be a positive number, received {value}"
        ))
    }
}

/// 当前默认轮次预算（设置键 [`MAX_TURNS_KEY]；缺省 [`crate::db::DEFAULT_GOAL_MAX_TURNS`]）。
///
/// Qoder \`goalMaxTurns\` 字段的唯一事实：新建目标、\`/goal\` 未给 \`--turns\`、恢复时的续轮预算都用它。
pub fn default_max_turns(db: &crate::db::Db) -> i64 {
    match db.get_setting(MAX_TURNS_KEY) {
        Ok(Some(raw)) => match raw.trim().parse::<i64>() {
            Ok(v) if v == crate::db::UNLIMITED_GOAL_TURNS || v > 0 => v,
            _ => crate::db::DEFAULT_GOAL_MAX_TURNS,
        },
        Ok(None) => crate::db::DEFAULT_GOAL_MAX_TURNS,
        Err(e) => {
            tracing::warn!(
                key = MAX_TURNS_KEY,
                "读取目标轮次预算失败，按默认值处理: {e:#}"
            );
            crate::db::DEFAULT_GOAL_MAX_TURNS
        }
    }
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
    let raw: String = match db.get_setting(MAX_TOKEN_BUDGET_KEY) {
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
        "status" => Some(Command::Status),
        "pause" => Some(Command::Pause),
        "resume" => Some(Command::Resume),
        "clear" => Some(Command::Clear),
        _ => Some(parse_set(arg)),
    }
}

/// Qoder `uud`：从目标正文里剥出 `--turns <n>`（只认第一处；`-1` 不限；其余必须是正整数）。
///
/// \`--turns\` 值非法时**保留原文**（不删这一段）：Qoder 的解析器把非法值记在
/// \`invalidTurnsValue\` 里、由调用方报错；本仓让目标正文原样带上它，
/// 读起来仍是一条完整的目标，而不是被截掉尾巴的半句话。
fn parse_set(arg: &str) -> Command {
    let Some(pos) = arg.find("--turns") else {
        return Command::Set {
            objective: arg.to_string(),
        };
    };
    let after = &arg[pos + "--turns".len()..];
    let trimmed = after.trim_start();
    if trimmed.len() == after.len() {
        // `--turns5` 不是参数：整体当正文。
        return Command::Set {
            objective: arg.to_string(),
        };
    }
    // 参数值到下一个空白为止；它后面剩下的原文原样接回去。
    let value_len = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let value = &trimmed[..value_len];
    let tail = &trimmed[value_len..];
    let valid = value
        .parse::<i64>()
        .is_ok_and(|v| v == crate::db::UNLIMITED_GOAL_TURNS || v > 0);
    let objective = format!("{}{tail}", &arg[..pos]);
    let objective = objective.trim().to_string();
    if valid && !objective.is_empty() {
        Command::SetWithTurns {
            objective,
            max_turns: Some(value.parse().unwrap_or(crate::db::DEFAULT_GOAL_MAX_TURNS)),
        }
    } else {
        Command::Set {
            objective: arg.to_string(),
        }
    }
}

/// 这一轮是不是宿主注入的目标提示（Qoder \`isMeta:true\` 的消息；本仓用前缀判据）。
///
/// 覆盖七种宿主文本：Stop hook 续跑（四种 cadence 的首行相同）、运行中目标改写、
/// \`/goal resume\` 的提交正文、\`/goal\`/kickoff 的提交正文、每轮的 \`goal_state\` 附件。
/// \`run_dispatch\` 据此给消息打 \`kind\`，前端据此渲染 notice 而不是用户气泡。
pub fn is_goal_prompt(content: &str) -> bool {
    let text = content.trim_start();
    text.starts_with(prompt::FULL_PREFIX)
        || text.starts_with(prompt::OBJECTIVE_UPDATED_PREFIX)
        || text.starts_with(prompt::RESUMED_PREFIX)
        || text.starts_with(prompt::KICKOFF_PREFIX)
        || text.starts_with(GOAL_STATE_PREFIX)
}

/// \`goal_state\` 附件的首句（Qoder \`qne.toUserMessages()\` 的原文开头）。
pub const GOAL_STATE_PREFIX: &str =
    "An active goal is registered in the goal system — do NOT create it again.";

/// Stop hook 的续跑提示：按 cadence 选模板（Qoder \`renderTurnPrompt()\`）。
pub fn turn_prompt(goal: &db::SessionGoal) -> (prompt::Cadence, String) {
    prompt::turn_prompt(goal)
}

/// 运行中目标被改写时注入的文本（Qoder `zct(s)` / `G8l`）。
pub fn objective_updated_prompt(goal: &db::SessionGoal) -> String {
    prompt::objective_updated(goal)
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
