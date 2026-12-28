//! command.rs 的行为级用例（从 command.rs 内联模块原样搬出：断言与夹具一行未改）。

use super::*;
use crate::engine::goal::protocol::{
    GoalActivity, GoalRecord, TranscriptCursor, GOAL_STATE_VERSION,
};

fn base_goal() -> GoalRecord {
    GoalRecord {
        goal_id: "goal-1".to_string(),
        revision: 1,
        objective: "ship the release notes".to_string(),
        status: GoalStatus::Active,
        evidence_cursor: TranscriptCursor {
            record_id: Some("state-1".to_string()),
        },
        turn_count: 0,
        active_time_ms: 0,
        tokens_used: 0,
        token_budget: None,
        turn_budget: None,
        active_time_budget_ms: None,
        wind_down_turn_id: None,
        created_at: 100,
        updated_at: 200,
        no_progress_turns: None,
        last_reason: None,
        limit_kind: None,
    }
}

/// 以「全零计量」的 active 目标为底，按需改字段；`goal_id`/`revision` 固定为 goal-1/1。
fn goal_snapshot(overrides: impl FnOnce(&mut GoalRecord)) -> GoalSnapshotV2 {
    let mut goal = base_goal();
    overrides(&mut goal);
    GoalSnapshotV2 {
        v: GOAL_STATE_VERSION,
        goal: Some(goal),
        activity: GoalActivity::Idle,
        cleared_goal: None,
    }
}

fn empty_snapshot() -> GoalSnapshotV2 {
    GoalSnapshotV2 {
        v: GOAL_STATE_VERSION,
        goal: None,
        activity: GoalActivity::Idle,
        cleared_goal: None,
    }
}

// -----------------------------------------------------------------------
// parse_goal_command
// -----------------------------------------------------------------------

/// 守：空输入、只有 `/goal`、只有空白都是 status；`/goal` 前导大小写不敏感且可带前导空白。
/// 反向对照：把前缀比较改成区分大小写（`starts_with("/goal")`），`/GOAL pause` 变 Set 断言红。
#[test]
fn 解析_空输入与前导剥离() {
    for args in ["", "   ", "/goal", "  /goal  ", "/GOAL", "/Goal\t"] {
        assert_eq!(
            parse_goal_command(args),
            ParsedGoalCommand::Status,
            "{args:?}"
        );
    }
}

/// 守：set/edit 必须带 objective，缺了返回上游逐字原文（含反引号）；首词大小写不敏感；
/// 尾词以单空格折叠并 trim。
/// 反向对照：改错错误文案里任一标点（缺句点或反引号），断言红。
#[test]
fn 解析_set与edit_要求objective() {
    assert_eq!(
        parse_goal_command("/goal set ship the release"),
        ParsedGoalCommand::Set("ship the release".to_string())
    );
    assert_eq!(
        parse_goal_command("/goal SET   ship   the   release"),
        ParsedGoalCommand::Set("ship the release".to_string())
    );
    assert_eq!(
        parse_goal_command("set  fix the build"),
        ParsedGoalCommand::Set("fix the build".to_string())
    );
    assert_eq!(
        parse_goal_command("/goal edit Make It Better"),
        ParsedGoalCommand::Edit("Make It Better".to_string())
    );
    assert_eq!(
        parse_goal_command("/goal EDIT  ship   it"),
        ParsedGoalCommand::Edit("ship it".to_string())
    );

    for args in ["/goal set", "/goal set   ", "/goal SET   "] {
        assert_eq!(
            parse_goal_command(args),
            ParsedGoalCommand::Error("`/goal set` requires an objective.".to_string()),
            "{args:?}"
        );
    }
    for args in ["/goal edit", "/goal Edit  "] {
        assert_eq!(
            parse_goal_command(args),
            ParsedGoalCommand::Error("`/goal edit` requires an objective.".to_string()),
            "{args:?}"
        );
    }
}

/// 守：只有头词且是 pause/resume 或 CLEAR_KEYWORDS 才是命令；带尾词时同一头词落回 Set。
/// 反向对照：把 `tail.is_empty()` 判断删掉，`/goal pause because tired` 会变 Pause 断言红。
#[test]
fn 解析_pause_resume与clear词表_只在无尾词时生效() {
    for (args, expected) in [
        ("/goal pause", ParsedGoalCommand::Pause),
        ("  /goal   PAUSE  ", ParsedGoalCommand::Pause),
        ("pause", ParsedGoalCommand::Pause),
        ("/goal resume", ParsedGoalCommand::Resume),
        ("/GOAL Resume", ParsedGoalCommand::Resume),
    ] {
        assert_eq!(parse_goal_command(args), expected, "{args:?}");
    }
    for keyword in ["clear", "stop", "off", "reset", "none", "cancel"] {
        assert_eq!(
            parse_goal_command(&format!("/goal {keyword}")),
            ParsedGoalCommand::Clear,
            "{keyword}"
        );
        assert_eq!(
            parse_goal_command(&format!("/goal {}", keyword.to_uppercase())),
            ParsedGoalCommand::Clear,
            "大写 {keyword}"
        );
    }
    assert_eq!(
        parse_goal_command("/goal pause because the tests are flaky"),
        ParsedGoalCommand::Set("pause because the tests are flaky".to_string())
    );
    assert_eq!(
        parse_goal_command("/goal clear everything and start over"),
        ParsedGoalCommand::Set("clear everything and start over".to_string())
    );
    assert_eq!(
        parse_goal_command("/goal resume the migration"),
        ParsedGoalCommand::Set("resume the migration".to_string())
    );
}

/// 守：其余一切按 Set 处理并用**trim 后的整段 input 原文**（保留大小写与内部多空格），
/// 包括 `/goal status`（上游没有 status 关键字）与裸目标；`/goalX`/`/goalkeeper` 不当前缀。
/// 反向对照：把 `Set(input.to_string())` 改成 `Set(objective)`，多空格保留断言红。
#[test]
fn 解析_其余按set并保留原文() {
    assert_eq!(
        parse_goal_command("/goal status"),
        ParsedGoalCommand::Set("status".to_string())
    );
    assert_eq!(
        parse_goal_command("/goal Ship   the Release"),
        ParsedGoalCommand::Set("Ship   the Release".to_string())
    );
    assert_eq!(
        parse_goal_command("  Ship the Release  "),
        ParsedGoalCommand::Set("Ship the Release".to_string())
    );
    // `/goalkeeper`、`/goalX`：前缀后不是空白，不作为 `/goal` 剥离；整段原文成目标。
    assert_eq!(
        parse_goal_command("/goalkeeper"),
        ParsedGoalCommand::Set("/goalkeeper".to_string())
    );
    assert_eq!(
        parse_goal_command("/goalX ship it"),
        ParsedGoalCommand::Set("/goalX ship it".to_string())
    );
}

// -----------------------------------------------------------------------
// format_goal_state
// -----------------------------------------------------------------------

/// 守：上游 `formatGoalState` 的主用例——三档用量按「轮次 · 活跃时间 · tokens」顺序，
/// 以 ' · ' 连接并带 `Usage: ` 前缀；30 分钟预算显示为 `30m`，tokens 有千分位。
/// 反向对照：把 `usage.join(" · ")` 改成别的分隔符或漏掉 `of {budget}`，断言红。
#[test]
fn 格式化_停下的目标按用量顺序显示() {
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.status = GoalStatus::Paused;
                g.turn_count = 3;
                g.turn_budget = Some(20);
                g.active_time_ms = 723_000;
                g.active_time_budget_ms = Some(1_800_000);
                g.tokens_used = 1_234;
            }),
            false,
        ),
        "Goal paused: ship the release notes\nUsage: 3 of 20 turns · 12m 3s of 30m active · 1,234 tokens"
    );
}

/// 守：没有活跃时间预算时不显示活跃时间（即使 activeTimeMs > 0）；`turnCount == 1`
/// 用单数 `turn`。
/// 反向对照：把条件改成只看 `active_time_ms > 0`，本断言立刻红。
#[test]
fn 格式化_无时间预算不显示活跃时间_单轮用turn() {
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.turn_count = 1;
                g.active_time_ms = 723_000;
            }),
            false,
        ),
        "Goal active: ship the release notes\nUsage: 1 turn"
    );
}

/// 守：有预算但还没有任何用量时不显示 `Usage:` 行。
/// 反向对照：把 `if !usage.is_empty()` 去掉，多出一个尾部换行/空行断言红。
#[test]
fn 格式化_无用量的预算不显示() {
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.turn_budget = Some(20);
                g.active_time_budget_ms = Some(1_800_000);
            }),
            false,
        ),
        "Goal active: ship the release notes"
    );
}

/// 守：tokens 同时显示已用与预算（各自千分位），无预算时只显示已用；零花销不显示。
/// 反向对照：去掉 `toLocaleString` 等价的千分位分组，`30,000,000` 断言红。
#[test]
fn 格式化_tokens千分位与有无预算() {
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.turn_count = 3;
                g.tokens_used = 1_234;
                g.token_budget = Some(30_000_000);
            }),
            false,
        ),
        "Goal active: ship the release notes\nUsage: 3 turns · 1,234 of 30,000,000 tokens"
    );
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.turn_count = 1;
                g.tokens_used = 900;
            }),
            false,
        ),
        "Goal active: ship the release notes\nUsage: 1 turn · 900 tokens"
    );
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.turn_count = 2;
                g.token_budget = Some(30_000_000);
            }),
            false,
        ),
        "Goal active: ship the release notes\nUsage: 2 turns"
    );
    // 轮次不带千分位（上游只对 token 数用 toLocaleString）；tokens 的预算/已用都带。
    assert_eq!(
        format_goal_state(&goal_snapshot(|g| g.turn_count = 1_234), false),
        "Goal active: ship the release notes\nUsage: 1234 turns"
    );
}

/// 守：`Reason:` 行在用量行之后，且只在非 active 状态显示；active 即使带 lastReason 也不显示。
/// 反向对照：把 `goal.status != GoalStatus::Active` 判断删掉，active 断言红。
#[test]
fn 格式化_非active才显示理由且在用量之后() {
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.status = GoalStatus::Paused;
                g.turn_count = 3;
                g.tokens_used = 1_234;
                g.token_budget = Some(30_000_000);
                g.last_reason = Some("Paused with /goal pause.".to_string());
            }),
            false,
        ),
        "Goal paused: ship the release notes\nUsage: 3 turns · 1,234 of 30,000,000 tokens\nReason: Paused with /goal pause."
    );
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.last_reason = Some("stale verifier rejection".to_string());
            }),
            false,
        ),
        "Goal active: ship the release notes"
    );
    // 空串理由按「无理由」处理（上游真值判断）。
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.status = GoalStatus::Blocked;
                g.last_reason = Some(String::new());
            }),
            false,
        ),
        "Goal blocked: ship the release notes"
    );
}

/// 守：暂停理由里的控制序列（\r、ESC/OSC、BEL）不得原样写进回执；正常文字保留。
/// 反向对照：去掉 `sanitize_terminal_text` 调用，`\r` / ESC 断言红。
#[test]
fn 格式化_理由净化控制序列() {
    let output = format_goal_state(
        &goal_snapshot(|g| {
            g.status = GoalStatus::Paused;
            g.last_reason = Some("paused\r\u{1b}]52;c;ZXh0cmFjdGVk\u{7} by user".to_string());
        }),
        false,
    );
    assert!(output.contains("Reason: paused"), "{output}");
    assert!(!output.contains('\r'), "{output:?}");
    assert!(!output.contains('\u{1b}'), "{output:?}");
    assert!(!output.contains('\u{7}'), "{output:?}");

    // bidi 覆盖字符（Trojan Source）与 C1 控制字符一并剔除。
    let bidi = format_goal_state(
        &goal_snapshot(|g| {
            g.status = GoalStatus::Paused;
            g.last_reason = Some("why\u{202e}not\u{85}".to_string());
        }),
        false,
    );
    assert_eq!(bidi, "Goal paused: ship the release notes\nReason: whynot");
}

/// 守：无 Goal 时——clear 回 `Goal cleared.`，其它回 `No Goal is set.`；
/// `usage_limited` 在文本里是 `usage limited`（带空格）。
/// 反向对照：交换两句文案或删掉 usage_limited 的特殊化，断言红。
#[test]
fn 格式化_无目标与usage_limited() {
    assert_eq!(format_goal_state(&empty_snapshot(), true), "Goal cleared.");
    assert_eq!(
        format_goal_state(&empty_snapshot(), false),
        "No Goal is set."
    );
    assert_eq!(
        format_goal_state(
            &goal_snapshot(|g| {
                g.status = GoalStatus::UsageLimited;
                g.last_reason = Some("budget spent".to_string());
            }),
            false,
        ),
        "Goal usage limited: ship the release notes\nReason: budget spent"
    );
    assert_eq!(
        format_goal_state(&goal_snapshot(|g| g.status = GoalStatus::Complete), false,),
        "Goal complete: ship the release notes"
    );
}

/// 守：轮次单复数按「预算 ?? 轮数」判定（有预算看预算、没预算看轮数）：
/// `1 of 1 turn`、`1 of 2 turns`、`3 of 1 turn`。
/// 反向对照：把单复数改成看 `turn_count == 1`，`3 of 1 turn` 断言红。
#[test]
fn 格式化_轮次单复数() {
    for (count, budget, expected) in [
        (1, Some(1), "1 of 1 turn"),
        (1, Some(2), "1 of 2 turns"),
        (3, Some(1), "3 of 1 turn"),
        (1, None, "1 turn"),
        (2, None, "2 turns"),
    ] {
        let output = format_goal_state(
            &goal_snapshot(|g| {
                g.turn_count = count;
                g.turn_budget = budget;
            }),
            false,
        );
        assert_eq!(
            output,
            format!("Goal active: ship the release notes\nUsage: {expected}"),
            "count={count} budget={budget:?}"
        );
    }
}

/// 守：活跃时间与 `formatDuration(hideTrailingZeros)` 的格式——500ms、5s（整数秒不带 .0）、
/// 5.5s、12.3s、进位到 1m、整分钟、小时混合、以及 JS 平局进位（1.25s → 1.3s）。
/// 反向对照：把分钟以下改成整数半入（不按 f64 精确值舍入），`1.15s` 用例变 `1.2s` 红。
#[test]
fn 格式化_活跃时间时长格式() {
    let format = |ms: i64| format_duration_short(ms);
    assert_eq!(format(0), "0s");
    assert_eq!(format(-5), "0s");
    assert_eq!(format(500), "500ms");
    assert_eq!(format(1_000), "1s");
    assert_eq!(format(1_150), "1.1s");
    assert_eq!(format(1_250), "1.3s");
    assert_eq!(format(1_750), "1.8s");
    assert_eq!(format(5_000), "5s");
    assert_eq!(format(5_500), "5.5s");
    assert_eq!(format(12_345), "12.3s");
    assert_eq!(format(59_949), "59.9s");
    assert_eq!(format(59_950), "1m");
    assert_eq!(format(59_999), "1m");
    assert_eq!(format(60_000), "1m");
    assert_eq!(format(120_000), "2m");
    assert_eq!(format(123_000), "2m 3s");
    assert_eq!(format(723_000), "12m 3s");
    assert_eq!(format(1_800_000), "30m");
    assert_eq!(format(3_600_000), "1h");
    assert_eq!(format(3_605_000), "1h 5s");
    assert_eq!(format(3_723_000), "1h 2m 3s");
    assert_eq!(format(90_121_000), "25h 2m 1s");

    let output = format_goal_state(
        &goal_snapshot(|g| {
            g.active_time_ms = 5_500;
            g.active_time_budget_ms = Some(120_000);
        }),
        false,
    );
    assert_eq!(
        output,
        "Goal active: ship the release notes\nUsage: 5.5s of 2m active"
    );
}

// -----------------------------------------------------------------------
// plan_goal_control
// -----------------------------------------------------------------------

fn goal_with_version(goal_id: &str, revision: i64) -> GoalSnapshotV2 {
    GoalSnapshotV2 {
        v: GOAL_STATE_VERSION,
        goal: Some(GoalRecord {
            goal_id: goal_id.to_string(),
            revision,
            ..base_goal()
        }),
        activity: GoalActivity::Idle,
        cleared_goal: None,
    }
}

/// 守：解析错误原样变 Error；Status 只取快照。
/// 反向对照：让 Error 分支落到 `Request(Create)`，本断言红。
#[test]
fn 计划_错误与状态() {
    let error = ParsedGoalCommand::Error("`/goal set` requires an objective.".to_string());
    assert_eq!(
        plan_goal_control(&error, &empty_snapshot()),
        GoalCommandPlan::Error("`/goal set` requires an objective.".to_string())
    );
    assert_eq!(
        plan_goal_control(&ParsedGoalCommand::Status, &empty_snapshot()),
        GoalCommandPlan::Status
    );
    assert_eq!(
        plan_goal_control(&ParsedGoalCommand::Status, &goal_with_version("g-1", 3)),
        GoalCommandPlan::Status
    );
}

/// 守：Set 无 Goal → Create；有 Goal → Replace 且带当前 expectedGoalId/Revision。
/// 反向对照：把 Replace 的 expectedRevision 写死成 1，revision=4 断言红。
#[test]
fn 计划_set_无目标创建_有目标替换() {
    let set = ParsedGoalCommand::Set("ship it".to_string());
    assert_eq!(
        plan_goal_control(&set, &empty_snapshot()),
        GoalCommandPlan::Request(GoalControlRequest::Create {
            objective: "ship it".to_string(),
        })
    );
    assert_eq!(
        plan_goal_control(&set, &goal_with_version("g-1", 4)),
        GoalCommandPlan::Request(GoalControlRequest::Replace {
            objective: "ship it".to_string(),
            expected_goal_id: "g-1".to_string(),
            expected_revision: 4,
        })
    );
}

/// 守：有 Goal 时 Edit/Pause/Resume/Clear 都带 expected 版本；Pause 的 reason 恒为
/// 协议常量 `GOAL_PAUSE_REASON_COMMAND`。
/// 反向对照：把 pause 的 reason 改成 None，pause 断言红。
#[test]
fn 计划_带版本的控制请求与pause理由() {
    let snapshot = goal_with_version("goal-9", 7);
    assert_eq!(
        plan_goal_control(
            &ParsedGoalCommand::Edit("new objective".to_string()),
            &snapshot
        ),
        GoalCommandPlan::Request(GoalControlRequest::Edit {
            objective: "new objective".to_string(),
            expected_goal_id: "goal-9".to_string(),
            expected_revision: 7,
        })
    );
    assert_eq!(
        plan_goal_control(&ParsedGoalCommand::Pause, &snapshot),
        GoalCommandPlan::Request(GoalControlRequest::Pause {
            expected_goal_id: "goal-9".to_string(),
            expected_revision: 7,
            reason: Some(GOAL_PAUSE_REASON_COMMAND.to_string()),
        })
    );
    assert_eq!(
        plan_goal_control(&ParsedGoalCommand::Resume, &snapshot),
        GoalCommandPlan::Request(GoalControlRequest::Resume {
            expected_goal_id: "goal-9".to_string(),
            expected_revision: 7,
        })
    );
    assert_eq!(
        plan_goal_control(&ParsedGoalCommand::Clear, &snapshot),
        GoalCommandPlan::Request(GoalControlRequest::Clear {
            expected_goal_id: "goal-9".to_string(),
            expected_revision: 7,
        })
    );
}

/// 守：无 Goal 时 Clear 是 SnapshotOnly（不用发请求），Edit/Pause/Resume 是
/// `Cannot <op>: no Goal is active.` 原文错误。
/// 反向对照：把 Clear 无目标改成 Error，本断言红。
#[test]
fn 计划_无目标_clear为快照_其它报错() {
    let empty = empty_snapshot();
    assert_eq!(
        plan_goal_control(&ParsedGoalCommand::Clear, &empty),
        GoalCommandPlan::SnapshotOnly
    );
    for (parsed, expected) in [
        (
            ParsedGoalCommand::Edit("x".to_string()),
            "Cannot edit: no Goal is active.",
        ),
        (ParsedGoalCommand::Pause, "Cannot pause: no Goal is active."),
        (
            ParsedGoalCommand::Resume,
            "Cannot resume: no Goal is active.",
        ),
    ] {
        assert_eq!(
            plan_goal_control(&parsed, &empty),
            GoalCommandPlan::Error(expected.to_string()),
            "{parsed:?}"
        );
    }
}
