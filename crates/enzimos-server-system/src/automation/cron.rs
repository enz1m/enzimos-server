//! Numeric five-field cron. A local minute is the occurrence key, so a
//! repeated hour cannot run an armed revision twice.
use jiff::{Timestamp, tz::TimeZone};

pub struct Schedule {
    fields: [u64; 5],
    either_day: bool,
    zone: TimeZone,
}

fn number(text: &str, low: u8, high: u8) -> Option<u8> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| (low..=high).contains(n))
}

fn field(text: &str, low: u8, high: u8) -> Option<u64> {
    let mut mask = 0;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) if r == "*" || r.contains('-') => (r, number(s, 1, high - low + 1)?),
            Some(_) => return None,
            None => (part, 1),
        };
        let (start, end) = if range == "*" {
            (low, high)
        } else if let Some((a, b)) = range.split_once('-') {
            (number(a, low, high)?, number(b, low, high)?)
        } else {
            let n = number(range, low, high)?;
            (n, n)
        };
        if start > end {
            return None;
        }
        for n in (start..=end).step_by(step.into()) {
            mask |= 1u64 << n
        }
    }
    Some(mask)
}

impl Schedule {
    pub fn parse(expr: &str, zone: &str) -> Option<Self> {
        if expr.len() > 128 || expr.contains(['\n', '\r']) || zone.len() > 100 {
            return None;
        }
        let [minute, hour, day, month, weekday]: [&str; 5] = expr
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .ok()?;
        let mut dow = field(weekday, 0, 7)?;
        dow |= (dow >> 7) & 1;
        Some(Self {
            fields: [
                field(minute, 0, 59)?,
                field(hour, 0, 23)?,
                field(day, 1, 31)?,
                field(month, 1, 12)?,
                dow,
            ],
            either_day: !day.starts_with('*') && !weekday.starts_with('*'),
            zone: jiff::tz::db().get(zone).ok()?,
        })
    }

    /// Compare to the persisted high-water mark before dispatch, including
    /// after a restart or backward clock adjustment.
    pub fn occurrence(&self, seconds: i64) -> Option<String> {
        let local = Timestamp::from_second(seconds)
            .ok()?
            .to_zoned(self.zone.clone());
        let [minute, hour, ..] = self.fields;
        let date = local.date();
        // One civil minute has a single eligible instant, even if the
        // earlier occurrence was missed during a fall-back transition.
        let civil = date.at(local.hour(), local.minute(), 0, 0);
        let first = civil.to_zoned(self.zone.clone()).ok()?;
        if first.timestamp().as_second().div_euclid(60) != seconds.div_euclid(60) {
            return None;
        }
        (self.matches_date(date)
            && minute & (1 << local.minute()) != 0
            && hour & (1 << local.hour()) != 0)
            .then(|| format!("{date}T{:02}:{:02}", local.hour(), local.minute()))
    }

    fn matches_date(&self, date: jiff::civil::Date) -> bool {
        let [_, _, day, month, dow] = self.fields;
        if month & (1 << date.month()) == 0 {
            return false;
        }
        let dom = day & (1 << date.day()) != 0;
        let weekday = dow & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        if self.either_day {
            dom || weekday
        } else {
            dom && weekday
        }
    }

    /// Check only eligible civil dates. Converting back to local time
    /// rejects times adjusted forward through a daylight-saving gap.
    pub fn next(&self, after: i64, last: Option<&str>) -> Option<String> {
        self.next_instant(after, last).map(|(_, key)| key)
    }

    pub(crate) fn next_instant(&self, after: i64, last: Option<&str>) -> Option<(i64, String)> {
        let mut date = Timestamp::from_second(after)
            .ok()?
            .to_zoned(self.zone.clone())
            .date();
        let [minutes, hours, ..] = self.fields;
        for _ in 0..=366 * 8 {
            if self.matches_date(date) {
                for hour in 0..24 {
                    if hours & (1 << hour) == 0 {
                        continue;
                    }
                    for minute in 0..60 {
                        if minutes & (1 << minute) == 0 {
                            continue;
                        }
                        let civil = date.at(hour, minute, 0, 0);
                        let local = civil.to_zoned(self.zone.clone()).ok()?;
                        if local.datetime() != civil || local.timestamp().as_second() <= after {
                            continue;
                        }
                        let Some(key) = self.occurrence(local.timestamp().as_second()) else {
                            continue;
                        };
                        if last.is_none_or(|value| value < key.as_str()) {
                            return Some((local.timestamp().as_second(), key));
                        }
                    }
                }
            }
            date = date.tomorrow().ok()?;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(s: &str) -> i64 {
        s.parse::<Timestamp>().unwrap().as_second()
    }
    #[test]
    fn refuses_ambiguous_or_executable_input() {
        for expr in [
            "* * * *",
            "* * * * * bash",
            "*/0 * * * *",
            "1,,3 * * * *",
            "0 24 * * *",
            "0 0 0 * *",
            "0 0 * * 8",
            "5-2 * * * *",
            "* * * * *\n",
        ] {
            assert!(Schedule::parse(expr, "UTC").is_none(), "{expr}");
        }
        assert!(Schedule::parse("* * * * *", "Invalid/Zone").is_none());
    }
    #[test]
    fn daylight_saving_gap_and_fold() {
        let s = Schedule::parse("30 1 * * 7", "Europe/Dublin").unwrap();
        let first = s.occurrence(at("2030-10-27T00:30:00Z")).unwrap();
        assert_eq!(first, "2030-10-27T01:30");
        assert_eq!(s.occurrence(at("2030-10-27T01:30:00Z")), None);
        for h in 0..3 {
            assert_eq!(s.occurrence(at(&format!("2030-03-31T0{h}:30:00Z"))), None);
        }
    }
    #[test]
    fn dispatch_and_preview_agree_at_the_fold() {
        let s = Schedule::parse("30 1 * * *", "Europe/Dublin").unwrap();
        let before = at("2030-10-27T00:00:00Z");
        let (instant, key) = s.next_instant(before, None).unwrap();
        assert_eq!(instant, at("2030-10-27T00:30:00Z"));
        assert_eq!(s.occurrence(instant), Some(key.clone()));
        let (successor, _) = s.next_instant(instant, Some(&key)).unwrap();
        assert_eq!(successor, at("2030-10-28T01:30:00Z"));
    }
    #[test]
    fn preview_skips_nonexistent_and_repeated_minutes() {
        let s = Schedule::parse("30 1 * * *", "Europe/Dublin").unwrap();
        assert_eq!(
            s.next(at("2030-03-31T00:00:00Z"), None).as_deref(),
            Some("2030-04-01T01:30")
        );
        assert_eq!(
            s.next(at("2030-10-27T00:30:00Z"), None).as_deref(),
            Some("2030-10-28T01:30")
        );
    }
    #[test]
    fn lists_steps_and_day_union() {
        let s = Schedule::parse("0-30/15 8,10 1 * 5", "UTC").unwrap();
        for (t, yes) in [
            ("2030-01-01T08:15:00Z", true),
            ("2030-01-04T10:30:00Z", true),
            ("2030-01-02T08:15:00Z", false),
            ("2030-01-04T10:45:00Z", false),
        ] {
            assert_eq!(s.occurrence(at(t)).is_some(), yes);
        }
    }

    #[test]
    fn shared_validation_vectors() {
        // Keep in sync with web/tests/cron.test.mjs.
        for expr in [
            "* * * * *",
            "0 2 * * *",
            "*/15 0-23/2 1,15 1-12 0-7",
            "0 */24 * * *",
            "*/60 * * * *",
            "0 0 */31 */12 */8",
            "5-15/5 0 * * 7",
            "0 3 1-31/10 * 1,3,5",
        ] {
            assert!(
                Schedule::parse(expr, "UTC").is_some(),
                "expected valid: {expr}"
            );
        }
        for expr in [
            "not a cron",
            "* * * *",
            "* * * * * *",
            "* * * * * bash",
            "*/0 * * * *",
            "*/61 * * * *",
            "0 */25 * * *",
            "0 0 */32 * *",
            "0 0 * */13 *",
            "0 0 * * */9",
            "5/10 * * * *",
            "0 2/4 * * *",
            "1,,3 * * * *",
            "0 24 * * *",
            "0 0 0 * *",
            "0 0 * * 8",
            "5-2 * * * *",
            "1-5/2/3 * * * *",
            "1-2-3 * * * *",
            "* * * * *\n",
        ] {
            assert!(
                Schedule::parse(expr, "UTC").is_none(),
                "expected invalid: {expr:?}"
            );
        }
    }
}
