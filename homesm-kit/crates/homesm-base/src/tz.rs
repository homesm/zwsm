//! Time zones as their current rule, a POSIX TZ string such as
//! `CET-1CEST,M3.5.0,M10.5.0/3`. The rule is read from the footer of the
//! host's zoneinfo file for the zone, or from a table built into the program
//! for hosts without zoneinfo. Past rule changes are not needed: the core
//! works with times around now, and the UI formats history in the browser.

use crate::time::{Civil, DAY, SECOND, civil_from_days, days_from_civil, days_in_month, is_leap, weekday};

#[derive(Debug, Clone, PartialEq)]
pub struct TimeZone {
    pub name: String,
    /// Offset east of UTC in standard time, seconds.
    std_offset: i64,
    dst: Option<Dst>,
}

#[derive(Debug, Clone, PartialEq)]
struct Dst {
    offset: i64,
    start: Rule,
    end: Rule,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Date {
    /// Jn: day 1-365, February 29 never counted.
    Julian1(u32),
    /// n: day 0-365, February 29 counted.
    Julian0(u32),
    /// Mm.w.d: day d (0 = Sunday) of week w (5 = last) of month m.
    Month { m: u32, w: u32, d: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rule {
    date: Date,
    /// Local time of the change, seconds (may be negative or past 24 h).
    time: i64,
}

impl TimeZone {
    pub fn utc() -> TimeZone {
        TimeZone {
            name: "UTC".into(),
            std_offset: 0,
            dst: None,
        }
    }

    /// The zone with this IANA name, or `None` if it is unknown.
    pub fn named(name: &str) -> Option<TimeZone> {
        if name == "UTC" || name == "Etc/UTC" {
            return Some(TimeZone::utc());
        }
        if !valid_name(name) {
            return None;
        }
        let rule = host_rule(name).or_else(|| {
            crate::tzdata::ZONES
                .binary_search_by(|(n, _)| (*n).cmp(name))
                .ok()
                .map(|i| crate::tzdata::ZONES[i].1.to_owned())
        })?;
        let mut tz = TimeZone::from_posix(&rule)?;
        tz.name = name.to_owned();
        Some(tz)
    }

    /// The zones offered to choose from, by today's names, sorted. `named` knows
    /// more, older names among them, for a home or an event that has one.
    pub fn names() -> impl Iterator<Item = &'static str> {
        crate::tzdata::ZONES.iter().map(|(n, _)| *n).filter(|n| {
            TimeZone::todays_name(n) == *n && crate::tzdata::NOT_OFFERED.binary_search(n).is_err()
        })
    }

    /// The name a zone has today: `Europe/Kyiv` of `Europe/Kiev`; a name of
    /// today, or one the program does not know, as it is.
    pub fn todays_name(name: &str) -> &str {
        crate::tzdata::OLD
            .binary_search_by(|(old, _)| (*old).cmp(name))
            .ok()
            .and_then(|i| crate::tzdata::OLD.get(i))
            .map_or(name, |(_, today)| *today)
    }

    pub fn from_posix(s: &str) -> Option<TimeZone> {
        let mut p = Parser {
            s: s.as_bytes(),
            i: 0,
        };
        p.name()?;
        let std_offset = -p.offset()?;
        if p.done() {
            return Some(TimeZone {
                name: s.to_owned(),
                std_offset,
                dst: None,
            });
        }
        p.name()?;
        let dst_offset = if p.peek() != Some(b',') && !p.done() {
            -p.offset()?
        } else {
            std_offset + 3600
        };
        if p.done() {
            // No rule: the US rule is POSIX's default.
            return Some(TimeZone {
                name: s.to_owned(),
                std_offset,
                dst: Some(Dst {
                    offset: dst_offset,
                    start: Rule {
                        date: Date::Month { m: 3, w: 2, d: 0 },
                        time: 7200,
                    },
                    end: Rule {
                        date: Date::Month { m: 11, w: 1, d: 0 },
                        time: 7200,
                    },
                }),
            });
        }
        p.expect(b',')?;
        let start = p.rule()?;
        p.expect(b',')?;
        let end = p.rule()?;
        if !p.done() {
            return None;
        }
        Some(TimeZone {
            name: s.to_owned(),
            std_offset,
            dst: Some(Dst {
                offset: dst_offset,
                start,
                end,
            }),
        })
    }

    /// Offset east of UTC, in seconds, at the instant `utc_ms`.
    pub fn offset_at(&self, utc_ms: i64) -> i64 {
        let Some(dst) = &self.dst else {
            return self.std_offset;
        };
        let year = Civil::from_ms(utc_ms, self.std_offset).year;
        for y in [year - 1, year, year + 1] {
            // The DST period that starts in year y.
            let start = rule_local_s(y, dst.start) - self.std_offset;
            let end_year = if rule_day(y, dst.end) >= rule_day(y, dst.start) {
                y
            } else {
                y + 1
            };
            let end = rule_local_s(end_year, dst.end) - dst.offset;
            let t = utc_ms.div_euclid(SECOND);
            if start <= t && t < end {
                return dst.offset;
            }
        }
        self.std_offset
    }

    /// The civil time at `utc_ms`.
    pub fn civil(&self, utc_ms: i64) -> Civil {
        Civil::from_ms(utc_ms, self.offset_at(utc_ms))
    }

    /// The instant of a local civil time. In the hour skipped when clocks go
    /// forward, the time after the change; in the hour repeated when they go
    /// back, the earlier one.
    pub fn instant(&self, local: &Civil) -> i64 {
        let naive = local.to_ms_utc();
        let mut candidates = vec![self.std_offset];
        if let Some(d) = &self.dst {
            candidates.push(d.offset);
        }
        let mut best: Option<i64> = None;
        for off in &candidates {
            let utc = naive - off * SECOND;
            if self.offset_at(utc) == *off {
                best = Some(best.map_or(utc, |b: i64| b.min(utc)));
            }
        }
        best.unwrap_or(naive - self.std_offset * SECOND)
    }

    /// The instant of a time of day (seconds since midnight) on the local
    /// day `days` (days since 1970).
    pub fn at_day_time(&self, days: i64, seconds: u32) -> i64 {
        let (year, month, day) = civil_from_days(days);
        self.instant(&Civil {
            year,
            month,
            day,
            hour: seconds / 3600,
            minute: (seconds % 3600) / 60,
            second: seconds % 60,
            milli: 0,
        })
    }

    /// The local day number (days since 1970) at `utc_ms`.
    pub fn local_day(&self, utc_ms: i64) -> i64 {
        (utc_ms + self.offset_at(utc_ms) * SECOND).div_euclid(DAY)
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.contains("..")
        && !name.starts_with('/')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
}

/// The rule in the footer of the host's zoneinfo file (TZif version 2 or
/// later end with a line holding the POSIX TZ string).
fn host_rule(name: &str) -> Option<String> {
    for root in [
        "/usr/share/zoneinfo",
        "/usr/lib/zoneinfo",
        "/usr/share/lib/zoneinfo",
    ] {
        let path = std::path::Path::new(root).join(name);
        let Ok(bytes) = std::fs::read(&path) else { continue };
        if !bytes.starts_with(b"TZif") || bytes.get(4).is_none_or(|v| *v < b'2') {
            continue;
        }
        let text = bytes.strip_suffix(b"\n")?;
        let start = text.iter().rposition(|b| *b == b'\n')? + 1;
        let footer = std::str::from_utf8(&text[start..]).ok()?;
        if !footer.is_empty() {
            return Some(footer.to_owned());
        }
    }
    None
}

impl TimeZone {
    /// The zone as an iCalendar `VTIMEZONE` (RFC 5545) with its current
    /// rule, lines ending in CRLF, for a calendar written out with times in
    /// it; `None` for a rule iCalendar cannot say (a day of the year, a
    /// change at 24:00 or later).
    pub fn vtimezone(&self) -> Option<String> {
        fn offset(s: i64) -> String {
            let sign = if s < 0 { '-' } else { '+' };
            let a = s.abs();
            format!("{sign}{:02}{:02}", a / 3600, (a % 3600) / 60)
        }
        fn part(kind: &str, rule: Rule, from: i64, to: i64) -> Option<String> {
            let Date::Month { m, w, d } = rule.date else {
                return None;
            };
            if !(0..DAY / SECOND).contains(&rule.time) {
                return None;
            }
            let day = days_from_civil(1970, 1, 1) + rule_day(1970, rule);
            let (y, mm, dd) = civil_from_days(day);
            let t = rule.time;
            let by = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"][d as usize % 7];
            let ord = if w >= 5 { -1 } else { w as i64 };
            Some(format!(
                "BEGIN:{kind}\r\nDTSTART:{y:04}{mm:02}{dd:02}T{:02}{:02}{:02}\r\nTZOFFSETFROM:{}\r\nTZOFFSETTO:{}\r\nRRULE:FREQ=YEARLY;BYMONTH={m};BYDAY={ord}{by}\r\nEND:{kind}\r\n",
                t / 3600,
                (t % 3600) / 60,
                t % 60,
                offset(from),
                offset(to)
            ))
        }
        let mut out = format!("BEGIN:VTIMEZONE\r\nTZID:{}\r\n", self.name);
        match &self.dst {
            None => out.push_str(&format!(
                "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:{0}\r\nTZOFFSETTO:{0}\r\nEND:STANDARD\r\n",
                offset(self.std_offset)
            )),
            Some(dst) => {
                out.push_str(&part("STANDARD", dst.end, dst.offset, self.std_offset)?);
                out.push_str(&part("DAYLIGHT", dst.start, self.std_offset, dst.offset)?);
            }
        }
        out.push_str("END:VTIMEZONE\r\n");
        Some(out)
    }
}

/// Day of the year (0-based) a rule falls on in year y.
fn rule_day(y: i64, rule: Rule) -> i64 {
    match rule.date {
        Date::Julian1(n) => {
            let n = n as i64;
            if is_leap(y) && n >= 60 { n } else { n - 1 }
        }
        Date::Julian0(n) => n as i64,
        Date::Month { m, w, d } => {
            let first = days_from_civil(y, m, 1);
            let wd = weekday(first) as i64;
            let mut day = 1 + (d as i64 - wd).rem_euclid(7) + (w as i64 - 1) * 7;
            let dim = days_in_month(y, m) as i64;
            while day > dim {
                day -= 7;
            }
            days_from_civil(y, m, day as u32) - days_from_civil(y, 1, 1)
        }
    }
}

/// Seconds since 1970 of a rule's change in year y, as the local wall time
/// read as UTC.
fn rule_local_s(y: i64, rule: Rule) -> i64 {
    (days_from_civil(y, 1, 1) + rule_day(y, rule)) * 86_400 + rule.time
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn done(&self) -> bool {
        self.i >= self.s.len()
    }
    fn expect(&mut self, c: u8) -> Option<()> {
        if self.peek() == Some(c) {
            self.i += 1;
            Some(())
        } else {
            None
        }
    }
    fn name(&mut self) -> Option<()> {
        if self.peek() == Some(b'<') {
            while self.peek()? != b'>' {
                self.i += 1;
            }
            self.i += 1;
            return Some(());
        }
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
        if self.i - start >= 3 { Some(()) } else { None }
    }
    fn number(&mut self) -> Option<i64> {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }
    /// `[+-]hh[:mm[:ss]]`, in seconds, with the sign as written.
    fn offset(&mut self) -> Option<i64> {
        let sign = match self.peek() {
            Some(b'-') => {
                self.i += 1;
                -1
            }
            Some(b'+') => {
                self.i += 1;
                1
            }
            _ => 1,
        };
        let h = self.number()?;
        let mut total = h * 3600;
        if self.peek() == Some(b':') {
            self.i += 1;
            total += self.number()? * 60;
            if self.peek() == Some(b':') {
                self.i += 1;
                total += self.number()?;
            }
        }
        Some(sign * total)
    }
    fn rule(&mut self) -> Option<Rule> {
        let date = match self.peek()? {
            b'J' => {
                self.i += 1;
                Date::Julian1(self.number()? as u32)
            }
            b'M' => {
                self.i += 1;
                let m = self.number()? as u32;
                self.expect(b'.')?;
                let w = self.number()? as u32;
                self.expect(b'.')?;
                let d = self.number()? as u32;
                if !(1..=12).contains(&m) || !(1..=5).contains(&w) || d > 6 {
                    return None;
                }
                Date::Month { m, w, d }
            }
            c if c.is_ascii_digit() => Date::Julian0(self.number()? as u32),
            _ => return None,
        };
        let time = if self.peek() == Some(b'/') {
            self.i += 1;
            self.offset()?
        } else {
            7200
        };
        Some(Rule { date, time })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::parse_rfc3339;

    fn ms(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }

    #[test]
    fn central_europe() {
        let tz = TimeZone::from_posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        assert_eq!(tz.offset_at(ms("2026-01-15T12:00:00Z")), 3600);
        assert_eq!(tz.offset_at(ms("2026-07-15T12:00:00Z")), 7200);
        // 2026: summer time from 29 March 01:00 UTC to 25 October 01:00 UTC.
        assert_eq!(tz.offset_at(ms("2026-03-29T00:59:59Z")), 3600);
        assert_eq!(tz.offset_at(ms("2026-03-29T01:00:00Z")), 7200);
        assert_eq!(tz.offset_at(ms("2026-10-25T00:59:59Z")), 7200);
        assert_eq!(tz.offset_at(ms("2026-10-25T01:00:00Z")), 3600);
        let c = tz.civil(ms("2026-11-06T21:00:00Z"));
        assert_eq!((c.hour, c.day), (22, 6));
        let t = tz.instant(&Civil {
            year: 2026,
            month: 7,
            day: 1,
            hour: 7,
            minute: 0,
            second: 0,
            milli: 0,
        });
        assert_eq!(t, ms("2026-07-01T05:00:00Z"));
        // 02:30 on 29 March does not exist: it becomes 03:30 summer time.
        let gap = tz.instant(&Civil {
            year: 2026,
            month: 3,
            day: 29,
            hour: 2,
            minute: 30,
            second: 0,
            milli: 0,
        });
        assert_eq!(gap, ms("2026-03-29T01:30:00Z"));
    }

    #[test]
    fn southern_and_plain_zones() {
        let syd = TimeZone::from_posix("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(syd.offset_at(ms("2026-01-15T00:00:00Z")), 11 * 3600);
        assert_eq!(syd.offset_at(ms("2026-07-15T00:00:00Z")), 10 * 3600);
        let ny = TimeZone::from_posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        assert_eq!(ny.offset_at(ms("2026-07-01T12:00:00Z")), -4 * 3600);
        let ist = TimeZone::from_posix("IST-5:30").unwrap();
        assert_eq!(ist.offset_at(0), 19_800);
        let quoted = TimeZone::from_posix("<+03>-3").unwrap();
        assert_eq!(quoted.offset_at(0), 10_800);
    }

    #[test]
    fn named_zones() {
        let tz = TimeZone::named("Europe/London").unwrap();
        assert_eq!(tz.offset_at(ms("2026-07-15T12:00:00Z")), 3600);
        assert!(TimeZone::named("Mars/Olympus").is_none());
        assert!(TimeZone::named("../etc/passwd").is_none());
        assert!(TimeZone::names().count() > 400);
    }

    #[test]
    fn old_names_have_todays() {
        assert_eq!(TimeZone::todays_name("Europe/Kiev"), "Europe/Kyiv");
        assert_eq!(TimeZone::todays_name("Asia/Calcutta"), "Asia/Kolkata");
        // Not Panama's, which the database links it to for its time.
        assert_eq!(TimeZone::todays_name("America/Coral_Harbour"), "America/Atikokan");
        for name in ["Europe/Kyiv", "UTC", "Etc/GMT+1", "Mars/Olympus"] {
            assert_eq!(TimeZone::todays_name(name), name);
        }
        // An old name is known, keeps the time of today's and is not listed beside it.
        let old = crate::tzdata::OLD;
        assert!(old.is_sorted_by(|a, b| a.0 < b.0));
        let rule = |name: &str| crate::tzdata::ZONES.iter().find(|(n, _)| *n == name).unwrap().1;
        let names: Vec<&str> = TimeZone::names().collect();
        for (was, is) in old {
            assert!(TimeZone::named(was).is_some(), "{was}");
            assert_eq!(rule(was), rule(is), "{was}, {is}");
            assert!(!names.contains(was), "{was}");
        }
    }

    #[test]
    fn some_zones_are_known_and_not_offered() {
        let not = crate::tzdata::NOT_OFFERED;
        assert!(not.is_sorted());
        for name in [
            "America/Havana",
            "Asia/Damascus",
            "Asia/Pyongyang",
            "Asia/Tehran",
            "Europe/Minsk",
            "Europe/Moscow",
        ] {
            assert!(not.contains(&name), "{name}");
        }
        for name in not {
            assert!(TimeZone::named(name).is_some(), "{name}");
            assert!(TimeZone::names().all(|n| n != *name), "{name}");
        }
        assert!(TimeZone::names().any(|n| n == "Europe/Simferopol"));
    }
}
