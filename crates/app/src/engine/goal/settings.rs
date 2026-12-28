//! Goal 设置键的读取与归一化（对应上游 `config/goal-limits.ts` + settings 表的平铺键）。
//!
//! # 为什么集中在这里
//!
//! 三档预算（token / 轮次 / 活跃时间）各自都要回答同一组问题：键不存在怎么办、`0` / `-1`
//! 表示什么、越界与手改的脏串怎么处置、读库失败回落什么。散在 runtime / tools 里各写一份，
//! 迟早出现「这一处允许 0、那一处不允许」的分叉。
//!
//! # 与上游 `goal-limits.ts` 的口径差异（移植契约 D8）
//!
//! 1. coder 的 settings 表是字符串 KV，没有 JS 的 `number` 类型可做 `Number.isInteger` /
//!    `NaN` 判别：值一律按十进制整数串解析，解析不了就是「非法」。
//! 2. 上游对越界（> cap）与非法 token 预算回落到出厂默认 30M；D8 统一成「正数夹到 cap；
//!    `0` / `-1` / 非法 = 无上限（`Unbounded`）」。
//! 3. 读库失败（不是「没设」）单独给安全默认并 `warn`：token 给有限的出厂默认 30M——不能
//!    因为一次瞬时读库故障就把 runaway-spend 刹车拆掉；轮次/活跃时间的出厂默认本来就是
//!    无上限；总开关给**关闭**（误开会让无人看守的自动续跑继续花钱）。

#![allow(dead_code)]

use super::protocol::GOAL_DEFAULT_TOKEN_BUDGET;
use super::reducer::GoalBudgetGrant;
use crate::platform::db::Db;

pub const GOAL_TOKEN_BUDGET_KEY: &str = "goal_token_budget";
pub const GOAL_MAX_TURNS_KEY: &str = "goal_max_turns";
pub const GOAL_MAX_ACTIVE_MINUTES_KEY: &str = "goal_max_active_minutes";
pub const GOAL_MODEL_PROPOSED_KEY: &str = "goal_model_proposed";
pub const GOAL_ENABLED_KEY: &str = "goal_enabled";

/// 上游 `GOAL_DEFAULT_TOKEN_BUDGET`（30_000_000）：不是 0，而是新建 Goal 时默认武装的
/// 自主消费窗口——这是 runaway-spend 的兜底，不是一个可随意变成「无上限」的缺省。
pub const TOKEN_BUDGET_DEFAULT: i64 = GOAL_DEFAULT_TOKEN_BUDGET;
/// 上游 `GOAL_TOKEN_BUDGET_CAP = 10 * GOAL_DEFAULT_TOKEN_BUDGET`：防手滑多打一个零的栅栏。
pub const TOKEN_BUDGET_CAP: i64 = 10 * GOAL_DEFAULT_TOKEN_BUDGET;
/// 上游 `GOAL_MAX_TURNS_CAP`。
pub const TURN_BUDGET_CAP: i64 = 10_000;
/// 上游 `GOAL_MAX_ACTIVE_MINUTES_CAP = 7 * 24 * 60`（一周活跃时间）。
pub const ACTIVE_MINUTES_CAP: i64 = 7 * 24 * 60;

/// 一次新 Goal / 续额要武装的三档预算额度。
///
/// 字段恒为 `Some(...)`：`Some(Unbounded)` 是「显式无上限」（上游的非有限 grant 值），
/// 与 reducer 的 `GoalControlTransition` 里 `None`（本次不触碰该预算）是两回事——
/// 续额时 `Some(Unbounded)` 会清掉已花光的旧上限，`None` 则什么都不改。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalGrants {
    pub token: Option<GoalBudgetGrant>,
    pub turn: Option<GoalBudgetGrant>,
    pub active_time_ms: Option<GoalBudgetGrant>,
}

/// 读一个设置键的三种结果。
///
/// 必须把「没设」（`Ok(None)`）与「读库失败」（`Err`）分开：两者对总开关给出相反的
/// 安全默认（没设 = 开，读失败 = 关），压成一个 `Option` 迟早会把其中之一弄反。
enum SettingRead {
    Value(String),
    Missing,
    Failed,
}

fn read_setting(db: &Db, key: &str) -> SettingRead {
    match db.get_setting(key) {
        Ok(Some(value)) => SettingRead::Value(value),
        Ok(None) => SettingRead::Missing,
        Err(error) => {
            tracing::warn!(key, "读取目标设置失败: {error:#}");
            SettingRead::Failed
        }
    }
}

/// 十进制整数串（可带首尾空白与正负号）。用 `i128` 接住超大数字，再由调用方钳到 cap，
/// 避免 `i64` 溢出时被误判成「非法 → 无上限」。
fn parse_budget_int(raw: &str) -> Option<i128> {
    raw.trim().parse::<i128>().ok()
}

fn warn_invalid_budget(key: &str, raw: &str) {
    tracing::warn!(key, value = raw, "目标预算设置值非法，按无上限处理");
}

/// token 预算：未设 → 出厂默认 30M；`0` / `-1` / 非法 → 无上限；正数夹到 cap。
fn normalize_token_budget(raw: Option<&str>) -> GoalBudgetGrant {
    let Some(raw) = raw else {
        return GoalBudgetGrant::Finite(TOKEN_BUDGET_DEFAULT);
    };
    match parse_budget_int(raw) {
        Some(0) | Some(-1) => GoalBudgetGrant::Unbounded,
        Some(value) if value < 0 => {
            warn_invalid_budget(GOAL_TOKEN_BUDGET_KEY, raw);
            GoalBudgetGrant::Unbounded
        }
        Some(value) if value > i128::from(TOKEN_BUDGET_CAP) => {
            GoalBudgetGrant::Finite(TOKEN_BUDGET_CAP)
        }
        Some(value) => GoalBudgetGrant::Finite(value as i64),
        None => {
            warn_invalid_budget(GOAL_TOKEN_BUDGET_KEY, raw);
            GoalBudgetGrant::Unbounded
        }
    }
}

/// 轮次 / 活跃时间预算：未设 → 无上限；`0` / `-1` / 非法 → 无上限；正数夹到 cap 后
/// 乘 `scale`（轮次 `1`，活跃分钟 → 毫秒 `60_000`）。
fn normalize_capped_budget(key: &str, raw: Option<&str>, cap: i64, scale: i64) -> GoalBudgetGrant {
    let Some(raw) = raw else {
        return GoalBudgetGrant::Unbounded;
    };
    match parse_budget_int(raw) {
        Some(0) | Some(-1) => GoalBudgetGrant::Unbounded,
        Some(value) if value < 0 => {
            warn_invalid_budget(key, raw);
            GoalBudgetGrant::Unbounded
        }
        Some(value) => {
            // 先夹再乘：否则超大输入乘 60_000 会溢出。
            let clamped = if value > i128::from(cap) {
                cap
            } else {
                value as i64
            };
            GoalBudgetGrant::Finite(clamped.saturating_mul(scale))
        }
        None => {
            warn_invalid_budget(key, raw);
            GoalBudgetGrant::Unbounded
        }
    }
}

/// 读三档预算设置并归一化成 reducer 可用的 [`GoalGrants`]。
///
/// 读库失败逐项独立回落（一次读失败不能把另外两档也改掉）：
/// - token → 有限的出厂默认 30M（保住消费刹车）；
/// - 轮次 / 活跃时间 → 无上限（那本来就是出厂默认，凭空造一个上限是未经用户选择的约束）。
pub fn load_grants(db: &Db) -> GoalGrants {
    let token = match read_setting(db, GOAL_TOKEN_BUDGET_KEY) {
        SettingRead::Value(raw) => normalize_token_budget(Some(raw.as_str())),
        SettingRead::Missing => normalize_token_budget(None),
        SettingRead::Failed => GoalBudgetGrant::Finite(TOKEN_BUDGET_DEFAULT),
    };
    let turn = match read_setting(db, GOAL_MAX_TURNS_KEY) {
        SettingRead::Value(raw) => {
            normalize_capped_budget(GOAL_MAX_TURNS_KEY, Some(raw.as_str()), TURN_BUDGET_CAP, 1)
        }
        SettingRead::Missing | SettingRead::Failed => GoalBudgetGrant::Unbounded,
    };
    let active_time_ms = match read_setting(db, GOAL_MAX_ACTIVE_MINUTES_KEY) {
        SettingRead::Value(raw) => normalize_capped_budget(
            GOAL_MAX_ACTIVE_MINUTES_KEY,
            Some(raw.as_str()),
            ACTIVE_MINUTES_CAP,
            60_000,
        ),
        SettingRead::Missing | SettingRead::Failed => GoalBudgetGrant::Unbounded,
    };
    GoalGrants {
        token: Some(token),
        turn: Some(turn),
        active_time_ms: Some(active_time_ms),
    }
}

/// 显式的假值文案：与 coder 现有 `goal_enabled` 口径一致（`1`/`0`、`true`/`false`/`off`），
/// 其余任何值都按开启——不能因为一个格式不认识的字符串把默认能力关掉。
const FALSE_SETTING_VALUES: [&str; 3] = ["0", "false", "off"];

/// 目标总开关（coder 既有键，qwen 无总开关，见 D8）。
///
/// 缺省开；读库失败按**关闭**处理并 `warn`：关闭只是少一个能力，误开会让无人看守的
/// 自动续跑在不知情时继续花钱。
pub fn goal_enabled(db: &Db) -> bool {
    match db.get_setting(GOAL_ENABLED_KEY) {
        Ok(Some(raw)) => !FALSE_SETTING_VALUES.contains(&raw.trim().to_ascii_lowercase().as_str()),
        Ok(None) => true,
        Err(error) => {
            tracing::warn!(
                key = GOAL_ENABLED_KEY,
                "读取目标总开关失败，按关闭处理: {error:#}"
            );
            false
        }
    }
}

/// 上游 `goals.modelProposed` 的关闭值（`alwaysAsk` 是默认，其余任何值都等同默认）。
const MODEL_PROPOSED_DISABLED: &str = "disabled";

/// `propose_goal` 工具是否允许下发（`goal_model_proposed`）。
///
/// 只有 `disabled`（大小写不敏感）关闭；缺省与其它值都是 `alwaysAsk`（允许提案）。
/// 读库失败回落 `true` 并 `warn`：提案必须经用户批准才会真正设目标（无审批通道时也
/// 不会静默生效），所以这里回落缺省不会改变任何状态。
pub fn model_proposed_allowed(db: &Db) -> bool {
    match db.get_setting(GOAL_MODEL_PROPOSED_KEY) {
        Ok(Some(raw)) => !raw.trim().eq_ignore_ascii_case(MODEL_PROPOSED_DISABLED),
        Ok(None) => true,
        Err(error) => {
            tracing::warn!(
                key = GOAL_MODEL_PROPOSED_KEY,
                "读取 goal_model_proposed 失败，按缺省 alwaysAsk 处理: {error:#}"
            );
            true
        }
    }
}

/// 设置页展示读数（与归一同源，三档一起读）：`(token 预算, 轮次预算, 活跃分钟预算)`；
/// `0` 表示无上限（与前端「0 或 -1 = 无上限」的展示口径一致）。
pub fn display_budgets(db: &Db) -> (i64, i64, i64) {
    let grants = load_grants(db);
    let token = match grants.token {
        Some(GoalBudgetGrant::Finite(value)) => value,
        _ => 0,
    };
    let turns = match grants.turn {
        Some(GoalBudgetGrant::Finite(value)) => value,
        _ => 0,
    };
    let minutes = match grants.active_time_ms {
        Some(GoalBudgetGrant::Finite(ms)) => ms / 60_000,
        _ => 0,
    };
    (token, turns, minutes)
}

/// `goal_model_proposed` 的展示线值：`alwaysAsk`（缺省）| `disabled`。
pub fn model_proposed_wire(db: &Db) -> &'static str {
    if model_proposed_allowed(db) {
        "alwaysAsk"
    } else {
        MODEL_PROPOSED_DISABLED
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("锁未中毒").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// 在独立的线程级订阅器下跑闭包并收回 WARN 文本（不装全局订阅器，避免测试相互干扰）。
    fn capture_warnings<T>(run: impl FnOnce() -> T) -> (T, String) {
        let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer_buffer = Arc::clone(&buffer);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || CaptureWriter(Arc::clone(&writer_buffer)))
            .finish();
        let output = tracing::subscriber::with_default(subscriber, run);
        let text = String::from_utf8_lossy(&buffer.lock().expect("锁未中毒")).into_owned();
        (output, text)
    }

    /// 毒化连接锁制造读库失败（本仓唯一稳定手段，走生产的 `lock()` 路径，无测试后门）。
    fn poison_db(db: &Db) {
        let conn = db.conn.clone();
        let _ = std::thread::spawn(move || {
            let _guard = conn.lock().unwrap();
            panic!("毒化数据库连接锁（测试注入，用于制造读库失败）");
        })
        .join();
        assert!(db.get_setting("probe").is_err(), "故障注入未生效");
    }

    fn grant(value: GoalBudgetGrant) -> Option<GoalBudgetGrant> {
        Some(value)
    }

    fn finite(value: i64) -> Option<GoalBudgetGrant> {
        Some(GoalBudgetGrant::Finite(value))
    }

    fn unbounded() -> Option<GoalBudgetGrant> {
        Some(GoalBudgetGrant::Unbounded)
    }

    /// 守：三档预算的出厂默认——token 是有限的 30M，轮次/活跃时间是无上限。
    /// 反向对照：把 token 的缺省改回 `Unbounded`，第一条断言红。
    #[test]
    fn 缺省值_token有限默认_轮次与时间无上限() {
        let (db, dir) = crate::test_support::db("goal-settings-defaults");
        assert_eq!(
            load_grants(&db),
            GoalGrants {
                token: finite(TOKEN_BUDGET_DEFAULT),
                turn: unbounded(),
                active_time_ms: unbounded(),
            }
        );
        assert!(goal_enabled(&db), "总开关缺省是开");
        assert!(model_proposed_allowed(&db), "缺省 alwaysAsk 允许提案");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 守：token 预算边界——`0`/`-1`/非法串/其它负数 → Unbounded；正数原样；> cap 夹到 cap；
    /// 超大数字串也夹到 cap（不能因 i64 溢出误判成无上限）。
    /// 反向对照：去掉 `> cap` 夹取分支（直接 `value as i64`），cap 断言立刻红。
    #[test]
    fn token预算_零负一无上限_正数夹到cap() {
        let (db, dir) = crate::test_support::db("goal-settings-token");
        let cases: [(&str, Option<GoalBudgetGrant>); 12] = [
            ("0", unbounded()),
            ("-1", unbounded()),
            ("-5", unbounded()),
            ("abc", unbounded()),
            ("", unbounded()),
            ("1.5", unbounded()),
            ("1", finite(1)),
            (" 30000000 ", finite(TOKEN_BUDGET_DEFAULT)),
            ("300000000", finite(TOKEN_BUDGET_CAP)),
            ("300000001", finite(TOKEN_BUDGET_CAP)),
            ("99999999999999999999999999", finite(TOKEN_BUDGET_CAP)),
            ("42", finite(42)),
        ];
        for (raw, expected) in cases {
            db.set_setting(GOAL_TOKEN_BUDGET_KEY, raw).unwrap();
            assert_eq!(
                load_grants(&db).token,
                expected,
                "goal_token_budget = {raw:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 守：轮次预算边界——`0`/`-1`/非法/未设 → Unbounded；正数原样；> 10_000 夹到 10_000。
    /// 反向对照：把 cap 写成 100_001 或漏掉 `> cap` 分支，超 cap 断言红。
    #[test]
    fn 轮次预算_零负一与非法无上限_正数夹到cap() {
        let (db, dir) = crate::test_support::db("goal-settings-turns");
        let cases: [(&str, Option<GoalBudgetGrant>); 10] = [
            ("0", unbounded()),
            ("-1", unbounded()),
            ("-2", unbounded()),
            ("not-a-number", unbounded()),
            ("1.0", unbounded()),
            ("1", finite(1)),
            ("20", finite(20)),
            ("10000", finite(TURN_BUDGET_CAP)),
            ("10001", finite(TURN_BUDGET_CAP)),
            ("99999999999999", finite(TURN_BUDGET_CAP)),
        ];
        for (raw, expected) in cases {
            db.set_setting(GOAL_MAX_TURNS_KEY, raw).unwrap();
            assert_eq!(load_grants(&db).turn, expected, "goal_max_turns = {raw:?}");
        }
        db.set_setting(GOAL_MAX_TURNS_KEY, "").unwrap();
        assert_eq!(load_grants(&db).turn, unbounded(), "空串按非法 → 无上限");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 守：活跃时间预算按分钟→毫秒换算，超 10_080 分钟夹到 10_080 再乘 60_000
    ///（= 604_800_000 ms），不会先乘后溢。
    /// 反向对照：把 `* 60_000` 漏掉或先乘后夹，毫秒数与上界断言红。
    #[test]
    fn 活跃时间预算_分钟换算毫秒_正数夹到cap() {
        let (db, dir) = crate::test_support::db("goal-settings-active");
        let cap_ms = ACTIVE_MINUTES_CAP * 60_000;
        assert_eq!(cap_ms, 604_800_000);
        let cases: [(&str, Option<GoalBudgetGrant>); 9] = [
            ("0", unbounded()),
            ("-1", unbounded()),
            ("garbage", unbounded()),
            ("1", finite(60_000)),
            ("30", finite(1_800_000)),
            ("10080", finite(cap_ms)),
            ("10081", finite(cap_ms)),
            ("99999999999999999999", finite(cap_ms)),
            (" ", unbounded()),
        ];
        for (raw, expected) in cases {
            db.set_setting(GOAL_MAX_ACTIVE_MINUTES_KEY, raw).unwrap();
            assert_eq!(
                load_grants(&db).active_time_ms,
                expected,
                "goal_max_active_minutes = {raw:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 守：非法预算串必须留痕（warn 点名键）；合法值（含合法退出 `0`/`-1`）不告警。
    /// 反向对照：删掉 `warn_invalid_budget` 调用，第一条断言红。
    #[test]
    fn 非法预算串必须告警_合法退出不告警() {
        let (db, dir) = crate::test_support::db("goal-settings-warn");
        db.set_setting(GOAL_TOKEN_BUDGET_KEY, "三十万").unwrap();
        let (grants, warnings) = capture_warnings(|| load_grants(&db));
        assert_eq!(grants.token, unbounded());
        assert!(
            warnings.contains(GOAL_TOKEN_BUDGET_KEY),
            "告警要点名键: {warnings}"
        );

        let fresh = crate::test_support::db("goal-settings-nowarn");
        fresh.0.set_setting(GOAL_TOKEN_BUDGET_KEY, "0").unwrap();
        fresh.0.set_setting(GOAL_MAX_TURNS_KEY, "-1").unwrap();
        fresh
            .0
            .set_setting(GOAL_MAX_ACTIVE_MINUTES_KEY, "30")
            .unwrap();
        let (_, quiet) = capture_warnings(|| load_grants(&fresh.0));
        assert!(quiet.trim().is_empty(), "合法值不该告警: {quiet}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fresh.1);
    }

    /// 守：`goal_enabled` 缺省开；`0`/`false`/`off`（大小写/空白不敏感）关闭，其它值按开
    ///（与既有开关口径一致，不认识的值不能把默认能力关掉）。
    /// 反向对照：把 `Ok(None) => true` 改成 false，缺省断言红。
    #[test]
    fn 总开关_缺省开_假值关闭_其余按开() {
        let (db, dir) = crate::test_support::db("goal-settings-enabled");
        assert!(goal_enabled(&db));
        for raw in ["0", "false", "FALSE", " off ", "Off"] {
            db.set_setting(GOAL_ENABLED_KEY, raw).unwrap();
            assert!(!goal_enabled(&db), "goal_enabled = {raw:?} 应关闭");
        }
        for raw in ["1", "true", "on", "yes", "", "garbage"] {
            db.set_setting(GOAL_ENABLED_KEY, raw).unwrap();
            assert!(goal_enabled(&db), "goal_enabled = {raw:?} 应按开");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 守：`goal_model_proposed` 只有 `disabled`（大小写/空白不敏感）关闭；缺省、`alwaysAsk`
    /// 与其它任意值都允许提案。
    /// 反向对照：把比较改成 `== "disabled"`（区分大小写），`DISABLED` 断言红。
    #[test]
    fn model_proposed_只有disabled关闭() {
        let (db, dir) = crate::test_support::db("goal-settings-proposed");
        assert!(model_proposed_allowed(&db));
        for raw in ["disabled", "DISABLED", "  Disabled "] {
            db.set_setting(GOAL_MODEL_PROPOSED_KEY, raw).unwrap();
            assert!(
                !model_proposed_allowed(&db),
                "goal_model_proposed = {raw:?}"
            );
        }
        for raw in ["alwaysAsk", "ALWAYSASK", "", "garbage"] {
            db.set_setting(GOAL_MODEL_PROPOSED_KEY, raw).unwrap();
            assert!(model_proposed_allowed(&db), "goal_model_proposed = {raw:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 守：读库失败（不是「没设」）时——token 回落有限默认 30M、轮次/时间无上限、
    /// 总开关关闭、model_proposed 保持允许；且四条路径都留 warn。
    /// 反向对照：把 token 的 Failed 分支改成 `Unbounded`，第一条断言红；
    /// 把总开关 Failed 分支改成 `true`，关闭断言红。
    #[test]
    fn 读库失败_回落安全默认并告警() {
        let (db, dir) = crate::test_support::db("goal-settings-poison");
        poison_db(&db);
        let (grants, warnings) = capture_warnings(|| load_grants(&db));
        assert_eq!(
            grants,
            GoalGrants {
                token: finite(TOKEN_BUDGET_DEFAULT),
                turn: unbounded(),
                active_time_ms: unbounded(),
            }
        );
        assert!(warnings.contains(GOAL_TOKEN_BUDGET_KEY), "{warnings}");
        assert!(warnings.contains(GOAL_MAX_TURNS_KEY), "{warnings}");
        assert!(warnings.contains(GOAL_MAX_ACTIVE_MINUTES_KEY), "{warnings}");

        let (enabled, warn_enabled) = capture_warnings(|| goal_enabled(&db));
        assert!(!enabled, "总开关读失败必须按关闭处理");
        assert!(warn_enabled.contains(GOAL_ENABLED_KEY), "{warn_enabled}");

        let (allowed, warn_proposed) = capture_warnings(|| model_proposed_allowed(&db));
        assert!(allowed, "读失败回落缺省 alwaysAsk");
        assert!(
            warn_proposed.contains(GOAL_MODEL_PROPOSED_KEY),
            "{warn_proposed}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 守：`GoalGrants` 三项恒为 `Some`（`Unbounded` 是显式无上限，不能压缩成 `None`），
    /// 让调用方把它直接灌进 reducer 的 transition 字段时语义不丢。
    /// 反向对照：把 `unbounded()` 的返回值改成 `None`，默认断言红（顺带确认 helper 未漂移）。
    #[test]
    fn grants字段恒为显式额度() {
        let (db, dir) = crate::test_support::db("goal-settings-present");
        let grants = load_grants(&db);
        assert_eq!(grants, load_grants(&db));
        assert_eq!(
            grants
                .token
                .map(|g| matches!(g, GoalBudgetGrant::Finite(_))),
            Some(true)
        );
        assert_eq!(
            grants.turn.map(|g| matches!(g, GoalBudgetGrant::Unbounded)),
            Some(true)
        );
        assert_eq!(
            grants
                .active_time_ms
                .map(|g| matches!(g, GoalBudgetGrant::Unbounded)),
            Some(true)
        );
        assert_eq!(grant(GoalBudgetGrant::Unbounded), unbounded());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
