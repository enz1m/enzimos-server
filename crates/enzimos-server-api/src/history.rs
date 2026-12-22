//! Minute means feed two bounded rollups. A resource can be a host, app or VM.
use crate::{
    AppState,
    auth::{Admin, Client, audit},
    error::{Error, Result},
    system::{Call, CloudRequest},
};
use axum::{
    Json,
    extract::{Query, State},
};
use enzimos_server_protocol::{Disk, SystemStats};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, time::Instant};

type Values = BTreeMap<String, f64>;
const DAY: i64 = 86400;
fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS metric_history(resource TEXT,step INTEGER,at INTEGER,metric TEXT,total REAL,n INTEGER,PRIMARY KEY(resource,step,at,metric)) WITHOUT ROWID;
 CREATE INDEX IF NOT EXISTS metric_age ON metric_history(step,at);")?;
    Ok(())
}
pub(crate) fn record(db: &mut Connection, resource: &str, at: i64, values: Values) -> Result<()> {
    schema(db)?;
    let tx = db.transaction()?;
    for (step, span) in [(300, DAY), (3600, 30 * DAY)] {
        let bucket = at / step * step;
        tx.execute(
            "DELETE FROM metric_history WHERE step=? AND at<?",
            params![step, bucket - span],
        )?;
        let mut put=tx.prepare_cached("INSERT INTO metric_history VALUES(?,?,?,?,?,1) ON CONFLICT(resource,step,at,metric) DO UPDATE SET total=total+excluded.total,n=n+1")?;
        for (key, value) in &values {
            if value.is_finite() {
                put.execute(params![resource, step, bucket, key, value])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}
fn invalid() -> Error {
    Error::bad_request("request-invalid", "Check the requested settings.")
}
pub(crate) fn read(db: &Connection, resource: &str, now: i64, window: &str) -> Result<Value> {
    let (step, span) = match window {
        "1h" => (300, 3600),
        "24h" => (300, DAY),
        "7d" => (3600, 7 * DAY),
        "30d" => (3600, 30 * DAY),
        _ => return Err(invalid()),
    };
    schema(db)?;
    let width = (span / 120).max(step);
    let mut stmt=db.prepare("SELECT at/?1*?1 AS bucket,metric,sum(total)/sum(n) FROM metric_history WHERE resource=?2 AND step=?3 AND at>=?4 AND at<=?5 GROUP BY bucket,metric ORDER BY bucket")?;
    let mut rows = stmt.query(params![
        width,
        resource,
        step,
        now / width * width - span + width,
        now
    ])?;
    let mut samples = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let at: i64 = row.get(0)?;
        let key: String = row.get(1)?;
        let value: f64 = row.get(2)?;
        samples.entry(at).or_insert_with(|| json!({"at":at}))[key] = json!(value);
    }
    let list: Vec<_> = samples.into_values().collect();
    Ok(json!({"window":window,"samples":list,"latest":list.last()}))
}
#[derive(serde::Deserialize)]
pub struct Window {
    window: String,
    #[serde(default)]
    resource: Option<String>,
}

fn validate_resource(resource: Option<&str>) -> Result<String> {
    match resource {
        None | Some("system") => Ok("system".into()),
        Some(r) => {
            let ok = r.strip_prefix("app:").is_some_and(|id| {
                !id.is_empty()
                    && id.len() <= 32
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
            if ok { Ok(r.into()) } else { Err(invalid()) }
        }
    }
}

pub async fn query(
    State(state): State<AppState>,
    _: Admin,
    Query(q): Query<Window>,
) -> Result<Json<Value>> {
    let resource = validate_resource(q.resource.as_deref())?;
    let now = state.now();
    state
        .store
        .run(move |db| read(db, &resource, now, &q.window))
        .await
        .map(Json)
}
pub async fn hardware(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    local: Option<axum::Extension<crate::serve::LocalAddress>>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    if body.len() > 2048 {
        return Err(invalid());
    }
    let mut v: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let event = match v["action"].as_str() {
        Some("status") => None,
        Some("governor") => Some("cpu-governor"),
        Some("send") => Some("wake-send"),
        Some("wol") => Some("wake-configure"),
        Some("wifi") => Some("wifi-connect"),
        Some("wifi-radio") => Some("wifi-radio"),
        Some("wifi-disconnect") => Some("wifi-disconnect"),
        Some("wifi-scan") => None,
        _ => return Err(invalid()),
    };
    if matches!(event, Some("wifi-radio" | "wifi-disconnect")) {
        v["management"] = json!({"local":local.map(|axum::Extension(addr)|addr.0),"peer":client});
    }
    let result = state.system.call(Call::Hardware(CloudRequest(v))).await;
    if let Some(event) = event {
        audit(
            &state,
            Some(admin.account.name),
            event,
            client,
            if result.is_ok() { "ok" } else { "failed" },
        )
        .await;
    }
    result.map(Json)
}
async fn save_apps(state: &AppState) {
    let Ok(Value::Array(rows)) = state
        .system
        .call(Call::Query {
            name: "app-usage".into(),
            params: json!({}),
        })
        .await
    else {
        return;
    };
    let mut by_app: BTreeMap<String, Values> = BTreeMap::new();
    for row in rows {
        let Some(app) = row["app"].as_str() else {
            continue;
        };
        let entry = by_app.entry(format!("app:{app}")).or_default();
        for (field, metric) in [
            ("cpuPercent", "CPU %"),
            ("memoryBytes", "RAM B"),
            ("memoryLimitBytes", "RAM capacity B"),
            ("netRxBytes", "Net RX B"),
            ("netTxBytes", "Net TX B"),
            ("blockReadBytes", "Disk Read B"),
            ("blockWriteBytes", "Disk Write B"),
        ] {
            if let Some(v) = row[field].as_f64() {
                *entry.entry(metric.into()).or_default() += v;
            }
        }
    }
    if by_app.is_empty() {
        return;
    }
    cap_app_ram_limits(&mut by_app, host_memory_bytes());
    let now = state.now();
    if let Err(e) = state
        .store
        .run(move |db| {
            for (resource, values) in by_app {
                record(db, &resource, now, values)?;
            }
            Ok(())
        })
        .await
    {
        tracing::warn!("app history sample: {e:?}");
    }
}

async fn save(state: &AppState, v: Values) {
    let now = state.now();
    if let Err(e) = state
        .store
        .run(move |db| record(db, "system", now, v))
        .await
    {
        tracing::warn!("history sample: {e:?}");
    }
}
pub async fn temperatures(state: &AppState, disks: &[Disk]) {
    save(
        state,
        disks
            .iter()
            .filter_map(|d| {
                d.temperature_celsius
                    .map(|t| (format!("{} °C", d.name), t as f64))
            })
            .collect(),
    )
    .await;
}
#[derive(Default)]
pub struct Collector {
    count: u32,
    values: Values,
    previous: Option<(Instant, Values)>,
}
fn devices() -> (Values, Values) {
    let mut io = Values::new();
    let mut gpu = Values::new();
    for d in fs::read_dir("/sys/block").into_iter().flatten().flatten() {
        if !d.path().join("device").exists() {
            continue;
        }
        let Ok(stat) = fs::read_to_string(d.path().join("stat")) else {
            continue;
        };
        for (i, key) in [(2, "read"), (6, "write")] {
            if let Some(v) = stat
                .split_whitespace()
                .nth(i)
                .and_then(|v| v.parse::<u64>().ok())
            {
                io.insert(
                    format!("{} {key} B/s", d.file_name().to_string_lossy()),
                    v as f64 * 512.,
                );
            }
        }
    }
    for d in fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = d.file_name().to_string_lossy().into_owned();
        if !name
            .strip_prefix("card")
            .is_some_and(|s| s.parse::<u32>().is_ok())
        {
            continue;
        }
        for (file, key) in [
            ("gpu_busy_percent", "GPU %"),
            ("mem_info_vram_used", "VRAM B"),
            ("mem_info_vram_total", "VRAM capacity B"),
        ] {
            if let Some(v) = fs::read_to_string(d.path().join("device").join(file))
                .ok()
                .and_then(|v| v.trim().parse::<f64>().ok())
            {
                gpu.insert(format!("{name} {key}"), v);
            }
        }
    }
    (io, gpu)
}
fn has_intel_gpu() -> bool {
    fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .any(|d| {
            let name = d.file_name().to_string_lossy().into_owned();
            name.strip_prefix("card")
                .is_some_and(|s| s.parse::<u32>().is_ok())
                && fs::read_to_string(d.path().join("device/vendor"))
                    .ok()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("0x8086"))
        })
}

impl Collector {
    pub async fn sample(&mut self, state: &AppState, s: &SystemStats) {
        self.count += 1;
        for (key, v) in [
            ("CPU %", s.cpu_percent),
            (
                "RAM B",
                s.memory_total_bytes
                    .saturating_sub(s.memory_available_bytes) as f64,
            ),
            (
                "Receive B/s",
                s.network.iter().map(|n| n.receive_bytes_per_second).sum(),
            ),
            (
                "Transmit B/s",
                s.network.iter().map(|n| n.transmit_bytes_per_second).sum(),
            ),
        ] {
            *self.values.entry(key.into()).or_default() += v;
        }
        if self.count < 30 && self.previous.is_some() {
            return;
        }
        let Ok((io, mut values)) = tokio::task::spawn_blocking(devices).await else {
            return;
        };
        if let Some((then, old)) = self.previous.replace((Instant::now(), io.clone())) {
            for (k, v) in io {
                if let Some(&base) = old.get(&k)
                    && v >= base
                {
                    values.insert(k, (v - base) / then.elapsed().as_secs_f64());
                }
            }
            for (k, v) in std::mem::take(&mut self.values) {
                values.insert(k, v / f64::from(self.count));
            }
            let state = state.clone();
            // A slow driver must never stall live dashboard events.
            tokio::spawn(async move {
                if (std::path::Path::new("/proc/driver/nvidia/gpus").is_dir() || has_intel_gpu())
                    && let Ok(Value::Object(gpu)) = state
                        .system
                        .call(Call::Hardware(CloudRequest(json!({"action":"gpu"}))))
                        .await
                {
                    for (key, value) in gpu {
                        if let Some(v) = value.as_f64() {
                            values.insert(key, v);
                        }
                    }
                }
                save(&state, values).await;
                save_apps(&state).await;
            });
        }
        self.count = 0;
        self.values.clear();
    }
}
fn host_memory_bytes() -> Option<f64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let kb = text
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    Some((kb as f64) * 1024.0)
}

fn cap_app_ram_limits(by_app: &mut BTreeMap<String, Values>, host_ram: Option<f64>) {
    let Some(host_ram) = host_ram else {
        return;
    };
    for values in by_app.values_mut() {
        if let Some(limit) = values.get_mut("RAM capacity B")
            && *limit > host_ram
        {
            *limit = host_ram;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_persists_with_bounded_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        {
            let mut db = Connection::open(&path).unwrap();
            for i in 0..=30 * 24 {
                record(
                    &mut db,
                    "system",
                    i * 3600,
                    Values::from([("RAM B".into(), i as f64)]),
                )
                .unwrap();
            }
        }
        let db = Connection::open(path).unwrap();
        for window in ["24h", "7d", "30d"] {
            let v = read(&db, "system", 30 * DAY, window).unwrap();
            let samples = v["samples"].as_array().unwrap();
            assert!((24..=120).contains(&samples.len()));
            assert_eq!(v["latest"]["RAM B"], 720.);
        }
    }
    #[test]
    fn history_rollups() {
        let mut db = Connection::open_in_memory().unwrap();
        for (t, r, v) in [
            (0, "system", 999.),
            (31 * DAY, "system", 10.),
            (31 * DAY + 60, "system", 20.),
            (31 * DAY + 60, "app", 55.),
        ] {
            record(&mut db, r, t, Values::from([("cpu".into(), v)])).unwrap();
        }
        for w in ["24h", "7d", "30d"] {
            let v = read(&db, "system", 31 * DAY + 120, w).unwrap();
            assert_eq!(v["latest"]["cpu"], 15.);
            assert_eq!(v["samples"].as_array().unwrap().len(), 1);
        }
        assert_eq!(
            db.query_row("SELECT count(*) FROM metric_history", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            4
        );
        assert!(read(&db, "system", 0, "1y").is_err());
    }

    #[test]
    fn app_history_resource_validation_and_query() {
        assert_eq!(validate_resource(None).unwrap(), "system");
        assert_eq!(validate_resource(Some("system")).unwrap(), "system");
        assert_eq!(
            validate_resource(Some("app:jellyfin")).unwrap(),
            "app:jellyfin"
        );
        assert!(validate_resource(Some("app:")).is_err());
        assert!(validate_resource(Some("app:Bad_Id")).is_err());
        assert!(validate_resource(Some("other:jellyfin")).is_err());

        let mut db = Connection::open_in_memory().unwrap();
        let base = 2 * DAY;
        for step in 0..6 {
            record(
                &mut db,
                "app:jellyfin",
                base + step * 300,
                Values::from([
                    ("CPU %".into(), 10.0 + step as f64),
                    ("RAM B".into(), 1_000_000_000.0),
                ]),
            )
            .unwrap();
        }
        let v = read(&db, "app:jellyfin", base + 6 * 300, "24h").unwrap();
        let samples = v["samples"].as_array().unwrap();
        assert!(!samples.is_empty());
        assert_eq!(v["latest"]["RAM B"], 1_000_000_000.0);
    }
}

#[cfg(test)]
mod app_ram_limit_tests {
    use super::*;

    #[test]
    fn app_ram_capacity_is_capped_at_host_memory() {
        let host = 8.0 * 1024.0 * 1024.0 * 1024.0;
        let mut by_app = BTreeMap::new();
        by_app.insert(
            "app:immich".into(),
            BTreeMap::from([("RAM capacity B".into(), 27.0 * 1024.0 * 1024.0 * 1024.0)]),
        );
        by_app.insert(
            "app:small".into(),
            BTreeMap::from([("RAM capacity B".into(), 2.0 * 1024.0 * 1024.0 * 1024.0)]),
        );
        cap_app_ram_limits(&mut by_app, Some(host));
        assert_eq!(by_app["app:immich"]["RAM capacity B"], host);
        assert_eq!(
            by_app["app:small"]["RAM capacity B"],
            2.0 * 1024.0 * 1024.0 * 1024.0
        );
    }
}
