//! The sandboxes of agents. The service compares the owner on every call, and
//! the owner is always the connection, never something the agent says. What
//! comes out of a sandbox can be anything, so it is only ever passed on.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use data_encoding::BASE64;
use enzimos_server_protocol::{
    AgentAccess, AgentLevel, Role, Sandbox, SandboxDoor, SandboxPhase, SandboxReach,
};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::in_good_standing;
use super::work::{Asker, holder, record};
use crate::error::{Error, Result};
use crate::sandbox_ssh::instructions;
use crate::sandboxes::{bus, failure, read, refusal};
use crate::store::AgentChange;
use crate::{AppState, store};

pub(super) const ACCESS: AgentAccess = AgentAccess {
    level: AgentLevel::None,
    sandboxes: true,
};
const CALLS_A_MINUTE: u32 = 120;
const CALLS_AT_ONCE: usize = 6;
const CHANGES_A_MINUTE: u32 = 10;
/// How long an answer waits for a command. Clients give up after a minute.
const PATIENCE: u64 = 45;
/// How often it is looked for agents whose time ran out.
const CHECK: Duration = Duration::from_secs(15);
const WHOM_TO_ASK: &str = "A person can change the limits in the dashboard, under Developer.";

#[zbus::proxy(
    interface = "dev.enzim.Sandboxes1.Agents",
    default_service = "dev.enzim.Sandboxes1",
    default_path = "/dev/enzim/Sandboxes1"
)]
trait Agents {
    fn list(&self, owner: &str) -> zbus::Result<String>;
    fn create(&self, owner: &str, wish: &str) -> zbus::Result<String>;
    fn add_key(&self, owner: &str, id: &str, key: &str) -> zbus::Result<()>;
    fn start(&self, owner: &str, id: &str) -> zbus::Result<()>;
    fn stop(&self, owner: &str, id: &str) -> zbus::Result<()>;
    fn delete(&self, owner: &str, id: &str) -> zbus::Result<()>;
    fn run(&self, owner: &str, id: &str, order: &str) -> zbus::Result<String>;
    fn job(&self, owner: &str, id: &str, job: &str, from: u64, wait: u64) -> zbus::Result<String>;
    fn stop_job(&self, owner: &str, id: &str, job: &str, from: u64) -> zbus::Result<String>;
    fn read_file(&self, owner: &str, id: &str, path: &str) -> zbus::Result<Vec<u8>>;
    fn write_file(&self, owner: &str, id: &str, path: &str, content: &[u8]) -> zbus::Result<()>;
}

/// What ends the sandboxes of an agent. It doesn't start the service.
#[zbus::proxy(
    interface = "dev.enzim.Sandboxes1",
    default_service = "dev.enzim.Sandboxes1",
    default_path = "/dev/enzim/Sandboxes1"
)]
trait Ending {
    #[zbus(no_autostart)]
    fn list(&self) -> zbus::Result<String>;
    #[zbus(no_autostart)]
    fn stop_owned(&self, owner: &str) -> zbus::Result<()>;
    #[zbus(no_autostart)]
    fn forget_accounts(&self, accounts: &[String]) -> zbus::Result<()>;
}

async fn service() -> Result<AgentsProxy<'static>> {
    let proxy = AgentsProxy::new(bus().await?).await;
    proxy.map_err(|e| Error::internal(format_args!("sandboxes: {e}")))
}

/// The service's answer for an agent.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owned {
    max_running: u32,
    max_existing: u32,
    max_cpus: u32,
    max_memory_mib: u64,
    max_disk_gib: u64,
    max_keep_days: u32,
    home_allowed: bool,
    ssh: SandboxDoor,
    sandboxes: Vec<Sandbox>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    job: String,
    state: String,
    exit_code: Option<u8>,
    output: String,
    left_out: u64,
    next: u64,
}

/// A refusal in words for an agent. The service's own text can say how full
/// the server is, so only the range of a limit is taken from it.
fn told(e: zbus::Error) -> Error {
    let Some((code, detail)) = refusal(&e) else {
        return failure(e);
    };
    let range = || {
        let (least, most) = detail.split_once(" to ")?;
        Some((least.parse::<u64>().ok()?, most.parse::<u64>().ok()?))
    };
    let within = |what: &str, scale: u64| {
        range().map(|(least, most)| {
            let least = least.div_ceil(scale);
            format!("Choose {least} to {} {what}. {WHOM_TO_ASK}", most / scale)
        })
    };
    let text = match code {
        "cpus-limit" => within("processors", 1),
        "memory-limit" => within("GB of memory", 1024).or(Some(format!(
            "The memory for sandboxes is used up. Stop one of yours, or ask for less. {WHOM_TO_ASK}"
        ))),
        "disk-limit" => within("GB for its disk", 1),
        "idle-limit" => within("minutes for idleMinutes", 1),
        "keep-limit" => within("days for deleteAfterDays", 1),
        _ => None,
    };
    let text = text.unwrap_or_else(|| {
        let text = match code {
            "not-found" => "You have no such sandbox. list_sandboxes shows yours.",
            "sandboxes-off" => "Sandboxes are turned off. A person can turn them on in the dashboard, under Developer.",
            "name-invalid" => "A name has 1 to 40 small letters, digits and hyphens.",
            "home-not-allowed" => "No sandbox may reach the home network. A person can allow it in the dashboard, under Developer.",
            "too-many" => "You can't have more sandboxes, or no more can run now. Stop or delete one of yours, or wait. list_sandboxes shows your limits.",
            "too-many-new" => "Too many new sandboxes within an hour. Use one you have.",
            "too-many-calls" => "Too many calls at the same time. Wait for one of them.",
            "storage-limit" | "storage-short" => "The storage for sandboxes is used up. Delete one of yours, or ask for a smaller disk.",
            "memory-short" => "Not enough memory is free now. Stop one of yours, ask for less, or wait.",
            "image-missing" => "The image for sandboxes is still being downloaded. Try again in some minutes.",
            "not-running" => "It is stopped. Start it with control_sandbox.",
            "busy" => "It is starting or stopping. Try again in a moment.",
            "no-answer" => "The sandbox didn't answer. Look whether it did what you asked before you try again.",
            "request-invalid" => "A command has at most 64 KB, and at most 50 variables with 32 KB.",
            "folder-not-found" => "There is no such folder in the sandbox.",
            "job-not-found" => "This sandbox has no such job. Only the newest are kept.",
            "key-invalid" => "`sshKey` isn't a public SSH key. Give the one line of the `.pub` file.",
            "key-weak" => "An RSA key needs at least 2048 bits. Make one with `ssh-keygen -t ed25519`.",
            "file-not-found" => "There is no such file in the sandbox.",
            "not-a-file" => "This is a folder or a device, not a file.",
            "file-denied" => "The user ubuntu has no right to it, or the disk is full. A command with sudo can do more.",
            "file-too-large" => "A file can have at most 1 MB here. Fetch larger ones inside the sandbox, for example with git or curl.",
            _ => {
                tracing::warn!(code, "an agent's call for a sandbox failed");
                "Sandboxes don't work right now. A person can see why in the dashboard, under Developer."
            }
        };
        text.into()
    });
    Error::new(StatusCode::CONFLICT, "agent-refused", text)
}

fn refused(text: &str) -> Error {
    Error::bad_request("request-invalid", text)
}

/// The calls each agent has under way.
static CALLS: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);

pub(super) struct Place(String);

impl Place {
    /// # Errors
    ///
    /// When the agent asks too much at once or within a minute.
    pub(super) fn take(state: &AppState, asker: &Asker) -> Result<Self> {
        let id = &asker.connection;
        let limits = &state.access_limits;
        limits.check(format!("agent-sandboxes:{id}"), state.now(), CALLS_A_MINUTE)?;
        let mut calls = CALLS.lock().expect("sandbox calls");
        let mine = calls.entry(id.clone()).or_default();
        if *mine >= CALLS_AT_ONCE {
            return Err(Error {
                message: "Too many calls at the same time. Wait for one of them.".into(),
                ..Error::too_many(1)
            });
        }
        *mine += 1;
        Ok(Self(id.clone()))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut calls = CALLS.lock().expect("sandbox calls");
        if let Some(mine) = calls.get_mut(&self.0) {
            *mine -= 1;
            if *mine == 0 {
                calls.remove(&self.0);
            }
        }
    }
}

fn shown(state: &AppState, s: &Sandbox) -> Value {
    let now = state.now();
    let minutes = |at: Option<i64>| at.map(|at| (at - now).max(0) / 60);
    json!({
        "sandbox": s.id,
        "name": s.name,
        "state": s.phase,
        "processors": s.cpus,
        "memoryMb": s.memory_mib,
        "diskGb": s.disk_gib,
        "diskUsedMb": s.storage_mib,
        "network": match s.reach {
            SandboxReach::Nothing => "none",
            SandboxReach::Internet => "internet",
            SandboxReach::InternetAndHome => "home",
        },
        // For the person: a terminal and what runs on its ports.
        "page": format!("https://{}/developer/{}", state.reach().0, s.id),
        "waitsForInternet": s.waits_for_internet,
        "stopsInMinutes": minutes(s.stops_at),
        "deletedInMinutes": minutes(s.deleted_at),
    })
}

async fn owned(service: &AgentsProxy<'_>, owner: &str) -> Result<Owned> {
    read(&service.list(owner).await.map_err(told)?)
}

pub(super) async fn list(state: &AppState, asker: &Asker) -> Result<Value> {
    let owned = owned(&service().await?, &asker.connection).await?;
    Ok(json!({
        "sandboxes": owned.sandboxes.iter().map(|s| shown(state, s)).collect::<Vec<_>>(),
        "limits": {
            "running": owned.max_running,
            "existing": owned.max_existing,
            "processors": owned.max_cpus,
            "memoryGb": owned.max_memory_mib / 1024,
            "diskGb": owned.max_disk_gib,
            "deleteAfterDays": owned.max_keep_days,
            "homeNetwork": owned.home_allowed,
        },
    }))
}

type Said = HashMap<&'static str, Value>;

fn number(said: &Said, name: &str) -> Option<u64> {
    said.get(name).and_then(Value::as_u64)
}

fn words<'a>(said: &'a Said, name: &str) -> &'a str {
    said.get(name).and_then(Value::as_str).unwrap_or_default()
}

fn yes(said: &Said, name: &str) -> bool {
    said.get(name).and_then(Value::as_bool).unwrap_or_default()
}

/// Starts one, but never for an agent that was disconnected meanwhile: what
/// stops its sandboxes then may have looked before this one ran.
async fn start_for(
    state: &AppState,
    service: &AgentsProxy<'_>,
    owner: &str,
    id: &str,
) -> Result<()> {
    service.start(owner, id).await.map_err(told)?;
    let connected = holder(state, owner, ACCESS).await;
    if connected.is_err() {
        service.stop(owner, id).await.map_err(told)?;
    }
    connected.map(drop)
}

/// Notes what an agent did, with the name it gave its sandbox.
async fn note(state: &AppState, asker: &Asker, action: &str, did: &str, name: &str) {
    // It may have been disconnected in between. The activity says that then.
    if let Ok(who) = holder(state, &asker.connection, ACCESS).await {
        let change = AgentChange {
            actor: who.account,
            agent: who.agent,
            action: action.into(),
            detail: format!("{did} {name}"),
            client: asker.client.clone(),
            outcome: "ok",
        };
        record(state, change).await;
    }
}

/// Does `work` to its end, also when the agent stops listening.
async fn whole<T: Send + 'static>(
    state: &AppState,
    asker: &Asker,
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    state.access_limits.check(
        format!("agent-sandbox-changes:{}", asker.connection),
        state.now(),
        CHANGES_A_MINUTE,
    )?;
    tokio::spawn(work).await.map_err(Error::internal)?
}

pub(super) async fn create(state: &AppState, asker: &Asker, said: &Said) -> Result<Value> {
    let service = service().await?;
    let limits = owned(&service, &asker.connection).await?;
    let memory = number(said, "memoryGb").map(|gb| gb * 1024);
    let reach = match words(said, "network") {
        "none" => SandboxReach::Nothing,
        "home" => SandboxReach::InternetAndHome,
        _ => SandboxReach::Internet,
    };
    let name = words(said, "name").to_owned();
    // What isn't said shrinks with the limits. What is said never does.
    let wish = json!({
        "name": name,
        "cpus": number(said, "processors").unwrap_or(u64::from(limits.max_cpus.min(2))),
        "memoryMib": memory.unwrap_or(limits.max_memory_mib.min(4096)),
        "diskGib": number(said, "diskGb").unwrap_or(limits.max_disk_gib.min(20)),
        "reach": reach,
        "idleMinutes": number(said, "idleMinutes").unwrap_or(30),
        "keepDays": number(said, "deleteAfterDays").unwrap_or(u64::from(limits.max_keep_days.min(3))),
    })
    .to_string();
    let (at, by) = (state.clone(), asker.clone());
    let key = words(said, "sshKey").to_owned();
    let work = async move {
        #[derive(Deserialize)]
        struct Made {
            id: String,
        }
        let owner = &by.connection;
        let made: Made = read(&service.create(owner, &wish).await.map_err(told)?)?;
        let started = async {
            if !key.is_empty() {
                let added = service.add_key(owner, &made.id, &key).await;
                added.map_err(told)?;
            }
            start_for(&at, &service, owner, &made.id).await
        };
        if let Err(e) = started.await {
            // An agent doesn't know that it has one it never got.
            if let Err(e) = service.delete(owner, &made.id).await {
                tracing::warn!(%e, id = made.id, "cannot delete a sandbox that didn't start");
            }
            return Err(e);
        }
        note(&at, &by, "sandbox-create", "make", &name).await;
        let Owned { ssh, sandboxes, .. } = owned(&service, owner).await?;
        let made = sandboxes.iter().find(|s| s.id == made.id);
        let mut answer = made.map_or_else(|| json!({}), |s| shown(&at, s));
        if let Some(s) = made.filter(|_| !key.is_empty()) {
            answer["ssh"] = if ssh.closed {
                json!("Something else on the server has the port for SSH. Use the tools instead.")
            } else {
                let key = format!("~/.ssh/{}", s.name);
                let told = instructions(&at.reach().0, &ssh, s, Some(&key));
                json!({
                    "config": told.config,
                    "knownHosts": told.known_hosts,
                    "hint": format!("Add these to ~/.ssh/config and ~/.ssh/known_hosts, and keep the private key as {key} or change its place in the config. Then `ssh {0}`, `scp`, `rsync` and `ssh -L` work, also after a restart of the sandbox. Take them out again when you delete it.", s.name),
                })
            };
        }
        answer["folder"] = "/home/ubuntu".into();
        Ok(answer)
    };
    whole(state, asker, work).await
}

pub(super) async fn control(state: &AppState, asker: &Asker, said: &Said) -> Result<Value> {
    let service = service().await?;
    let id = words(said, "sandbox").to_owned();
    let action = words(said, "action").to_owned();
    let (at, by) = (state.clone(), asker.clone());
    let work = async move {
        let owner = &by.connection;
        let all = owned(&service, owner).await?.sandboxes;
        let Some(before) = all.into_iter().find(|s| s.id == id) else {
            return Err(refused(
                "You have no such sandbox. list_sandboxes shows yours.",
            ));
        };
        let runs = before.phase == SandboxPhase::Running;
        match action.as_str() {
            "start" if runs => {}
            "start" => start_for(&at, &service, owner, &id).await?,
            "stop" => service.stop(owner, &id).await.map_err(told)?,
            "delete" => {
                service.delete(owner, &id).await.map_err(told)?;
                note(&at, &by, "sandbox-delete", "delete", &before.name).await;
                return Ok(json!({"sandbox": id, "state": "deleted"}));
            }
            _ => return Err(refused("Choose start, stop or delete.")),
        }
        if runs != (action == "start") {
            let kind = if runs {
                "sandbox-stop"
            } else {
                "sandbox-start"
            };
            note(&at, &by, kind, &action, &before.name).await;
        }
        let all = owned(&service, owner).await?.sandboxes;
        let after = all.iter().find(|s| s.id == id);
        Ok(after.map_or_else(|| json!({"sandbox": id}), |s| shown(&at, s)))
    };
    whole(state, asker, work).await
}

/// How a job is, with what to do next.
fn job_shown(job: &str) -> Result<Value> {
    let job: Job = read(job)?;
    let mut answer = json!({
        "job": job.job,
        "state": job.state,
        "exitCode": job.exit_code,
        "output": job.output,
        "next": job.next,
    });
    if job.left_out > 0 {
        answer["leftOutBytes"] = job.left_out.into();
        answer["wholeOutput"] = format!("~/.jobs/{}/output", job.job).into();
    }
    let hint = match job.state.as_str() {
        "running" => {
            "Ask `job` with `from` set to `next` for its new output. It waits up to 45 seconds."
        }
        "unclear" => {
            "The sandbox didn't answer. The command may be running: ask `job` before you start it again."
        }
        _ => return Ok(answer),
    };
    answer["hint"] = hint.into();
    Ok(answer)
}

pub(super) async fn run(asker: &Asker, said: &Said) -> Result<Value> {
    let background = yes(said, "background");
    let order = json!({
        "command": words(said, "command"),
        "folder": words(said, "folder"),
        "variables": said.get("variables").cloned().unwrap_or(json!({})),
        "limitSeconds": number(said, "limitSeconds").unwrap_or(0),
        // Long enough to see that a server doesn't even start.
        "waitSeconds": if background { 1 } else { PATIENCE },
        "background": background,
    });
    let service = service().await?;
    let done = service
        .run(
            &asker.connection,
            words(said, "sandbox"),
            &order.to_string(),
        )
        .await;
    job_shown(&done.map_err(told)?)
}

pub(super) async fn job(asker: &Asker, said: &Said) -> Result<Value> {
    let service = service().await?;
    let (owner, id, job) = (
        &asker.connection,
        words(said, "sandbox"),
        words(said, "job"),
    );
    let from = number(said, "from").unwrap_or(0);
    let done = if yes(said, "stop") {
        service.stop_job(owner, id, job, from).await
    } else {
        service.job(owner, id, job, from, PATIENCE).await
    };
    job_shown(&done.map_err(told)?)
}

pub(super) async fn read_file(asker: &Asker, said: &Said) -> Result<Value> {
    let (id, path) = (words(said, "sandbox"), words(said, "path"));
    let service = service().await?;
    let content = service.read_file(&asker.connection, id, path).await;
    Ok(match String::from_utf8(content.map_err(told)?) {
        Ok(text) => json!({"path": path, "content": text}),
        Err(e) => json!({"path": path, "base64": BASE64.encode(e.as_bytes())}),
    })
}

pub(super) async fn write_file(asker: &Asker, said: &Said) -> Result<Value> {
    let (id, path) = (words(said, "sandbox"), words(said, "path"));
    let content = match (said.get("content"), said.get("base64")) {
        (Some(_), None) => words(said, "content").as_bytes().to_vec(),
        (None, Some(_)) => BASE64
            .decode(words(said, "base64").as_bytes())
            .map_err(|_| refused("`base64` isn't valid."))?,
        _ => return Err(refused("Give either `content` or `base64`.")),
    };
    let bytes = content.len();
    let service = service().await?;
    let done = service.write_file(&asker.connection, id, path, &content);
    done.await.map_err(told)?;
    Ok(json!({"path": path, "bytes": bytes}))
}

static ENDED: Notify = Notify::const_new();

/// To be called when agents may have lost their access, also before that is
/// saved: looking for them waits for the database.
pub(super) fn ended() {
    ENDED.notify_one();
}

/// Stops the sandboxes of agents that are no longer connected or may no
/// longer use them, and takes back the SSH keys of whoever may no longer
/// administer the server. Never returns.
pub(crate) async fn follow(state: AppState) {
    loop {
        if let Err(e) = stop_left_over(&state).await {
            tracing::warn!(error = %e.message, "cannot end the access to sandboxes of somebody who left");
        }
        let _ = tokio::time::timeout(CHECK, ENDED.notified()).await;
    }
}

async fn stop_left_over(state: &AppState) -> Result<()> {
    let proxy = EndingProxy::new(bus().await?).await;
    let service = proxy.map_err(|e| Error::internal(format_args!("sandboxes: {e}")))?;
    // Without the service, or while sandboxes are off, none runs.
    let Ok(all) = service.list().await else {
        return Ok(());
    };
    let all: Vec<Sandbox> = read(&all)?;
    let mut accounts: Vec<String> = all
        .iter()
        .flat_map(|s| &s.keys)
        .filter_map(|key| key.account.clone())
        .collect();
    accounts.sort();
    accounts.dedup();
    let mut owners: Vec<String> = all
        .into_iter()
        .filter(|s| {
            // A stopped one may be started again by a person.
            !matches!(s.phase, SandboxPhase::Stopped | SandboxPhase::Damaged)
                || s.keys.iter().any(|key| key.account.is_none())
        })
        .filter_map(|s| s.owner)
        .collect();
    owners.sort();
    owners.dedup();
    let now = state.now();
    let (left, former) = state
        .store
        .run(move |conn| {
            let mut left = Vec::new();
            for id in owners {
                if !still_allowed(conn, &id, now)? {
                    left.push(id);
                }
            }
            for account in store::accounts(conn)? {
                if account.role == Role::Admin && !account.disabled {
                    accounts.retain(|id| *id != account.uid128);
                }
            }
            Ok((left, accounts))
        })
        .await?;
    let forgotten = if former.is_empty() {
        Ok(())
    } else {
        service.forget_accounts(&former).await
    };
    let mut stops = tokio::task::JoinSet::new();
    for owner in left {
        let service = service.clone();
        stops.spawn(async move { service.stop_owned(&owner).await });
    }
    while let Some(done) = stops.join_next().await {
        done.map_err(Error::internal)?.map_err(failure)?;
    }
    forgotten.map_err(failure)
}

fn still_allowed(conn: &rusqlite::Connection, id: &str, now: i64) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "SELECT owner, password FROM agent_connections
         WHERE id = ?1 AND expires > ?2 AND sandboxes",
    )?;
    let mut rows = stmt.query(params![id, now])?;
    let Some(row) = rows.next()? else {
        return Ok(false);
    };
    let password: Vec<u8> = row.get("password")?;
    let account = store::account_by_id(conn, row.get("owner")?)?;
    Ok(account.is_some_and(|account| in_good_standing(&account, &password)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_name_a_limit_but_not_how_full_the_server_is() {
        let refused = |message: &str| {
            let name = "dev.enzim.Sandboxes1.Error.Refused".try_into().unwrap();
            let sent = zbus::message::Message::method_call("/", "A");
            let sent = sent.build(&()).unwrap();
            told(zbus::Error::MethodError(name, Some(message.into()), sent)).message
        };
        assert!(refused("memory-limit: 512 to 6144").starts_with("Choose 1 to 6 GB"));
        assert!(!refused("memory-limit: 731 MB are left").contains("731"));
        assert!(!refused("command-failed: /var/lib/secret").contains("secret"));
    }
}
