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
        let [minute, hour, day, month, dow] = self.fields;
        let date = local.date();
        let dom = day & (1 << date.day()) != 0;
        let weekday = dow & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        let matches_day = if self.either_day {
            dom || weekday
        } else {
            dom && weekday
        };
        (matches_day
            && minute & (1 << local.minute()) != 0
            && hour & (1 << local.hour()) != 0
            && month & (1 << date.month()) != 0)
            .then(|| format!("{date}T{:02}:{:02}", local.hour(), local.minute()))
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
        assert_eq!(s.occurrence(at("2030-10-27T01:30:00Z")), Some(first));
        for h in 0..3 {
            assert_eq!(s.occurrence(at(&format!("2030-03-31T0{h}:30:00Z"))), None);
        }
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
}
