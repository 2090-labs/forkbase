//! Cron expressions, in UTC: five fields (minute, hour, day of month, month, day of week), each `*`, a number, a
//! range `a-b`, a list `a,b`, and a step `*/n` or `a-b/n`; months and days may be named (`jan`, `mon`). Day of week
//! 0 or 7 is Sunday. When both day fields are restricted, a day matching either runs (as in Vixie cron). Also
//! `@yearly`, `@monthly`, `@weekly`, `@daily`, `@hourly`, and `@every <n>m|h|d` (a fixed interval from the epoch).

#[derive(Debug, Clone, PartialEq)]
pub enum Cron {
    Fields {
        minutes: u64,
        hours: u32,
        doms: u32,
        months: u16,
        dows: u8,
        dom_any: bool,
        dow_any: bool,
    },
    /// Every this many minutes.
    Every(u64),
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn field(text: &str, min: u32, max: u32, names: &[&str], what: &str) -> Result<(u64, bool), String> {
    let num = |s: &str| -> Result<u32, String> {
        let low = s.to_ascii_lowercase();
        if let Some(i) = names.iter().position(|n| *n == low) {
            return Ok(i as u32 + min);
        }
        s.parse::<u32>().map_err(|_| format!("{what}: {s:?} is not a number"))
    };
    let mut bits = 0u64;
    let any = text == "*";
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0).ok_or(format!("{what}: step {s:?}"))?),
            None => (part, 1),
        };
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (num(a)?, num(b)?)
        } else {
            let n = num(range)?;
            (n, if part.contains('/') { max } else { n })
        };
        // day of week 7 is Sunday
        let (lo, hi) = if what == "day of week" { (lo.min(7), hi.min(7)) } else { (lo, hi) };
        let top = if what == "day of week" { 7 } else { max };
        if lo < min || hi > top || lo > hi {
            return Err(format!("{what}: {part:?} is outside {min}-{max}"));
        }
        let mut v = lo;
        while v <= hi {
            let v2 = if what == "day of week" && v == 7 { 0 } else { v };
            bits |= 1 << v2;
            v += step;
        }
    }
    Ok((bits, any))
}

impl Cron {
    pub fn parse(text: &str) -> Result<Cron, String> {
        let t = text.trim();
        let t = match t {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            _ => t,
        };
        if let Some(rest) = t.strip_prefix("@every ") {
            let rest = rest.trim();
            let (n, unit) = rest.split_at(rest.len().saturating_sub(1));
            let n: u64 = n.trim().parse().map_err(|_| format!("@every {rest:?}: as 5m, 2h or 1d"))?;
            let mins = match unit {
                "m" => n,
                "h" => n * 60,
                "d" => n * 1440,
                _ => return Err(format!("@every {rest:?}: as 5m, 2h or 1d")),
            };
            if mins == 0 {
                return Err("@every: at least 1m".into());
            }
            return Ok(Cron::Every(mins));
        }
        let f: Vec<&str> = t.split_whitespace().collect();
        if f.len() != 5 {
            return Err(format!("{text:?}: five fields (minute hour day-of-month month day-of-week), or @daily, @every 10m"));
        }
        let (minutes, _) = field(f[0], 0, 59, &[], "minute")?;
        let (hours, _) = field(f[1], 0, 23, &[], "hour")?;
        let (doms, dom_any) = field(f[2], 1, 31, &[], "day of month")?;
        let (months, _) = field(f[3], 1, 12, &MONTHS, "month")?;
        let (dows, dow_any) = field(f[4], 0, 6, &DAYS, "day of week")?;
        Ok(Cron::Fields {
            minutes,
            hours: hours as u32,
            doms: doms as u32,
            months: months as u16,
            dows: dows as u8,
            dom_any,
            dow_any,
        })
    }

    /// The first time strictly after `after_ms` (Unix milliseconds) that matches, to the minute; None if none in the
    /// next five years (as `0 0 30 2 *`).
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        let start_min = after_ms.div_euclid(60_000) + 1;
        match self {
            Cron::Every(n) => {
                let n = *n as i64;
                Some((start_min + (n - start_min.rem_euclid(n)) % n) * 60_000)
            }
            Cron::Fields { minutes, hours, doms, months, dows, dom_any, dow_any } => {
                let mut day = start_min.div_euclid(1440);
                let mut first_minute = start_min.rem_euclid(1440);
                for _ in 0..(366 * 5) {
                    let (_, m, d) = civil(day);
                    let dow = (day + 4).rem_euclid(7) as u32;
                    let dom_ok = doms & (1 << d) != 0;
                    let dow_ok = dows & (1 << dow) != 0;
                    let day_ok = match (dom_any, dow_any) {
                        (false, false) => dom_ok || dow_ok,
                        _ => dom_ok && dow_ok,
                    };
                    if months & (1 << m) != 0 && day_ok {
                        for minute in first_minute..1440 {
                            let (h, mi) = (minute / 60, minute % 60);
                            if hours & (1 << h) != 0 && minutes & (1 << mi) != 0 {
                                return Some((day * 1440 + minute) * 60_000);
                            }
                        }
                    }
                    day += 1;
                    first_minute = 0;
                }
                None
            }
        }
    }
}

/// Days since 1970-01-01 to (year, month 1-12, day 1-31) (Howard Hinnant's `civil_from_days`).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-01 00:00:00 UTC, a Tuesday
    const T0: i64 = 1_796_083_200_000;

    fn next(c: &str, after: i64) -> i64 {
        Cron::parse(c).unwrap().next_after(after).unwrap()
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(T0 / 86_400_000), (2026, 12, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
    }

    #[test]
    fn next_times() {
        assert_eq!(next("* * * * *", T0), T0 + 60_000);
        assert_eq!(next("* * * * *", T0 + 1), T0 + 60_000);
        assert_eq!(next("*/15 * * * *", T0 + 60_000), T0 + 15 * 60_000);
        assert_eq!(next("30 9 * * *", T0), T0 + (9 * 60 + 30) * 60_000);
        assert_eq!(next("@daily", T0), T0 + 86_400_000);
        assert_eq!(next("@hourly", T0 + 5), T0 + 3_600_000);
        // Tuesday: next Monday is the 7th
        assert_eq!(next("0 0 * * mon", T0), T0 + 6 * 86_400_000);
        assert_eq!(next("0 0 * * 7", T0), T0 + 5 * 86_400_000);
        // January 1st
        assert_eq!(next("0 0 1 jan *", T0), T0 + 31 * 86_400_000);
        // day of month or day of week, both restricted: the 15th or the next Sunday (the 6th)
        assert_eq!(next("0 0 15 * sun", T0), T0 + 5 * 86_400_000);
        assert_eq!(next("@every 10m", T0 + 1), T0 + 10 * 60_000);
        assert_eq!(next("0 12 29 2 *", T0), {
            // 2028-02-29 12:00
            let days = (2028 - 1970) * 365 + 14; // leap days from 1972 to 2024
            (days as i64 + 31 + 28) * 86_400_000 + 12 * 3_600_000
        });
        assert_eq!(Cron::parse("0 0 30 2 *").unwrap().next_after(T0), None);
    }

    #[test]
    fn bad_expressions() {
        for c in ["", "* * * *", "61 * * * *", "* 24 * * *", "*/0 * * * *", "* * * foo *", "@every 0m", "@every 5s", "5-1 * * * *"] {
            assert!(Cron::parse(c).is_err(), "{c}");
        }
        assert!(Cron::parse("0-59/5 0,12 1-15 jan-jun mon-fri").is_ok());
    }
}
