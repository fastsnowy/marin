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
pub fn minute_of_day(t: Millis) -> Millis {
    (t + OFFSET).div_euclid(MINUTE).rem_euclid(24 * 60)
}

/// JST midnight (`00:00`) of the calendar day containing `t`.
pub fn start_of_day(t: Millis) -> Millis {
    (t + OFFSET).div_euclid(24 * HOUR) * (24 * HOUR) - OFFSET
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

/// Days since 1970-01-01 of a valid Gregorian calendar date.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1970..=2200).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// `12/5 21:34`, for the guide's date-time jump input.
pub fn datetime_input(t: Millis) -> String {
    let days = (t + OFFSET).div_euclid(24 * HOUR);
    let (_, month, day) = civil_from_days(days);
    let m = minute_of_day(t);
    format!("{month}/{day} {:02}:{:02}", m / 60, m % 60)
}

/// Selectable JST day starts (`00:00` JST) and labels (`今日 12/20(日)`, `明日 12/21(月)`, ...)
/// covering `now` through a week ahead plus `span`.
pub fn date_choices(span: Option<(Millis, Millis)>, now: Millis) -> Vec<(Millis, String)> {
    const DAY: Millis = 24 * HOUR;
    let today = start_of_day(now);
    let first = span
        .map_or(today, |(s, _)| start_of_day(s.min(now)))
        .max(today - 2 * DAY);
    let last = span
        .map_or(today + 7 * DAY, |(_, e)| {
            start_of_day((e - 1).max(now)).max(today + 7 * DAY)
        })
        .min(today + 14 * DAY);
    let mut out = Vec::new();
    let mut d = first;
    while d <= last {
        let base = date(d);
        let label = if d == today {
            format!("今日 {base}")
        } else if d == today + DAY {
            format!("明日 {base}")
        } else if d == today - DAY {
            format!("昨日 {base}")
        } else {
            base
        };
        out.push((d, label));
        d += DAY;
    }
    out
}

/// Parses a JST date/time jump query (`12/22 21:00`, `2026-12-22 25:30`, `明日 19`, `12/22`,
/// `21:00`, `25時`) relative to the currently viewed `base` time and `now`.
pub fn parse_jump(input: &str, base: Millis, now: Millis) -> Option<Millis> {
    let mut normalized = String::with_capacity(input.len());
    let mut in_parens = false;
    for ch in input.chars() {
        let c = match ch {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            '\u{3000}' => ' ',
            _ => ch,
        };
        if c == '(' {
            in_parens = true;
            continue;
        }
        if c == ')' {
            in_parens = false;
            continue;
        }
        if !in_parens {
            normalized.push(c);
        }
    }
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Split ISO `YYYY-MM-DDTHH:MM` into two tokens without mangling words.
    let spaced = if let Some((l, r)) = trimmed.split_once(['T', 't'])
        && l.ends_with(|c: char| c.is_ascii_digit())
        && r.starts_with(|c: char| c.is_ascii_digit())
    {
        format!("{l} {r}")
    } else {
        trimmed.to_owned()
    };
    let parts: Vec<&str> = spaced.split_whitespace().collect();
    match parts.as_slice() {
        [date_s, time_s] => {
            let day = parse_date_token(date_s, now)?;
            let tod = parse_time_token(time_s)?;
            Some(day + tod)
        }
        [single] => {
            if single.contains(':') || single.ends_with('時') || single.ends_with('分') {
                let tod = parse_time_token(single)?;
                Some(start_of_day(base) + tod)
            } else if let Some(day) = parse_date_token(single, now) {
                Some(day + minute_of_day(base) * MINUTE)
            } else {
                let tod = parse_time_token(single)?;
                Some(start_of_day(base) + tod)
            }
        }
        _ => None,
    }
}

fn parse_date_token(token: &str, now: Millis) -> Option<Millis> {
    const DAY: Millis = 24 * HOUR;
    let today = start_of_day(now);
    match token {
        "今日" | "きょう" => return Some(today),
        "明日" | "あした" => return Some(today + DAY),
        "明後日" | "あさって" => return Some(today + 2 * DAY),
        "昨日" | "きのう" => return Some(today - DAY),
        _ => {}
    }
    let cleaned = token
        .trim_end_matches('日')
        .replace(['年', '月', '-'], "/");
    let fields: Vec<&str> = cleaned.split('/').collect();
    match fields.as_slice() {
        [y, m, d] => {
            let year: i64 = y.parse().ok()?;
            let month: i64 = m.parse().ok()?;
            let day: i64 = d.parse().ok()?;
            Some(days_from_civil(year, month, day)? * DAY - OFFSET)
        }
        [m, d] => {
            let month: i64 = m.parse().ok()?;
            let day: i64 = d.parse().ok()?;
            let (now_year, _, _) = civil_from_days((now + OFFSET).div_euclid(DAY));
            [now_year - 1, now_year, now_year + 1]
                .into_iter()
                .filter_map(|y| days_from_civil(y, month, day).map(|days| days * DAY - OFFSET))
                .min_by_key(|candidate| (candidate - today).abs())
        }
        _ => None,
    }
}

/// Parses `HH:MM`, `HH:MM:SS`, `HH時MM分`, `HH時`, or `HH` (`0..=29` hours, supporting Japanese
/// late-night `24:00`–`29:59` notation).
fn parse_time_token(token: &str) -> Option<Millis> {
    if let Some(rest) = token.strip_suffix('分')
        && let Some((h, m)) = rest.split_once('時')
    {
        let hour: i64 = h.parse().ok()?;
        let minute: i64 = if m.is_empty() { 0 } else { m.parse().ok()? };
        return ((0..=29).contains(&hour) && (0..60).contains(&minute))
            .then_some(hour * HOUR + minute * MINUTE);
    }
    if let Some(h) = token.strip_suffix('時') {
        let hour: i64 = h.parse().ok()?;
        return (0..=29).contains(&hour).then_some(hour * HOUR);
    }
    if let Some((h, rest)) = token.split_once(':') {
        let hour: i64 = h.parse().ok()?;
        let mut parts = rest.split(':');
        let minute: i64 = parts.next()?.parse().ok()?;
        if let Some(sec) = parts.next() {
            let s: i64 = sec.parse().ok()?;
            if !(0..60).contains(&s) || parts.next().is_some() {
                return None;
            }
        }
        return ((0..=29).contains(&hour) && (0..60).contains(&minute))
            .then_some(hour * HOUR + minute * MINUTE);
    }
    let hour: i64 = token.parse().ok()?;
    (0..=29).contains(&hour).then_some(hour * HOUR)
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

    #[test]
    fn parses_date_and_time_jumps_in_jst() {
        // 2026-12-20 21:30 JST (base: 2026-12-21 18:00 JST)
        let now = days_from_civil(2026, 12, 20).unwrap() * 24 * HOUR - OFFSET + 21 * HOUR + 30 * MINUTE;
        let base = start_of_day(now) + 24 * HOUR + 18 * HOUR;
        assert_eq!(datetime_input(now), "12/20 21:30");

        // Explicit month/day + time, full-width + weekday parens, and 25:30 late-night notation.
        let dec22 = days_from_civil(2026, 12, 22).unwrap() * 24 * HOUR - OFFSET;
        assert_eq!(parse_jump("12/22 21:00", base, now), Some(dec22 + 21 * HOUR));
        assert_eq!(parse_jump("１２／２２（火）　２１：００", base, now), Some(dec22 + 21 * HOUR));
        assert_eq!(parse_jump("12/22 25:30", base, now), Some(dec22 + 25 * HOUR + 30 * MINUTE));
        assert_eq!(parse_jump("2026-12-22T09:15", base, now), Some(dec22 + 9 * HOUR + 15 * MINUTE));

        // Year rollover near New Year: 1/2 from 2026-12-20 resolves to 2027-01-02.
        let jan2 = days_from_civil(2027, 1, 2).unwrap() * 24 * HOUR - OFFSET;
        assert_eq!(parse_jump("1/2 20:00", base, now), Some(jan2 + 20 * HOUR));

        // Date-only keeps base's time of day (18:00); time-only keeps base's date (12/21).
        assert_eq!(parse_jump("12/25", base, now), Some(dec22 + 3 * 24 * HOUR + 18 * HOUR));
        assert_eq!(parse_jump("07:30", base, now), Some(start_of_day(base) + 7 * HOUR + 30 * MINUTE));
        assert_eq!(parse_jump("21時", base, now), Some(start_of_day(base) + 21 * HOUR));
        assert_eq!(parse_jump("明日 19", base, now), Some(start_of_day(now) + 24 * HOUR + 19 * HOUR));

        // Invalid inputs are rejected.
        for bad in ["", "2/30 12:00", "13/01 12:00", "12/22 30:00", "12/22 12:60", "nope"] {
            assert_eq!(parse_jump(bad, base, now), None, "{bad}");
        }

        let choices = date_choices(None, now);
        assert_eq!(choices.len(), 8);
        assert!(choices[0].1.starts_with("今日 12/20("));
        assert!(choices[1].1.starts_with("明日 12/21("));
    }
}
