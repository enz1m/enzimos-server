//! Running apps with Docker Engine and the compose plugin.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::operation::Refusal;
use crate::provider::ProgressFn;
use crate::storage::{run, try_run};

pub fn project(id: &str) -> String {
    format!("enzimos-app-{id}")
}

/// Starts Docker on first use; the server does not run it otherwise.
pub fn ensure_docker() -> Result<(), Refusal> {
    start_docker("infinity")
}

/// The same for callers that others wait for. Docker goes on starting after
/// the limit.
pub(super) fn start_docker(limit: &str) -> Result<(), Refusal> {
    // Loaded explicitly: on-demand loading is not always there when Docker
    // first mounts its layers.
    for module in ["overlay", "br_netfilter", "veth"] {
        let _ = try_run("modprobe", &[module]);
    }
    run(
        "docker-unavailable",
        "systemctl",
        &["enable", "docker.service"],
    )?;
    // Starting a running Docker again fails when its socket unit has failed.
    let running = || try_run("systemctl", &["is-active", "docker.service"]).is_some();
    if running() {
        return Ok(());
    }
    run(
        "docker-unavailable",
        "timeout",
        &[limit, "systemctl", "start", "docker.service"],
    )?;
    // It is only skipped while its storage isn't mounted.
    running()
        .then_some(())
        .ok_or_else(|| Refusal("docker-unavailable", "Docker's storage isn't open".into()))
}

/// Beside the compose file of an app its owner stopped.
pub const STOPPED: &str = "stopped";

/// `docker compose` for an app's compose file.
pub fn compose(id: &str, file: &Path, args: &[&str]) -> Result<String, Refusal> {
    compose_with_limit(id, file, args, false)
}

/// For a backup or an automatic start: others wait for it, and an app that
/// its owner stopped stays marked.
pub(super) fn backup_compose(id: &str, file: &Path, args: &[&str]) -> Result<String, Refusal> {
    compose_with_limit(id, file, args, true)
}

fn compose_with_limit(
    id: &str,
    file: &Path,
    args: &[&str],
    backup: bool,
) -> Result<String, Refusal> {
    if let Some("up" | "start" | "restart") = args.first().copied()
        && let Some(state) = file.ancestors().nth(3)
    {
        super::backup::refuse(state, &format!("app:{id}"))
            .map_err(|e| Refusal("app-storage", e))?;
        super::resume::open_folders(state, id)?;
    }
    if !backup && matches!(args.first(), Some(&"up" | &"restart")) {
        let _ = std::fs::remove_file(file.with_file_name(STOPPED));
    }
    let project = project(id);
    let file = file.to_string_lossy();
    // Dependent services can stop in sequence, each taking the full grace
    // period. Ordinary starts may also wait for a database migration.
    let limit = match args.first().copied() {
        Some("stop" | "down") => Some(if backup { "330s" } else { "10m" }),
        Some("up" | "start" | "restart") => Some(if backup { "180s" } else { "30m" }),
        Some("ps") => Some("15s"),
        _ => None,
    };
    let (command, mut all) = match limit {
        Some(limit) => ("timeout", vec!["--kill-after=5s", limit, "docker"]),
        None => ("docker", Vec::new()),
    };
    all.extend([
        "compose",
        "--project-name",
        project.as_str(),
        "--file",
        file.as_ref(),
    ]);
    all.extend_from_slice(args);
    run("app-runtime-failed", command, &all)
}

/// Seconds to wait each time an image registry refuses more requests. Short
/// altogether, because other changes wait for this one.
const REGISTRY_PAUSES: [u64; 4] = [10, 20, 40, 60];

static REGISTRY_WAITS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Whether the download of this app waits because its registry asked for it.
pub fn waits_for_registry(id: &str) -> bool {
    REGISTRY_WAITS.lock().is_ok_and(|apps| apps.contains(id))
}

/// Downloads an app's images. What was already downloaded is kept over the
/// pauses.
pub fn pull(id: &str, file: &Path, progress: &ProgressFn) -> Result<(), Refusal> {
    let wait = |waits: bool| {
        if let Ok(mut apps) = REGISTRY_WAITS.lock() {
            if waits {
                apps.insert(id.to_owned());
            } else {
                apps.remove(id);
            }
        }
    };
    for pause in REGISTRY_PAUSES {
        match compose(id, file, &["pull", "--quiet"]) {
            Err(e) if asks_to_wait(&e.1) => {
                tracing::info!(app = id, pause, "the image registry asked to wait");
                progress("app-pull-wait");
                wait(true);
                std::thread::sleep(Duration::from_secs(pause));
                wait(false);
                progress("app-pull");
            }
            done => return done.map(drop),
        }
    }
    compose(id, file, &["pull", "--quiet"]).map(drop)
}

fn asks_to_wait(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("toomanyrequests") || error.contains("too many requests")
}

/// From `docker.service`: clears up after a Docker that was killed.
///
/// Docker stops containers that outlived it and then leaves them stopped.
/// Those that ended before it starts are started again, as after a power cut,
/// unless someone had stopped them.
///
/// It also never unmounts their share folders, which keeps the share busy.
pub fn clean_after_crash() {
    const CONTAINERS: &str = "docker-*.scope";
    let _ = try_run("timeout", &["15", "systemctl", "stop", CONTAINERS]);
    let _ = try_run("systemctl", &["kill", "--signal=KILL", CONTAINERS]);
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    for path in folder_mounts(&mounts) {
        let _ = try_run("umount", &["--recursive", path]);
    }
    crate::storage::mounts::remove_unmounted();
}

fn folder_mounts(mountinfo: &str) -> Vec<&str> {
    mountinfo
        .lines()
        .filter_map(|l| l.split(' ').nth(4))
        .filter(|p| {
            p.split_once("/volumes/enzimos-app-")
                .and_then(|(_, rest)| rest.split_once('/'))
                .is_some_and(|(volume, inside)| volume.contains("_folder-") && inside == "_data")
        })
        .collect()
}

/// Extracts valid hexadecimal Docker object IDs from `docker ps -aq` / `network ls -q`.
pub(crate) fn parse_object_ids(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .collect()
}

/// Tears down all containers and networks for a Compose project by its label, so
/// a failed install or start never leaves orphaned containers or overlay2 layer
/// mounts behind. `docker rm --volumes` removes only unnamed volumes; Compose
/// would also remove the named ones, which stand for people's shares.
pub fn cleanup_project(id: &str, file: &Path) {
    if file.exists() {
        let _ = compose(id, file, &["stop", "--timeout", "5"]);
    }
    let filter = format!("label=com.docker.compose.project={}", project(id));
    if let Some(out) = try_run("docker", &["ps", "-aq", "--no-trunc", "--filter", &filter]) {
        let ids = parse_object_ids(&out);
        if !ids.is_empty() {
            let mut args = vec!["rm", "--force", "--volumes"];
            args.extend(ids.iter().map(String::as_str));
            let _ = try_run("docker", &args);
        }
    }
    if let Some(out) = try_run(
        "docker",
        &["network", "ls", "-q", "--no-trunc", "--filter", &filter],
    ) {
        let ids = parse_object_ids(&out);
        if !ids.is_empty() {
            let mut args = vec!["network", "rm"];
            args.extend(ids.iter().map(String::as_str));
            let _ = try_run("docker", &args);
        }
    }
}

/// One container, from `docker compose ps --format json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub service: String,
    pub state: String,
    pub health: String,
}

/// Compose prints one JSON object per line (newer) or one array (older).
pub fn parse_ps(output: &str) -> Vec<Container> {
    let values: Vec<Value> = match serde_json::from_str::<Value>(output.trim()) {
        Ok(Value::Array(items)) => items,
        Ok(single @ Value::Object(_)) => vec![single],
        _ => output
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect(),
    };
    values
        .iter()
        .map(|v| Container {
            service: v["Service"].as_str().unwrap_or_default().to_owned(),
            state: v["State"].as_str().unwrap_or_default().to_lowercase(),
            health: v["Health"].as_str().unwrap_or_default().to_lowercase(),
        })
        .collect()
}

/// How an app is doing, from its containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    Starting,
    Unhealthy,
    Stopped,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Starting => "starting",
            Status::Unhealthy => "unhealthy",
            Status::Stopped => "stopped",
        }
    }
}

/// Summarises `services` (every service of the app) from its containers.
pub fn summarise(services: &[String], containers: &[Container]) -> Status {
    if containers.iter().all(|c| c.state != "running") {
        return Status::Stopped;
    }
    let mut starting = false;
    for service in services {
        let Some(c) = containers.iter().find(|c| &c.service == service) else {
            starting = true;
            continue;
        };
        match (c.state.as_str(), c.health.as_str()) {
            (_, "unhealthy") | ("exited" | "dead", _) => return Status::Unhealthy,
            ("running", "healthy" | "") => {}
            _ => starting = true,
        }
    }
    if starting {
        Status::Starting
    } else {
        Status::Running
    }
}

/// A single Docker listing for the dashboard. Actions and access checks
/// continue to inspect the specific Compose project.
pub(super) struct Inventory(BTreeMap<String, Vec<Container>>);

impl Inventory {
    pub(super) fn load() -> Option<Self> {
        let out = try_run(
            "timeout",
            &[
                "--kill-after=1s",
                "5s",
                "docker",
                "ps",
                "--all",
                "--filter",
                "label=com.docker.compose.config-hash",
                "--format",
                r#"[{{json (.Label "com.docker.compose.project")}},{{json (.Label "com.docker.compose.service")}},{{json .State}},{{json .HealthStatus}}]"#,
            ],
        )?;
        Self::parse(&out)
    }

    fn parse(output: &str) -> Option<Self> {
        let mut rows = BTreeMap::<String, Vec<Container>>::new();
        for line in output.lines() {
            let [project, service, state, health]: [String; 4] = serde_json::from_str(line).ok()?;
            if project.starts_with("enzimos-app-") {
                rows.entry(project).or_default().push(Container {
                    service,
                    state,
                    // Docker ps prints "none" where Compose leaves Health empty.
                    health: if health == "none" {
                        String::new()
                    } else {
                        health
                    },
                });
            }
        }
        Some(Self(rows))
    }

    pub(super) fn status(&self, id: &str, services: &[String]) -> Option<Status> {
        let rows = self.0.get(&project(id))?;
        // Let Compose resolve replicas, orphans and one-off containers.
        if rows.len() != services.len()
            || !services
                .iter()
                .all(|s| rows.iter().any(|r| r.service == *s))
        {
            return None;
        }
        Some(summarise(services, rows))
    }
}

/// Whether Docker answers at all.
pub(super) fn answers() -> bool {
    let ask = ["--kill-after=1s", "20s", "docker", "ps", "--quiet"];
    try_run("timeout", &ask).is_some()
}

pub fn status(id: &str, file: &Path, services: &[String]) -> Status {
    match try_run(
        "timeout",
        &[
            "--kill-after=5s",
            "15s",
            "docker",
            "compose",
            "--project-name",
            &project(id),
            "--file",
            &file.to_string_lossy(),
            "ps",
            "--all",
            "--format",
            "json",
        ],
    ) {
        Some(out) => summarise(services, &parse_ps(&out)),
        None => Status::Stopped,
    }
}

/// When each container of an app was last started.
fn started_at(id: &str) -> Option<String> {
    let filter = format!("label=com.docker.compose.project={}", project(id));
    let list = ["ps", "-aq", "--no-trunc", "--filter", &filter];
    let ids = parse_object_ids(&try_run("docker", &list)?);
    let mut args = vec!["inspect", "--format", "{{.Id}} {{.State.StartedAt}}"];
    args.extend(ids.iter().map(String::as_str));
    try_run("docker", &args)
}

/// Waits for every service to run and pass its health check, until the
/// app's timeout.
pub fn wait_healthy(
    id: &str,
    file: &Path,
    services: &[String],
    timeout: Duration,
) -> Result<(), Refusal> {
    let start = Instant::now();
    let mut last = Status::Starting;
    let mut before = None;
    while start.elapsed() < timeout {
        let out = compose(id, file, &["ps", "--all", "--format", "json"])?;
        let seen = parse_ps(&out);
        last = summarise(services, &seen);
        // An app that is slow to start can be marked unhealthy by its image's
        // own check before it is ready; only the app's timeout decides.
        if last == Status::Running {
            // One that crashes at once also runs for a moment after each
            // start, and Docker doesn't name its check yet.
            let since = started_at(id);
            if seen.iter().all(|c| c.health == "healthy") || since.is_some() && since == before {
                return Ok(());
            }
            before = since;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    // The last lines of its logs say why, and the containers may be gone
    // once an install is undone.
    let logs = compose(id, file, &["logs", "--no-color", "--tail", "12"]).unwrap_or_default();
    let tail: String = logs
        .chars()
        .rev()
        .take(1500)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Err(Refusal(
        "app-unhealthy",
        format!(
            "{} after {} s. Last log lines:\n{}",
            last.name(),
            start.elapsed().as_secs(),
            tail.trim()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folder_volumes_are_released() {
        let info = "\
1 0 0:1 / /srv/pools/tank/media rw shared:1 - zfs tank/media rw
2 0 0:1 / /srv/pools/tank/docker/volumes/enzimos-app-a_folder-12/_data rw - zfs tank/media rw
3 0 0:2 / /srv/pools/tank/docker/volumes/enzimos-app-a_folder-12/_data/sub rw - zfs tank/media/sub rw
4 0 0:1 / /srv/pools/tank/docker/volumes/other/_data rw - zfs tank/media rw";
        assert_eq!(
            folder_mounts(info),
            ["/srv/pools/tank/docker/volumes/enzimos-app-a_folder-12/_data"]
        );
    }

    #[test]
    fn dashboard_groups_projects_and_defers_ambiguous_results() {
        let rows = Inventory::parse(
            r#"["enzimos-app-a","web","running","healthy"]
["enzimos-app-b","web","running","unhealthy"]
["enzimos-app-a","db","running","starting"]
["enzimos-custom-a","db","exited",""]
["enzimos-app-d","web","running","none"]
["enzimos-app-c","web","exited",""]
["enzimos-app-c","web","running",""]"#,
        )
        .unwrap();
        let web = vec!["web".into()];
        assert_eq!(
            rows.status("a", &["web".into(), "db".into()]),
            Some(Status::Starting)
        );
        assert_eq!(rows.status("b", &web), Some(Status::Unhealthy));
        assert_eq!(rows.status("a", &web), None);
        assert_eq!(rows.status("c", &web), None);
        assert_eq!(rows.status("d", &web), Some(Status::Running));
        assert_eq!(rows.status("missing", &web), None);
        assert!(Inventory::parse("unexpected").is_none());
    }

    #[test]
    fn parse_object_ids_accepts_only_hex_ids() {
        let out = "  58f83153abcdef0123456789  \n\nnot-a-hex-id\n--flag\n0123456789abcdef\n";
        assert_eq!(
            parse_object_ids(out),
            vec![
                "58f83153abcdef0123456789".to_owned(),
                "0123456789abcdef".to_owned(),
            ]
        );
        assert!(parse_object_ids("").is_empty());
    }

    #[test]
    fn ps_output_and_status() {
        let lines = r#"{"Service":"server","State":"running","Health":"healthy"}
{"Service":"db","State":"running","Health":""}"#;
        let containers = parse_ps(lines);
        let services = vec!["server".to_owned(), "db".to_owned()];
        assert_eq!(summarise(&services, &containers), Status::Running);
        let array = r#"[{"Service":"server","State":"running","Health":"starting"}]"#;
        assert_eq!(summarise(&services, &parse_ps(array)), Status::Starting);
        let unhealthy = r#"{"Service":"server","State":"running","Health":"unhealthy"}
{"Service":"db","State":"running","Health":""}"#;
        assert_eq!(
            summarise(&services, &parse_ps(unhealthy)),
            Status::Unhealthy
        );
        let exited = r#"{"Service":"server","State":"exited","Health":""}
{"Service":"db","State":"running","Health":""}"#;
        assert_eq!(summarise(&services, &parse_ps(exited)), Status::Unhealthy);
        assert_eq!(summarise(&services, &[]), Status::Stopped);
        let restarting = r#"{"Service":"server","State":"restarting","Health":""}
{"Service":"db","State":"running","Health":""}"#;
        assert_eq!(
            summarise(&services, &parse_ps(restarting)),
            Status::Starting
        );
    }
}
