//! Injectable time source.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mdctrl_protocol::Timestamp;

/// Source of wall clock and monotonic time.
///
/// Wall clock time is for timestamps that leave the process. Deadlines and timers use the
/// monotonic time, which never goes back.
pub(crate) trait Clock: Send + Sync {
    /// Current UTC time in milliseconds.
    fn now(&self) -> Timestamp;
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the dispatcher, SV-03"))]
    /// Current monotonic time.
    fn instant(&self) -> Instant;
}

/// Time of the operating system.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        to_timestamp(SystemTime::now())
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

/// Converts a system time, rounded down to milliseconds.
///
/// File systems can report arbitrary times, so a value outside the range of [`Timestamp`] becomes
/// the nearest valid one.
pub(crate) fn to_timestamp(time: SystemTime) -> Timestamp {
    let millis = match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
        Err(before) => {
            let nanos = before.duration().as_nanos();
            i64::try_from(nanos.div_ceil(1_000_000)).map_or(i64::MIN, |millis| -millis)
        }
    };
    clamp_millis(millis)
}

const MIN_MILLIS: i64 = -62_135_596_800_000;
const MAX_MILLIS: i64 = 253_402_300_799_999;

fn clamp_millis(millis: i64) -> Timestamp {
    let mut millis = millis.clamp(MIN_MILLIS, MAX_MILLIS);
    loop {
        match Timestamp::from_unix_millis(millis) {
            Ok(timestamp) => return timestamp,
            // Not reached for clamped values. Moving to the epoch avoids a panic path.
            Err(_) => millis /= 2,
        }
    }
}

/// Deterministic clock. Both times move only when the test says so.
#[cfg(test)]
pub(crate) struct ManualClock {
    base: Instant,
    state: std::sync::Mutex<(i64, std::time::Duration)>,
}

#[cfg(test)]
impl ManualClock {
    pub(crate) fn new(unix_millis: i64) -> Self {
        Self {
            base: Instant::now(),
            state: std::sync::Mutex::new((unix_millis, std::time::Duration::ZERO)),
        }
    }

    /// Moves both times forward.
    pub(crate) fn advance(&self, step: std::time::Duration) {
        let mut state = self.state.lock().unwrap();
        state.0 += i64::try_from(step.as_millis()).unwrap();
        state.1 += step;
    }

    /// Changes the wall clock only, as an adjustment of the system time does.
    pub(crate) fn set_wall(&self, unix_millis: i64) {
        self.state.lock().unwrap().0 = unix_millis;
    }
}

#[cfg(test)]
impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_millis(self.state.lock().unwrap().0).unwrap()
    }

    fn instant(&self) -> Instant {
        self.base + self.state.lock().unwrap().1
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn system_times_convert_and_clamp_to_the_valid_range() {
        let after = |millis| UNIX_EPOCH + Duration::from_millis(millis);
        let cases = [
            (UNIX_EPOCH, "1970-01-01T00:00:00.000Z"),
            (after(1), "1970-01-01T00:00:00.001Z"),
            (
                UNIX_EPOCH + Duration::from_micros(1999),
                "1970-01-01T00:00:00.001Z",
            ),
            (
                UNIX_EPOCH - Duration::from_millis(1),
                "1969-12-31T23:59:59.999Z",
            ),
            (
                UNIX_EPOCH - Duration::from_micros(1),
                "1969-12-31T23:59:59.999Z",
            ),
            (after(951_782_400_000), "2000-02-29T00:00:00.000Z"),
            (after(MAX_MILLIS.unsigned_abs()), "9999-12-31T23:59:59.999Z"),
            (
                after(MAX_MILLIS.unsigned_abs() + 1),
                "9999-12-31T23:59:59.999Z",
            ),
        ];
        for (time, expected) in cases {
            assert_eq!(to_timestamp(time).as_str(), expected);
        }
        assert_eq!(clamp_millis(i64::MIN).as_str(), "0001-01-01T00:00:00.000Z");
        assert_eq!(clamp_millis(i64::MAX).as_str(), "9999-12-31T23:59:59.999Z");
    }

    #[test]
    fn the_manual_clock_moves_only_on_request() {
        let clock = ManualClock::new(1000);
        let start = clock.instant();
        assert_eq!(clock.now(), clock.now());
        clock.advance(Duration::from_millis(250));
        assert_eq!(clock.now().unix_millis().unwrap(), 1250);
        assert_eq!(clock.instant() - start, Duration::from_millis(250));
        clock.set_wall(5);
        assert_eq!(clock.now().unix_millis().unwrap(), 5);
        assert_eq!(clock.instant() - start, Duration::from_millis(250));
    }

    #[test]
    fn the_system_clock_is_close_to_the_operating_system() {
        let before = to_timestamp(SystemTime::now());
        let now = SystemClock.now();
        assert!(before <= now && now <= to_timestamp(SystemTime::now()));
        assert!(SystemClock.instant() <= Instant::now());
    }
}
