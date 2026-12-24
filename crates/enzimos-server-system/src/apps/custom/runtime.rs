//! Docker owns no restart policy. The supervisor admits each immutable
//! container under the authority lock, including after daemon restarts.
use super::status::refusal;
use super::{
    Guard, Record, Result, State, StateFiles, custom, digest, lan, lock, registry, storage,
    validate,
};
use crate::apps::Apps;

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

fn docker(seconds: &str) -> Command {
    let mut command = Command::new("/usr/bin/timeout");
    command
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("HOME", "/nonexistent")
        .args([
            "--foreground",
            "-k",
            "3",
            seconds,
            "/usr/bin/docker",
            "--host=unix:///run/docker.sock",
            "--config=/run/enzimos-server-system/custom-client",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}
pub(super) fn engine(args: &[&str]) -> Result<String> {
    let out = docker("45")
        .args(args)
        .output()
        .map_err(|_| "Docker unavailable")?;
    if !out.status.success() {
        return Err("Docker could not complete the requested operation".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().into())
}
pub(super) fn inspect(id: &str) -> Result<Value> {
    let v: Vec<Value> = serde_json::from_str(&engine(&["container", "inspect", id])?)
        .map_err(|_| "Container unavailable")?;
    v.into_iter().next().ok_or("Missing container".into())
}
fn project(r: &Record) -> String {
    format!("enzimos-custom-{}", r.plan.id)
}
fn owned(r: &Record) -> Result<Vec<String>> {
    let filter = format!("label=com.docker.compose.project={}", project(r));
    Ok(engine(&["ps", "-aq", "--no-trunc", "--filter", &filter])?
        .lines()
        .map(str::to_string)
        .collect())
}
pub(super) fn pause(r: &Record) -> Result<()> {
    let ids = owned(r)?;
    if ids.len() != r.containers.len() || !r.containers.values().all(|(id, _)| ids.contains(id)) {
        return Err("Stack containers changed".into());
    }
    for name in r.plan.stack.order()?.into_iter().rev() {
        let (id, _) = r.containers.get(&name).ok_or("Stack is not ready")?;
        engine(&["stop", id])?;
    }
    Ok(())
}

pub(super) fn format_exit_error(name: &str, state: &Value) -> String {
    if state["Running"] != true {
        if let Some(code) = state["ExitCode"].as_i64() {
            return format!("{name}: service exited (code {code})");
        }
        return format!("{name}: service exited");
    }
    format!("{name}: service failed health check")
}

pub(super) fn check_running(r: &Record) -> Result<()> {
    // An entry point can exit just after Docker acknowledges start.
    std::thread::sleep(Duration::from_secs(1));
    for (name, (id, _)) in &r.containers {
        let state = &inspect(id)?["State"];
        if state["Running"] != true
            || (r.plan.images[name].health && state["Health"]["Status"] != "healthy")
        {
            return Err(format_exit_error(name, state));
        }
    }
    Ok(())
}

fn keep_end(s: &str, max_bytes: usize) -> &str {
    let mut start = s.len().saturating_sub(max_bytes);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// The end of a saved log, short enough for the app's card.
pub(super) fn last_lines(log: &str) -> String {
    let lines: Vec<_> = log.trim_end().lines().collect();
    keep_end(&lines[lines.len().saturating_sub(12)..].join("\n"), 2048).into()
}

/// Captures stdout/stderr and exit code from containers before `stop()` removes them.
/// Services that ended come last, so the end of the text tells why.
pub(super) fn capture_logs(r: &Record) -> String {
    let mut sections = Vec::new();
    for (name, (id, _)) in &r.containers {
        let mut out = String::new();
        let state = inspect(id).map(|v| v["State"].clone()).unwrap_or_default();
        let exit_code = state["ExitCode"]
            .as_i64()
            .filter(|_| state["Running"] != true);
        let output = std::process::Command::new("timeout")
            .args([
                "--kill-after=1s",
                "5s",
                "docker",
                "logs",
                "--tail",
                "200",
                id,
            ])
            .output()
            .ok();
        let mut body = String::new();
        if let Some(o) = output {
            body.push_str(&String::from_utf8_lossy(&o.stdout));
            if !o.stderr.is_empty() {
                if !body.is_empty() && !body.ends_with('\n') {
                    body.push('\n');
                }
                body.push_str(&String::from_utf8_lossy(&o.stderr));
            }
        }
        if let Some(code) = exit_code {
            out.push_str(&format!("{name} (exit code {code})\n"));
        } else {
            out.push_str(&format!("{name}\n"));
        }
        if !body.trim().is_empty() {
            out.push_str(body.trim_end());
            out.push('\n');
        }
        sections.push((exit_code.is_some_and(|c| c != 0), out));
    }
    sections.sort_by_key(|(failed, _)| *failed);
    let all: String = sections.into_iter().map(|(_, text)| text).collect();
    keep_end(&all, 64 * 1024).into()
}

pub(super) fn stop(r: &Record) -> Result<()> {
    if r.containers.is_empty() && r.in_flight.is_none() && !Path::new("/run/docker.sock").exists() {
        return Ok(());
    }
    let ids = owned(r)?;
    for id in ids {
        if inspect(&id)?["Config"]["Labels"]["com.docker.compose.project"] != project(r) {
            return Err("Container identity changed".into());
        }
        engine(&["rm", "--force", &id])?;
    }
    let all = engine(&["ps", "-aq", "--no-trunc"])?;
    if !owned(r)?.is_empty()
        || all.lines().any(|id| {
            r.in_flight.as_deref() == Some(id)
                || r.containers.values().any(|(known, _)| known == id)
        })
    {
        return Err("Container removal pending".into());
    }
    Ok(())
}
/// Refuses to delete the data of an app while something else depends on it.
pub(super) fn check_delete(r: &Record, db: &State) -> Result<()> {
    let held = storage::Held::of(r);
    if r.storage_id.is_empty() || storage::gone(&held)? {
        return Ok(());
    }
    storage::check_unused(db, &r.plan.id, &r.plan.storage)?;
    storage::own_snapshots(&held).map(drop)
}
pub(super) fn remove(r: &Record, db: &State, delete: bool) -> Result<()> {
    if let Some(net) = &r.network_id
        && !db
            .apps
            .values()
            .any(|other| other.plan.id != r.plan.id && other.network_id.as_ref() == Some(net))
        // Removed already by an attempt that didn't finish.
        && engine(&["network", "ls", "--no-trunc", "-q"])?.lines().any(|id| id == net)
    {
        lan::ensure(r.plan.parent.as_ref().ok_or("No parent")?, Some(net))?;
        engine(&["network", "rm", net])?;
    }
    let nets = engine(&[
        "network",
        "ls",
        "--no-trunc",
        "-q",
        "--filter",
        &format!("label=com.docker.compose.project={}", project(r)),
    ])?;
    for id in nets.lines() {
        engine(&["network", "rm", id])?;
    }
    if delete && !r.storage_id.is_empty() {
        check_delete(r, db)?;
        storage::delete_data(&storage::Held::of(r))?;
    }
    Ok(())
}

pub(super) fn persist(g: &Guard, r: &Record) -> Result<()> {
    let mut db = State::read()?;
    let old = db.apps.get(&r.plan.id).ok_or("App removed")?;
    if old.revision != r.revision || !old.desired && r.desired {
        return Err("App approval changed".into());
    }
    db.apps.insert(r.plan.id.clone(), r.clone());
    db.save(g)
}
fn grant(desired: bool, full: bool, enabled: bool, expected: &str, epoch: u128) -> bool {
    desired && (!full || (enabled && expected == epoch.to_string()))
}
pub(super) fn admit(g: &Guard, r: &Record) -> Result<()> {
    if !grant(
        r.desired,
        r.plan.stack.full(),
        g.state.enabled(),
        &r.epoch,
        g.state.epoch(),
    ) || digest(&r.plan) != r.revision
        || !crate::update::automation_ready()
    {
        return Err(refusal::APPROVAL.into());
    }
    Ok(())
}
fn fingerprint(v: &Value) -> String {
    let mut host = v["HostConfig"].clone();
    // Docker on cgroup v2 reports false at create and null after first start.
    // Only collapse those two defaults. An explicit OOM override is still drift.
    if host.get("OomKillDisable") == Some(&Value::Bool(false)) {
        host["OomKillDisable"] = Value::Null;
    }
    // A restarted Docker reads unset DNS settings back as empty lists.
    for key in ["Dns", "DnsOptions", "DnsSearch"] {
        if host[key].as_array().is_some_and(Vec::is_empty) {
            host[key] = Value::Null;
        }
    }
    digest(&(&v["Image"], &v["Config"], &host))
}
/// Whether a container was given exactly the reviewed capabilities.
fn capabilities_match(added: &Value, root: bool) -> bool {
    let expected: &[&str] = if root {
        &custom::ROOT_CAPABILITIES
    } else {
        &[]
    };
    let added: Option<Vec<_>> = match added {
        Value::Null => Some(vec![]),
        Value::Array(list) => list.iter().map(Value::as_str).collect(),
        _ => None,
    };
    added.is_some_and(|mut added| {
        for name in &mut added {
            *name = name.strip_prefix("CAP_").unwrap_or(name);
        }
        added.sort_unstable();
        added == expected
    })
}
fn check_container(r: &Record, key: &str, v: &Value) -> Result<()> {
    let service = &r.plan.stack.services[key];
    let cfg = &v["Config"];
    let host = &v["HostConfig"];
    let uid = r.plan.users[key];
    let labels = &cfg["Labels"];
    if labels["com.docker.compose.project"] != project(r)
        || labels["com.docker.compose.service"] != key
        || v["Image"] != r.plan.images[key].config
        || cfg["User"] != format!("{uid}:{uid}")
        || host["RestartPolicy"]["Name"] != "no"
        || host["Privileged"] != service.privileged
        || host["ReadonlyRootfs"] != service.read_only_system
        || host["Memory"] != u64::from(service.memory_mib) * 1048576
        || host["PidsLimit"] != service.pids
        || host["NanoCpus"] != u64::from(service.cpus) * 1_000_000_000
        || (host["NetworkMode"] == "host") != service.host_network
        || (host["PidMode"] == "host") != service.host_pid
        || (host["IpcMode"] == "host") != service.host_ipc
    {
        return Err(format!(
            "{key}: effective container settings differ from review"
        ));
    }
    if !service.privileged
        && (host["CapDrop"]
            .as_array()
            .is_none_or(|a| !a.iter().any(|v| v == "ALL"))
            || !capabilities_match(&host["CapAdd"], r.plan.sets_owners(key))
            || host["SecurityOpt"].as_array().is_none_or(|a| {
                !a.iter().any(|v| {
                    matches!(
                        v.as_str(),
                        Some(
                            "no-new-privileges"
                                | "no-new-privileges:true"
                                | "no-new-privileges=true"
                        )
                    )
                })
            }))
    {
        return Err(format!("{key}: confinement was not applied"));
    }
    let devices = host["Devices"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if devices.len() != service.devices.len()
        || service.devices.iter().any(|d| {
            !devices
                .iter()
                .any(|v| v["PathOnHost"] == *d && v["PathInContainer"] == *d)
        })
    {
        return Err("Device grants differ from review".into());
    }
    let bindings = host["PortBindings"].as_object();
    let count: usize = bindings
        .into_iter()
        .flat_map(|m| m.values())
        .map(|v| v.as_array().map_or(0, Vec::len))
        .sum();
    if count != service.ports.len()
        || service.ports.iter().any(|p| {
            let target = format!("{}/{}", p.target, p.protocol);
            host["PortBindings"][target].as_array().is_none_or(|rows| {
                !rows.iter().any(|v| {
                    v["HostPort"].as_str().and_then(|v| v.parse::<u16>().ok()) == Some(p.published)
                        && v["HostIp"] == p.host_ip.to_string()
                })
            })
        })
    {
        return Err("Published ports differ from review".into());
    }
    let image = &r.plan.images[key];
    let entrypoint = service.entrypoint.as_deref().unwrap_or(&image.entrypoint);
    let args = match (&service.command, &service.entrypoint) {
        (Some(cmd), _) => cmd.as_slice(),
        (None, Some(_)) => &[],
        (None, None) => &image.command,
    };
    let matches = |field: &Value, expected: &[String]| {
        (field.is_null() && expected.is_empty()) || field == &serde_json::json!(expected)
    };
    if !matches(&cfg["Cmd"], args) || !matches(&cfg["Entrypoint"], entrypoint) {
        return Err("Image command differs from review".into());
    }
    for (name, value) in service
        .environment
        .iter()
        .chain(r.secrets.get(key).into_iter().flatten())
    {
        let entry = format!("{name}={value}");
        if !cfg["Env"]
            .as_array()
            .is_some_and(|vars| vars.iter().any(|v| v == &entry))
        {
            return Err("Environment differs from review".into());
        }
    }
    let tmp = host["Tmpfs"]["/tmp"]
        .as_str()
        .ok_or("Missing scratch limit")?;
    if !tmp.split(',').any(|opt| {
        opt == format!("size={}m", service.scratch_mib)
            || opt == format!("size={}", u64::from(service.scratch_mib) * 1048576)
    }) {
        return Err("Scratch limit differs from review".into());
    }
    let mounts = v["Mounts"].as_array().ok_or("Missing mounts")?;
    if mounts.iter().filter(|m| m["Type"] != "tmpfs").count() != service.mounts.len() {
        return Err("Unexpected image volume".into());
    }
    for (m, source) in service.mounts.iter().zip(&r.plan.storage.paths[key]) {
        if !mounts.iter().any(|a| {
            a["Type"] == "bind"
                && a["Destination"] == m.target
                && a["Source"] == *source
                && a["RW"] == !m.read_only
        }) {
            return Err(format!("{key}: mount differs from review"));
        }
    }
    Ok(())
}

/// Follows the image's links, as the engine does when it mounts a folder.
fn real_path(links: &BTreeMap<PathBuf, PathBuf>, path: &Path) -> Option<PathBuf> {
    let mut todo: Vec<_> = path
        .components()
        .rev()
        .map(|c| c.as_os_str().to_owned())
        .collect();
    let mut real = PathBuf::new();
    let mut hops = 0;
    while let Some(part) = todo.pop() {
        match Path::new(&part).components().next()? {
            Component::RootDir => real.clear(),
            Component::ParentDir => {
                real.pop();
            }
            Component::Normal(name) => {
                let next = real.join(name);
                match links.get(&next) {
                    Some(link) => {
                        hops += 1;
                        if hops > 40 {
                            return None;
                        }
                        todo.extend(link.components().rev().map(|c| c.as_os_str().to_owned()));
                    }
                    None => real = next,
                }
            }
            _ => {}
        }
    }
    Some(real)
}

/// Gives the app's user the folders in its own container. The image's folders
/// belong to root, and the app keeps running without root or capabilities.
/// Runs before the first start. Mounted folders are left alone: the engine
/// would change them on the server.
fn own_folders(id: &str, uid: u32, targets: &[&str]) -> Result<()> {
    const FAILED: &str = "Cannot prepare the app's system files";
    let mut export = docker("600")
        .args(["export", id])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| FAILED)?;
    let mut archive = tar::Archive::new(export.stdout.take().ok_or(FAILED)?);
    let mut links = BTreeMap::new();
    let mut folders = Vec::new();
    let read = (|| -> std::io::Result<()> {
        for entry in archive.entries()? {
            let entry = entry?;
            let path: PathBuf = entry
                .path()?
                .components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .collect();
            match entry.header().entry_type() {
                tar::EntryType::Directory if !path.as_os_str().is_empty() => {
                    folders.push((path, entry.header().mode()?, entry.header().mtime()?));
                }
                tar::EntryType::Symlink => {
                    if let Some(link) = entry.link_name()? {
                        links.insert(path, link.into_owned());
                    }
                }
                _ => {}
            }
        }
        std::io::copy(&mut archive.into_inner(), &mut std::io::sink())?;
        Ok(())
    })();
    if read.is_err() {
        let _ = export.kill();
    }
    if !export.wait().is_ok_and(|s| s.success()) || read.is_err() {
        return Err(FAILED.into());
    }
    let mut skip: Vec<PathBuf> = ["proc", "sys", "dev", "tmp"].map(PathBuf::from).into();
    for target in targets {
        skip.push(real_path(&links, Path::new(target)).ok_or(FAILED)?);
    }
    let mut owned = tar::Builder::new(Vec::new());
    for (path, mode, mtime) in folders {
        if skip.iter().any(|s| path.starts_with(s)) {
            continue;
        }
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_mode(mode);
        header.set_mtime(mtime);
        header.set_uid(uid.into());
        header.set_gid(uid.into());
        header.set_size(0);
        owned
            .append_data(&mut header, path, std::io::empty())
            .map_err(|_| FAILED)?;
    }
    let owned = owned.into_inner().map_err(|_| FAILED)?;
    let mut copy = docker("120")
        .args(["cp", "-a", "-", &format!("{id}:/")])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|_| FAILED)?;
    let sent = std::io::Write::write_all(&mut copy.stdin.take().ok_or(FAILED)?, &owned);
    if !copy.wait().is_ok_and(|s| s.success()) || sent.is_err() {
        return Err(FAILED.into());
    }
    Ok(())
}

fn create(r: &mut Record) -> Result<()> {
    let plan = &r.plan;
    let project = project(r);
    let doc = custom::render(
        &plan.stack,
        &custom::Bound {
            project: &project,
            images: &plan.images,
            users: &plan.users,
            paths: &plan.storage.paths,
            secrets: &r.secrets,
            network: plan.parent.as_ref().map(|p| p.name.as_str()),
            root_capabilities: plan.root_capabilities,
        },
    )?;
    let temporary = tempfile::tempdir_in("/run").map_err(|_| "Private project unavailable")?;
    let env = temporary.path().join(".env");
    std::fs::write(&env, []).map_err(|_| "Cannot stage empty environment")?;
    let file = temporary.path().join("compose.json");
    std::fs::write(&file, serde_json::to_vec(&doc).unwrap()).map_err(|_| "Cannot stage project")?;
    let path = file.to_str().ok_or("Invalid project path")?;
    engine(&[
        "compose",
        "--project-name",
        &project,
        "--project-directory",
        temporary.path().to_str().unwrap(),
        "--env-file",
        env.to_str().ok_or("Invalid environment path")?,
        "--file",
        path,
        "create",
        "--pull",
        "never",
        "--no-build",
    ])?;
    let ids = owned(r)?;
    if ids.len() != plan.stack.services.len() {
        return Err("Service count differs from review".into());
    }
    r.containers.clear();
    for id in ids {
        let v = inspect(&id)?;
        let key = v["Config"]["Labels"]["com.docker.compose.service"]
            .as_str()
            .filter(|k| plan.stack.services.contains_key(*k))
            .ok_or("Unknown service")?;
        check_container(r, key, &v)?;
        let service = &plan.stack.services[key];
        if !service.read_only_system && plan.users[key] != 0 {
            let targets: Vec<_> = service.mounts.iter().map(|m| m.target.as_str()).collect();
            own_folders(&id, plan.users[key], &targets)?;
        }
        if r.containers
            .insert(key.into(), (id, fingerprint(&v)))
            .is_some()
        {
            return Err("Duplicate service".into());
        }
    }
    Ok(())
}

// Keep the acquired authority alive through the engine acknowledgement and journal write.
fn serialized_start<G>(
    acquire: impl FnOnce() -> Result<G>,
    launch: impl FnOnce(&G) -> Result<()>,
) -> Result<()> {
    let guard = acquire()?;
    launch(&guard)
}
/// Returns whether the service had to be started.
fn start(r: &mut Record, key: &str) -> Result<bool> {
    let _network = super::network_guard().map_err(|e| e.1)?;
    let db = State::read()?;
    let _pins = validate(&r.plan, &db)?;
    let _folders = storage::verify(&r.plan, &r.storage_id)?;
    storage::share_access(&r.plan, key, false)?;
    let (id, hash) = r.containers.get(key).cloned().ok_or("Missing service")?;
    let mut started = false;
    serialized_start(lock, |g| {
        admit(g, r)?;
        let v = inspect(&id)?;
        check_container(r, key, &v)?;
        if fingerprint(&v) != hash || v["Id"] != id {
            return Err("Container changed, review again".into());
        }
        if let Some(parent) = &r.plan.parent {
            let net = r.network_id.as_deref().ok_or("Missing network identity")?;
            lan::ensure(parent, Some(net))?;
            if let Some(lan) = &r.plan.stack.lan
                && lan.service == key
            {
                let actual = &v["NetworkSettings"]["Networks"][&parent.name];
                if actual["IPAMConfig"]["IPv4Address"] != lan.address.to_string()
                    || actual["NetworkID"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && s != net)
                {
                    return Err("LAN grant differs from review".into());
                }
            }
        }
        if v["State"]["Running"] == true {
            return Ok(());
        }
        if let Some(lan) = &r.plan.stack.lan
            && lan.service == key
        {
            lan::probe(lan)?;
        }
        r.in_flight = Some(id.clone());
        persist(g, r)?;
        // The local console and dashboard must take this same file lock.
        // Leave the durable in-flight ID on any ambiguous reply.
        engine(&["start", &id])?;
        let state = &inspect(&id)?["State"];
        if state["Running"] != true && !waits_for_others(r, key) {
            return Err(format_exit_error(key, state));
        }
        started = true;
        r.in_flight = None;
        persist(g, r)?;
        g.audit("supervisor", "custom-start", &r.revision, "running")
            .map_err(|_| "Audit unavailable")?;
        Ok(())
    })?;
    Ok(started)
}
/// Such a service often leaves until the other one answers.
fn waits_for_others(r: &Record, key: &str) -> bool {
    !r.plan.stack.services[key].depends_on.is_empty()
}
/// The first service that ended with an error.
fn failed(r: &Record) -> Result<Option<(String, Value)>> {
    for (name, (id, _)) in &r.containers {
        let state = inspect(id)?["State"].take();
        if state["Running"] != true && state["ExitCode"] != 0 {
            return Ok(Some((name.clone(), state)));
        }
    }
    Ok(None)
}

/// The start of each container that was healthy since then.
static WAS_HEALTHY: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

#[derive(Debug, PartialEq)]
enum Health {
    Ready,
    Starting,
    Unhealthy,
    Failed,
}

/// Databases can repair themselves for minutes before they answer. Docker calls
/// them unhealthy then, unless their image asks for more time.
fn health(state: &Value, was_healthy: bool, now: jiff::Timestamp) -> Health {
    const START_LIMIT: jiff::SignedDuration = jiff::SignedDuration::from_mins(30);
    if state["Running"] != true {
        return Health::Failed;
    }
    let since = state["StartedAt"].as_str().and_then(|t| t.parse().ok());
    let new = since.is_some_and(|since| now.duration_since(since) < START_LIMIT);
    match state["Health"]["Status"].as_str() {
        Some("healthy") => Health::Ready,
        Some("starting" | "unhealthy") if new && !was_healthy => Health::Starting,
        Some("starting") if !new => Health::Failed,
        _ => Health::Unhealthy,
    }
}

fn health_now(id: &str, state: &Value) -> Health {
    let start = state["StartedAt"].as_str().unwrap_or_default();
    let mut known = WAS_HEALTHY.lock().unwrap_or_else(|e| e.into_inner());
    let was_healthy = known.get(id).is_some_and(|s| s == start);
    let health = health(state, was_healthy, jiff::Timestamp::now());
    if health == Health::Ready && !was_healthy {
        known.insert(id.to_owned(), start.to_owned());
    }
    health
}

/// Starts what doesn't run. False while a service is still starting: call it
/// again later, as the services that depend on it wait for that.
pub(super) fn reconcile(r: &mut Record, db: &State) -> Result<bool> {
    admit(&lock()?, r)?;
    let _pins = validate(&r.plan, db)?;
    let state = StateFiles::system();
    let apps = Apps::system(state);
    crate::apps::backup::refuse(&apps.state, &format!("custom:{}", r.plan.id))?;
    if r.in_flight.is_some() {
        stop(r)?;
        r.in_flight = None;
        r.containers.clear();
        r.desired = false;
        return Err("Interrupted start. Review again.".into());
    }
    if !r.prepared {
        r.storage_id = storage::setup(
            &r.plan,
            (!r.storage_id.is_empty()).then_some(r.storage_id.as_str()),
        )?;
        r.status = "preparing".into();
        persist(&lock()?, r)?;
        storage::prepare(&r.plan, &r.storage_id, &r.prior_mounts)?;
        r.prepared = true;
        r.status = "loading images".into();
        persist(&lock()?, r)?;
    }
    let _folders = storage::verify(&r.plan, &r.storage_id)?;
    crate::apps::docker_storage(&apps, &r.plan.stack.pool)
        .map_err(|_| "Docker storage unavailable")?;
    crate::apps::runtime::ensure_docker().map_err(|_| "Docker unavailable")?;
    if r.containers.is_empty() || owned(r)?.len() != r.containers.len() {
        stop(r)?;
        for image in r.plan.images.values() {
            if engine(&["image", "inspect", "--format", "{{.Id}}", &image.config])
                .ok()
                .as_ref()
                != Some(&image.config)
            {
                registry::load(image, Path::new(&r.plan.storage.root))?;
            }
            if engine(&["image", "inspect", "--format", "{{.Id}}", &image.config])? != image.config
            {
                return Err("Image digest unavailable".into());
            }
        }
        if let Some(parent) = &r.plan.parent {
            lan::probe(r.plan.stack.lan.as_ref().ok_or("Missing LAN address")?)?;
            let shared = db
                .apps
                .values()
                .find(|other| {
                    other.plan.parent.as_ref() == Some(parent) && other.network_id.is_some()
                })
                .and_then(|other| other.network_id.as_deref());
            r.network_id = Some(lan::ensure(parent, shared)?);
            persist(&lock()?, r)?;
        }
        for key in r.plan.stack.services.keys() {
            storage::share_access(&r.plan, key, true)?;
        }
        create(r)?;
        persist(&lock()?, r)?;
    }
    let mut started = false;
    for key in r.plan.stack.order()? {
        started |= start(r, &key)?;
        if r.plan.images[&key].health {
            let mut looks = 0;
            loop {
                let id = &r.containers[&key].0;
                let state = &inspect(id)?["State"];
                match health_now(id, state) {
                    Health::Ready => break,
                    // Other apps and changes wait for this one meanwhile.
                    Health::Starting if looks >= 5 => {
                        r.status = "starting".into();
                        return Ok(false);
                    }
                    Health::Unhealthy if looks >= 30 => {
                        return Err(format_exit_error(&key, state));
                    }
                    Health::Failed => return Err(format_exit_error(&key, state)),
                    Health::Starting | Health::Unhealthy => {}
                }
                looks += 1;
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
    r.status = if r.plan.images.values().all(|i| i.health) {
        "healthy"
    } else {
        "running · readiness unknown"
    }
    .into();
    r.last_logs = None;
    if started {
        // Many images start, find a problem and leave. The next pass starts
        // the service again, so only say what happened.
        let mut tries = 6;
        let ended = loop {
            std::thread::sleep(Duration::from_secs(4));
            match failed(r)? {
                Some((name, _)) if tries > 0 && waits_for_others(r, &name) => {
                    tries -= 1;
                    start(r, &name)?;
                }
                ended => break ended,
            }
        };
        if let Some((name, state)) = ended {
            r.status = format_exit_error(&name, &state);
            r.last_logs = Some(capture_logs(r));
        }
    }
    r.attempts = 0;
    Ok(true)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_slow_start_is_no_failed_health_check() {
        let at = |minutes: i64| {
            let start: jiff::Timestamp = "2026-01-02T03:04:05.123456789Z".parse().unwrap();
            start + jiff::SignedDuration::from_mins(minutes)
        };
        let state = |running: bool, status: &str| json!({"Running":running,"StartedAt":"2026-01-02T03:04:05.123456789Z","Health":{"Status":status}});
        let new = |status, minutes| health(&state(true, status), false, at(minutes));
        assert_eq!(new("starting", 29), Health::Starting);
        assert_eq!(new("unhealthy", 29), Health::Starting);
        assert_eq!(new("starting", 31), Health::Failed);
        assert_eq!(new("unhealthy", 31), Health::Unhealthy);
        assert_eq!(new("healthy", 99), Health::Ready);
        let once_healthy = health(&state(true, "unhealthy"), true, at(5));
        assert_eq!(once_healthy, Health::Unhealthy);
        let stopped = health(&state(false, "starting"), false, at(1));
        assert_eq!(stopped, Health::Failed);
    }

    #[test]
    fn only_reviewed_root_services_have_capabilities() {
        let root = json!([
            "CAP_SETUID",
            "CAP_CHOWN",
            "CAP_FOWNER",
            "CAP_SETGID",
            "CAP_DAC_OVERRIDE"
        ]);
        let more = json!([
            "CHOWN",
            "DAC_OVERRIDE",
            "FOWNER",
            "MKNOD",
            "SETGID",
            "SETUID"
        ]);
        assert!(capabilities_match(&root, true));
        assert!(capabilities_match(&Value::Null, false));
        assert!(!capabilities_match(&root, false));
        assert!(!capabilities_match(&more, true));
        assert!(!capabilities_match(&json!([]), true));
    }
    #[test]
    fn docker_start_preserves_approval_but_resource_changes_do_not() {
        let mut v = serde_json::json!({"HostConfig":{"OomKillDisable":false,"Memory":134217728,"Dns":null}});
        let approved = super::fingerprint(&v);
        v["HostConfig"]["OomKillDisable"] = serde_json::Value::Null;
        v["HostConfig"]["Dns"] = serde_json::json!([]);
        assert_eq!(super::fingerprint(&v), approved);
        v["HostConfig"]["OomKillDisable"] = true.into();
        assert_ne!(super::fingerprint(&v), approved);
        v["HostConfig"]["OomKillDisable"] = false.into();
        v["HostConfig"]["Memory"] = 0.into();
        assert_ne!(super::fingerprint(&v), approved);
    }
    #[test]
    fn disable_cannot_cross_start_acknowledgement() {
        use std::{fs::File, sync::mpsc::channel};
        let root = tempfile::tempdir().unwrap();
        let acquire = || {
            let f = File::open(root.path()).unwrap();
            f.lock().unwrap();
            Ok(f)
        };
        let (start, started) = channel();
        let (ack, wait) = channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                super::serialized_start(acquire, |_| {
                    start.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            });
            started.recv().unwrap();
            let disable = File::open(root.path()).unwrap();
            assert!(matches!(
                disable.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            ack.send(()).unwrap();
            disable.lock().unwrap();
            assert!(!super::grant(true, true, false, "4", 5));
        });
    }
    #[test]
    fn disable_and_rotation_invalidate_restarts() {
        assert!(super::grant(true, true, true, "4", 4));
        assert!(!super::grant(true, true, false, "4", 4));
        assert!(!super::grant(true, true, true, "4", 5));
        assert!(!super::grant(false, false, false, "", 5));
    }
}
