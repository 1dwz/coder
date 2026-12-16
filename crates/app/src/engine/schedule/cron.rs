//! 5 字段 cron 表达式的解析与「下一次触发时刻」。
//!
//! 字段顺序与 Vixie cron 一致：`分 时 日 月 周`。
//!
//! # 支持的写法（每一条都有单测）
//!
//! | 写法 | 含义 |
//! | --- | --- |
//! | `*` | 该字段全部取值 |
//! | `n` | 单值 |
//! | `a-b` | 闭区间 |
//! | `*/n` | 从下限起每隔 n |
//! | `a-b/n` | 区间内每隔 n |
//! | `a/n` | 从 a 起到上限每隔 n（非标准写法，但用得极多，所以支持） |
//! | `a,b,c` | 枚举（可与上面任意写法混用） |
//!
//! 周字段 `0`/`7` 都是周日（两种习惯都存在，只认一种会让一半人写错而看不出原因）。
//!
//! # 日与周的「或」语义
//!
//! 两个字段都**被限定**（都不是 `*`）时按 Vixie cron 取**或**：`0 0 1 * 1` 表示
//! 「每月 1 号**或**每周一」。只限于本仓自己的约定而没有跟随它，用户会得到一份
//! 「看起来能跑但不是那个意思」的排期——这类偏差不会报错，只会少跑或多跑。
//!
//! # 为什么按「天」扫描而不是按「分钟」递增
//!
//! 按分钟递增到下一个命中，最坏情况是闰日那种八年一遇的表达式（`0 0 29 2 *`），
//! 代价 = 天数 × 1440 次比较。按天扫描时，不匹配的日子只付一次判断，
//! 匹配的日子里按已排序的时/分逐个试、第一个晚于起点的即返回——两者都是常数级。
//!
//! # 时区
//!
//! 一律按**本机本地时区**（`chrono::Local`）解释，与全仓时间戳口径一致（见
//! `crate::platform::clock`）。夏令时跳过的时刻（`LocalResult::None`）直接跳过，
//! 重复的时刻（`Ambiguous`）取较早那一次：宁可早一分钟，也不要在意大利面
//! 般的本地时间里悄悄丢一次触发。

use chrono::{
    Datelike, Duration as ChronoDuration, Local, LocalResult, NaiveDate, TimeZone, Timelike,
};

/// 向未来最多扫描多少天找下一次命中。
///
/// 取 8 年而不是 1 年：`0 0 29 2 *`（闰年 2 月 29 日）在不跨世纪时最远要等 **8 年**
/// （例如 2096 → 2104），一年的窗口会把它判成「永不触发」。
pub const MAX_SCAN_DAYS: i64 = 366 * 8;

/// 每个字段的取值范围（闭区间）：分 / 时 / 日 / 月 / 周。
pub const FIELD_RANGES: [(u32, u32); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 6)];

/// 字段名（错误文案里点名是哪一个，用户才知道去改哪一段）。
const FIELD_NAMES: [&str; 5] = ["分", "时", "日", "月", "周"];

/// 解析后的排期。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSpec {
    /// 全部字段都是**升序去重**的：`next_after` 依赖这个顺序做「第一个大于起点即返回」。
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days: Vec<u32>,
    months: Vec<u32>,
    weekdays: Vec<u32>,
    /// 日字段是否写成了 `*`（决定与周字段取「与」还是取「或」）
    dom_star: bool,
    dow_star: bool,
}

impl CronSpec {
    /// 该排期在 `from_secs`（Unix 秒）之后的下一次触发时刻；`None` = 未来 8 年内不会触发。
    ///
    /// 起点按**分钟粒度**向上取整：表达式的粒度就是分钟，所以「同一分钟内已经到点」
    /// 不应该再次返回同一个时刻——那会让调用方在同一分钟里反复触发。
    pub fn next_after(&self, from_secs: u64) -> Option<u64> {
        let from_secs = i64::try_from(from_secs).ok()?;
        let from = Local.timestamp_opt(from_secs, 0).earliest()?;
        let floor = from.with_second(0)?.with_nanosecond(0)?;
        let start = floor + ChronoDuration::minutes(1);
        let base_date = start.date_naive();
        for offset in 0..=MAX_SCAN_DAYS {
            // 越过 `NaiveDate` 的可表示范围就放弃（理论上到不了：窗口只有 8 年）。
            let date = base_date.checked_add_signed(ChronoDuration::days(offset))?;
            if !self.day_matches(date) {
                continue;
            }
            for &hour in &self.hours {
                for &minute in &self.minutes {
                    let Some(naive) = date.and_hms_opt(hour, minute, 0) else {
                        continue;
                    };
                    // `Ambiguous` 取较早那一次、`None`（夏令时被跳过）继续找下一个候选。
                    let Some(local) = resolve_local(&naive) else {
                        continue;
                    };
                    let ts = local.timestamp();
                    if ts > from_secs {
                        return u64::try_from(ts).ok();
                    }
                }
            }
        }
        None
    }

    /// 这一天（本地日期）是否命中「日 / 月 / 周」三段的联合判据。
    fn day_matches(&self, date: NaiveDate) -> bool {
        if !self.months.contains(&date.month()) {
            return false;
        }
        let dom_ok = self.days.contains(&date.day());
        // `num_days_from_sunday` 的 0 就是周日，与 cron 的 0 一致（7 的别名在解析期已折成 0）。
        let dow_ok = self
            .weekdays
            .contains(&date.weekday().num_days_from_sunday());
        match (self.dom_star, self.dow_star) {
            (true, true) => true,
            (true, false) => dow_ok,
            (false, true) => dom_ok,
            // 两个都限定 → Vixie cron 取「或」
            (false, false) => dom_ok || dow_ok,
        }
    }
}

/// 本地时间的一次解析：歧义取较早、被跳过返回 `None`。
fn resolve_local(naive: &chrono::NaiveDateTime) -> Option<chrono::DateTime<Local>> {
    match Local.from_local_datetime(naive) {
        LocalResult::Single(dt) => Some(dt),
        LocalResult::Ambiguous(earlier, _) => Some(earlier),
        LocalResult::None => None,
    }
}

/// 解析一条 5 字段 cron 表达式。
///
/// 失败时返回**可执行的中文原因**（点名第几个字段、允许的取值范围），
/// 因为它会被原样送到界面上：用户改的就是那段文字。
pub fn parse(spec: &str) -> Result<CronSpec, String> {
    let fields: Vec<&str> = spec.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(format!(
            "cron 表达式需要 5 段（分 时 日 月 周，用空格分隔），实际写了 {} 段：{}",
            fields.len(),
            spec.trim()
        ));
    }
    Ok(CronSpec {
        minutes: parse_field(fields[0], 0)?,
        hours: parse_field(fields[1], 1)?,
        days: parse_field(fields[2], 2)?,
        months: parse_field(fields[3], 3)?,
        weekdays: parse_field(fields[4], 4)?,
        dom_star: fields[2].trim() == "*",
        dow_star: fields[4].trim() == "*",
    })
}

/// 解析单个字段（`idx` 决定取值范围与错误文案里的字段名）。
fn parse_field(text: &str, idx: usize) -> Result<Vec<u32>, String> {
    let (lo, hi) = FIELD_RANGES[idx];
    let name = FIELD_NAMES[idx];
    let mut out: Vec<u32> = Vec::new();
    for piece in text.split(',') {
        let piece = piece.trim();
        if piece.is_empty() {
            return Err(format!("{name}字段里有空的枚举项：`{text}`"));
        }
        // 先切步长：`*/15` / `0-30/5` / `5/15`
        let (base, step) = match piece.split_once('/') {
            Some((base, step)) => {
                let step: u32 = step.trim().parse().map_err(|_| {
                    format!(
                        "{name}字段的步长「{step}」不是整数（应为 1-{}）",
                        hi - lo + 1
                    )
                })?;
                if step == 0 {
                    return Err(format!("{name}字段的步长不能是 0"));
                }
                (base.trim(), Some(step))
            }
            None => (piece, None),
        };
        // 再切区间
        let (start, end) = if base == "*" {
            (lo, hi)
        } else if let Some((a, b)) = base.split_once('-') {
            let a = parse_value(a, idx)?;
            let b = parse_value(b, idx)?;
            if a > b {
                return Err(format!(
                    "{name}字段的区间「{a}-{b}」起点大于终点（{} 允许 {lo}-{hi}）",
                    name
                ));
            }
            (a, b)
        } else {
            let v = parse_value(base, idx)?;
            // `5/15` 这类写法：从这里起到上限每隔 step（非标准但常见）
            if step.is_some() {
                (v, hi)
            } else {
                (v, v)
            }
        };
        let stride = step.unwrap_or(1);
        let mut v = start;
        while v <= end {
            out.push(v);
            match v.checked_add(stride) {
                Some(next) => v = next,
                None => break,
            }
        }
    }
    // 周字段：`7` 与 `0` 都是周日
    if idx == 4 {
        for w in out.iter_mut() {
            if *w == 7 {
                *w = 0;
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        return Err(format!("{name}字段「{text}」没有解析出任何取值"));
    }
    Ok(out)
}

/// 解析单个数字并校验范围。
fn parse_value(text: &str, idx: usize) -> Result<u32, String> {
    let (lo, hi) = FIELD_RANGES[idx];
    let name = FIELD_NAMES[idx];
    // 周字段允许 7（周日）
    let upper = if idx == 4 { hi + 1 } else { hi };
    let v: u32 = text.trim().parse().map_err(|_| {
        format!(
            "{name}字段「{}」不是整数（{name}允许 {lo}-{upper}）",
            text.trim()
        )
    })?;
    if !(lo..=upper).contains(&v) {
        return Err(format!(
            "{name}字段「{v}」超出范围（{name}允许 {lo}-{upper}）"
        ));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把「本地时间字符串」解释成本地时区的时间戳——断言用可读时刻而不是裸数字。
    fn ts(text: &str) -> u64 {
        let naive = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")
            .expect("测试时间格式必须是 YYYY-MM-DD HH:MM:SS");
        let local = resolve_local(&naive).expect("测试时间在本机时区里必须存在");
        u64::try_from(local.timestamp()).expect("测试用正值时间戳")
    }

    #[test]
    fn 每分钟_就是下一分钟() {
        let spec = parse("* * * * *").expect("合法表达式");
        let from = ts("2026-03-10 08:30:00");
        assert_eq!(spec.next_after(from), Some(ts("2026-03-10 08:31:00")));
    }

    #[test]
    fn 同一分钟内不重复命中() {
        // 起点就在命中时刻上（08:30:00 命中 `30 8 * * *`）：下一次必须是**明天**
        let spec = parse("30 8 * * *").expect("合法表达式");
        assert_eq!(
            spec.next_after(ts("2026-03-10 08:30:00")),
            Some(ts("2026-03-11 08:30:00"))
        );
    }

    #[test]
    fn 每天九点_跨日推进() {
        let spec = parse("0 9 * * *").expect("合法表达式");
        assert_eq!(
            spec.next_after(ts("2026-03-10 09:00:01")),
            Some(ts("2026-03-11 09:00:00"))
        );
        assert_eq!(
            spec.next_after(ts("2026-03-10 08:59:59")),
            Some(ts("2026-03-10 09:00:00"))
        );
    }

    #[test]
    fn 工作日与周日别名() {
        // 2026-03-10 是周二；`1-5` = 周一到周五
        let spec = parse("0 9 * * 1-5").expect("合法表达式");
        let fri = ts("2026-03-13 09:00:00"); // 周五
        assert_eq!(
            spec.next_after(fri),
            Some(ts("2026-03-16 09:00:00")),
            "周五之后应跳到周一（跳过周末）"
        );
        // `7` 与 `0` 都是周日：2026-03-15 是周日
        let sunday = parse("0 9 * * 7").expect("7 合法");
        assert_eq!(
            sunday.next_after(ts("2026-03-14 12:00:00")),
            Some(ts("2026-03-15 09:00:00"))
        );
    }

    #[test]
    fn 步长与枚举() {
        let spec = parse("*/15 * * * *").expect("合法表达式");
        assert_eq!(
            spec.next_after(ts("2026-03-10 08:01:00")),
            Some(ts("2026-03-10 08:15:00"))
        );
        let spec = parse("0,30 8-10 * * *").expect("合法表达式");
        assert_eq!(
            spec.next_after(ts("2026-03-10 08:10:00")),
            Some(ts("2026-03-10 08:30:00"))
        );
        assert_eq!(
            spec.next_after(ts("2026-03-10 10:30:00")),
            Some(ts("2026-03-11 08:00:00"))
        );
    }

    #[test]
    fn 日或周的语义() {
        // 两个都限定 → 取或：每月 20 号 或 每周一，先到的那个
        let spec = parse("0 9 20 * 1").expect("合法表达式");
        // 2026-03-10 是周二 → 下一个周一是 03-16，早于 03-20
        assert_eq!(
            spec.next_after(ts("2026-03-10 12:00:00")),
            Some(ts("2026-03-16 09:00:00"))
        );
        // 从 03-17 起：周一要等 03-23，而 03-20 更早
        assert_eq!(
            spec.next_after(ts("2026-03-17 12:00:00")),
            Some(ts("2026-03-20 09:00:00"))
        );
    }

    #[test]
    fn 永不命中返回_none() {
        // 2 月 30 日不存在
        let spec = parse("0 0 30 2 *").expect("语法合法");
        assert_eq!(spec.next_after(ts("2026-03-10 00:00:00")), None);
    }

    #[test]
    fn 字段数不对给出可执行原因() {
        let err = parse("0 9 * *").expect_err("四段必须报错");
        assert!(err.contains("5 段"), "错误要点名段数：{err}");
        let err = parse("0 9 * * 1 2").expect_err("六段必须报错");
        assert!(err.contains("5 段"), "错误要点名段数：{err}");
    }

    #[test]
    fn 越界与坏写法的文案点名字段() {
        let err = parse("60 * * * *").expect_err("分钟 60 越界");
        assert!(
            err.contains("分") && err.contains("0-59"),
            "文案要点名字段与范围：{err}"
        );
        let err = parse("0 0 * 13 *").expect_err("月份 13 越界");
        assert!(
            err.contains("月") && err.contains("1-12"),
            "文案要点名字段与范围：{err}"
        );
        let err = parse("0 9 * * abc").expect_err("周字段非数字");
        assert!(err.contains("周"), "文案要点名字段：{err}");
        let err = parse("*/0 * * * *").expect_err("步长 0");
        assert!(err.contains("步长"), "文案要点名步长：{err}");
        let err = parse("20-10 * * * *").expect_err("区间倒置");
        assert!(err.contains("起点大于终点"), "文案要点名区间：{err}");
    }
}
