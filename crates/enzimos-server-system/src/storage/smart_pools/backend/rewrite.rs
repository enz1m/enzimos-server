//! A file rewrite commits forward. The shorter access-change transaction
//! still protects each of its two publication changes independently.
use super::super::{Folder, IntentMount, Result, Store, invalid, require, writers};
use super::{Operation, StateFiles, Value, json};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

const WAIT: &str = "Access is still being changed.";

#[derive(Serialize, Deserialize)]
pub(super) struct Rewrite {
    ticket: String,
    installation: String,
    folder: String,
    volume: String,
    epoch: u64,
    previous: BTreeMap<String, (String, bool)>,
    users: BTreeMap<String, String>,
    editors: BTreeSet<String>,
    previous_versions: Option<bool>,
    withdrawn: Option<u64>,
}

fn permissions(folder: &Folder) -> BTreeMap<String, (String, bool)> {
    folder
        .grants
        .iter()
        .map(|g| {
            (
                g.account_uid.clone(),
                (g.name_at_grant.clone(), g.edit == Some(true)),
            )
        })
        .collect()
}

pub(in super::super) fn path(pool: &str, id: &str) -> String {
    format!("pools/{pool}/access-rewrite-{id}")
}

pub(super) fn waiting(s: &Store, pool: &str, id: &str) -> Result<bool> {
    require(crate::operation::valid_id(id), "invalid folder")?;
    s.journal.exists(&path(pool, id))
}

fn key(pool: &str, id: &str) -> (String, String) {
    (pool.into(), format!("rewrite-{id}"))
}

// The operation releases Store while walking the tree. Neither a refresh
// nor another request may start a second walk in that interval.
static ACTIVE: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
struct Walk(String);
impl Walk {
    fn begin(pool: &str, folder: &str) -> Result<Self> {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        require(!active.contains_key(folder), WAIT)?;
        active.insert(folder.into(), pool.into());
        Ok(Self(folder.into()))
    }
}
impl Drop for Walk {
    fn drop(&mut self) {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

pub(crate) fn show(status: &mut Value) {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    for pool in status["pools"].as_array_mut().into_iter().flatten() {
        let Some(id) = pool["pool"].as_str().map(str::to_owned) else {
            continue;
        };
        if super::super::go_back::checking(&id) {
            pool["recovery"] = json!({"pool":id,"revision":pool["revision"],"job":pool["job"]["id"],"lifecycle":pool["recordState"],"action":"changing",
                "reason":"The server is checking the disk that is left before the pool goes on.",
                "prerequisite":"This can take long when there are many files. Nothing is changed until it is done. If the server restarts before that, the check starts again. Other pools work as usual.",
                "effect":"The server goes on by itself."});
        }
        if let Some(folders) = pool
            .pointer_mut("/inventory/folders")
            .and_then(Value::as_array_mut)
        {
            for f in folders
                .iter_mut()
                .filter(|f| f["id"].as_str().and_then(|f| active.get(f)) == Some(&id))
            {
                f["changingAccess"] = json!(true);
            }
        }
    }
}

pub(super) fn guard(s: &Store, pool: &str, params: &Value, share: bool) -> Result<()> {
    let Some(id) = params["folder"]
        .as_str()
        .filter(|id| crate::operation::valid_id(id))
    else {
        return Ok(());
    };
    if waiting(s, pool, id)? {
        require(
            share
                && params["expectedGrants"].is_array()
                && !ACTIVE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(id),
            WAIT,
        )?;
    }
    Ok(())
}

pub(super) fn ticket(s: &Store, pool: &str, id: &str) -> Result<Value> {
    if !waiting(s, pool, id)? {
        return Ok(Value::Null);
    }
    // A record that can't be read must not keep a new decision out.
    let previous: Result<Rewrite> = s.journal.single(&path(pool, id));
    Ok(previous.map_or(json!("unreadable"), |p| json!(p.ticket)))
}

pub(super) fn withdrew(s: &Store, pool: &str, id: &str) -> Result<()> {
    let mut task: Rewrite = s.journal.single(&path(pool, id))?;
    task.withdrawn = Some(s.access_revision(id)?);
    task.save(s, pool)
}

pub(super) fn start(
    op: &Operation,
    s: Store,
    priority: Option<writers::priority::Lease<'static>>,
    pool: &str,
    folder: &Folder,
    users: BTreeMap<String, String>,
    params: &Value,
) -> Result<Value> {
    let _walk = Walk::begin(pool, &folder.id)?;
    writers::settled(key(pool, &folder.id), false);
    let task = Rewrite {
        ticket: super::super::nonce()?,
        installation: s.installation().into(),
        folder: folder.id.clone(),
        volume: folder.subvolume_uuid.clone(),
        epoch: s.grant_epoch()?,
        previous: permissions(folder),
        users,
        editors: params
            .get("editors")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(invalid)?
            .unwrap_or_default(),
        previous_versions: params["previousVersions"].as_bool(),
        withdrawn: folder
            .grants
            .is_empty()
            .then(|| s.access_revision(&folder.id))
            .transpose()?,
    };
    super::super::readiness::check_enabled(&task.users)?;
    let superseding = waiting(&s, pool, &folder.id)?;
    task.save(&s, pool)?;
    if superseding {
        return Ok(json!({"pool":pool,"folder":folder.id,"pending":true}));
    }
    task.run(op, s, priority, pool)
}

impl Rewrite {
    fn save(&self, s: &Store, pool: &str) -> Result<()> {
        s.journal.replace(&path(pool, &self.folder), self)
    }

    fn finish(&self, s: &Store, pool: &str) -> Result<Value> {
        s.journal.consume(&path(pool, &self.folder))?;
        Ok(json!({"pool":pool,"folder":self.folder,"readOnly":self.editors.is_empty()}))
    }

    fn run(
        mut self,
        op: &Operation,
        mut s: Store,
        priority: Option<writers::priority::Lease<'static>>,
        pool: &str,
    ) -> Result<Value> {
        require(
            s.installation() == self.installation,
            "installation changed",
        )?;
        require(s.access_change(pool)?.is_none(), WAIT)?;
        let (_, layout) = s.ready(pool)?;
        let f = layout
            .folders
            .iter()
            .find(|f| {
                f.id == self.folder && f.subvolume_uuid == self.volume && f.retained_until.is_none()
            })
            .ok_or_else(|| invalid("folder changed"))?;
        // A crash after publication but before clearing the record must
        // never withdraw a completed grant or overwrite a later decision.
        let revision = s.access_revision(&self.folder)?;
        if self.withdrawn.is_some_and(|r| revision != r)
            || (!f.grants.is_empty() && permissions(f) != self.previous)
        {
            return self.finish(&s, pool);
        }
        let revoked = s.revoked_since(self.epoch)?;
        self.users.retain(|uid, _| !revoked.contains(uid));
        self.editors.retain(|n| self.users.values().any(|u| u == n));
        super::super::readiness::check_enabled(&self.users)?;
        let mut params = json!({"pool":pool,"folder":self.folder,
            "principals":self.users,"users":self.users.values().collect::<Vec<_>>(),
            "expectedGrants":[]});
        if !self.editors.is_empty() {
            params["editors"] = json!(self.editors);
        }
        if let Some(show) = self.previous_versions {
            params["previousVersions"] = json!(show);
        }
        super::super::readiness::validate(&layout, &params)?;
        let plan = json!({"params":params,"rewriteEpoch":self.epoch,"withdrawn":self.withdrawn});
        let (s, priority) = op.replace_people(s, priority, &plan, &self.folder)?;

        if self.users.is_empty() {
            return self.finish(&s, pool);
        }
        op.share(s, priority, &plan, &self.folder, &self.users)?;
        self.finish(&Store::for_dispatch(op.mount.clone())?, pool)
    }
}

pub(in super::super) fn resume(s: &Store, mount: &IntentMount, pool: &str) -> bool {
    let scan = key(pool, "scan");
    if !writers::due(&scan) {
        return true;
    }
    let ids = match s.journal.rewrites(pool) {
        Ok(ids) => {
            writers::settled(scan, false);
            ids
        }
        Err(e) => {
            failed(scan, &e);
            return true;
        }
    };
    for id in &ids {
        let k = key(pool, id);
        if writers::due(&k)
            && let Err(e) = launch(s, mount, pool, id, k.clone())
        {
            failed(k, &e);
        }
    }
    !ids.is_empty()
}

fn failed(k: (String, String), e: &crate::operation::Refusal) {
    tracing::warn!(pool = k.0, folder = k.1, %e, "folder access will be retried");
    writers::settled(k, true);
}

fn launch(s: &Store, mount: &IntentMount, pool: &str, id: &str, k: (String, String)) -> Result<()> {
    let Ok(walk) = Walk::begin(pool, id) else {
        return Ok(());
    };
    let task: Rewrite = s.journal.single(&path(pool, id))?;
    require(task.folder == id, "wrong folder")?;
    if s.access_change(pool)?.is_some() {
        return Ok(());
    }
    let op = Operation::new("smart-folder-share", mount, &StateFiles::system());
    std::thread::Builder::new()
        .name("folder-access".into())
        .spawn(move || {
            let _walk = walk;
            let result = op
                .take_again()
                .and_then(|(s, priority)| task.run(&op, s, priority, &k.0));
            match result {
                Err(e) => failed(k, &e),
                Ok(_) => writers::settled(k, false),
            }
        })
        .map_err(super::super::unavailable)?;
    Ok(())
}

#[test]
fn damaged_rewrite_backs_off_without_stopping_the_next_pool() {
    use super::super::{nonce, tests::setup};
    let (_dir, mut s, pool, _, _, _) = setup();
    let next = s.new_pool().unwrap();
    let id = nonce().unwrap();
    s.journal.replace(&path(&pool, &id), &false).unwrap();
    let mount = IntentMount {
        filesystem_uuid: String::new(),
        subvolume_id: 0,
    };
    assert!(resume(&s, &mount, &pool));
    assert!(!writers::due(&key(&pool, &id)));
    assert!(!resume(&s, &mount, &next));
    assert_eq!(ticket(&s, &pool, &id).unwrap(), "unreadable");
}
