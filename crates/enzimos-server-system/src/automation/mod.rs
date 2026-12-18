pub mod authority;
pub mod cron;
pub mod scripts;

use authority::{DIR, Guard};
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
    #[serde(default)]
    id: String,
    #[serde(default)]
    generation: String,
    draft: Option<Draft>,
    #[serde(default)]
    code: String,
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
    fn overview(&self, guard: &Guard) -> Value {
        let rows:Vec<_>=self.scripts.values().map(|s|json!({
            "id":s.id,"generation":s.generation,"draft":s.draft,"armed":s.armed(guard),"digest":s.digest()
        })).collect();
        json!({"enabled":guard.state.enabled(),"scripts":rows,"zone":crate::timezone::name()})
    }
}

pub fn request(actor: &str, session: &str, raw: &str) -> io::Result<Value> {
    if raw.len() > 512 * 1024 || actor.len() > 128 || session.len() != 64 {
        return Err(io::Error::other("Invalid automation request"));
    }
    let req: Request =
        serde_json::from_str(raw).map_err(|_| io::Error::other("Invalid automation request"))?;
    let mut guard = Guard::open()?;
    if req.action == "disable" {
        guard.disable()?;
        return Ok(json!({"enabled":false}));
    }
    let mut library = Library::load()?;
    let mut selected = req.id.clone();
    match req.action.as_str() {
        "list" => return Ok(library.overview(&guard)),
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
            if s.draft.mode == Mode::Root && !guard.approve(&req.code, now())? {
                return Err(io::Error::other(
                    "Full access requires a fresh root authenticator code",
                ));
            }
            s.arm(actor, guard.state.epoch(), now())?;
        }
        _ => return Err(io::Error::other("Unknown automation action")),
    }
    guard.write("scripts.json", &library)?;
    Ok(json!({"selected":selected}))
}
