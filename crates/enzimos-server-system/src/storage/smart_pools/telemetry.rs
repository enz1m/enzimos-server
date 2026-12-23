use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Rebuild {
    pub rebuilding: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuild_progress: Option<String>,
    rebuild_bytes_per_second: Option<u64>,
    rebuild_eta_seconds: Option<u64>,
    rebuild_history: Vec<Sample>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    timestamp: u64,
    bytes_per_second: u64,
}

struct Series {
    action: String,
    progress: Option<(u64, u64)>,
    samples: VecDeque<Sample>,
}

type History = BTreeMap<String, Series>;
static HISTORY: Mutex<History> = Mutex::new(BTreeMap::new());

pub(super) fn md_dir(device: &str) -> Option<std::path::PathBuf> {
    let path = std::fs::canonicalize(device).ok()?;
    Some(Path::new("/sys/block").join(path.file_name()?).join("md"))
}

/// How many disks an md device runs without, the one being filled included.
pub(super) fn disks_missing(dir: Option<&Path>) -> Option<usize> {
    let count = std::fs::read_to_string(dir?.join("degraded")).ok()?;
    count.trim().parse().ok()
}

/// Whether md fills a new disk.
pub(super) fn filling(dir: Option<&Path>) -> bool {
    dir.and_then(|d| std::fs::read_to_string(d.join("sync_action")).ok())
        .is_some_and(|action| action.trim() == "recover")
}

/// Seconds until md has compared the disks in a running check.
pub(super) fn check_eta(dir: Option<&Path>) -> Option<u64> {
    let read = |key| std::fs::read_to_string(dir?.join(key)).ok();
    if read("sync_action")?.trim() != "check" {
        return None;
    }
    let completed = read("sync_completed")?;
    let (done, total) = completed.split_once('/')?;
    let done = done.trim().parse::<u64>().ok()?;
    let total = total.trim().parse::<u64>().ok()?;
    let speed = read("sync_speed")?.trim().parse::<u64>().ok()?;
    total
        .checked_sub(done)?
        .checked_mul(512)?
        .checked_div(speed.checked_mul(1024)?)
}

pub(super) fn sample(dir: Option<&Path>, uuid: &str) -> Rebuild {
    let read = |key| {
        std::fs::read_to_string(dir?.join(key))
            .ok()
            .map(|s| s.trim().to_owned())
    };
    let action = read("sync_action").unwrap_or_default();
    let mut result = Rebuild::default();
    if matches!(action.as_str(), "recover" | "resync") {
        result.rebuilding = true;
        result.rebuild_progress = read("sync_completed");
        result.rebuild_bytes_per_second =
            read("sync_speed").and_then(|s| s.parse::<u64>().ok()?.checked_mul(1024));
    }
    if let Ok(mut history) = HISTORY.lock() {
        result.record(&mut history, uuid, action, crate::storage::now() as u64);
    }
    result
}

impl Rebuild {
    /// Percent done and the seconds left.
    pub(super) fn progress(&self) -> (Option<u64>, Option<u64>) {
        let percent = self.rebuild_progress.as_deref().and_then(|s| {
            let (done, total) = s.split_once('/')?;
            let total = total.trim().parse::<u64>().ok().filter(|n| *n > 0)?;
            Some(done.trim().parse::<u64>().ok()? * 100 / total)
        });
        (percent, self.rebuild_eta_seconds)
    }
    fn record(&mut self, history: &mut History, uuid: &str, action: String, now: u64) {
        if !self.rebuilding {
            history.remove(uuid);
            return;
        }
        let progress = self.rebuild_progress.as_deref().and_then(|s| {
            let (done, total) = s.split_once('/')?;
            let done = done.trim().parse::<u64>().ok()?;
            let total = total.trim().parse::<u64>().ok()?;
            (done <= total && total > 0).then_some((done, total))
        });
        // md reports progress in 512-byte sectors, including on 4K devices.
        if let (Some((done, total)), Some(speed)) =
            (progress, self.rebuild_bytes_per_second.filter(|s| *s > 0))
        {
            self.rebuild_eta_seconds = (total - done).checked_mul(512).map(|n| n.div_ceil(speed));
        }
        history.retain(|_, s| {
            s.samples
                .retain(|p| p.timestamp <= now && now - p.timestamp < 300);
            !s.samples.is_empty()
        });
        if history.len() >= 128 && !history.contains_key(uuid) {
            history.pop_first();
        }
        let series = history.entry(uuid.to_owned()).or_insert_with(|| Series {
            action: action.clone(),
            progress: None,
            samples: VecDeque::new(),
        });
        if series.action != action
            || matches!((series.progress, progress), (Some((old, n)), Some((new, m))) if new < old || n != m)
        {
            series.samples.clear();
        }
        series.action = action;
        series.progress = progress.or(series.progress);
        if let Some(bytes_per_second) = self.rebuild_bytes_per_second {
            if series.samples.back().is_some_and(|s| s.timestamp == now) {
                series.samples.pop_back();
            }
            series.samples.push_back(Sample {
                timestamp: now,
                bytes_per_second,
            });
            if series.samples.len() > 30 {
                series.samples.pop_front();
            }
        }
        self.rebuild_history = series.samples.iter().cloned().collect();
    }
}

pub(super) fn fs_space(mounted: bool, path: &str) -> Option<(u64, u64)> {
    if !mounted {
        return None;
    }
    let stat = nix::sys::statvfs::statvfs(path).ok()?;
    let unit = stat.fragment_size();
    let total = stat.blocks().checked_mul(unit)?;
    let free = stat.blocks_available().checked_mul(unit)?;
    Some((total, super::keep::usable(path, free)))
}

pub(super) fn add_usage(total: Option<u64>, mounted: bool, path: &str) -> Option<u64> {
    let total = total?;
    if !mounted {
        return None;
    }
    let stat = nix::sys::statvfs::statvfs(path).ok()?;
    let used = stat
        .blocks()
        .checked_sub(stat.blocks_free())?
        .checked_mul(stat.fragment_size())?;
    total.checked_add(used)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_homes_invalidate_the_whole_total() {
        let first = add_usage(Some(0), true, ".").unwrap();
        assert!(first > 0);
        let missing = add_usage(Some(first), false, ".");
        assert_eq!(missing, None);
        assert_eq!(add_usage(missing, true, "."), None);
        assert_eq!(add_usage(Some(u64::MAX), true, "."), None);
    }

    #[test]
    fn md_reports_kib_per_second_and_sectors() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("sync_action"), "resync\n").unwrap();
        std::fs::write(dir.join("sync_speed"), "2\n").unwrap();
        std::fs::write(dir.join("sync_completed"), " 10 / 21\n").unwrap();
        let status = serde_json::json!(sample(Some(dir), "test-md"));
        assert_eq!(status["rebuildBytesPerSecond"], 2048);
        assert_eq!(status["rebuildEtaSeconds"], 3);
        assert_eq!(status["rebuildHistory"][0]["bytesPerSecond"], 2048);
        std::fs::write(dir.join("sync_completed"), "none").unwrap();
        assert_eq!(sample(Some(dir), "test-md").rebuild_eta_seconds, None);
        std::fs::write(dir.join("sync_action"), "idle").unwrap();
        assert_eq!(sample(Some(dir), "test-md"), Rebuild::default());
        std::fs::write(dir.join("sync_action"), "check\n").unwrap();
        std::fs::write(dir.join("sync_completed"), "2048 / 14336\n").unwrap();
        assert_eq!(check_eta(Some(dir)), Some(3072));
    }

    #[test]
    fn rebuild_samples_follow_one_run() {
        let mut history = History::new();
        let mut sample = |now, done, speed| {
            let mut r = Rebuild {
                rebuilding: true,
                rebuild_progress: Some(format!("{done} / 100")),
                rebuild_bytes_per_second: speed,
                ..Default::default()
            };
            r.record(&mut history, "a", "recover".into(), now);
            r
        };
        for t in 0..40 {
            sample(t, t, Some(1024));
        }
        let r = sample(39, 39, Some(1024));
        assert_eq!(r.rebuild_eta_seconds, Some(31));
        assert_eq!(r.rebuild_history.len(), 30);
        assert_eq!(r.rebuild_history[0].timestamp, 10);
        let restarted = sample(40, 0, Some(0));
        assert_eq!(restarted.rebuild_eta_seconds, None);
        assert_eq!(restarted.rebuild_history.len(), 1);
        assert!(sample(350, 1, None).rebuild_history.is_empty());
    }
}
