//! When scheduled VM backups are due and which old backups to remove, and
//! the order VMs start in with the server.

use enzimos_server_protocol::{VmBackupFrequency, VmBackupSchedule, VmConfig};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

/// The latest scheduled moment at or before `now`.
pub fn last_slot(schedule: &VmBackupSchedule, now: i64, tz: &TimeZone) -> Option<i64> {
    let now = Timestamp::from_second(now).ok()?.to_zoned(tz.clone());
    let mut slot = now
        .date()
        .at(schedule.hour.min(23) as i8, 0, 0, 0)
        .to_zoned(tz.clone())
        .ok()?;
    if slot > now {
        slot = slot.checked_sub(1.day()).ok()?;
    }
    if schedule.frequency == VmBackupFrequency::Weekly {
        // Monday is 0.
        let want = schedule.weekday.min(6) as i8;
        for _ in 0..7 {
            if slot.weekday().to_monday_zero_offset() == want {
                break;
            }
            slot = slot.checked_sub(1.day()).ok()?;
        }
    }
    Some(slot.timestamp().as_second())
}

/// Whether a backup is due: the latest slot passed after the last backup
/// started. A server that was off at the slot catches up once.
pub fn due(schedule: &VmBackupSchedule, last_backup: Option<i64>, now: i64, tz: &TimeZone) -> bool {
    match last_slot(schedule, now, tz) {
        Some(slot) => last_backup.is_none_or(|last| last < slot),
        None => false,
    }
}

/// Whether the schedule passed a whole day or week without a backup since
/// `since`.
pub fn overdue(schedule: &VmBackupSchedule, since: i64, now: i64, tz: &TimeZone) -> bool {
    let period = match schedule.frequency {
        VmBackupFrequency::Daily => 24 * 3600,
        VmBackupFrequency::Weekly => 7 * 24 * 3600,
    };
    last_slot(schedule, now - period, tz).is_some_and(|slot| since < slot)
}

/// The backups to remove after a new one: those beyond the `keep` newest.
/// Input is `(created_at, id)`.
pub fn expired(mut backups: Vec<(i64, String)>, keep: u32) -> Vec<String> {
    backups.sort_by_key(|b| std::cmp::Reverse(b.0));
    backups
        .into_iter()
        .skip(keep.max(1) as usize)
        .map(|b| b.1)
        .collect()
}

/// VMs that start with the server, in order: by `order`, then by name.
pub fn autostart_order(vms: &[VmConfig]) -> Vec<(String, u32)> {
    let mut list: Vec<&VmConfig> = vms
        .iter()
        .filter(|v| v.autostart.enabled && !v.template)
        .collect();
    list.sort_by(|a, b| (a.autostart.order, &a.name).cmp(&(b.autostart.order, &b.name)));
    list.into_iter()
        .map(|v| (v.name.clone(), v.autostart.delay_seconds))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> i64 {
        s.parse::<Timestamp>().unwrap().as_second()
    }

    fn daily(hour: u32) -> VmBackupSchedule {
        VmBackupSchedule {
            frequency: VmBackupFrequency::Daily,
            hour,
            weekday: 0,
            pool: "tank".into(),
            keep: 3,
        }
    }

    #[test]
    fn daily_slots_in_local_time() {
        let tz = TimeZone::get("Europe/Dublin").unwrap();
        // 02:30 local in summer (UTC+1): the slot is 03:00 the day before.
        let now = at("2031-07-10T01:30:00Z");
        assert_eq!(
            last_slot(&daily(3), now, &tz),
            Some(at("2031-07-09T02:00:00Z"))
        );
        assert!(due(&daily(3), Some(at("2031-07-08T02:00:00Z")), now, &tz));
        assert!(!due(&daily(3), Some(at("2031-07-09T02:05:00Z")), now, &tz));
        assert!(due(&daily(3), None, now, &tz));
        // One missed slot is caught up quietly. Two are overdue.
        assert!(!overdue(&daily(3), at("2031-07-08T02:05:00Z"), now, &tz));
        assert!(overdue(&daily(3), at("2031-07-07T02:05:00Z"), now, &tz));
    }

    #[test]
    fn retention_keeps_the_newest() {
        let backups = vec![(100, "a".to_owned()), (300, "c".into()), (200, "b".into())];
        assert_eq!(expired(backups.clone(), 2), ["a"]);
        assert_eq!(expired(backups, 0), ["b", "a"], "at least one is kept");
    }
}
