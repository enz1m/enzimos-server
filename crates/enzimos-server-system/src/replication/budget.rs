//! Source snapshot leases must not put live data at risk.
use serde::{Deserialize, Serialize};
pub const GIB: u64 = 1 << 30;
pub const WEEK: u64 = 7 * 86400;
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Limits {
    pub max_age_seconds: u64,
    pub max_used_percent: u8,
    pub min_free_bytes: u64,
    pub snapshot_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_age_seconds: WEEK,
            max_used_percent: 85,
            min_free_bytes: 10 * GIB,
            snapshot_bytes: 10 * GIB,
        }
    }
}
#[derive(Clone, Copy)]
pub struct Space {
    pub size: u64,
    pub free: u64,
    pub available: u64,
    pub quota: u64,
    pub used: u64,
    pub snapshots: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Invalid,
    Expired,
    Count,
    Pool,
    Quota,
    SnapshotBudget,
}
impl Limits {
    /// Include non-replication snapshots when measuring actual usage.
    /// Always keep at least 1 GiB or 5% of the filesystem quota available.
    pub fn check(&self, s: Space, now: u64, created: &[u64], creating: bool) -> Result<(), Stop> {
        if self.max_age_seconds == 0
            || self.max_age_seconds > WEEK
            || !(1..=85).contains(&self.max_used_percent)
            || self.min_free_bytes < 10 * GIB
            || self.snapshot_bytes == 0
            || s.quota == 0
            || s.size == 0
            || s.free > s.size
            || now == 0
        {
            return Err(Stop::Invalid);
        }
        if created.len() + usize::from(creating) > 2 {
            return Err(Stop::Count);
        }
        if created
            .iter()
            .any(|&t| t == 0 || t > now || now - t >= self.max_age_seconds)
        {
            return Err(Stop::Expired);
        }
        if s.free <= self.min_free_bytes
            || u128::from(s.size - s.free) * 100
                >= u128::from(s.size) * u128::from(self.max_used_percent)
        {
            return Err(Stop::Pool);
        }
        if s.available.min(s.quota.saturating_sub(s.used)) <= GIB.max(s.quota / 20) {
            return Err(Stop::Quota);
        }
        if s.snapshots >= self.snapshot_bytes {
            return Err(Stop::SnapshotBudget);
        }
        Ok(())
    }
}
/// Admission conservatively charges all existing grants at their full
/// quota, even where some of that space is already used.
pub(super) fn admit(
    size: u64,
    free: u64,
    new_growth: u64,
    mut existing: impl Iterator<Item = u64>,
) -> bool {
    let Some(growth) = existing.try_fold(new_growth, u64::checked_add) else {
        return false;
    };
    let remaining = free.saturating_sub(growth);
    size != 0
        && free <= size
        && remaining > 10 * GIB
        && u128::from(remaining) * 100 > u128::from(size) * 15
}

#[test]
fn aggregate_grants_preserve_the_live_pool_reserve() {
    assert!(admit(100 * GIB, 50 * GIB, 14 * GIB, [20 * GIB].into_iter()));
    assert!(!admit(
        100 * GIB,
        50 * GIB,
        15 * GIB,
        [20 * GIB].into_iter()
    ));
    assert!(!admit(40 * GIB, 30 * GIB, 20 * GIB, std::iter::empty()));
    assert!(!admit(40 * GIB, 30 * GIB, 1, [u64::MAX].into_iter()));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn withheld_receipt_cannot_pin_the_pool() {
        let mut s = Space {
            size: 100 * GIB,
            free: 30 * GIB,
            available: 25 * GIB,
            quota: 40 * GIB,
            used: 15 * GIB,
            snapshots: 0,
        };
        let limits = Limits::default();
        for n in 0..=10 {
            let result = limits.check(s, WEEK, &[1, 2], false);
            if n == 10 {
                assert_eq!(result, Err(Stop::SnapshotBudget));
                break;
            }
            assert_eq!(result, Ok(()));
            s.free -= GIB;
            s.available -= GIB;
            s.used += GIB;
            s.snapshots += GIB;
        }
        assert!(s.free >= 20 * GIB);
        assert_eq!(limits.check(s, WEEK + 1, &[1], false), Err(Stop::Expired));
        assert_eq!(limits.check(s, WEEK, &[1, 2], true), Err(Stop::Count));
        assert_eq!(
            limits.check(
                Space {
                    free: 15 * GIB,
                    ..s
                },
                WEEK,
                &[],
                true
            ),
            Err(Stop::Pool)
        );
        assert_eq!(
            limits.check(Space { quota: 0, ..s }, WEEK, &[], true),
            Err(Stop::Invalid)
        );
        assert_eq!(
            limits.check(
                Space {
                    used: 39 * GIB,
                    ..s
                },
                WEEK,
                &[],
                false
            ),
            Err(Stop::Quota)
        );
        assert_eq!(limits.check(s, 1, &[2], false), Err(Stop::Expired));
    }
}
