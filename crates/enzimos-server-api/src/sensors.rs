use crate::{AppState, auth::Admin, dashboard, error::Result, store};
use axum::Json;
use enzimos_server_protocol::NotificationLevel;
use serde::Serialize;
use std::{collections::BTreeMap, fs, path::Path, time::Duration};

#[derive(Serialize, Clone, Debug)]
pub(crate) struct Reading {
    id: String,
    chip: String,
    label: String,
    kind: &'static str,
    value: f64,
    unit: &'static str,
    warning: Option<f64>,
    critical: Option<f64>,
    level: &'static str,
}
fn text(p: &Path, name: &str) -> Option<String> {
    let s = fs::read_to_string(p.join(name)).ok()?;
    let s = s.trim();
    (!s.is_empty() && s.len() <= 128).then(|| s.to_owned())
}
fn number(p: &Path, name: &str) -> Option<i64> {
    text(p, name)?.parse().ok()
}
fn scan(root: &Path) -> Vec<Reading> {
    let mut readings = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        let Some(chip) = text(&path, "name") else {
            continue;
        };
        if matches!(chip.as_str(), "nvme" | "drivetemp") {
            continue;
        }
        let device = path
            .join("device")
            .canonicalize()
            .unwrap_or_else(|_| path.clone());
        for file in fs::read_dir(&path).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let Some(channel) = name
                .strip_suffix("_input")
                .or_else(|| name.strip_suffix("_average"))
            else {
                continue;
            };
            let class = channel.trim_end_matches(|c: char| c.is_ascii_digit());
            if channel == class || !matches!(class, "temp" | "fan" | "power") {
                continue;
            }
            if name.ends_with("_average")
                && (class != "power" || path.join(format!("{channel}_input")).exists())
            {
                continue;
            }
            let Some(raw) = number(&path, &name) else {
                continue;
            };
            let stat = |suffix: &str| number(&path, &format!("{channel}_{suffix}"));
            let label = text(&path, &format!("{channel}_label")).unwrap_or_else(|| channel.into());
            let (kind, value, unit, warning, critical) = match class {
                "temp" if (-40000..=150000).contains(&raw) => {
                    let cpu = matches!(
                        chip.as_str(),
                        "coretemp"
                            | "k10temp"
                            | "zenpower"
                            | "cpu_thermal"
                            | "cpu-thermal"
                            | "x86_pkg_temp"
                    ) || label.to_lowercase().contains("cpu");
                    let limit = |s| {
                        stat(s)
                            .filter(|n| (40000..=120000).contains(n))
                            .map(|n| n as f64 / 1000.)
                    };
                    let crit = limit("crit").unwrap_or(if cpu { 95. } else { 85. });
                    let warn = limit("max")
                        .unwrap_or(if cpu { 85. } else { 70. })
                        .min(crit - 5.);
                    (
                        if cpu { "cpu" } else { "board" },
                        raw as f64 / 1000.,
                        "°C",
                        Some(warn),
                        Some(crit),
                    )
                }
                "fan" if (0..=100000).contains(&raw) => ("fan", raw as f64, "RPM", None, None),
                "power" if (0..=100_000_000_000).contains(&raw) => {
                    ("power", raw as f64 / 1e6, "W", None, None)
                }
                _ => continue,
            };
            let level = if stat("crit_alarm") == Some(1) || critical.is_some_and(|c| value >= c) {
                "critical"
            } else if stat("alarm") == Some(1)
                || stat("fault") == Some(1)
                || warning.is_some_and(|w| value >= w)
            {
                "warning"
            } else {
                "ok"
            };
            readings.push(Reading {
                id: format!("{}:{chip}:{channel}", device.display()),
                chip: chip.clone(),
                label,
                kind,
                value,
                unit,
                warning,
                critical,
                level,
            });
        }
    }
    readings.sort_by(|a, b| a.id.cmp(&b.id));
    readings
}
async fn sample() -> Vec<Reading> {
    tokio::task::spawn_blocking(|| scan(Path::new("/sys/class/hwmon")))
        .await
        .unwrap_or_default()
}
pub(crate) async fn read(_admin: Admin) -> Json<Vec<Reading>> {
    Json(sample().await)
}

fn transition(previous: &str, r: &Reading) -> &'static str {
    if r.level == "critical" {
        return "critical";
    }
    if previous == "critical" && r.critical.is_some_and(|c| r.value > c - 4.) {
        return "critical";
    }
    if previous != "ok" && r.warning.is_some_and(|w| r.value > w - 4.) {
        return "warning";
    }
    r.level
}
#[derive(Default, serde::Deserialize, Serialize)]
struct History {
    stamp: i64,
    channels: BTreeMap<String, String>,
}

fn groups(readings: Vec<Reading>) -> BTreeMap<String, Vec<Reading>> {
    let mut groups = BTreeMap::new();
    for r in readings {
        let key = format!("hwmon:{}:{}", r.id.rsplit_once(':').unwrap().0, r.kind);
        groups.entry(key).or_insert_with(Vec::new).push(r);
    }
    groups
}

// Channels on one chip can have different limits, so apply each cooling margin before ranking.
fn apply_margins(readings: &mut [Reading], history: &mut History) -> bool {
    let mut channels = BTreeMap::new();
    for r in readings {
        if let Some(previous) = history.channels.get(&r.id) {
            r.level = transition(previous, r);
        }
        if r.level != "ok" {
            channels.insert(r.id.clone(), r.level.to_owned());
        }
    }
    let changed = channels != history.channels;
    history.channels = channels;
    changed
}
fn rank(r: &Reading) -> u8 {
    match r.level {
        "critical" => 2,
        "warning" => 1,
        _ => 0,
    }
}
async fn check(
    state: &AppState,
    readings: Vec<Reading>,
    pending: &mut BTreeMap<String, String>,
) -> Result<()> {
    let mut next = BTreeMap::new();
    for (key, mut readings) in groups(readings) {
        let lookup = key.clone();
        let saved = state
            .store
            .run(move |db| store::disk_health(db, &lookup))
            .await?;
        let (previous, mut history) = saved
            .as_ref()
            .map(|(level, notes)| {
                let history = serde_json::from_str(notes).unwrap_or_else(|_| History {
                    stamp: notes.parse().unwrap_or_default(),
                    ..History::default()
                });
                (level.as_str(), history)
            })
            .unwrap_or_else(|| ("ok", History::default()));
        let changed = apply_margins(&mut readings, &mut history);
        let Some(r) = readings.iter().max_by(|a, b| {
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.value.total_cmp(&b.value))
        }) else {
            continue;
        };
        let level = r.level;
        if level == previous && !changed {
            continue;
        }
        if level != previous && pending.get(&key).map(String::as_str) != Some(level) {
            next.insert(key, level.into());
            continue;
        }
        let now = state.now();
        if level == "warning"
            && previous == "ok"
            && history.stamp != 0
            && now.saturating_sub(history.stamp) < 600
        {
            continue;
        }
        if level != previous {
            let (severity, status) = match level {
                "critical" => (NotificationLevel::Error, "critical"),
                "warning" => (NotificationLevel::Warning, "needs attention"),
                _ => (NotificationLevel::Success, "back to normal"),
            };
            let event = match r.kind {
                "cpu" | "board" => "temperature",
                "power" => "power",
                _ => "system",
            };
            let (title, body) = if level == "ok" {
                (
                    format!("{} {} sensors {status}", r.chip, r.kind),
                    "Readings are within normal limits again.".to_owned(),
                )
            } else {
                history.stamp = now;
                (
                    format!("{} {} {status}", r.chip, r.label),
                    format!(
                        "{:.1} {}. Check cooling and hardware if the alert persists.",
                        r.value, r.unit
                    ),
                )
            };
            dashboard::condition(state, event, &key, severity, title, body).await?;
        }
        let notes = serde_json::to_string(&history).map_err(crate::error::Error::internal)?;
        state
            .store
            .run(move |db| store::set_disk_health(db, &key, level, &notes))
            .await?;
    }
    *pending = next;
    Ok(())
}
pub(crate) fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut pending = BTreeMap::new();
        loop {
            if let Err(e) = check(&state, sample().await, &mut pending).await {
                tracing::warn!(message=%e.message,"sensor check failed");
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hwmon_uses_units_and_groups_hot_cores() {
        let dir = tempfile::tempdir().unwrap();
        let chip = dir.path().join("hwmon4");
        fs::create_dir(&chip).unwrap();
        for (file, value) in [
            ("name", "coretemp"),
            ("temp1_input", "86000"),
            ("temp2_input", "97000"),
            ("temp3_input", "invalid"),
            ("fan1_input", "0"),
            ("power1_average", "45200000"),
        ] {
            fs::write(chip.join(file), value).unwrap();
        }
        let data = scan(dir.path());
        assert_eq!(data.len(), 4);
        assert!(data.iter().any(|r| r.kind == "fan" && r.level == "ok"));
        assert!(data.iter().any(|r| r.unit == "W" && r.value == 45.2));
        let grouped = groups(data);
        assert_eq!(grouped.len(), 3);
        let mut cpu = grouped
            .values()
            .flatten()
            .find(|r| r.kind == "cpu" && r.level == "critical")
            .unwrap()
            .clone();
        assert_eq!(cpu.level, "critical");
        cpu.value = 93.;
        cpu.level = "warning";
        assert_eq!(transition("critical", &cpu), "critical");
        cpu.value = 83.;
        cpu.level = "ok";
        assert_eq!(transition("warning", &cpu), "warning");
        cpu.value = 81.;
        assert_eq!(transition("warning", &cpu), "ok");
        fs::write(chip.join("fan1_alarm"), "1").unwrap();
        assert!(
            scan(dir.path())
                .iter()
                .any(|r| r.kind == "fan" && r.level == "warning")
        );
    }

    async fn mixed_limits(steps: &[(i32, i32, usize, NotificationLevel)]) {
        let dir = tempfile::tempdir().unwrap();
        let chip = dir.path().join("hwmon0");
        fs::create_dir(&chip).unwrap();
        for (file, value) in [
            ("name", "boardchip"),
            ("temp1_label", "Lower limit"),
            ("temp1_max", "70000"),
            ("temp1_crit", "85000"),
            ("temp2_label", "Higher limit"),
            ("temp2_max", "90000"),
            ("temp2_crit", "100000"),
        ] {
            fs::write(chip.join(file), value).unwrap();
        }
        let state = AppState::for_tests(None).0;
        let mut pending = BTreeMap::new();
        for &(a, b, count, expected) in steps {
            fs::write(chip.join("temp1_input"), (a * 1000).to_string()).unwrap();
            fs::write(chip.join("temp2_input"), (b * 1000).to_string()).unwrap();
            for _ in 0..2 {
                check(&state, scan(dir.path()), &mut pending).await.unwrap();
            }
            let notes = state
                .store
                .run(|db| store::notifications(db, 10))
                .await
                .unwrap();
            assert_eq!(notes.len(), count, "channel readings {a}, {b}");
            if let Some(trigger) = notes.last() {
                assert_eq!(trigger.level, expected);
                let pinned = state
                    .store
                    .run(|db| {
                        let mut stmt = db.prepare(
                            "SELECT 1 FROM notifications WHERE critical AND condition IS NOT NULL",
                        )?;
                        Ok(stmt.exists([])?)
                    })
                    .await
                    .unwrap();
                assert_eq!(pinned, expected == NotificationLevel::Error && count == 1);
                assert!(trigger.title.contains("Lower limit"));
            }
            if count == 2 {
                assert_eq!(notes[0].level, NotificationLevel::Success);
                assert!(!notes[0].title.contains("Higher limit"));
            }
        }
    }

    #[tokio::test]
    async fn mixed_limits_do_not_repeat_a_critical_incident() {
        use NotificationLevel::{Error, Warning};
        mixed_limits(&[
            (85, 80, 1, Error),
            (83, 80, 1, Error),
            (83, 91, 1, Error),
            (85, 91, 1, Error),
            (83, 91, 1, Error),
            (85, 91, 1, Error),
            (81, 86, 1, Warning),
            (66, 86, 2, Warning),
            (65, 80, 2, Warning),
        ])
        .await;
    }

    #[tokio::test]
    async fn hotter_normal_channel_cannot_clear_a_warning() {
        use NotificationLevel::Warning;
        mixed_limits(&[
            (65, 80, 0, Warning),
            (71, 80, 1, Warning),
            (69, 80, 1, Warning),
            (71, 80, 1, Warning),
            (67, 80, 1, Warning),
            (66, 80, 2, Warning),
            (65, 80, 2, Warning),
        ])
        .await;
    }
}
