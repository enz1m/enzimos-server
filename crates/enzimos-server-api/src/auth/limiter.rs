//! Backoff after failed sign-ins, per account name and per client address.
//!
//! There is no lockout: after five failures each further attempt must wait
//! twice as long as the last, up to fifteen minutes, and a correct password
//! after the wait still signs in. This keeps an attacker from locking the
//! owner out while making guessing slow.

use std::collections::HashMap;
use std::sync::Mutex;

const FREE_FAILURES: u32 = 5;
const MAX_DELAY: i64 = 15 * 60;
const FORGET_AFTER: i64 = 60 * 60;
const MAX_ENTRIES: usize = 10_000;

#[derive(Default)]
pub struct Limiter {
    entries: Mutex<HashMap<String, (u32, i64)>>,
}

fn delay(failures: u32) -> i64 {
    if failures < FREE_FAILURES {
        0
    } else {
        1i64.checked_shl(failures - FREE_FAILURES)
            .unwrap_or(MAX_DELAY)
            .min(MAX_DELAY)
    }
}

impl Limiter {
    /// Seconds until `keys` may try again, or 0.
    pub fn wait(&self, keys: &[String], now: i64) -> i64 {
        let entries = self.entries.lock().expect("limiter lock");
        keys.iter()
            .filter_map(|k| entries.get(k))
            .map(|&(failures, last)| (last + delay(failures) - now).max(0))
            .max()
            .unwrap_or(0)
    }

    pub fn fail(&self, keys: &[String], now: i64) {
        let mut entries = self.entries.lock().expect("limiter lock");
        if entries.len() >= MAX_ENTRIES {
            entries.retain(|_, (_, last)| now - *last < FORGET_AFTER);
        }
        for key in keys {
            let entry = entries.entry(key.clone()).or_insert((0, now));
            if now - entry.1 >= FORGET_AFTER {
                entry.0 = 0;
            }
            entry.0 = entry.0.saturating_add(1);
            entry.1 = now;
        }
    }

    pub fn succeed(&self, keys: &[String]) {
        let mut entries = self.entries.lock().expect("limiter lock");
        for key in keys {
            entries.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_after_five_and_resets_on_success() {
        let limiter = Limiter::default();
        let keys = vec!["account:anna".to_owned()];
        for _ in 0..5 {
            assert_eq!(limiter.wait(&keys, 100), 0);
            limiter.fail(&keys, 100);
        }
        assert_eq!(limiter.wait(&keys, 100), 1);
        limiter.fail(&keys, 101);
        assert_eq!(limiter.wait(&keys, 101), 2);
        for _ in 0..30 {
            limiter.fail(&keys, 200);
        }
        assert_eq!(limiter.wait(&keys, 200), MAX_DELAY);
        limiter.succeed(&keys);
        assert_eq!(limiter.wait(&keys, 200), 0);
    }

    #[test]
    fn forgets_old_failures() {
        let limiter = Limiter::default();
        let keys = vec!["client:a".to_owned()];
        for _ in 0..10 {
            limiter.fail(&keys, 0);
        }
        limiter.fail(&keys, FORGET_AFTER + 1);
        assert_eq!(limiter.wait(&keys, FORGET_AFTER + 1), 0);
    }
}
