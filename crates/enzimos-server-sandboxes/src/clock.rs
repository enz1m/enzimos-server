//! Whether the server's time can be trusted enough to delete something by it.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// Written once the clock was set from the internet after a start.
const SYNCHRONISED: &str = "/run/systemd/timesync/synchronized";
/// What was seen of the clock, for the next start of the service. Gone with
/// the next start of the server, as it has to be.
const SEEN: &str = "/run/enzimos-server-sandboxes-clock.json";
/// A larger step than this is a correction of a clock that was wrong.
const JUMP: Duration = Duration::from_secs(300);
/// Without the internet, or after a jump, the clock must run this long.
const SETTLED: Duration = Duration::from_secs(24 * 3600);

/// The time since the server started, also while it slept, and the time of
/// day.
type Reading = (Duration, Duration);

#[derive(Serialize, Deserialize)]
pub struct Clock {
    last: Reading,
    steady_since: Duration,
    jumped: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Trust {
    /// The time of day can be written down.
    pub note: bool,
    /// What is overdue by it can be deleted.
    pub delete: bool,
}

impl Clock {
    pub fn start() -> Self {
        let seen = std::fs::read(SEEN).ok();
        let seen = seen.and_then(|s| serde_json::from_slice(&s).ok());
        seen.unwrap_or_else(|| Self::at(read()))
    }

    fn at(first: Reading) -> Self {
        Self {
            last: first,
            steady_since: first.0,
            jumped: false,
        }
    }

    pub fn check(&mut self) -> Trust {
        let trust = self.checked(read(), Path::new(SYNCHRONISED).exists());
        let seen = serde_json::to_vec(self).unwrap_or_default();
        if let Err(e) = std::fs::write(SEEN, seen) {
            tracing::warn!(%e, "cannot remember the clock");
        }
        trust
    }

    fn checked(&mut self, now: Reading, synchronised: bool) -> Trust {
        let expected = self.last.1 + now.0.saturating_sub(self.last.0);
        if now.1.abs_diff(expected) > JUMP {
            self.jumped = true;
            self.steady_since = now.0;
        }
        self.last = now;
        let settled = now.0.saturating_sub(self.steady_since) >= SETTLED;
        Trust {
            note: synchronised || settled,
            delete: settled || (synchronised && !self.jumped),
        }
    }
}

fn read() -> Reading {
    use rustix::time::{ClockId, clock_gettime};
    let read = |clock| Duration::try_from(clock_gettime(clock)).unwrap_or_default();
    (read(ClockId::Boottime), read(ClockId::Realtime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_deleted_by_a_clock_that_may_be_wrong() {
        const HOUR: u64 = 3600;
        let at = |up: u64, day: u64| (Duration::from_secs(up), Duration::from_secs(day));
        let trust = |note, delete| Trust { note, delete };
        let day = 1_000 * 24 * HOUR;

        let mut clock = Clock::at(at(0, day));
        assert_eq!(clock.checked(at(30, day + 30), false), trust(false, false));
        assert_eq!(clock.checked(at(60, day + 61), true), trust(true, true));
        // Set back or ahead by an hour.
        for to in [day - HOUR, day + HOUR] {
            let mut clock = Clock::at(at(0, day));
            assert_eq!(clock.checked(at(30, to), true), trust(true, false));
            assert_eq!(
                clock.checked(at(30 + 23 * HOUR, to + 23 * HOUR), true),
                trust(true, false)
            );
            assert_eq!(
                clock.checked(at(30 + 24 * HOUR, to + 24 * HOUR), true),
                trust(true, true)
            );
        }
        // Never synchronised.
        let mut clock = Clock::at(at(0, day));
        assert_eq!(
            clock.checked(at(24 * HOUR, day + 24 * HOUR), false),
            trust(true, true)
        );
    }
}
