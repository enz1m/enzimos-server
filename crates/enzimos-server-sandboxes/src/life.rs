//! When a running sandbox has been left alone long enough to stop it.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long the load is averaged over.
const WINDOW: Duration = Duration::from_secs(300);
/// More than this counts as work: of one processor, and of bytes read and
/// written each second.
const BUSY_CPU: f64 = 0.05;
const BUSY_IO: f64 = 1e6;
/// One that keeps itself busy, but that nobody uses, stops after this time.
const FORGOTTEN: Duration = Duration::from_secs(12 * 3600);

/// What a sandbox took since it was started, counted from outside.
#[derive(Debug, Clone, Copy, Default)]
pub struct Load {
    pub cpu: Duration,
    pub io_bytes: u64,
}

pub struct Life {
    used: Instant,
    worked: Instant,
    loads: VecDeque<(Instant, Load)>,
}

impl Life {
    pub fn new(now: Instant) -> Self {
        Self {
            used: now,
            worked: now,
            loads: VecDeque::new(),
        }
    }

    /// Somebody did something with it.
    pub fn touch(&mut self, now: Instant) {
        self.used = now;
    }

    pub fn last_used(&self) -> Instant {
        self.used
    }

    pub fn measured(&mut self, now: Instant, load: Load) {
        while self
            .loads
            .get(1)
            .is_some_and(|(at, _)| now.duration_since(*at) >= WINDOW)
        {
            self.loads.pop_front();
        }
        if let Some((at, before)) = self.loads.front() {
            let seconds = now.duration_since(*at).as_secs_f64();
            let cpu = load.cpu.saturating_sub(before.cpu).as_secs_f64();
            let io = load.io_bytes.saturating_sub(before.io_bytes) as f64;
            if cpu > BUSY_CPU * seconds || io > BUSY_IO * seconds {
                self.worked = now;
            }
        }
        self.loads.push_back((now, load));
    }

    /// When it is stopped, if nothing happens until then.
    pub fn ends(&self, idle: Duration) -> Instant {
        (self.used.max(self.worked) + idle).min(self.used + FORGOTTEN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_and_use_keep_it_running_but_work_alone_not_for_ever() {
        let start = Instant::now();
        let minute = |n: u64| start + Duration::from_secs(60 * n);
        let idle = Duration::from_secs(30 * 60);
        // Half a processor until `busy`, then nothing.
        let after = |minutes: u64, busy: u64| {
            let mut life = Life::new(start);
            for n in 0..=minutes {
                let cpu = Duration::from_secs(30 * n.min(busy));
                life.measured(minute(n), Load { cpu, io_bytes: 0 });
            }
            life
        };
        assert_eq!(after(20, 0).ends(idle), minute(30));
        assert_eq!(after(60, 60).ends(idle), minute(90));
        assert!((minute(90)..=minute(95)).contains(&after(80, 60).ends(idle)));
        let mut forgotten = after(715, 715);
        assert_eq!(forgotten.ends(idle), minute(720));
        forgotten.touch(minute(715));
        assert_eq!(forgotten.ends(idle), minute(745));
    }
}
