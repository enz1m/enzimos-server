pub mod authority;
pub mod cron;
mod grants;
mod runner;
pub mod scripts;
pub mod terminal;

use authority::{DIR, Guard};
pub(crate) use grants::{ACCESS_OFF, WRONG_CODE};
use scripts::{Draft, Library, Mode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: String,
    mode: Option<Mode>,
    container: Option<String>,
    #[serde(default)]
    input: String,
    #[serde(default)]
    rows: u16,
    #[serde(default)]
    cols: u16,
    #[serde(default)]
    id: String,
    #[serde(default)]
    generation: String,
    draft: Option<Draft>,
    #[serde(default)]
    code: String,
    #[serde(default)]
    challenge: String,
}

impl Library {
    fn load() -> io::Result<Self> {
        match std::fs::read(Path::new(DIR).join("scripts.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| io::Error::other("Script library unavailable")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    fn overview(&self, guard: &Guard, actor: &str) -> Value {
        let time = now();
        let rows:Vec<_>=self.scripts.values().map(|s|json!({
            "next":cron::Schedule::parse(&s.draft.cron,&s.draft.zone).and_then(|c|c.next(time,s.last.as_deref())),
            "id":s.id,"generation":s.generation,"draft":s.draft,"armed":s.armed(guard),"digest":s.digest()
        })).collect();
        json!({"actor":actor,"enabled":guard.state.enabled(),"scripts":rows,"zone":crate::timezone::name()})
    }
}

use std::sync::atomic::{AtomicBool, Ordering};
static RECONCILED: AtomicBool = AtomicBool::new(false);
pub fn request(actor: &str, session: &str, raw: &str) -> io::Result<Value> {
    if raw.len() > 512 * 1024 || actor.len() > 128 || session.len() != 64 {
        return Err(io::Error::other("Invalid automation request"));
    }
    if serde_json::from_str::<Value>(raw).ok().is_some_and(|v| {
        v["action"]
            .as_str()
            .is_some_and(|a| a.starts_with("custom-"))
    }) {
        if !RECONCILED.load(Ordering::Acquire) {
            return Err(io::Error::other("App recovery pending"));
        }
        return crate::apps::custom::request(actor, session, raw).map_err(io::Error::other);
    }
    let req: Request =
        serde_json::from_str(raw).map_err(|_| io::Error::other("Invalid automation request"))?;
    if !RECONCILED.load(Ordering::Acquire) && !matches!(req.action.as_str(), "disable" | "logout") {
        return Err(io::Error::other("Automation recovery pending"));
    }
    let mut guard = Guard::open()?;
    if req.action == "logout" {
        grants::cancel(session)
    }
    let subject = if let Some(id) = &req.container {
        if req.action != "terminal-open" || req.mode != Some(Mode::Root) {
            return Err(io::Error::other(
                "Container consoles require interactive approval",
            ));
        }
        crate::apps::containers::shell_subject(id)?
    } else {
        "interactive".into()
    };
    if req.action == "terminal-open"
        && req.mode == Some(Mode::Root)
        && let Some(challenge) = grants::check(&mut guard, &req, actor, session, subject.clone())?
    {
        return Ok(json!({"challenge":challenge}));
    }
    if req.action.starts_with("terminal-") || req.action == "logout" {
        return terminal::handle(&mut guard, actor, session, req, &subject);
    }
    if req.action == "disable" {
        guard.disable()?;
        guard.audit(actor, "disable", "full-access", "off")?;
        return Ok(json!({"enabled":false}));
    }
    let mut library = Library::load()?;
    if matches!(req.action.as_str(), "arm" | "run") {
        let s = library.current(&req.id, &req.generation)?;
        if s.draft.mode == Mode::Root
            && let Some(challenge) = grants::check(&mut guard, &req, actor, session, s.digest())?
        {
            return Ok(json!({"challenge":challenge}));
        }
    }
    let mut selected = req.id.clone();
    match req.action.as_str() {
        "history" => {
            return Ok(json!(
                runner::History::load()?
                    .runs
                    .into_iter()
                    .filter(|r| r.script == req.id)
                    .collect::<Vec<_>>()
            ));
        }
        "stop" => {
            if !runner::History::load()?
                .runs
                .iter()
                .any(|r| r.id == req.id && r.status == "running")
            {
                return Err(io::Error::other("Run is not active"));
            }
            runner::stop(&req.id)?;
            return Ok(json!({}));
        }
        "run" => {
            let s = library.current(&req.id, &req.generation)?;
            return Ok(json!({"run":runner::start(&guard,s,actor,"manual")?}));
        }
        "list" => return Ok(library.overview(&guard, actor)),
        "save" => {
            selected = library.save(
                &req.id,
                &req.generation,
                req.draft.ok_or_else(|| io::Error::other("Missing draft"))?,
            )?
        }
        "delete" => {
            library.current(&req.id, &req.generation)?;
            library.scripts.remove(&req.id);
        }
        "disarm" => {
            let s = library.current(&req.id, &req.generation)?;
            s.approval = None;
            s.generation = scripts::id()?;
        }
        "arm" => {
            let s = library.current(&req.id, &req.generation)?;
            s.arm(actor, guard.state.epoch(), now())?;
        }
        _ => return Err(io::Error::other("Unknown automation action")),
    }
    let subject = library
        .scripts
        .get(&selected)
        .map(|s| s.digest())
        .unwrap_or(selected.clone());
    guard.audit(actor, &req.action, &subject, "accepted")?;
    guard.write("scripts.json", &library)?;
    Ok(json!({"selected":selected}))
}

pub fn reconcile() -> io::Result<()> {
    runner::stop_orphans()?;
    let g = Guard::open()?;
    let mut history = runner::History::load()?;
    for run in &mut history.runs {
        if run.status == "running" {
            // The units are bound to this service. A crash can leave a claim,
            // never a reason to run the same occurrence again.
            run.status = "interrupted".to_owned();
        }
    }
    history.save(&g)?;
    RECONCILED.store(true, Ordering::Release);
    Ok(())
}

pub fn tick() -> io::Result<()> {
    let guard = Guard::open()?;
    let mut lib = Library::load()?;
    let time = now();
    for key in lib.scripts.keys().cloned().collect::<Vec<_>>() {
        let script = lib.scripts.get_mut(&key).unwrap();
        if script.armed(&guard)
            && let Some(minute) = script.due(time)
        {
            script.last = Some(minute);
            let revision = script.clone();
            guard.write("scripts.json", &lib)?;
            if !crate::update::automation_ready() {
                let actor = &revision.approval.as_ref().unwrap().actor;
                let mut history = runner::History::load()?;
                history.record(
                    &revision,
                    actor,
                    "cron",
                    "missed: boot not confirmed or recovery pending",
                )?;
                history.save(&guard)?;
                guard.audit(actor, "cron", &revision.digest(), "missed")?;
                continue;
            }
            let _ = runner::start(
                &guard,
                &revision,
                &revision.approval.as_ref().unwrap().actor,
                "cron",
            );
        }
    }
    Ok(())
}

pub(crate) fn approve_app(
    guard: &mut Guard,
    actor: &str,
    session: &str,
    revision: String,
    challenge: &str,
    code: &str,
) -> io::Result<Option<String>> {
    let request: Request =
        serde_json::from_value(json!({"action":"custom-apply","challenge":challenge,"code":code}))?;
    grants::check(guard, &request, actor, session, revision)
}

pub struct FailuresQuery;

fn summarize_scheduled_failures(library: &Library, runs: &[runner::Run]) -> Value {
    let mut items = Vec::new();
    for script in library.scripts.values() {
        let mut consecutive: u64 = 0;
        let mut latest_id: Option<&str> = None;
        let mut latest_status: Option<&str> = None;
        let mut latest_started: i64 = 0;
        for run in runs
            .iter()
            .filter(|r| r.script == script.id && r.trigger == "cron")
        {
            if run.status == "running" {
                continue;
            }
            if latest_id.is_none() {
                latest_id = Some(&run.id);
                latest_status = Some(&run.status);
                latest_started = run.started;
            }
            if run.status == "exit 0" {
                break;
            }
            consecutive += 1;
        }
        items.push(json!({
            "id": script.id,
            "name": script.draft.name,
            "consecutiveFailures": consecutive,
            "latestRunId": latest_id,
            "latestStatus": latest_status,
            "latestStarted": latest_started,
        }));
    }
    json!({ "scripts": items })
}

impl crate::query::Query for FailuresQuery {
    fn name(&self) -> &'static str {
        "automation-failures"
    }
    fn run(&self, _params: &Value) -> std::result::Result<Value, crate::operation::Refusal> {
        let library = Library::load().unwrap_or_default();
        let history = runner::History::load().unwrap_or_default();
        Ok(summarize_scheduled_failures(&library, &history.runs))
    }
}
