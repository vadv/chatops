//! Schedules for injections: a small cron, fixed intervals and one-shot times. All UTC.
//!
//! ```text
//! minute hour day-of-month month day-of-week    0 6 * * 1-5    */15 * * * *    30 2 1 * *
//! @hourly @daily @midnight @weekly @monthly @yearly
//! every <n><m|h|d|w>                            every 30m   every 1h   every 2d
//! once <RFC 3339 time>                         once 2026-12-01T09:00:00Z
//! ```
//!
//! A cron field takes `*`, a list `a,b`, a range `a-b` and steps `*/n` or `a-b/n`.
//! Day-of-week is 0–7 with 0 and 7 both Sunday. When both day-of-month and day-of-week
//! are restricted, a day matches if either of them does, as in Vixie cron.

use serde::Serialize;
use time::{
    Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset,
    format_description::well_known::Rfc3339,
};

const ALL_HOURS: u64 = mask(0, 23, 1);
const ALL_DAYS: u64 = mask(1, 31, 1);
const ALL_MONTHS: u64 = mask(1, 12, 1);
const ALL_WEEKDAYS: u64 = mask(0, 6, 1);

#[derive(Clone, Debug, PartialEq)]
pub enum Schedule {
    Cron(Cron),
    /// A fixed period, in seconds.
    Interval(u64),
    Once(OffsetDateTime),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cron {
    minute: u64,
    hour: u64,
    day_of_month: u64,
    month: u64,
    day_of_week: u64,
}

/// What the UI needs to show a schedule: how to read it, and when it fires.
#[derive(Serialize)]
pub struct Described {
    pub text: String,
    /// The next few runs, oldest first.
    pub next: Vec<String>,
    /// Runs within the next 24 hours, for a picture of the day.
    pub upcoming: Vec<String>,
}

/// Millisecond precision, like every other time the service writes down.
pub fn stamp(t: &OffsetDateTime) -> String {
    t.format(crate::ids::RFC3339_MS).unwrap_or_default()
}

// ---- parsing -------------------------------------------------------------------------

pub fn parse(spec: &str) -> Result<Schedule, String> {
    let spec = spec.trim();
    let lower = spec.to_ascii_lowercase();

    let alias = match lower.as_str() {
        "@hourly" => Some("0 * * * *"),
        "@daily" | "@midnight" => Some("0 0 * * *"),
        "@weekly" => Some("0 0 * * 0"),
        "@monthly" => Some("0 0 1 * *"),
        "@yearly" | "@annually" => Some("0 0 1 1 *"),
        _ => None,
    };
    let cron = alias.unwrap_or(spec);

    if let Some(rest) = lower.strip_prefix("every ") {
        let rest = rest.trim();
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let (count, unit) = rest.split_at(digits);
        let count: u64 = if count.is_empty() {
            1
        } else {
            count.parse().map_err(|_| "how often?".to_string())?
        };
        let unit = unit.trim_end_matches('s');
        let seconds = match unit {
            "m" | "min" | "minute" => 60,
            "h" | "hr" | "hour" => 3_600,
            "d" | "day" => 86_400,
            "w" | "wk" | "week" => 604_800,
            _ => return Err("use m, h, d or w, as in `every 30m`".into()),
        };
        let seconds = count.checked_mul(seconds).ok_or("that is too long")?;
        return if seconds < 60 {
            Err("not more often than once a minute".into())
        } else {
            Ok(Schedule::Interval(seconds))
        };
    }

    if let Some(rest) = lower.strip_prefix("once ") {
        let at = OffsetDateTime::parse(rest.trim(), &Rfc3339)
            .map_err(|_| "use an RFC 3339 time, as in `once 2026-12-01T09:00:00Z`".to_string())?;
        return Ok(Schedule::Once(at.to_offset(UtcOffset::UTC)));
    }

    let fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() != 5 {
        return Err("five fields: minute hour day-of-month month day-of-week".into());
    }
    let mut day_of_week = field(fields[4], 0, 7)?;
    day_of_week |= (day_of_week >> 7) & 1; // 7 is Sunday too
    day_of_week &= !(1 << 7);
    Ok(Schedule::Cron(Cron {
        minute: field(fields[0], 0, 59)?,
        hour: field(fields[1], 0, 23)?,
        day_of_month: field(fields[2], 1, 31)?,
        month: field(fields[3], 1, 12)?,
        day_of_week,
    }))
}

/// A bitmask of the values a cron field matches.
fn field(spec: &str, lo: u64, hi: u64) -> Result<u64, String> {
    let mut out = 0;
    for part in spec.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (
                range,
                step.parse::<u64>()
                    .map_err(|_| format!("bad step in `{part}`"))?,
            ),
            None => (part, 1),
        };
        if step == 0 {
            return Err(format!("the step in `{part}` is zero"));
        }
        let (from, to) = if range == "*" {
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            let a = a
                .parse::<u64>()
                .map_err(|_| format!("bad number in `{part}`"))?;
            let b = b
                .parse::<u64>()
                .map_err(|_| format!("bad number in `{part}`"))?;
            (a, b)
        } else {
            let v = range
                .parse::<u64>()
                .map_err(|_| format!("bad number in `{part}`"))?;
            (v, v)
        };
        if from < lo || to > hi || from > to {
            return Err(format!("`{part}` is out of range {lo}–{hi}"));
        }
        out |= mask(from, to, step);
    }
    if out == 0 {
        return Err(format!("`{spec}` matches nothing"));
    }
    Ok(out)
}

const fn mask(from: u64, to: u64, step: u64) -> u64 {
    let mut out = 0;
    let mut v = from;
    while v <= to {
        out |= 1 << v;
        v += step;
    }
    out
}

// ---- when it fires -------------------------------------------------------------------

impl Schedule {
    /// The first run strictly after `after`, if there is one within five years.
    pub fn next_after(&self, after: OffsetDateTime) -> Option<OffsetDateTime> {
        match self {
            Schedule::Cron(cron) => cron.next_after(after),
            Schedule::Interval(seconds) => Some(after + Duration::seconds(*seconds as i64)),
            Schedule::Once(at) => (*at > after).then_some(*at),
        }
    }

    /// Runs strictly after `from`, up to `limit` of them or until `until`, whichever comes first.
    pub fn between(
        &self,
        from: OffsetDateTime,
        until: OffsetDateTime,
        limit: usize,
    ) -> Vec<OffsetDateTime> {
        let mut out = Vec::new();
        let mut cursor = from;
        while out.len() < limit {
            let Some(next) = self.next_after(cursor) else {
                break;
            };
            if next > until {
                break;
            }
            cursor = next;
            out.push(next);
        }
        out
    }
}

impl Cron {
    fn next_after(&self, after: OffsetDateTime) -> Option<OffsetDateTime> {
        let after = after.to_offset(UtcOffset::UTC);
        let last_year = after.year() + 5;
        let mut day = after.date();
        // The next minute after `after`, as minutes into its day.
        let mut from_minute = u32::from(after.hour()) * 60 + u32::from(after.minute()) + 1;

        loop {
            if day.year() > last_year {
                return None;
            }
            if self.month & (1 << u8::from(day.month())) == 0 {
                day = first_of_next_month(day)?;
                from_minute = 0;
                continue;
            }
            if !self.day_matches(day) {
                day = day.next_day()?;
                from_minute = 0;
                continue;
            }
            for minute in from_minute..1440 {
                if self.minute & (1 << (minute % 60)) != 0 && self.hour & (1 << (minute / 60)) != 0
                {
                    let time = Time::from_hms((minute / 60) as u8, (minute % 60) as u8, 0).ok()?;
                    return Some(PrimitiveDateTime::new(day, time).assume_utc());
                }
            }
            day = day.next_day()?;
            from_minute = 0;
        }
    }

    fn day_matches(&self, day: time::Date) -> bool {
        let by_date = self.day_of_month & (1 << day.day()) != 0;
        let sunday_first = day.weekday().number_from_monday() % 7;
        let by_weekday = self.day_of_week & (1 << sunday_first) != 0;
        if self.day_of_month == ALL_DAYS {
            by_weekday
        } else if self.day_of_week == ALL_WEEKDAYS {
            by_date
        } else {
            by_date || by_weekday
        }
    }
}

fn first_of_next_month(day: time::Date) -> Option<time::Date> {
    let month = day.month().next();
    let year = if month == Month::January {
        day.year() + 1
    } else {
        day.year()
    };
    time::Date::from_calendar_date(year, month, 1).ok()
}

// ---- how to read it ------------------------------------------------------------------

/// Describe a schedule for a person and list when it fires, starting from `from`.
pub fn describe(spec: &str, from: OffsetDateTime) -> Result<Described, String> {
    let schedule = parse(spec)?;
    let until = from + Duration::hours(24);
    Ok(Described {
        text: readable(&schedule, spec),
        next: schedule
            .between(from, from + Duration::days(366 * 5), 5)
            .iter()
            .map(stamp)
            .collect(),
        upcoming: schedule
            .between(from, until, 96)
            .iter()
            .map(stamp)
            .collect(),
    })
}

pub fn readable(schedule: &Schedule, spec: &str) -> String {
    match schedule {
        Schedule::Interval(seconds) => interval_text(*seconds),
        Schedule::Once(at) => format!("Once · {}", stamp(at)),
        Schedule::Cron(c) => c.readable(spec),
    }
}

fn interval_text(seconds: u64) -> String {
    let (n, unit) = if seconds.is_multiple_of(604_800) {
        (seconds / 604_800, "week")
    } else if seconds.is_multiple_of(86_400) {
        (seconds / 86_400, "day")
    } else if seconds.is_multiple_of(3_600) {
        (seconds / 3_600, "hour")
    } else {
        (seconds / 60, "minute")
    };
    format!("Every {n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn single(mask: u64) -> Option<u64> {
    (mask != 0 && mask & (mask - 1) == 0).then_some(mask.trailing_zeros() as u64)
}

/// The step, when the set is exactly `lo`, `lo + s`, `lo + 2s` … up to `hi`.
fn step_of(set: u64, lo: u64, hi: u64) -> Option<u64> {
    let shifted = set >> lo;
    let first = u64::from(shifted.trailing_zeros());
    let rest = shifted >> (first + 1);
    // A single value has no step to speak of.
    if rest == 0 {
        return None;
    }
    let step = 1 + u64::from(rest.trailing_zeros());
    (step > 1 && set == mask(lo, hi, step)).then_some(step)
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const WEEKDAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// A short list in words: "07:00 and 16:00", "Mon, Wed and Fri".
fn list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        many => format!(
            "{} and {}",
            many[..many.len() - 1].join(", "),
            many.last().expect("not empty")
        ),
    }
}

impl Cron {
    fn readable(&self, spec: &str) -> String {
        let every_day = self.day_of_month == ALL_DAYS && self.month == ALL_MONTHS;
        if every_day && self.day_of_week == ALL_WEEKDAYS && self.hour == ALL_HOURS {
            if let Some(step) = step_of(self.minute, 0, 59) {
                return format!("Every {step} minutes");
            }
            if let Some(m) = single(self.minute) {
                return format!("Hourly at :{m:02} UTC");
            }
        }
        if every_day
            && self.day_of_week == ALL_WEEKDAYS
            && single(self.minute) == Some(0)
            && let Some(step) = step_of(self.hour, 0, 23)
        {
            return format!("Every {step} hours");
        }

        // The times of day this fires, when they are few enough to list.
        let times: Vec<String> = (0..24)
            .filter(|h| self.hour & (1 << h) != 0)
            .flat_map(|h| {
                (0..60)
                    .filter(move |m| self.minute & (1 << m) != 0)
                    .map(move |m| format!("{h:02}:{m:02}"))
            })
            .collect();
        if times.is_empty() || times.len() > 4 || self.month != ALL_MONTHS {
            return format!("Cron · {spec}");
        }
        let at = list(&times);

        if self.day_of_month != ALL_DAYS && self.day_of_week == ALL_WEEKDAYS {
            return match single(self.day_of_month) {
                Some(1) => format!("Monthly on day 1 at {at} UTC"),
                Some(day) => format!("On day {day} of every month at {at} UTC"),
                None => format!("Cron · {spec}"),
            };
        }
        format!("{} at {at} UTC", self.days())
    }

    /// "Every day", "Weekdays", "Monday", or a list such as "Mon, Wed and Fri".
    fn days(&self) -> String {
        match self.day_of_week {
            ALL_WEEKDAYS => "Every day".to_string(),
            m if m == mask(1, 5, 1) => "Weekdays".to_string(),
            m if m == 1 | (1 << 6) => "Weekends".to_string(),
            m => {
                let short: Vec<String> = (0..7)
                    .filter(|d| m & (1 << d) != 0)
                    .map(|d| WEEKDAYS_SHORT[d as usize].to_string())
                    .collect();
                match short.as_slice() {
                    [one] => WEEKDAYS[one_idx(one)].to_string(),
                    _ => list(&short),
                }
            }
        }
    }
}

/// The index of a short weekday name in the full one.
fn one_idx(short: &str) -> usize {
    WEEKDAYS_SHORT.iter().position(|d| *d == short).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn next(spec: &str, from: OffsetDateTime) -> Option<OffsetDateTime> {
        parse(spec).unwrap().next_after(from)
    }

    #[test]
    fn daily_cron_finds_the_next_morning() {
        let s = "0 6 * * *";
        assert_eq!(
            next(s, datetime!(2026-12-01 5:59 UTC)),
            Some(datetime!(2026-12-01 6:00 UTC))
        );
        assert_eq!(
            next(s, datetime!(2026-12-01 6:00 UTC)),
            Some(datetime!(2026-12-02 6:00 UTC))
        );
        assert_eq!(
            next(s, datetime!(2026-12-31 7:00 UTC)),
            Some(datetime!(2027-01-01 6:00 UTC))
        );
    }

    #[test]
    fn steps_and_ranges() {
        assert_eq!(
            next("*/15 * * * *", datetime!(2026-12-01 10:07 UTC)),
            Some(datetime!(2026-12-01 10:15 UTC))
        );
        assert_eq!(
            next("*/15 * * * *", datetime!(2026-12-01 10:15:30 UTC)),
            Some(datetime!(2026-12-01 10:30 UTC))
        );
        // Friday afternoon → Monday morning
        assert_eq!(
            next("0 9 * * 1-5", datetime!(2026-12-04 10:00 UTC)),
            Some(datetime!(2026-12-07 9:00 UTC))
        );
        assert_eq!(
            next("0 9 * * 1-5", datetime!(2026-12-04 8:00 UTC)),
            Some(datetime!(2026-12-04 9:00 UTC))
        );
        assert_eq!(
            next("30 2 1 * *", datetime!(2026-12-01 3:00 UTC)),
            Some(datetime!(2027-01-01 2:30 UTC))
        );
        // Sunday can be written 0 or 7
        assert_eq!(
            next("0 12 * * 7", datetime!(2026-12-01 0:00 UTC)),
            Some(datetime!(2026-12-06 12:00 UTC))
        );
        assert_eq!(
            next("0 12 * * 0", datetime!(2026-12-01 0:00 UTC)),
            Some(datetime!(2026-12-06 12:00 UTC))
        );
    }

    #[test]
    fn date_or_weekday_when_both_are_given() {
        // the first of a month, or every Monday, whichever comes first
        // (2026-12-07 and 2026-12-28 are Mondays; 2027-01-01 is a Friday)
        let s = "0 8 1 * 1";
        assert_eq!(
            next(s, datetime!(2026-12-02 0:00 UTC)),
            Some(datetime!(2026-12-07 8:00 UTC))
        );
        assert_eq!(
            next(s, datetime!(2026-12-28 0:00 UTC)),
            Some(datetime!(2026-12-28 8:00 UTC))
        );
        assert_eq!(
            next(s, datetime!(2026-12-29 0:00 UTC)),
            Some(datetime!(2027-01-01 8:00 UTC))
        );
    }

    #[test]
    fn leap_day_only_fires_in_leap_years() {
        assert_eq!(
            next("0 0 29 2 *", datetime!(2026-12-01 0:00 UTC)),
            Some(datetime!(2028-02-29 0:00 UTC))
        );
    }

    #[test]
    fn a_day_that_never_comes_is_none() {
        assert_eq!(next("0 0 30 2 *", datetime!(2026-12-01 0:00 UTC)), None);
    }

    #[test]
    fn intervals_and_once() {
        assert_eq!(
            next("every 30m", datetime!(2026-12-01 10:07 UTC)),
            Some(datetime!(2026-12-01 10:37 UTC))
        );
        assert_eq!(
            next("every 2d", datetime!(2026-12-01 10:07 UTC)),
            Some(datetime!(2026-12-03 10:07 UTC))
        );
        assert_eq!(
            next("every hour", datetime!(2026-12-01 10:07 UTC)),
            Some(datetime!(2026-12-01 11:07 UTC))
        );
        assert_eq!(
            next("once 2026-12-01T10:00:00Z", datetime!(2026-12-01 9:00 UTC)),
            Some(datetime!(2026-12-01 10:00 UTC))
        );
        assert_eq!(
            next("once 2026-12-01T10:00:00Z", datetime!(2026-12-01 11:00 UTC)),
            None
        );
    }

    #[test]
    fn aliases() {
        assert_eq!(parse("@hourly").unwrap(), parse("0 * * * *").unwrap());
        assert_eq!(parse("@Daily").unwrap(), parse("0 0 * * *").unwrap());
        assert_eq!(parse("@weekly").unwrap(), parse("0 0 * * 0").unwrap());
        assert_eq!(parse("@monthly").unwrap(), parse("0 0 1 * *").unwrap());
    }

    #[test]
    fn rejects_what_cannot_work() {
        assert!(parse("61 * * * *").is_err());
        assert!(parse("* * * *").is_err());
        assert!(parse("*/0 * * * *").is_err());
        assert!(parse("5-1 * * * *").is_err());
        assert!(parse("every 30x").is_err());
        assert!(parse("every 30s").is_err());
        assert!(parse("once tomorrow").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn reads_like_a_person_would_say_it() {
        let text = |spec: &str| readable(&parse(spec).unwrap(), spec);
        assert_eq!(text("*/15 * * * *"), "Every 15 minutes");
        assert_eq!(text("0 */6 * * *"), "Every 6 hours");
        assert_eq!(text("0 * * * *"), "Hourly at :00 UTC");
        assert_eq!(text("0 6 * * *"), "Every day at 06:00 UTC");
        assert_eq!(text("0 9 * * 1-5"), "Weekdays at 09:00 UTC");
        assert_eq!(text("0 9 * * 0,6"), "Weekends at 09:00 UTC");
        assert_eq!(text("0 9 * * 1"), "Monday at 09:00 UTC");
        assert_eq!(text("0 0 1 * *"), "Monthly on day 1 at 00:00 UTC");
        assert_eq!(text("every 30m"), "Every 30 minutes");
        assert_eq!(text("every 1h"), "Every 1 hour");
        assert_eq!(text("every 2d"), "Every 2 days");
        assert_eq!(text("0 6 1 1 *"), "Cron · 0 6 1 1 *");
        assert_eq!(text("0 7,16 * * 1-5"), "Weekdays at 07:00 and 16:00 UTC");
        assert_eq!(text("30 8,12 * * *"), "Every day at 08:30 and 12:30 UTC");
        assert_eq!(text("0 9 * * 1,3,5"), "Mon, Wed and Fri at 09:00 UTC");
        assert_eq!(text("15 9 * * 3"), "Wednesday at 09:15 UTC");
        assert_eq!(text("0 0 15 * *"), "On day 15 of every month at 00:00 UTC");
        // too many times to read as a list
        assert!(text("0 1,2,3,4,5 * * *").starts_with("Cron"));
    }

    #[test]
    fn between_lists_upcoming_runs() {
        let s = parse("0 9,17 * * *").unwrap();
        let from = datetime!(2026-12-01 10:00 UTC);
        let times = s.between(from, from + Duration::hours(24), 10);
        assert_eq!(times.len(), 2);
        assert_eq!(times[0], datetime!(2026-12-01 17:00 UTC));
    }

    #[test]
    fn describe_gives_next_and_upcoming() {
        let d = describe("0 6 * * *", datetime!(2026-12-01 5:00 UTC)).unwrap();
        assert_eq!(d.text, "Every day at 06:00 UTC");
        assert_eq!(d.next.len(), 5);
        assert!(d.next[0].starts_with("2026-12-01T06:00:00"));
        assert_eq!(d.upcoming.len(), 1);
        assert!(describe("nonsense here", datetime!(2026-12-01 5:00 UTC)).is_err());
    }
}
