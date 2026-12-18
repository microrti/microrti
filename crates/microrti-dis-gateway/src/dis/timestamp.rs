//! DIS timestamps: the time past the hour in units of 3600 / 2^31 seconds, shifted left by one, with the
//! lowest bit telling an absolute (synchronized to UTC) time from a relative one (IEEE 1278.1, the
//! Timestamp record).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Number of timestamp units in one hour.
const UNITS_PER_HOUR: f64 = 2_147_483_648.0; // 2^31

/// The timestamp of a moment of this machine's clock.
pub fn timestamp_at(time: SystemTime, absolute: bool) -> u32 {
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let past_hour = (since_epoch.as_secs() % 3600) as f64 + f64::from(since_epoch.subsec_nanos()) * 1e-9;
    // Below 2^31 by construction: the time past the hour is below 3600 s.
    let units = ((past_hour / 3600.0) * UNITS_PER_HOUR).floor().min(UNITS_PER_HOUR - 1.0) as u32;
    (units << 1) | u32::from(absolute)
}

/// The time past the hour a timestamp gives, and whether it is absolute.
pub fn past_the_hour(timestamp: u32) -> (Duration, bool) {
    let units = f64::from(timestamp >> 1);
    (Duration::from_secs_f64(units / UNITS_PER_HOUR * 3600.0), timestamp & 1 == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_past_the_hour_survives_a_round_trip() {
        let time = UNIX_EPOCH + Duration::from_secs(10 * 3600 + 1800) + Duration::from_millis(250);
        let relative = timestamp_at(time, false);
        assert_eq!(relative & 1, 0);
        let (past, absolute) = past_the_hour(relative);
        assert!(!absolute);
        assert!((past.as_secs_f64() - 1800.25).abs() < 1e-5, "{past:?}");
        assert_eq!(timestamp_at(time, true) & 1, 1);
    }

    #[test]
    fn the_last_instant_of_the_hour_stays_in_range() {
        let time = UNIX_EPOCH + Duration::from_secs(3599) + Duration::from_nanos(999_999_999);
        let (past, _) = past_the_hour(timestamp_at(time, false));
        assert!(past < Duration::from_secs(3600));
    }
}
