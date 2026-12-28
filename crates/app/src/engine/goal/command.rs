//! `/goal` 命令解析、控制计划映射与文本回执（对应上游 `goalCommand.ts` 的
//! `parseGoalCommand` / `action` 映射 + `nonInteractiveCli.ts::formatGoalState`）。
//!
//! # 为什么是纯模块
//!
//! 解析与格式化都不碰 DB / runtime / 事件：`parse_goal_command` 只回答「这段输入是什么
//! 意图」，`plan_goal_control` 只把意图 + 快照映射成 [`GoalControlRequest`]，
//! `format_goal_state` 只把快照渲染成回执文本。接线层（HTTP 路由 / chat 命令入口 / 前端
//! 展示）共用同一份判据，不需要为了测试起一个 runtime。
//!
//! # 与上游的差异
//!
//! 1. 信任门禁（`isTrustedFolder`，仅 set/edit/resume 需要）**不移植**：coder 没有
//!    workspace trust 概念（移植契约 D7）。
//! 2. `format_goal_state` 的 `Reason` 行仍做终端净化（上游 `sanitizeTerminalText`），但
//!    coder 复用全仓唯一的 [`crate::platform::text::strip_ansi_str`]——**删除** ANSI 序列
//!    而不是像上游 `escapeAnsiCtrlCodes` 那样转义成 `\u001b…` 文本；其余两遍（去裸
//!    C0/C1 控制字符、去 bidi 覆盖字符）逐字对齐。判据一致：`lastReason` 可能嵌入上游
//!    provider 的原始报错，任何控制序列都不得原样写进回执。

#![allow(dead_code)]

use super::protocol::{GoalControlRequest, GoalSnapshotV2, GoalStatus, GOAL_PAUSE_REASON_COMMAND};

/// 上游 `CLEAR_KEYWORDS`（web-shell 的 `GOAL_CLEAR_KEYWORDS` 与它互为镜像）。
const CLEAR_KEYWORDS: [&str; 6] = ["clear", "stop", "off", "reset", "none", "cancel"];

const GOAL_COMMAND_PREFIX: &str = "/goal";

/// 一条 `/goal` 输入的解析结果（逐条对照上游 `ParsedGoalCommand`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedGoalCommand {
    Status,
    Set(String),
    Edit(String),
    Pause,
    Resume,
    Clear,
    Error(String),
}

/// 剥离可选的 `/goal` 前导（`/^\/goal(?:\s|$)/i`）。
///
/// `/goalkeeper` 不是命令：前缀后必须是空白或输入结束。大小写不敏感，与上游正则 `i` 一致。
fn strip_goal_command_prefix(input: &str) -> Option<&str> {
    let head = input.as_bytes().get(..GOAL_COMMAND_PREFIX.len())?;
    if !head.eq_ignore_ascii_case(GOAL_COMMAND_PREFIX.as_bytes()) {
        return None;
    }
    // 前缀字节全 ASCII ⇒ 切点必然是字符边界。
    let rest = &input[GOAL_COMMAND_PREFIX.len()..];
    match rest.chars().next() {
        None => Some(rest),
        Some(next) if next.is_whitespace() => Some(rest),
        _ => None,
    }
}

/// 解析 `/goal` 后的参数串（`args` 可带或不带前导 `/goal`，字面逐条照上游
/// `goalCommand.parseGoalCommand`）：
///
/// - 空 → `Status`；
/// - 首词小写 `set` / `edit`：必须带目标正文（尾词以单空格折叠、trim），否则返回上游
///   原文错误 `` `/goal set` requires an objective. `` / `` `/goal edit` requires an objective. ``；
/// - 只有头词（无尾词）且是 `pause` / `resume` / CLEAR_KEYWORDS → 对应命令；
/// - 其它一切（`/goal status`、`/goal pause 因为累了`、裸目标）→ `Set(整段 input 原文)`：
///   保留大小写与内部空白折叠后的原文（就是 trim 后的 `input` 本身）。
pub fn parse_goal_command(args: &str) -> ParsedGoalCommand {
    let mut input = args.trim();
    if let Some(rest) = strip_goal_command_prefix(input) {
        input = rest.trim();
    }
    if input.is_empty() {
        return ParsedGoalCommand::Status;
    }

    let mut tokens = input.split_whitespace();
    let head = tokens.next().unwrap_or("");
    let tail: Vec<&str> = tokens.collect();
    let keyword = head.to_lowercase();
    let objective = tail.join(" ").trim().to_string();

    if keyword == "set" {
        return if objective.is_empty() {
            ParsedGoalCommand::Error("`/goal set` requires an objective.".to_string())
        } else {
            ParsedGoalCommand::Set(objective)
        };
    }
    if keyword == "edit" {
        return if objective.is_empty() {
            ParsedGoalCommand::Error("`/goal edit` requires an objective.".to_string())
        } else {
            ParsedGoalCommand::Edit(objective)
        };
    }
    if tail.is_empty() {
        match keyword.as_str() {
            "pause" => return ParsedGoalCommand::Pause,
            "resume" => return ParsedGoalCommand::Resume,
            keyword if CLEAR_KEYWORDS.contains(&keyword) => return ParsedGoalCommand::Clear,
            _ => {}
        }
    }
    // 其余整段 input 原文当目标（保留大小写与原有的多空格）：上游返回的就是 `input`，
    // 不是 `objective`（后者已折叠空白）。
    ParsedGoalCommand::Set(input.to_string())
}

/// `plan_goal_control` 的产物：命令接下来该做什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCommandPlan {
    /// `/goal`（status）：只取当前快照回显。
    Status,
    /// 无目标时的 clear：什么都不用发，按当前空快照回执即可（上游 `goalControl(clear, {snapshot})`）。
    SnapshotOnly,
    /// 无法执行的命令（解析错误，或无目标时的 edit/pause/resume）。
    Error(String),
    /// 需要 dispatch 的控制请求。
    Request(GoalControlRequest),
}

/// 把解析结果 + 当前快照映射成控制请求（逐条照上游 `goalCommand.action` 的 operation 映射）。
///
/// - `Error` / `Status` 原样映射；
/// - `Set`：有 Goal → `Replace(expectedGoalId/expectedRevision)`；无 → `Create`；
/// - 无 Goal 且 `Clear` → [`GoalCommandPlan::SnapshotOnly`]；
/// - 无 Goal 的其它操作 → `Error("Cannot <op>: no Goal is active.")`（`<op>` = edit/pause/resume）；
/// - 有 Goal：`Edit` / `Pause` / `Resume` / `Clear` 都带 `expectedGoalId` + `expectedRevision`；
///   `Pause` 的 reason 填协议常量 [`GOAL_PAUSE_REASON_COMMAND`]（上游传的就是它）。
pub fn plan_goal_control(parsed: &ParsedGoalCommand, snapshot: &GoalSnapshotV2) -> GoalCommandPlan {
    match parsed {
        ParsedGoalCommand::Error(message) => GoalCommandPlan::Error(message.clone()),
        ParsedGoalCommand::Status => GoalCommandPlan::Status,
        ParsedGoalCommand::Set(objective) => GoalCommandPlan::Request(match &snapshot.goal {
            Some(current) => GoalControlRequest::Replace {
                objective: objective.clone(),
                expected_goal_id: current.goal_id.clone(),
                expected_revision: current.revision,
            },
            None => GoalControlRequest::Create {
                objective: objective.clone(),
            },
        }),
        ParsedGoalCommand::Edit(objective) => match &snapshot.goal {
            Some(current) => GoalCommandPlan::Request(GoalControlRequest::Edit {
                objective: objective.clone(),
                expected_goal_id: current.goal_id.clone(),
                expected_revision: current.revision,
            }),
            None => GoalCommandPlan::Error("Cannot edit: no Goal is active.".to_string()),
        },
        ParsedGoalCommand::Pause => match &snapshot.goal {
            Some(current) => GoalCommandPlan::Request(GoalControlRequest::Pause {
                expected_goal_id: current.goal_id.clone(),
                expected_revision: current.revision,
                reason: Some(GOAL_PAUSE_REASON_COMMAND.to_string()),
            }),
            None => GoalCommandPlan::Error("Cannot pause: no Goal is active.".to_string()),
        },
        ParsedGoalCommand::Resume => match &snapshot.goal {
            Some(current) => GoalCommandPlan::Request(GoalControlRequest::Resume {
                expected_goal_id: current.goal_id.clone(),
                expected_revision: current.revision,
            }),
            None => GoalCommandPlan::Error("Cannot resume: no Goal is active.".to_string()),
        },
        ParsedGoalCommand::Clear => match &snapshot.goal {
            Some(current) => GoalCommandPlan::Request(GoalControlRequest::Clear {
                expected_goal_id: current.goal_id.clone(),
                expected_revision: current.revision,
            }),
            None => GoalCommandPlan::SnapshotOnly,
        },
    }
}

/// Go 状态快照的文本回执（逐条照上游 `nonInteractiveCli.formatGoalState`）。
///
/// `cleared` 对应上游 `operation === 'clear'`：只影响「没有 Goal」时是 `Goal cleared.`
/// 还是 `No Goal is set.`。有 Goal 时按三行拼装：
/// `Goal <status>: <objective>`、可选 `Usage: <三档以 ' · ' 连接>`、可选 `Reason: <净化后的 lastReason>`。
pub fn format_goal_state(snapshot: &GoalSnapshotV2, cleared: bool) -> String {
    let Some(goal) = snapshot.goal.as_ref() else {
        return if cleared {
            "Goal cleared.".to_string()
        } else {
            "No Goal is set.".to_string()
        };
    };
    // 线值 `usage_limited` 在文本回执里带空格（与 status 其它原样小写的值一致）。
    let status = if goal.status == GoalStatus::UsageLimited {
        "usage limited"
    } else {
        goal.status.as_wire_str()
    };
    let mut lines = vec![format!("Goal {status}: {}", goal.objective)];

    let mut usage: Vec<String> = Vec::new();
    if goal.turn_count > 0 {
        // 单复数看「有效轮数」（有预算时是预算、没有预算时是本轮数），照上游
        // `const turns = goal.turnBudget ?? goal.turnCount`。
        let turns = goal.turn_budget.unwrap_or(goal.turn_count);
        let unit = if turns == 1 { "turn" } else { "turns" };
        usage.push(match goal.turn_budget {
            Some(budget) => format!("{} of {budget} {unit}", goal.turn_count),
            None => format!("{} {unit}", goal.turn_count),
        });
    }
    // 与卡片视图不同：文本回执只在**同时有预算**时才显示活跃时间（上游
    // `activeTimeMs > 0 && activeTimeBudgetMs !== undefined`）。
    if goal.active_time_ms > 0 {
        if let Some(budget_ms) = goal.active_time_budget_ms {
            usage.push(format!(
                "{} of {} active",
                format_duration_short(goal.active_time_ms),
                format_duration_short(budget_ms)
            ));
        }
    }
    if goal.tokens_used > 0 {
        let used = format_us_grouping(goal.tokens_used);
        usage.push(match goal.token_budget {
            Some(budget) => format!("{used} of {} tokens", format_us_grouping(budget)),
            None => format!("{used} tokens"),
        });
    }
    if !usage.is_empty() {
        lines.push(format!("Usage: {}", usage.join(" · ")));
    }
    // 理由放在用量之后：用量是上下文，理由才是「为什么停在这」。
    // 每个非 active 状态都可能带理由（上游注释：只判两个状态会让 paused 的理由丢掉）。
    if goal.status != GoalStatus::Active {
        if let Some(reason) = goal.last_reason.as_deref() {
            if !reason.is_empty() {
                lines.push(format!("Reason: {}", sanitize_terminal_text(reason)));
            }
        }
    }
    lines.join("\n")
}

/// `toLocaleString('en-US')` 的千分位分组（仅整数）。
///
/// 与 `protocol.rs` 的模块内私有 `format_us_grouping` 同算法；那边是私有函数，本模块
/// 不为一行分组去改 `protocol.rs` 的可见性（两个纯模块互不依赖）。
fn format_us_grouping(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        out.push('-');
    }
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 上游 `formatters.ts::formatDuration(ms, { hideTrailingZeros: true })` 的移植。
///
/// 一分钟以下与 JS `(ms / 1000).toFixed(1)` 对齐：Rust 的 `{:.1}` 同样从 f64 的精确二进制
/// 值正确舍入，唯一差别在「恰好 x.x5」的平局——JS 取较大的 n（`0.25 → 0.3`），Rust 取偶
/// （`0.25 → 0.2`）。`ms / 1000` 的 f64 恰为平局只发生在 ms 是 250 的奇数倍时（x = k/4，
/// 可精确表示），那里用整数做进位。整秒丢掉尾部 `.0`（`hideTrailingZeros`）。
fn format_duration_short(ms: i64) -> String {
    if ms <= 0 {
        return "0s".to_string();
    }
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        let tenths: i64 = if ms % 250 == 0 && (ms / 250) % 2 == 1 {
            (ms + 50) / 100
        } else {
            let formatted = format!("{:.1}", ms as f64 / 1000.0);
            formatted.replace('.', "").parse::<i64>().unwrap_or(0)
        };
        // toFixed 的进位可以越过分界（59.95 → "60.0"）：渲染成它进位到的那一分钟。
        if tenths >= 600 {
            return "1m".to_string();
        }
        return if tenths % 10 == 0 {
            format!("{}s", tenths / 10)
        } else {
            format!("{}.{}s", tenths / 10, tenths % 10)
        };
    }
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let seconds = (ms % 60_000) / 1_000;
    let mut parts: Vec<String> = Vec::new();
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    if seconds > 0 {
        parts.push(format!("{seconds}s"));
    }
    if parts.is_empty() {
        // ms ≥ 60_000 时 minutes 或 hours 必为正，这里只是照上游兜底成最大单位。
        if hours > 0 {
            return format!("{hours}h");
        }
        if minutes > 0 {
            return format!("{minutes}m");
        }
        return format!("{seconds}s");
    }
    parts.join(" ")
}

/// 终端不可信文本净化（上游 `sanitizeTerminalText` 的三遍语义，见模块头「差异」2）。
fn sanitize_terminal_text(text: &str) -> String {
    let stripped = crate::platform::text::strip_ansi_str(text);
    stripped
        .chars()
        .filter(|ch| {
            let code = *ch as u32;
            // 上游 `BARE_C0_CONTROL_CHARS_REGEX = /[\x00-\x08\x0b-\x1f\x7f-\x9f]/g`：
            // TAB(0x09) 与 LF(0x0a) 保留，其余 C0/C1 与 DEL 剔除。
            let bare_control =
                code <= 0x08 || (0x0b..=0x1f).contains(&code) || (0x7f..=0x9f).contains(&code);
            // 上游 `BIDI_OVERRIDE_CHARS_REGEX = /[\u200e\u200f\u202a-\u202e\u2066-\u2069]/g`。
            let bidi = matches!(
                code,
                0x200e | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069
            );
            !bare_control && !bidi
        })
        .collect()
}

#[cfg(test)]
mod tests;
