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

/// The backups to remove after a new one: complete ones beyond `keep`
/// (newest kept), and incomplete ones older than a day. Input is
/// `(created_at, complete, id)`.
pub fn expired(backups: &[(i64, bool, String)], keep: u32, now: i64) -> Vec<String> {
    let mut complete: Vec<&(i64, bool, String)> = backups.iter().filter(|b| b.1).collect();
    complete.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut out: Vec<String> = complete
        .into_iter()
        .skip(keep.max(1) as usize)
        .map(|b| b.2.clone())
        .collect();
    out.extend(
        backups
            .iter()
            .filter(|b| !b.1 && now - b.0 > 24 * 3600)
            .map(|b| b.2.clone()),
    );
    out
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
    use crate::presets::preset;
    use enzimos_server_protocol::VmOs;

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
    }

    #[test]
    fn weekly_slots() {
        let tz = TimeZone::UTC;
        let mut s = daily(4);
        s.frequency = VmBackupFrequency::Weekly;
        s.weekday = 6; // Sunday
        // A Thursday: the slot is the previous Sunday 04:00.
        let now = at("2031-07-10T12:00:00Z");
        assert_eq!(last_slot(&s, now, &tz), Some(at("2031-07-06T04:00:00Z")));
    }

    #[test]
    fn retention_keeps_the_newest() {
        let b = |t: i64, c: bool, id: &str| (t, c, id.to_owned());
        let backups = vec![
            b(100, true, "a"),
            b(300, true, "c"),
            b(200, true, "b"),
            b(199_000, false, "d"),
            b(50, false, "old"),
        ];
        let now = 200_000;
        assert_eq!(expired(&backups, 2, now), ["a", "old"]);
        assert_eq!(
            expired(&backups, 0, 500),
            ["b", "a"],
            "at least one is kept"
        );
    }

    #[test]
    fn autostart_by_order_then_name() {
        let mut vms: Vec<VmConfig> = ["b", "a", "c", "t"]
            .iter()
            .map(|n| preset(VmOs::Linux, n, "tank", "", &[]))
            .collect();
        for (v, order) in vms.iter_mut().zip([5, 5, 1, 0]) {
            v.autostart.enabled = true;
            v.autostart.order = order;
            v.autostart.delay_seconds = order * 10;
        }
        vms[3].template = true;
        vms.push(preset(VmOs::Linux, "off", "tank", "", &[]));
        assert_eq!(
            autostart_order(&vms),
            [("c".into(), 10), ("a".into(), 50), ("b".into(), 50)]
        );
    }
}
