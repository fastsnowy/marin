//! Broadcast times on screen. EPG times are JST by definition (ARIB), wherever marin runs.

use std::time::{SystemTime, UNIX_EPOCH};

use marin_guide::Millis;

pub const MINUTE: Millis = 60_000;
pub const HOUR: Millis = 60 * MINUTE;
const OFFSET: Millis = 9 * HOUR;

pub fn now_ms() -> Millis {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis)
}

/// Minutes since JST midnight.
fn minute_of_day(t: Millis) -> Millis {
    (t + OFFSET).div_euclid(MINUTE).rem_euclid(24 * 60)
}

pub fn hhmm(t: Millis) -> String {
    let m = minute_of_day(t);
    format!("{:02}:{:02}", m / 60, m % 60)
}

pub fn hour(t: Millis) -> Millis {
    minute_of_day(t) / 60
}

/// `12/5(土)`.
pub fn date(t: Millis) -> String {
    const WEEKDAYS: [&str; 7] = ["木", "金", "土", "日", "月", "火", "水"];
    let days = (t + OFFSET).div_euclid(24 * HOUR);
    let (_, month, day) = civil_from_days(days);
    format!("{month}/{day}({})", WEEKDAYS[days.rem_euclid(7) as usize])
}

/// Howard Hinnant's days-to-civil: (year, month, day) of days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// `2026-12-05T21:34:00+09:00` for enricher plugins expecting RFC 3339 in JST.
pub fn rfc3339(t: Millis) -> String {
    let jst = t + OFFSET;
    let days = jst.div_euclid(24 * HOUR);
    let rem = jst.rem_euclid(24 * HOUR);
    let (year, month, day) = civil_from_days(days);
    let h = rem / HOUR;
    let m = (rem % HOUR) / MINUTE;
    let s = (rem % MINUTE) / 1000;
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}+09:00")
}

/// `2026-12-05 2134`, for file names.
pub fn file_stamp(t: Millis) -> String {
    let jst = t + OFFSET;
    let (year, month, day) = civil_from_days(jst.div_euclid(24 * HOUR));
    let m = minute_of_day(t);
    format!("{year:04}-{month:02}-{day:02} {:02}{:02}", m / 60, m % 60)
}

/// Whole minutes left until `end`, rounded up, so a programme shows "残り1分" until it ends.
pub fn minutes_left(now: Millis, end: Millis) -> Millis {
    (end - now + MINUTE - 1).div_euclid(MINUTE).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_in_jst() {
        // 2026-12-05T12:34:00Z is 21:34 JST on Saturday 12/5; 15:00Z is 00:00 JST on Sunday 12/6.
        let t = 1_796_474_040_000;
        assert_eq!(hhmm(t), "21:34");
        assert_eq!(date(t), "12/5(土)");
        assert_eq!(rfc3339(t), "2026-12-05T21:34:00+09:00");
        assert_eq!(file_stamp(t), "2026-12-05 2134");
        let midnight = t + 2 * HOUR + 26 * MINUTE;
        assert_eq!((hhmm(midnight), date(midnight)), ("00:00".into(), "12/6(日)".into()));
        assert_eq!(file_stamp(midnight), "2026-12-06 0000");
        assert_eq!(minutes_left(t, t + 90_001), 2);
    }
}
