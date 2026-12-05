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

/// Whole minutes left until `end`, rounded up, so a programme shows "残り1分" until it ends.
pub fn minutes_left(now: Millis, end: Millis) -> Millis {
    (end - now + MINUTE - 1).div_euclid(MINUTE).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_in_jst() {
        // 2026-12-05T12:34:00Z is 21:34 JST; 15:00Z is midnight JST.
        let t = 1_796_474_040_000;
        assert_eq!(hhmm(t), "21:34");
        assert_eq!(hhmm(t + 2 * HOUR + 26 * MINUTE), "00:00");
        assert_eq!(minutes_left(t, t + 90_001), 2);
    }
}
