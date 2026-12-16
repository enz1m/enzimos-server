//! Running apps with Docker Engine and the compose plugin.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::operation::Refusal;
use crate::storage::{run, try_run};

pub fn project(id: &str) -> String {
    format!("enzimos-app-{id}")
}

/// Starts Docker on first use; the server does not run it otherwise.
pub fn ensure_docker() -> Result<(), Refusal> {
    // Loaded explicitly: on-demand loading is not always there when Docker
    // first mounts its layers.
    for module in ["overlay", "br_netfilter", "veth"] {
        let _ = try_run("modprobe", &[module]);
    }
    run(
        "docker-unavailable",
        "systemctl",
        &["enable", "--now", "docker.service"],
    )
    .map(drop)
}

/// `docker compose` for an app's compose file.
pub fn compose(id: &str, file: &Path, args: &[&str]) -> Result<String, Refusal> {
    let project = project(id);
    let file = file.to_string_lossy();
    let mut all = vec!["compose", "--project-name", &project, "--file", &file];
    all.extend_from_slice(args);
    run("app-runtime-failed", "docker", &all)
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

pub fn status(id: &str, file: &Path, services: &[String]) -> Status {
    match try_run(
        "docker",
        &[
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

/// Waits for every service to run and pass its health check. A restarting
/// container is given until the timeout; an unhealthy one fails at once.
pub fn wait_healthy(
    id: &str,
    file: &Path,
    services: &[String],
    timeout: Duration,
) -> Result<(), Refusal> {
    let start = Instant::now();
    let mut last = Status::Starting;
    while start.elapsed() < timeout {
        let out = compose(id, file, &["ps", "--all", "--format", "json"])?;
        last = summarise(services, &parse_ps(&out));
        match last {
            Status::Running => return Ok(()),
            Status::Unhealthy => break,
            _ => std::thread::sleep(Duration::from_secs(3)),
        }
    }
    Err(Refusal(
        "app-unhealthy",
        format!("{} after {} s", last.name(), start.elapsed().as_secs()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
