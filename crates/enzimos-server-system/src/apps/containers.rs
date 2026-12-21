//! Resolve only installed Compose services. Terminal requests refer to an
//! immutable Docker ID and are rechecked after interactive approval.
use super::*;
use std::sync::Mutex;
use std::time::Instant;

fn docker_query(args: &[&str]) -> Result<String, Refusal> {
    bounded_query("5s", "docker", args)
}

fn bounded_query(deadline: &str, program: &str, args: &[&str]) -> Result<String, Refusal> {
    let mut bounded = vec!["--kill-after=1s", deadline, program];
    bounded.extend_from_slice(args);
    run("app-unavailable", "timeout", &bounded)
}

struct Container {
    app: String,
    service: String,
    id: String,
}
fn containers(apps: &Apps, all: bool) -> Result<Vec<Container>, Refusal> {
    let mut projects: BTreeMap<_, _> = apps
        .installed()
        .into_iter()
        .map(|(i, app)| {
            (
                runtime::project(&i.id),
                (i.id, app.services.into_keys().collect::<Vec<_>>()),
            )
        })
        .collect();
    for (id, services) in custom::service_names().map_err(|e| Refusal("state-read-failed", e))? {
        projects.insert(format!("enzimos-custom-{id}"), (id, services));
    }
    if projects.is_empty() {
        return Ok(vec![]);
    }
    let mut args = vec![
        "ps",
        "--no-trunc",
        "--format",
        r#"{{.ID}} {{.Label "com.docker.compose.project"}} {{.Label "com.docker.compose.service"}}"#,
    ];
    if all {
        args.push("--all")
    }
    Ok(docker_query(&args)?
        .lines()
        .filter_map(|line| {
            let [id, project, service]: [&str; 3] = line
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .ok()?;
            let (app, services) = projects.get(project)?;
            (valid_id(id) && services.iter().any(|s| s == service)).then(|| Container {
                app: app.clone(),
                service: service.into(),
                id: id.into(),
            })
        })
        .collect())
}
fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit())
}
pub(crate) fn shell_subject(id: &str) -> std::io::Result<String> {
    if valid_id(id)
        && let Some(c) = containers(&Apps::system(StateFiles::system()), false)
            .map_err(|e| std::io::Error::other(e.1))?
            .into_iter()
            .find(|c| c.id == id)
    {
        return Ok(format!("{}/{}@{id}", c.app, c.service));
    }
    Err(std::io::Error::other("Choose a running app service"))
}
pub(super) fn logs(apps: &Apps, app: &str, lines: &str) -> Result<Value, Refusal> {
    let mut text = String::new();
    for c in containers(apps, true)?.into_iter().filter(|c| c.app == app) {
        let mut cmd = std::process::Command::new("docker");
        let err = |e: std::io::Error| Refusal("app-unavailable", e.to_string());
        use std::os::fd::OwnedFd;
        let (reader, writer) = std::os::unix::net::UnixStream::pair().map_err(err)?;
        let mut child = cmd
            .args(["logs", "--timestamps", "--tail", lines, &c.id])
            .stdout(OwnedFd::from(writer.try_clone().map_err(err)?))
            .stderr(OwnedFd::from(writer))
            .spawn()
            .map_err(err)?;
        drop(cmd);
        let mut bytes = Vec::new();
        let result = reader.take(128 * 1024).read_to_end(&mut bytes);
        let _ = child.kill();
        let _ = child.wait();
        result.map_err(err)?;
        text.push_str(&format!(
            "{}\n{}\n",
            c.service,
            String::from_utf8_lossy(&bytes)
        ));
        if text.len() >= 256 * 1024 {
            break;
        }
    }
    if text.trim().is_empty()
        && let Some(saved) = custom::last_logs(app)
    {
        text = saved;
    }
    Ok(json!({"logs":text}))
}
type Sample = Result<Value, Refusal>;

#[derive(Default)]
struct UsageCache(Mutex<Option<(Instant, Sample)>>);

impl UsageCache {
    fn get(&self, sample: impl FnOnce() -> Sample) -> Sample {
        // Queries share this instance. Serialize refresh and cache failures too
        // so an unresponsive daemon receives at most one probe per interval.
        let mut cached = self
            .0
            .lock()
            .map_err(|_| Refusal("app-unavailable", "Usage cache unavailable".into()))?;
        if let Some((at, value)) = cached.as_ref()
            && at.elapsed() < Duration::from_secs(4)
        {
            return value.clone();
        }
        let value = sample();
        *cached = Some((Instant::now(), value.clone()));
        value
    }
}

pub struct Usage {
    apps: Apps,
    cache: UsageCache,
}

fn memory(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    let n = trimmed.find(|c: char| c.is_ascii_alphabetic())?;
    let scale = match &trimmed[n..] {
        "B" => 1.,
        "kB" => 1_000.,
        "MB" => 1_000_000.,
        "GB" => 1_000_000_000.,
        "TB" => 1_000_000_000_000.,
        "KiB" => 1024.,
        "MiB" => 1048576.,
        "GiB" => 1073741824.,
        "TiB" => 1099511627776.,
        _ => return None,
    };
    Some((trimmed[..n].parse::<f64>().ok()? * scale) as u64)
}

fn byte_pair(value: &str) -> (Option<u64>, Option<u64>) {
    let mut parts = value.split('/');
    let a = parts.next().and_then(memory);
    let b = parts.next().and_then(memory);
    (a, b)
}
impl Query for Usage {
    fn name(&self) -> &'static str {
        "app-usage"
    }
    fn run(&self, _: &Value) -> Result<Value, Refusal> {
        self.cache.get(|| self.sample())
    }
}
impl Usage {
    pub fn new(apps: Apps) -> Self {
        Self {
            apps,
            cache: UsageCache::default(),
        }
    }

    fn sample(&self) -> Sample {
        let live = containers(&self.apps, false)?;
        if live.is_empty() {
            return Ok(json!([]));
        }
        let mut args = vec![
            "stats",
            "--no-stream",
            "--no-trunc",
            "--format",
            "{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.NetIO}}\t{{.BlockIO}}",
        ];
        args.extend(live.iter().map(|c| c.id.as_str()));
        let output = docker_query(&args)?;
        let mut rows = vec![];
        for c in live {
            let line = output
                .lines()
                .find(|l| l.starts_with(&c.id))
                .unwrap_or_default();
            let mut cols = line.split('\t').skip(1);
            let cpu = cols
                .next()
                .and_then(|s| s.trim().trim_end_matches('%').parse::<f64>().ok());
            let (ram, ram_limit) = cols.next().map(byte_pair).unwrap_or((None, None));
            let (net_rx, net_tx) = cols.next().map(byte_pair).unwrap_or((None, None));
            let (blk_read, blk_write) = cols.next().map(byte_pair).unwrap_or((None, None));
            rows.push(json!({
                "app": c.app,
                "service": c.service,
                "container": c.id,
                "cpuPercent": cpu,
                "memoryBytes": ram,
                "memoryLimitBytes": ram_limit,
                "netRxBytes": net_rx,
                "netTxBytes": net_tx,
                "blockReadBytes": blk_read,
                "blockWriteBytes": blk_write,
            }));
        }
        Ok(json!(rows))
    }
}
#[test]
fn usage_units_and_shell_ids() {
    assert_eq!(memory("1.5MiB"), Some(1572864));
    assert_eq!(memory("12.5MB"), Some(12500000));
    assert_eq!(
        byte_pair("512MiB / 4GiB"),
        (Some(536870912), Some(4294967296))
    );
    assert_eq!(memory("--"), None);
    assert!(!valid_id("--privileged"));
    assert!(!valid_id(&"x".repeat(64)));
    assert!(valid_id(&"f".repeat(64)));
}

#[test]
fn stalled_probe_is_terminated() {
    let start = Instant::now();
    assert_eq!(
        bounded_query("0.1s", "sleep", &["30"]).unwrap_err().0,
        "app-unavailable"
    );
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn usage_coalesces_clients_and_retries_after_expiry() {
    let cache = UsageCache::default();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let value = cache
                    .get(|| {
                        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(json!([{"cpuPercent":42}]))
                    })
                    .unwrap();
                assert_eq!(value[0]["cpuPercent"], 42);
            });
        }
    });
    assert_eq!(calls.into_inner(), 1);
    cache.0.lock().unwrap().as_mut().unwrap().0 -= Duration::from_secs(5);
    assert!(
        cache
            .get(|| Err(Refusal("app-unavailable", "timeout".into())))
            .is_err()
    );
    assert!(cache.get(|| panic!("must not retry immediately")).is_err());
}
