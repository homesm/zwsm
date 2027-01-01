//! Instants are milliseconds since 1970-01-01 UTC. Here: the clock, civil
//! dates, RFC 3339 instants and ISO 8601 durations, without a date library.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const SECOND: i64 = 1000;
pub const MINUTE: i64 = 60 * SECOND;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;

/// How far this process's clock stands behind the machine's, in
/// milliseconds: 0 in every home. Only the maker of a demo's home moves it
/// ([`set_past`]).
static PAST: AtomicI64 = AtomicI64::new(0);

/// What [`now_ms`] does not go below ([`hold`]), less this process's steady
/// clock then: 0 when nothing holds it, as in almost every start.
static HELD: AtomicI64 = AtomicI64::new(0);

/// Now, in milliseconds since 1970 UTC.
pub fn now_ms() -> i64 {
    let machine = machine_ms() - PAST.load(Ordering::Relaxed);
    match HELD.load(Ordering::Relaxed) {
        0 => machine,
        held => machine.max(held + steady_ms()),
    }
}

/// How long this process has run, by a clock nobody sets.
fn steady_ms() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// From here on [`now_ms`] goes on from `at` while the machine's clock is
/// behind it, and is the machine's again by itself once that clock has
/// passed. For a machine that started with an old time and has not been
/// given the right one yet (homesm-core's clock.rs).
pub fn hold(at: i64) {
    HELD.store(at - steady_ms(), Ordering::Relaxed);
}

/// [`now_ms`] is the machine's clock again, whatever it says.
pub fn let_go() {
    HELD.store(0, Ordering::Relaxed);
}

/// Whether [`hold`] was called and [`let_go`] not since.
pub fn is_held() -> bool {
    HELD.load(Ordering::Relaxed) != 0
}

/// A moment another program of this machine took from its clock (a module's
/// reading), by this process's: later by as much as [`now_ms`] is held
/// before that clock, else the same.
pub fn by_ours(at: i64) -> i64 {
    if !is_held() {
        return at;
    }
    let machine = machine_ms();
    if at > machine {
        at
    } else {
        at + (now_ms() - machine)
    }
}

/// What the machine's clock says, whatever [`set_past`] set.
pub fn machine_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Puts this process's clock `ms` behind the machine's. For the maker of a
/// demo's home alone (`homesm --demo`, homesm-core's demo/maker.rs), which
/// makes each thing at the time it would have been made: it moves the clock
/// forward only, before the program answers anyone, and leaves it at 0.
pub fn set_past(ms: i64) {
    PAST.store(ms, Ordering::Relaxed);
}

/// How far [`now_ms`] stands behind the machine's clock.
pub fn past() -> i64 {
    PAST.load(Ordering::Relaxed)
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day number: (year, month 1-12, day 1-31).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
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

/// Day of the week of a day number: 0 = Sunday … 6 = Saturday.
pub fn weekday(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

pub fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
    }
}

/// A civil date and time, without a zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub milli: u32,
}

impl Civil {
    /// The civil time of `ms` milliseconds after 1970 in a zone `offset_s`
    /// seconds east of UTC.
    pub fn from_ms(ms: i64, offset_s: i64) -> Civil {
        let local = ms + offset_s * SECOND;
        let days = local.div_euclid(DAY);
        let rest = local.rem_euclid(DAY);
        let (year, month, day) = civil_from_days(days);
        Civil {
            year,
            month,
            day,
            hour: (rest / HOUR) as u32,
            minute: ((rest % HOUR) / MINUTE) as u32,
            second: ((rest % MINUTE) / SECOND) as u32,
            milli: (rest % SECOND) as u32,
        }
    }

    /// Milliseconds since 1970 of this civil time read as UTC.
    pub fn to_ms_utc(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day) * DAY
            + self.hour as i64 * HOUR
            + self.minute as i64 * MINUTE
            + self.second as i64 * SECOND
            + self.milli as i64
    }

    pub fn days(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }

    /// Seconds since midnight.
    pub fn seconds_of_day(&self) -> u32 {
        self.hour * 3600 + self.minute * 60 + self.second
    }
}

/// `2026-11-06T21:00:00.000Z`.
pub fn format_rfc3339(ms: i64) -> String {
    let c = Civil::from_ms(ms, 0);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        c.year, c.month, c.day, c.hour, c.minute, c.second, c.milli
    )
}

/// Reads an RFC 3339 instant with `Z` or an offset; fractions of a second
/// are kept to the millisecond.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = s.get(from..from + len)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let year = num(0, 4)?;
    let month = num(5, 2)? as u32;
    let day = num(8, 2)? as u32;
    if b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b't' || b[10] == b' ') {
        return None;
    }
    let hour = num(11, 2)? as u32;
    let minute = num(14, 2)? as u32;
    let second = num(17, 2)? as u32;
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut i = 19;
    let mut milli = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let frac = &s[start..i];
        if frac.is_empty() {
            return None;
        }
        let mut digits: String = frac.chars().take(3).collect();
        while digits.len() < 3 {
            digits.push('0');
        }
        milli = digits.parse().ok()?;
    }
    let offset_s = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if i + 6 == b.len() && b[i + 3] == b':' => {
            let h = num(i + 1, 2)?;
            let m = num(i + 4, 2)?;
            let o = h * 3600 + m * 60;
            if *sign == b'-' { -o } else { o }
        }
        _ => return None,
    };
    let civil = Civil {
        year,
        month,
        day,
        hour,
        minute,
        second: second.min(59),
        milli: milli as u32,
    };
    Some(civil.to_ms_utc() - offset_s * SECOND)
}

/// Reads an ISO 8601 duration of days, hours, minutes and seconds
/// (`P1D`, `PT5M`, `PT0.5S`) into milliseconds.
pub fn parse_duration(s: &str) -> Option<i64> {
    let rest = s.strip_prefix('P')?;
    if rest.is_empty() {
        return None;
    }
    let (date, time) = match rest.split_once('T') {
        Some((d, t)) => {
            if t.is_empty() {
                return None;
            }
            (d, Some(t))
        }
        None => (rest, None),
    };
    let mut total: f64 = 0.0;
    let mut parse_units = |part: &str, units: &[(char, f64)]| -> Option<()> {
        let mut num = String::new();
        let mut next_unit = 0;
        for ch in part.chars() {
            if ch.is_ascii_digit() || ch == '.' {
                num.push(ch);
                continue;
            }
            let pos = units.iter().position(|(u, _)| *u == ch)?;
            if pos < next_unit || num.is_empty() {
                return None;
            }
            let n: f64 = num.parse().ok()?;
            total += n * units[pos].1;
            num.clear();
            next_unit = pos + 1;
        }
        if !num.is_empty() {
            return None;
        }
        Some(())
    };
    parse_units(date, &[('W', 7.0 * DAY as f64), ('D', DAY as f64)])?;
    if let Some(t) = time {
        parse_units(
            t,
            &[('H', HOUR as f64), ('M', MINUTE as f64), ('S', SECOND as f64)],
        )?;
    }
    if !total.is_finite() || total > 1e15 {
        return None;
    }
    Some(total.round() as i64)
}

/// Milliseconds as an ISO 8601 duration: `PT5M`, `P1DT2H`, `PT0.5S`.
pub fn format_duration(ms: i64) -> String {
    let ms = ms.max(0);
    let days = ms / DAY;
    let hours = (ms % DAY) / HOUR;
    let minutes = (ms % HOUR) / MINUTE;
    let millis = ms % MINUTE;
    let mut out = String::from("P");
    if days > 0 {
        out.push_str(&format!("{days}D"));
    }
    if hours > 0 || minutes > 0 || millis > 0 || days == 0 {
        out.push('T');
        if hours > 0 {
            out.push_str(&format!("{hours}H"));
        }
        if minutes > 0 {
            out.push_str(&format!("{minutes}M"));
        }
        if millis > 0 || (hours == 0 && minutes == 0) {
            if millis % SECOND == 0 {
                out.push_str(&format!("{}S", millis / SECOND));
            } else {
                let s = format!("{:.3}", millis as f64 / 1000.0);
                let s = s.trim_end_matches('0').trim_end_matches('.');
                out.push_str(&format!("{s}S"));
            }
        }
    }
    out
}

/// Reads a time of day `HH:MM` or `HH:MM:SS` into seconds since midnight.
pub fn parse_time_of_day(s: &str) -> Option<u32> {
    let mut it = s.split(':');
    let h: u32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let sec: u32 = match it.next() {
        Some(x) => x.parse().ok()?,
        None => 0,
    };
    if it.next().is_some() || h > 23 || m > 59 || sec > 59 {
        return None;
    }
    Some(h * 3600 + m * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip() {
        for days in [-1000, 0, 1, 365, 10_957, 20_000, 30_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(days_from_civil(2000, 1, 1), 10_957);
        assert_eq!(weekday(days_from_civil(2026, 11, 7)), 6); // a Saturday
    }

    #[test]
    fn rfc3339() {
        let ms = parse_rfc3339("2026-11-06T21:00:00.120Z").unwrap();
        assert_eq!(format_rfc3339(ms), "2026-11-06T21:00:00.120Z");
        assert_eq!(
            parse_rfc3339("2026-11-06T22:00:00+01:00"),
            parse_rfc3339("2026-11-06T21:00:00Z")
        );
        assert_eq!(parse_rfc3339("2026-02-30T00:00:00Z"), None);
        assert_eq!(parse_rfc3339("nonsense"), None);
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("PT5M"), Some(5 * MINUTE));
        assert_eq!(parse_duration("P1DT2H"), Some(DAY + 2 * HOUR));
        assert_eq!(parse_duration("PT0.5S"), Some(500));
        assert_eq!(parse_duration("PT"), None);
        assert_eq!(parse_duration("P"), None);
        assert_eq!(parse_duration("PT5"), None);
        assert_eq!(parse_duration("PT1S5M"), None);
        assert_eq!(format_duration(5 * MINUTE), "PT5M");
        assert_eq!(format_duration(DAY + 2 * HOUR), "P1DT2H");
        assert_eq!(format_duration(500), "PT0.5S");
        assert_eq!(format_duration(0), "PT0S");
        assert_eq!(parse_time_of_day("07:30"), Some(27_000));
        assert_eq!(parse_time_of_day("24:00"), None);
    }
}
