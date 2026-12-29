//! Changes agents make. Each becomes a job that goes on when the agent stops
//! listening, and that only its own connection can look up.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use axum::http::StatusCode;
use enzimos_server_protocol::{
    AgentAccess, AgentLevel, AppUpdatePolicy, InstalledApp, OperationState,
};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use super::decide::{Decision, decide, needed};
use super::mcp::{allows, server};
use super::{access_from, in_good_standing, level_name, level_named, look, not_connected};
use crate::error::{Error, Result};
use crate::store::AgentChange;
use crate::system::Call;
use crate::{AppState, operations, store};

const CHANGES_A_MINUTE: u32 = 10;
/// Changes agents may have under way on the whole server.
const AT_ONCE: usize = 3;
const PATIENCE: Duration = Duration::from_secs(5);
/// How long a finished job can be looked up.
const KEPT: i64 = 60 * 60;
const EACH: Duration = Duration::from_secs(1);
/// Questions without an answer before they are asked less often.
const SILENCE: u32 = 300;
const SELDOM: Duration = Duration::from_secs(15);

/// Snapshots by agents that a folder or virtual machine may have. Agents can't delete any.
const SNAPSHOTS: usize = 10;
/// How such snapshots are named: of folders and of virtual machines.
const SNAPSHOT_NAME: &str = "agent-";
const SNAPSHOT_LABEL: &str = "Made by ";

const MIB: u64 = 1024 * 1024;

#[derive(Clone)]
pub(super) struct Asker {
    pub connection: String,
    /// The address it calls from.
    pub client: String,
}

pub(super) struct Change {
    pub(super) params: Value,
    asked: Value,
    detail: String,
    page: Option<String>,
    undo: Option<String>,
    /// What to know once it is done.
    note: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Waiting,
    Running,
    Done,
    Refused,
    Failed,
    Cancelled,
    Unknown,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::Waiting => "waiting",
            Step::Running => "running",
            Step::Done => "done",
            Step::Refused => "refused",
            Step::Failed => "failed",
            Step::Cancelled => "cancelled",
            Step::Unknown => "unknown",
        }
    }

    fn open(self) -> bool {
        matches!(self, Step::Waiting | Step::Running)
    }
}

struct Job {
    id: String,
    connection: String,
    asked: Value,
    page: Option<String>,
    undo: Option<String>,
    step: Step,
    note: Option<String>,
    at: i64,
}

#[derive(Default)]
pub(crate) struct Jobs(Mutex<Vec<Job>>);

impl Jobs {
    /// The job for `change`, and whether it is a new one.
    fn take(&self, connection: &str, change: &Change, now: i64) -> Result<(String, bool)> {
        let mut jobs = self.0.lock().expect("agent jobs");
        jobs.retain(|job| job.step.open() || now - job.at < KEPT);
        let mut open = jobs.iter().filter(|job| job.step.open());
        if let Some(job) = open.clone().find(|job| job.connection == connection) {
            if job.asked == change.asked {
                return Ok((job.id.clone(), false));
            }
            return Err(busy(format!(
                "Another change of yours is still under way. Wait until get_job says that {} is finished.",
                job.id
            )));
        }
        if open.nth(AT_ONCE - 1).is_some() {
            return Err(busy(
                "The server is busy with changes by other agents. Try again in a minute.".into(),
            ));
        }
        let id = data_encoding::HEXLOWER.encode(&crate::random::bytes::<8>());
        jobs.push(Job {
            id: id.clone(),
            connection: connection.into(),
            asked: change.asked.clone(),
            page: change.page.clone(),
            undo: change.undo.clone(),
            step: Step::Waiting,
            note: None,
            at: now,
        });
        Ok((id, true))
    }

    fn set(&self, id: &str, step: Step, note: Option<String>, now: i64) {
        let mut jobs = self.0.lock().expect("agent jobs");
        if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
            (job.step, job.note, job.at) = (step, note, now);
        }
    }

    fn show(&self, connection: &str, id: &str) -> Result<Value> {
        let jobs = self.0.lock().expect("agent jobs");
        let job = jobs
            .iter()
            .find(|job| job.id == id && job.connection == connection)
            .ok_or_else(|| {
                Error::bad_request(
                    "request-invalid",
                    "There is no such job. Finished ones are forgotten after an hour or when the server restarts: look at the app or virtual machine itself.",
                )
            })?;
        if job.step == Step::Refused {
            return Err(refused(job.note.clone().unwrap_or_default()));
        }
        let mut answer = json!({"job": job.id, "state": job.step.name(), "asked": job.asked});
        let fields = answer.as_object_mut().expect("a literal object");
        if let Some(note) = &job.note {
            fields.insert("note".into(), json!(note));
        }
        if job.step.open() {
            fields.insert("next".into(), json!("Ask get_job in a few seconds."));
        }
        if job.step == Step::Done {
            fields.extend(job.page.iter().map(|page| ("page".into(), json!(page))));
            fields.extend(job.undo.iter().map(|undo| ("undo".into(), json!(undo))));
        }
        Ok(answer)
    }
}

fn busy(text: String) -> Error {
    Error::new(StatusCode::CONFLICT, "busy", text)
}

fn refused(text: impl Into<String>) -> Error {
    Error::new(StatusCode::CONFLICT, "agent-refused", text)
}

fn page(app: InstalledApp) -> Option<String> {
    app.web_url.or(app.plain_url)
}

pub(super) async fn control_app(state: &AppState, app: &str, action: &str) -> Result<Change> {
    let now = look::app(state, app).await?;
    Ok(Change {
        params: json!({"id": app, "action": action}),
        asked: json!({"app": app, "action": action}),
        detail: format!("{action} {}", look::plain(&now.name)),
        page: page(now).filter(|_| action != "stop"),
        undo: match action {
            "start" => Some("control_app with stop".into()),
            "stop" => Some("control_app with start".into()),
            _ => None,
        },
        note: None,
    })
}

pub(super) async fn control_vm(state: &AppState, vm: &str, action: &str) -> Result<Change> {
    look::vm_exists(state, vm).await?;
    Ok(Change {
        params: json!({
            "name": vm,
            "action": if action == "restart" { "reboot" } else { action },
        }),
        asked: json!({"vm": vm, "action": action}),
        detail: format!("{action} {vm}"),
        page: Some(look::console(state, vm)),
        undo: match action {
            "start" => Some("control_vm with shutdown".into()),
            "shutdown" => Some(
                "control_vm with start, once get_vms says that it stopped: its system takes a moment and can ignore the request".into(),
            ),
            "pause" => Some("control_vm with resume".into()),
            "resume" => Some("control_vm with pause".into()),
            _ => None,
        },
        note: None,
    })
}

fn nothing() -> Error {
    Error::bad_request("request-invalid", "Say what to change.")
}

/// Everything the app has now, with only its limits changed: leaving out a
/// setting would take it away.
pub(super) async fn change_app(
    state: &AppState,
    app: &str,
    said: &HashMap<&'static str, Value>,
) -> Result<Change> {
    let now = look::app(state, app).await?;
    let mut advanced = now.advanced.clone().unwrap_or_else(|| json!({}));
    let (mut asked, mut undo) = (json!({"app": app}), Vec::new());
    let settings = advanced
        .as_object_mut()
        .ok_or_else(|| Error::internal("an app's settings are not an object"))?;
    for (name, setting) in [
        ("memoryLimitMb", "memoryMb"),
        ("processorLimitThousandths", "cpuMillicores"),
    ] {
        let Some(value) = said.get(name) else {
            continue;
        };
        let before = if *value == 0 {
            settings.remove(setting)
        } else {
            settings.insert(setting.into(), value.clone())
        };
        undo.push(format!("{name} {}", before.unwrap_or(json!(0))));
        asked[name] = value.clone();
    }
    if undo.is_empty() {
        return Err(nothing());
    }
    let storage: serde_json::Map<_, _> = now
        .storage
        .iter()
        .map(|(key, place)| (key.clone(), json!(place)))
        .collect();
    Ok(Change {
        params: json!({
            "id": app,
            "storage": storage,
            "gpu": now.gpu,
            "coral": now.coral.unwrap_or(false),
            "lanAddress": now.lan_address.clone().unwrap_or_default(),
            "advanced": advanced,
        }),
        asked,
        detail: format!("change {}", look::plain(&now.name)),
        page: page(now),
        undo: Some(format!("change_app with {}", undo.join(" and "))),
        note: None,
    })
}

pub(super) async fn update_app(state: &AppState, app: &str) -> Result<Change> {
    let now = look::app(state, app).await?;
    let own_image = now
        .advanced
        .as_ref()
        .is_some_and(|settings| settings["image"].is_string());
    Ok(Change {
        // New permissions stay for a person to accept.
        params: json!({"id": app}),
        asked: json!({"app": app, "update": now.update}),
        detail: format!("update {}", look::plain(&now.name)),
        page: page(now),
        undo: None,
        note: own_image.then_some(
            "A person chose this app's image, and it keeps that one. Only the rest was updated.",
        ),
    })
}

pub(super) async fn set_app_updates(state: &AppState, app: &str, updates: &str) -> Result<Change> {
    let now = look::app(state, app).await?;
    let undo = match now.update_policy {
        Some(AppUpdatePolicy::Notify) => "set_app_updates with notify",
        Some(AppUpdatePolicy::Auto) => "set_app_updates with auto",
        _ => "It was off before. A person can turn it off in the dashboard.",
    };
    Ok(Change {
        params: json!({"id": app, "policy": updates}),
        asked: json!({"app": app, "updates": updates}),
        detail: format!("change {}", look::plain(&now.name)),
        page: None,
        undo: Some(undo.into()),
        note: None,
    })
}

fn resize_memory(
    memory: &mut enzimos_server_protocol::VmMemory,
    mb: u64,
    starting: Option<u64>,
) -> Result<String> {
    let mut undo = format!("memoryMb {}", memory.max_bytes / MIB);
    let next = match starting {
        Some(start) if !memory.balloon || start > mb => {
            return Err(refused(
                "Starting memory needs a balloon and cannot exceed the maximum.",
            ));
        }
        Some(start) => start * MIB,
        None if memory.current_bytes == memory.max_bytes => mb * MIB,
        None => memory.current_bytes.min(mb * MIB),
    };
    if memory.balloon && (next < mb * MIB || memory.current_bytes != memory.max_bytes) {
        undo.push_str(&format!(
            " and startingMemoryMb {}",
            memory.current_bytes / MIB
        ));
    }
    memory.current_bytes = next;
    memory.max_bytes = mb * MIB;
    Ok(undo)
}

#[test]
fn undo_restores_starting_memory_after_lowering_the_limit() {
    let mut memory = enzimos_server_protocol::VmMemory {
        max_bytes: 4096 * MIB,
        current_bytes: 2048 * MIB,
        balloon: true,
        hugepages: false,
    };
    assert_eq!(
        resize_memory(&mut memory, 1024, None).unwrap(),
        "memoryMb 4096 and startingMemoryMb 2048"
    );
    resize_memory(&mut memory, 4096, Some(2048)).unwrap();
    assert_eq!(memory.current_bytes, 2048 * MIB);
    assert_eq!(memory.max_bytes, 4096 * MIB);
}

pub(super) async fn change_vm(
    state: &AppState,
    vm: &str,
    said: &HashMap<&'static str, Value>,
) -> Result<Change> {
    let mut config = look::vm(state, vm).await?.config;
    let (mut asked, mut undo) = (json!({"vm": vm}), Vec::new());
    let starting = said.get("startingMemoryMb").and_then(Value::as_u64);
    if let Some(mb) = said.get("memoryMb").and_then(Value::as_u64) {
        undo.push(resize_memory(&mut config.memory, mb, starting)?);
        asked["memoryMb"] = json!(mb);
        if let Some(start) = starting {
            asked["startingMemoryMb"] = json!(start);
        }
    } else if starting.is_some() {
        return Err(refused("Set memoryMb with startingMemoryMb."));
    }
    if let Some(count) = said.get("processors").and_then(Value::as_u64) {
        let (cpu, count) = (&mut config.cpu, count as u32);
        if !cpu.pinning.is_empty() {
            return Err(refused(
                "Its processors are tied to processors of the server. Ask the person to change them in the dashboard.",
            ));
        }
        undo.push(format!(
            "processors {}",
            cpu.sockets * cpu.cores * cpu.threads
        ));
        let each = (cpu.sockets * cpu.threads).max(1);
        if count.is_multiple_of(each) {
            cpu.cores = count / each;
        } else {
            (cpu.sockets, cpu.cores, cpu.threads) = (1, count, 1);
        }
        asked["processors"] = json!(count);
    }
    if let Some(starts) = said.get("startsWithServer").and_then(Value::as_bool) {
        undo.push(format!("startsWithServer {}", config.autostart.enabled));
        config.autostart.enabled = starts;
        asked["startsWithServer"] = json!(starts);
    }
    if undo.is_empty() {
        return Err(nothing());
    }
    Ok(Change {
        params: json!({"name": vm, "config": config}),
        asked,
        detail: format!("change {vm}"),
        page: Some(look::console(state, vm)),
        undo: Some(format!("change_vm with {}", undo.join(" and "))),
        note: None,
    })
}

async fn room_for_snapshot(state: &AppState, pool: &str, by_agents: usize) -> Result<()> {
    if by_agents >= SNAPSHOTS {
        return Err(refused(format!(
            "It has {by_agents} snapshots made by AI agents, and more aren't allowed. Ask the person to delete old ones in the dashboard."
        )));
    }
    if !look::has_room(state, pool).await? {
        return Err(refused(
            "Its pool is almost full, and a snapshot would keep deleted files in it. Ask the person to make room.",
        ));
    }
    Ok(())
}

const SNAPSHOT_UNDO: &str = "Only a person can delete it, in the dashboard.";

pub(super) async fn snapshot_folder(state: &AppState, folder: &str) -> Result<Change> {
    let by_agents = look::snapshots(state, folder)
        .await?
        .iter()
        .filter(|found| {
            found.snapshot.dataset == folder && found.snapshot.name.starts_with(SNAPSHOT_NAME)
        })
        .count();
    let pool = folder.split('/').next().unwrap_or_default();
    room_for_snapshot(state, pool, by_agents).await?;
    let at = jiff::Timestamp::from_second(state.now()).map_err(Error::internal)?;
    Ok(Change {
        params: json!({
            "dataset": folder,
            "name": format!("{SNAPSHOT_NAME}{}", at.strftime("%Y%m%d-%H%M%S")),
        }),
        asked: json!({"folder": folder}),
        detail: format!("snapshot {}", look::plain(folder)),
        page: None,
        undo: Some(SNAPSHOT_UNDO.into()),
        note: None,
    })
}

pub(super) async fn snapshot_vm(state: &AppState, asker: &Asker, vm: &str) -> Result<Change> {
    let now = look::vm(state, vm).await?;
    let by_agents = now
        .snapshots
        .iter()
        .filter(|snapshot| snapshot.label.starts_with(SNAPSHOT_LABEL))
        .count();
    room_for_snapshot(state, &now.config.pool, by_agents).await?;
    // Never words of the agent's choice: another one could take them for facts.
    let agent: String = holder(state, &asker.connection, server(AgentLevel::Everyday))
        .await?
        .agent
        .chars()
        .filter(|c| !c.is_control())
        .take(50)
        .collect();
    Ok(Change {
        params: json!({"name": vm, "label": format!("{SNAPSHOT_LABEL}{agent}")}),
        asked: json!({"vm": vm}),
        detail: format!("snapshot {vm}"),
        page: Some(look::console(state, vm)),
        undo: Some(SNAPSHOT_UNDO.into()),
        note: None,
    })
}

pub(super) fn job(state: &AppState, asker: &Asker, id: &str) -> Result<Value> {
    state.agent_jobs.show(&asker.connection, id)
}

pub(super) async fn start(
    state: &AppState,
    asker: &Asker,
    operation: &'static str,
    change: Change,
) -> Result<Value> {
    let now = state.now();
    let (id, new) = state.agent_jobs.take(&asker.connection, &change, now)?;
    if new {
        if let Err(e) = state.access_limits.check(
            format!("agent-changes:{}", asker.connection),
            now,
            CHANGES_A_MINUTE,
        ) {
            let text = "Too many changes. Wait a minute.";
            state
                .agent_jobs
                .set(&id, Step::Refused, Some(text.into()), now);
            return Err(Error {
                message: text.into(),
                ..e
            });
        }
        // On its own, so that a dropped call can't leave it half done.
        let (state, asker, job) = (state.clone(), asker.clone(), id.clone());
        let work = tokio::spawn(async move {
            let who = match holder(&state, &asker.connection, server(AgentLevel::Everyday)).await {
                Ok(who) => who,
                Err(e) => {
                    let note = Some(told(e));
                    state.agent_jobs.set(&job, Step::Refused, note, state.now());
                    return;
                }
            };
            let entry = AgentChange {
                actor: who.account,
                agent: who.agent,
                action: operation.into(),
                detail: change.detail,
                client: asker.client,
                outcome: "submitted",
            };
            let submitted = submit(&state, &asker.connection, &entry, &change.params).await;
            let (step, note) = match submitted {
                Ok(id) => {
                    let needs = needed(operation);
                    finish(&state, &asker.connection, needs, &job, id, entry).await
                }
                Err(e) => {
                    let outcome = Step::Refused.name();
                    record(&state, AgentChange { outcome, ..entry }).await;
                    (Step::Refused, Some(told(e)))
                }
            };
            let note = match step {
                Step::Done => change.note.map(str::to_owned),
                _ => note,
            };
            state.agent_jobs.set(&job, step, note, state.now());
        });
        let _ = tokio::time::timeout(PATIENCE, work).await;
    }
    state.agent_jobs.show(&asker.connection, &id)
}

pub(super) struct Holder {
    level: AgentLevel,
    pub(super) account: String,
    pub(super) agent: String,
}

pub(super) async fn holder(
    state: &AppState,
    connection: &str,
    needs: AgentAccess,
) -> Result<Holder> {
    let (now, connection) = (state.now(), connection.to_owned());
    state
        .store
        .run(move |conn| {
            let found = conn
                .query_row(
                    "SELECT * FROM agent_connections WHERE id = ?1 AND expires > ?2",
                    rusqlite::params![connection, now],
                    |r| {
                        Ok((
                            access_from(r)?,
                            r.get::<_, i64>("owner")?,
                            r.get::<_, Vec<u8>>("password")?,
                            r.get::<_, String>("name")?,
                        ))
                    },
                )
                .optional()?;
            let Some((access, owner, password, agent)) = found else {
                return Err(not_connected());
            };
            let account = store::account_by_id(conn, owner)?
                .filter(|account| in_good_standing(account, &password))
                .filter(|_| allows(access, needs))
                .ok_or_else(not_connected)?;
            Ok(Holder {
                level: access.level,
                account: account.name,
                agent,
            })
        })
        .await
}

pub(super) async fn record(state: &AppState, change: AgentChange) {
    let now = state.now();
    let kept = state
        .store
        .run(move |conn| store::audit_agent_change(conn, now, &change))
        .await;
    if let Err(e) = kept {
        tracing::error!(error = %e.message, "an agent's change is missing from the activity list");
    }
}

pub(super) async fn cancel(state: &AppState, id: &str) -> bool {
    let answer = state.system.call(Call::Cancel { id: id.into() }).await;
    answer
        .and_then(operations::operation)
        .is_ok_and(|operation| operation.state == OperationState::Cancelled)
}

/// Plans the change and submits it if the plan is one an agent may carry out.
/// Returns the operation's id, which the agent never sees.
async fn submit(
    state: &AppState,
    connection: &str,
    entry: &AgentChange,
    params: &Value,
) -> Result<String> {
    let id = operations::new_id();
    let operation = entry.action.as_str();
    let plan = Call::Plan {
        id: id.clone(),
        operation: operation.into(),
        params: params.clone(),
        actor: entry.actor.clone(),
    };
    let planned = operations::operation(state.system.call(plan).await?)?;
    // Access can have ended while the server was planning.
    let decision = match holder(state, connection, server(AgentLevel::Everyday)).await {
        Ok(who) => decide(who.level, operation, params, &planned.plan),
        Err(e) => {
            cancel(state, &id).await;
            return Err(e);
        }
    };
    if decision != Decision::Run {
        cancel(state, &id).await;
        return Err(refused(
            "An agent can't do this on its own. Ask the person to do it in the dashboard.",
        ));
    }
    if let Err(e) = remember(state, &id, connection, entry).await {
        cancel(state, &id).await;
        return Err(e);
    }
    let submitted = state
        .system
        .call(Call::Submit {
            id: id.clone(),
            plan_sha256: planned.plan_sha256,
        })
        .await;
    if let Err(e) = submitted {
        // Without an answer it may have been queued all the same.
        if cancel(state, &id).await || e.code != "internal" {
            forget(state, id).await;
            return Err(e);
        }
    }
    Ok(id)
}

async fn remember(state: &AppState, id: &str, connection: &str, entry: &AgentChange) -> Result<()> {
    let (id, connection, entry) = (id.to_owned(), connection.to_owned(), entry.clone());
    let (now, needs) = (state.now(), level_name(needed(&entry.action)));
    let keep = move |conn: &mut rusqlite::Connection| {
        let tx = conn.transaction()?;
        store::audit_agent_change(&tx, now, &entry)?;
        tx.execute(
            "INSERT INTO agent_changes
             (operation, connection, actor, agent, action, detail, client, needs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                id,
                connection,
                entry.actor,
                entry.agent,
                entry.action,
                entry.detail,
                entry.client,
                needs
            ],
        )?;
        tx.commit()?;
        Ok(())
    };
    state.store.run(keep).await
}

async fn forget(state: &AppState, id: String) {
    let gone = state
        .store
        .run(move |conn| Ok(conn.execute("DELETE FROM agent_changes WHERE operation = ?1", [id])?))
        .await;
    if let Err(e) = gone {
        tracing::warn!(error = %e.message, "a finished change of an agent is still kept");
    }
}

/// Goes on with the changes that were under way when this service stopped.
pub(crate) async fn resume(state: AppState) {
    let kept = state
        .store
        .run(|conn| {
            let mut all = conn.prepare("SELECT * FROM agent_changes")?;
            let rows = all.query_map([], |r| {
                let entry = AgentChange {
                    actor: r.get("actor")?,
                    agent: r.get("agent")?,
                    action: r.get("action")?,
                    detail: r.get("detail")?,
                    client: r.get("client")?,
                    outcome: "submitted",
                };
                let id: String = r.get("operation")?;
                let needs: String = r.get("needs")?;
                let needs = level_named(&needs).unwrap_or(AgentLevel::Manage);
                Ok((id, r.get::<_, String>("connection")?, needs, entry))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await;
    match kept {
        Ok(kept) => {
            for (id, connection, needs, entry) in kept {
                let state = state.clone();
                tokio::spawn(
                    async move { finish(&state, &connection, needs, "", id, entry).await },
                );
            }
        }
        Err(e) => tracing::error!(error = %e.message, "the changes of agents are out of sight"),
    }
}

/// Waits for the end of a submitted change and puts it in the activity list
/// if it didn't work.
async fn finish(
    state: &AppState,
    connection: &str,
    needs: AgentLevel,
    job: &str,
    id: String,
    entry: AgentChange,
) -> (Step, Option<String>) {
    let (step, note) = follow(state, connection, needs, job, id.clone()).await;
    if step != Step::Done {
        let outcome = step.name();
        record(state, AgentChange { outcome, ..entry }).await;
    }
    forget(state, id).await;
    (step, note)
}

/// Waits for the end of a submitted change, however long the server gives no answer.
/// One that hasn't begun when the agent's access ends never does.
async fn follow(
    state: &AppState,
    connection: &str,
    needs: AgentLevel,
    job: &str,
    id: String,
) -> (Step, Option<String>) {
    let mut silent = 0;
    let (step, note) = loop {
        match operations::status(state, id.clone()).await {
            Ok(operation) => {
                silent = 0;
                let step = match operation.state {
                    OperationState::Completed => return (Step::Done, None),
                    OperationState::Cancelled => return (Step::Cancelled, None),
                    OperationState::Failed => {
                        break (Step::Failed, "It didn't work. The dashboard says more.");
                    }
                    OperationState::Uncertain => {
                        break (
                            Step::Unknown,
                            "The server doesn't know whether it worked. Look before trying again.",
                        );
                    }
                    OperationState::Running => Step::Running,
                    OperationState::Planned | OperationState::Queued => {
                        let gone = holder(state, connection, server(needs)).await;
                        if gone.is_err_and(|e| e.code == "not-found") && cancel(state, &id).await {
                            return (Step::Cancelled, None);
                        }
                        Step::Waiting
                    }
                };
                state.agent_jobs.set(job, step, None, state.now());
            }
            Err(e) => {
                silent += 1;
                if silent >= SILENCE {
                    let note = "The server gave no answer. Look before trying again.";
                    if !matches!(e.code, "internal" | "unavailable") {
                        break (Step::Unknown, note);
                    }
                    // It can still be waiting, and must not begin once access has ended.
                    let now = state.now();
                    state
                        .agent_jobs
                        .set(job, Step::Unknown, Some(note.into()), now);
                }
            }
        }
        tokio::time::sleep(if silent < SILENCE { EACH } else { SELDOM }).await;
    };
    (step, Some(note.into()))
}

/// Why a change was refused. Only sentences known to hold nothing private:
/// others can name disks by their serial number.
fn told(e: Error) -> String {
    match e.code {
        "agent-refused" | "vm-state" | "vm-running" | "unchanged" | "no-change" | "not-found"
        | "vm-not-found" => look::plain(&e.message),
        "up-to-date" => "It already is the newest version.".into(),
        "permissions-expanded" | "storage-added" => {
            "The new version needs more than the app has now. Ask the person to update it in the dashboard.".into()
        }
        _ => "The server refused this. The dashboard says why.".into(),
    }
}
