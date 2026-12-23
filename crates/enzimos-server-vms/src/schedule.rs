//! When scheduled VM backups are due and which old backups to remove, and
//! the order VMs start in with the server.

use enzimos_server_protocol::{VmBackupFrequency, VmBackupSchedule, VmConfig};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

/// When a daily job at `hour` runs on `date`. Each date has exactly one such
/// moment: a skipped hour moves on, a repeated one counts the first time.
fn slot(date: Date, hour: u32, tz: &TimeZone) -> Option<i64> {
    let at = date.at(hour.min(23) as i8, 0, 0, 0);
    Some(at.to_zoned(tz.clone()).ok()?.timestamp().as_second())
}

fn local_date(now: i64, tz: &TimeZone) -> Option<Date> {
    Some(tz.to_datetime(Timestamp::from_second(now).ok()?).date())
}

/// The latest moment at or before `now` that a daily job runs.
pub fn last_daily(hour: u32, now: i64, tz: &TimeZone) -> Option<i64> {
    let today = local_date(now, tz)?;
    let at = slot(today, hour, tz)?;
    if at <= now {
        return Some(at);
    }
    slot(today.yesterday().ok()?, hour, tz)
}

/// The first moment after `now` that a daily job runs.
pub fn next_daily(hour: u32, now: i64, tz: &TimeZone) -> Option<i64> {
    let today = local_date(now, tz)?;
    let at = slot(today, hour, tz)?;
    if at > now {
        return Some(at);
    }
    slot(today.tomorrow().ok()?, hour, tz)
}

/// The latest scheduled moment at or before `now`.
pub fn last_slot(schedule: &VmBackupSchedule, now: i64, tz: &TimeZone) -> Option<i64> {
    let last = last_daily(schedule.hour, now, tz)?;
    if schedule.frequency == VmBackupFrequency::Daily {
        return Some(last);
    }
    // Monday is 0.
    let want = schedule.weekday.min(6) as i8;
    let mut date = local_date(last, tz)?;
    while date.weekday().to_monday_zero_offset() != want {
        date = date.yesterday().ok()?;
    }
    slot(date, schedule.hour, tz)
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
    fn every_night_runs_once_when_the_clocks_change() {
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        // 02:00 does not exist on 30 March and comes twice on 26 October.
        for (from, until, nights) in [
            ("2031-03-28T12:00:00Z", "2031-04-01T12:00:00Z", 4),
            ("2031-10-24T12:00:00Z", "2031-10-28T12:00:00Z", 4),
        ] {
            let (mut now, until) = (at(from), at(until));
            let (mut last, mut next) = (now, next_daily(2, now, &tz).unwrap());
            let (mut by_last, mut by_next) = (0, 0);
            while now < until {
                now += 900;
                if last < last_daily(2, now, &tz).unwrap() {
                    (last, by_last) = (now, by_last + 1);
                }
                if next <= now {
                    (next, by_next) = (next_daily(2, now, &tz).unwrap(), by_next + 1);
                }
            }
            assert_eq!((by_last, by_next), (nights, nights), "{from}");
        }
    }

    #[test]
    fn retention_keeps_the_newest() {
        let backups = vec![(100, "a".to_owned()), (300, "c".into()), (200, "b".into())];
        assert_eq!(expired(backups.clone(), 2), ["a"]);
        assert_eq!(expired(backups, 0), ["b", "a"], "at least one is kept");
    }
}
