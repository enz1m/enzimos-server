//! Sets an own app up on its data again, both from a backup. Its definition
//! is checked like that of a new app.
use super::{
    Image, Request, Result, Secrets, Stack, State, change_guard, kept::Kept, lock, propose, put,
    registry, status, storage, supervise,
};
use crate::apps::{self, Apps};
use crate::storage::{POOL_ROOT, state::StateFiles};
use enzimos_server_apps::custom::{Kind, reference, sha};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// Images can be large, and an app is tried three times.
const PATIENCE: Duration = Duration::from_secs(3600);

#[derive(Deserialize)]
struct Saved {
    stack: Stack,
    users: BTreeMap<String, u32>,
    images: BTreeMap<String, Image>,
    secrets: Secrets,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Back {
    Runs,
    /// Somebody has to look through what it may use, or give it full access to the server again.
    Approve,
    Stopped,
}

pub(crate) fn saved_name(config: &Value) -> Option<String> {
    Saved::deserialize(config).ok().map(|s| s.stack.name)
}

pub(super) fn recreate(
    id: &str,
    pool: &str,
    config: &Value,
    db: &mut State,
) -> Result<(super::Plan, Secrets, Kept)> {
    if db.apps.contains_key(id) {
        return Err("The app or its kept data changed. Choose the backup again".into());
    }
    let mut saved = Saved::deserialize(config).map_err(|_| "Missing app definition")?;
    saved.stack.pool = pool.into();
    if db.kept.get(id).is_none_or(Kept::lost) {
        new_home(id, &saved.stack, db)?;
    }
    let wanted = Request {
        stack: Some(saved.stack),
        secrets: saved.secrets,
        kept: id.into(),
        ..Request::default()
    };
    let (mut plan, secrets) = propose(wanted, db, Some(&saved.images), true)?;
    // The backup fills folders that may not exist yet.
    plan.confirmed_reuse = storage::owned_data_mounts(&plan.stack)
        .into_values()
        .flatten()
        .collect();
    if plan.images != saved.images {
        return Err("Review the matching images before restoring data".into());
    }
    let kept = super::kept::find(db, id)?;
    if kept.storage_id != plan.kept {
        return Err(super::refusal::KEPT_GONE.into());
    }
    Ok((plan, secrets, kept))
}

/// Notes an empty place on the chosen pool as the data that the app left. Its
/// services get new users: the old ones can still have access to folders.
fn new_home(id: &str, stack: &Stack, db: &mut State) -> Result<()> {
    if !super::is_id(id) {
        return Err("Invalid app".into());
    }
    stack.validate()?;
    let apps = Apps::system(StateFiles::system());
    let dataset = format!("{}/app-{id}", stack.pool);
    let root = format!("{POOL_ROOT}/{dataset}");
    if Path::new(&root).exists() {
        apps::adopt_dataset(&apps, &stack.pool, &dataset)
    } else {
        apps::create_dataset(&apps, &stack.pool, &dataset, &root)
    }
    .map_err(|e| e.1)?;
    let kept = Kept::returned(id, stack, BTreeMap::new())?;
    if !kept.is_empty() {
        return Err("This pool already holds data of this app. Delete it on the Apps page or choose another pool".into());
    }
    db.kept.insert(id.into(), kept);
    db.save(&lock()?)
}

/// The image a service ran with, if its registry still has it.
pub(super) fn image(wanted: &str, then: &Image) -> Option<Image> {
    let (registry, repository, tag) = reference(wanted).ok()?;
    let exact = format!("{registry}/{repository}@{}", then.index);
    let mut image = registry::resolve(sha(&then.index).then_some(&exact)?).ok()?;
    image.reference = tag;
    Some(image)
}

pub(crate) fn uses(saved: &Value) -> Vec<Value> {
    let Ok(stack) = Stack::deserialize(&saved["stack"]) else {
        return Vec::new();
    };
    let mut uses = Vec::new();
    let mut add = |kind: &str, name: &str, write: Option<bool>| {
        let new = json!({"kind":kind,"name":name,"write":write});
        if !uses.contains(&new) {
            uses.push(new);
        }
    };
    for service in stack.services.values() {
        add("image", &service.image, None);
        for m in &service.mounts {
            match m.kind {
                Kind::Data => {}
                Kind::Share => add("folder", &m.source, Some(!m.read_only)),
                Kind::Host => add("server", &m.source, Some(!m.read_only)),
            }
        }
        for port in service.ports.iter().filter(|p| !p.host_ip.is_loopback()) {
            add("port", &port.published.to_string(), None);
        }
        for device in &service.devices {
            add("device", device, None);
        }
        for (kind, may) in [
            ("everything", service.privileged),
            ("root", service.root_user),
            ("network", service.host_network),
            ("programs", service.host_pid || service.host_ipc),
        ] {
            if may {
                add(kind, "", None);
            }
        }
        let command = service.entrypoint.iter().chain(&service.command).flatten();
        let command = command.cloned().collect::<Vec<_>>().join(" ");
        if !command.is_empty() {
            add("command", &command, None);
        }
        // A value can be a password.
        let variables = service.environment.keys().chain(&service.secrets);
        let variables = variables.cloned().collect::<Vec<_>>().join(", ");
        if !variables.is_empty() {
            add("variables", &variables, None);
        }
    }
    if let Some(lan) = &stack.lan {
        add("address", &lan.address.to_string(), None);
    }
    uses
}

/// Sets the app up on the data that lies on `pool`, or tries once more after
/// it didn't start, and waits until it runs or gives up.
pub(crate) fn bring(
    id: &str,
    pool: &str,
    saved: &Value,
    agreed: bool,
    check: impl Fn() -> std::result::Result<(), &'static str>,
) -> Result<Back> {
    let work = change_guard()?;
    let mut db = State::read()?;
    let waits = match db.apps.get_mut(id) {
        Some(there) => {
            let waits = !agreed || there.plan.stack.full();
            let stopped = matches!(there.status.as_str(), "stopped" | "Stopping");
            if stopped && !there.desired && !waits {
                return Ok(Back::Runs);
            }
            if !there.desired && !waits {
                there.desired = true;
                there.attempts = 0;
                there.status = "preparing".into();
                db.save(&lock()?)?;
            }
            waits
        }
        None => {
            let mut saved: Saved =
                Saved::deserialize(saved).map_err(|_| "The saved app is damaged")?;
            saved.stack.pool = pool.into();
            let waits = !agreed || saved.stack.full();
            let users = free_users(&db, id, saved.users);
            let kept = Kept::returned(id, &saved.stack, users)?;
            db.kept.insert(id.into(), kept);
            db.save(&lock()?)?;
            let wanted = Request {
                stack: Some(saved.stack),
                secrets: saved.secrets,
                kept: id.into(),
                ..Request::default()
            };
            let (plan, secrets) = propose(wanted, &db, Some(&saved.images), false)?;
            check()?;
            let kept = super::kept::offer(&db, id, &plan.stack)?;
            put(
                &mut db,
                plan,
                secrets,
                Some(kept),
                String::new(),
                !waits,
                None,
            )?;
            waits
        }
    };
    drop(work);
    if waits {
        return Ok(Back::Approve);
    }
    let since = Instant::now();
    std::thread::spawn(supervise);
    loop {
        let db = State::read()?;
        let app = db.apps.get(id).ok_or("App removed")?;
        if app.desired && status::state(&app.status, false)["code"] == "running" {
            return Ok(Back::Runs);
        }
        if !app.desired && !app.cleanup_pending || since.elapsed() > PATIENCE {
            return Ok(Back::Stopped);
        }
        check()?;
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// The users its files belong to, unless somebody else has them by now.
fn free_users(db: &State, id: &str, saved: BTreeMap<String, u32>) -> BTreeMap<String, u32> {
    let apps = db.apps.iter().map(|(id, r)| (id, &r.plan.users));
    let kept = db.kept.iter().map(|(id, k)| (id, &k.users));
    let others = apps.chain(kept).filter(|(other, _)| *other != id);
    let mut used: BTreeSet<_> = others
        .flat_map(|(_, users)| users.values())
        .copied()
        .collect();
    let mut free = saved;
    free.retain(|_, uid| storage::APP_USERS.contains(uid) && used.insert(*uid));
    free
}

/// Notes data that came back without its app, as it was removed before.
pub(crate) fn keep(id: &str, pool: &str, saved: &Value) -> Result<()> {
    let Ok(saved) = Kept::deserialize(&saved["kept"]) else {
        return Ok(());
    };
    let _work = change_guard()?;
    let mut db = State::read()?;
    let users = free_users(&db, id, saved.users.clone());
    let kept = Kept::returned_alone(id, pool, saved, users)?;
    db.kept.insert(id.into(), kept);
    db.save(&lock()?)
}

pub(crate) fn there(id: &str) -> Result<bool> {
    Ok(State::read()?.apps.contains_key(id))
}

#[test]
fn what_a_backup_wants_an_app_to_use_is_told() {
    let saved = json!({"stack":{"version":1,"name":"Notes","pool":"tank","dataGib":1,"lan":null,"services":{"web":{
        "image":"example.org/notes:1","memoryMib":64,"pids":64,"cpus":1,"scratchMib":16,"privileged":true,
        "mounts":[{"kind":"data","source":"d","target":"/d","readOnly":false},{"kind":"host","source":"/etc","target":"/e","readOnly":false}],
        "ports":[{"hostIp":"127.0.0.1","published":81,"target":80,"protocol":"tcp"},{"hostIp":"0.0.0.0","published":82,"target":80,"protocol":"tcp"}]}}}});
    let uses = uses(&saved);
    let uses = uses
        .iter()
        .map(|u| (u["kind"].as_str().unwrap(), u["name"].as_str().unwrap()));
    assert_eq!(
        uses.collect::<Vec<_>>(),
        [
            ("image", "example.org/notes:1"),
            ("server", "/etc"),
            ("port", "82"),
            ("everything", "")
        ]
    );
}
