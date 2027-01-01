//! Sunrise and sunset, from the sunrise equation (accurate to about a
//! minute away from the polar circles).

use crate::time::DAY;

/// What the sun does on one day at one place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SunDay {
    /// Rises and sets: instants in milliseconds since 1970 UTC.
    RisesAndSets { rise: i64, set: i64, noon: i64 },
    /// Stays up all day (polar day).
    Up,
    /// Stays down all day (polar night).
    Down,
}

/// The sun on the day that has its solar noon nearest to the middle of
/// `days` (days since 1970, UTC), at latitude and longitude in degrees
/// (east positive). `depression` is how far below the horizon the sun's
/// centre is at the event: 0.833 for sunrise and sunset, 6 for civil dusk.
pub fn sun_day(days: i64, latitude: f64, longitude: f64, depression: f64) -> SunDay {
    let rad = std::f64::consts::PI / 180.0;
    let n = (days - 10_957) as f64; // days since 2000-01-01
    let j_star = n - longitude / 360.0;
    let m = (357.5291 + 0.985_600_28 * j_star).rem_euclid(360.0);
    let c = 1.9148 * (m * rad).sin() + 0.0200 * (2.0 * m * rad).sin() + 0.0003 * (3.0 * m * rad).sin();
    let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0);
    let j_transit = 2_451_545.0 + j_star + 0.0053 * (m * rad).sin() - 0.0069 * (2.0 * lambda * rad).sin();
    let sin_d = (lambda * rad).sin() * (23.4397 * rad).sin();
    let cos_d = sin_d.asin().cos();
    let phi = latitude * rad;
    let cos_w = ((-depression * rad).sin() - phi.sin() * sin_d) / (phi.cos() * cos_d);
    let to_ms = |j: f64| ((j - 2_440_587.5) * DAY as f64).round() as i64;
    if cos_w > 1.0 {
        return SunDay::Down;
    }
    if cos_w < -1.0 {
        return SunDay::Up;
    }
    let w = cos_w.acos() / rad;
    SunDay::RisesAndSets {
        rise: to_ms(j_transit - w / 360.0),
        set: to_ms(j_transit + w / 360.0),
        noon: to_ms(j_transit),
    }
}

/// The sun's elevation above the horizon in degrees, at an instant.
pub fn elevation(utc_ms: i64, latitude: f64, longitude: f64) -> f64 {
    let rad = std::f64::consts::PI / 180.0;
    let jd = utc_ms as f64 / DAY as f64 + 2_440_587.5;
    let n = jd - 2_451_545.0;
    let m = (357.5291 + 0.985_600_28 * n).rem_euclid(360.0);
    let c = 1.9148 * (m * rad).sin() + 0.0200 * (2.0 * m * rad).sin() + 0.0003 * (3.0 * m * rad).sin();
    let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0);
    let eps = 23.4397 * rad;
    let dec = ((lambda * rad).sin() * eps.sin()).asin();
    let ra = (eps.cos() * (lambda * rad).sin()).atan2((lambda * rad).cos());
    let gmst = (280.160_47 + 360.985_647_2 * n).rem_euclid(360.0);
    let hour_angle = (gmst + longitude) * rad - ra;
    let phi = latitude * rad;
    (phi.sin() * dec.sin() + phi.cos() * dec.cos() * hour_angle.cos()).asin() / rad
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{days_from_civil, format_rfc3339};

    #[test]
    fn london_in_november() {
        // 2026-11-07, London 51.51 N 0.13 W: sunrise about 07:04 UTC,
        // sunset about 16:23 UTC (as published tables say).
        let day = days_from_civil(2026, 11, 7);
        let SunDay::RisesAndSets { rise, set, .. } = sun_day(day, 51.51, -0.13, 0.833) else {
            panic!("the sun rises in London");
        };
        let rise = format_rfc3339(rise);
        let set = format_rfc3339(set);
        assert!(rise.starts_with("2026-11-07T07:0"), "{rise}");
        assert!(set.starts_with("2026-11-07T16:2"), "{set}");
    }

    #[test]
    fn polar() {
        let midsummer = days_from_civil(2026, 6, 21);
        assert_eq!(sun_day(midsummer, 78.2, 15.6, 0.833), SunDay::Up);
        assert_eq!(sun_day(midsummer, -78.2, 15.6, 0.833), SunDay::Down);
    }

    #[test]
    fn elevation_at_noon_and_midnight() {
        let noon = crate::time::parse_rfc3339("2026-06-21T12:00:00Z").unwrap();
        assert!(elevation(noon, 51.51, -0.13) > 60.0);
        let night = crate::time::parse_rfc3339("2026-06-22T00:00:00Z").unwrap();
        assert!(elevation(night, 51.51, -0.13) < 0.0);
    }
}
