//! A plan that saves everything, what is new included, except what somebody
//! left out.
use super::{
    ALL_TAG, Apps, FAILED, Job, Plan, Request, Result, Source, TAG, WHOLE, execute, own_folders,
    repository, storage,
};
use enzimos_server_protocol::PoolKind;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

/// How long copies are kept. Days without one don't count, and several on one
/// day count once, so a backup started by hand never pushes out a night.
pub(super) const KEEP: [&str; 6] = [
    "--keep-daily=7",
    "--keep-weekly=4",
    "--keep-monthly=12",
    "--group-by=host",
    "--dry-run",
    "--json",
];

/// Everything that is there, and everything that was and is only out of reach,
/// so that the backup can say what it missed.
pub(super) fn sources(
    apps: &Apps,
    req: &Request,
    found: &[Source],
    missed: &[String],
) -> (Vec<String>, HashMap<String, String>) {
    let state = apps.storage.workloads_checked().ok();
    let shares = state.iter().flat_map(|s| &s.shares);
    let left_out = |id: &str| req.plan.except.iter().any(|e| e == id);
    // Sharing a folder doesn't put it back.
    let hidden: HashSet<_> = shares
        .clone()
        .filter(|s| left_out(&format!("folder:{}", s.source)))
        .map(|s| format!("share:{}", s.name))
        .collect();
    let mut ids: BTreeSet<_> = found.iter().map(|s| s.id.clone()).collect();
    ids.extend(missed.iter().cloned());
    ids.insert("config".into());
    ids.extend(shares.clone().map(|s| format!("share:{}", s.name)));
    ids.extend(
        apps.installed()
            .iter()
            .map(|(a, _)| format!("app:{}", a.id)),
    );
    let own = crate::apps::custom::saved().ok();
    ids.extend(own.iter().flatten().map(|a| format!("custom:{}", a.id)));
    let there = |p: &storage::state::ManagedPool| match p.kind {
        PoolKind::Array => storage::array::whole(p),
        _ => storage::mounted_at(&format!("{}/{}", storage::POOL_ROOT, p.name)),
    };
    // What a pool holds that can't be read isn't known, so the pool is named.
    let mut away: Vec<_> = (state.iter().flat_map(|s| &s.pools))
        .filter(|p| !there(p))
        .map(|p| p.name.clone())
        .collect();
    let smart = storage::smart_pools::workloads::kept()
        .inspect_err(|e| tracing::error!(%e, "Smart Pools not listed for the backup"))
        .ok();
    let mut names = HashMap::new();
    if let Some((folders, waiting)) = &smart {
        away.extend(waiting.iter().cloned());
        names.extend(
            folders
                .iter()
                .map(|(id, n)| (format!("smart:{id}"), n.clone())),
        );
    }
    names.extend(
        away.iter()
            .map(|name| (format!("pool:{name}"), name.clone())),
    );
    ids.extend(names.keys().cloned());
    // Every pool must be there before a missing machine counts as deleted.
    let complete = away.is_empty() && state.is_some() && smart.is_some();
    let folders = state.as_ref().map(own_folders).unwrap_or_default();
    let shared = |f: &&String| shares.clone().any(|s| s.source == **f);
    let unshared = folders.iter().filter(|f| !shared(f));
    ids.extend(unshared.map(|f| format!("folder:{f}")));
    ids.extend(req.known.iter().filter_map(|id| {
        let (kind, name) = id.split_once(':')?;
        let still = match kind {
            "share" => state.is_none(),
            "app" => false,
            "custom" => own.is_none(),
            "folder" => {
                let shared = shares.clone().any(|s| s.source == name);
                !shared && (!complete || folders.iter().any(|f| f == name))
            }
            "vm" => !complete,
            // Deleted ones are not among those listed above.
            "smart" => smart.is_none(),
            "pool" => false,
            _ => true,
        };
        still.then(|| id.clone())
    }));
    ids.retain(|id| !left_out(id) && !hidden.contains(id));
    (ids.into_iter().collect(), names)
}

/// What the plan wants that is only out of reach because somebody has to unlock
/// their pool after every restart. That is meant to be, so it is no failure.
pub(super) fn resting(
    apps: &Apps,
    req: &Request,
    found: &[Source],
    missed: &[String],
) -> Vec<String> {
    let Ok(state) = apps.storage.workloads_checked() else {
        return Vec::new();
    };
    let reasons = apps.storage.runtime().locked_pools;
    let locked = |pool: &str| {
        reasons
            .get(pool)
            .is_some_and(|r| r == "manual-unlock-required")
    };
    // Where a VM was can't be read while its pool is away.
    let mut away = req.names.keys().filter_map(|id| id.strip_prefix("pool:"));
    let only_locked = away.clone().next().is_some() && away.all(locked);
    let installed = apps.installed();
    let own = crate::apps::custom::saved().unwrap_or_default();
    let pool_of = |id: &str| {
        let (kind, name) = id.split_once(':')?;
        let place = match kind {
            "share" => &state.shares.iter().find(|s| s.name == name)?.source,
            "app" => &installed.iter().find(|(a, _)| a.id == name)?.0.pool,
            "custom" => &own.iter().find(|a| a.id == name)?.pool,
            "folder" | "pool" => name,
            _ => return None,
        };
        place.split('/').next().map(str::to_owned)
    };
    let missing = (req.plan.sources.iter()).filter(|id| !found.iter().any(|s| s.id == **id));
    missing
        .filter(|id| match pool_of(id) {
            Some(pool) => locked(&pool),
            None => only_locked && id.starts_with("vm:") && !missed.contains(id),
        })
        .cloned()
        .collect()
}

pub(super) fn mark(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(id.as_bytes());
    format!("has-{}", data_encoding::HEXLOWER.encode(&hash[..12]))
}

/// Marks a copy with what it holds, whole. One without marks is never the last
/// good copy of anything.
pub(super) fn tags(saved: &[String]) -> String {
    marked(&format!("{TAG},{ALL_TAG}"), saved)
}

pub(super) fn marked(tags: &str, saved: &[String]) -> String {
    saved.iter().fold(tags.to_owned(), |mut tags, id| {
        tags.push(',');
        tags.push_str(&mark(id));
        tags
    })
}

pub(super) fn list_contents(cmd: &mut std::process::Command) {
    cmd.args([
        "--json",
        "snapshots",
        "--tag",
        ALL_TAG,
        "--tag",
        &format!("{TAG},{WHOLE}"),
    ]);
}

/// Older selections have no contents list. Their files remain browsable.
pub(super) fn described(copy: &Value) -> bool {
    tags_of(copy).any(|tag| tag == ALL_TAG || tag.starts_with("has-"))
}

/// Starts the marks of what a copy is kept for, whatever its age.
const KEPT: &str = "keep-";

fn kept_mark(id: &str) -> String {
    format!("{KEPT}{}-", data_encoding::HEXLOWER.encode(id.as_bytes()))
}

fn tags_of(copy: &Value) -> impl Iterator<Item = &str> {
    let tags = copy["tags"].as_array().into_iter().flatten();
    tags.filter_map(Value::as_str)
}

/// The names of what a copy is kept for.
pub(super) fn kept_for(copy: &Value) -> Vec<String> {
    let names = tags_of(copy).filter_map(|t| t.strip_prefix(KEPT)?.split_once('-'));
    let name = |(_, name): (&str, &str)| data_encoding::HEXLOWER.decode(name.as_bytes()).ok();
    let names = names.filter_map(name);
    names.filter_map(|n| String::from_utf8(n).ok()).collect()
}

/// Something that `run` was to bring back, and the copy that has it. No copy
/// is given once it is back.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Owed {
    pub(super) item: String,
    pub(super) name: String,
    pub(super) copy: String,
    pub(super) time: Value,
    pub(super) run: String,
}

/// Marks the copies that hold what didn't come back. The marks are in the
/// backup, so that they count for every server. They go once a new copy holds
/// what came back, never for something new with that name. Returns what is
/// settled.
pub(super) fn pin(
    job: &Job,
    p: &Plan,
    dir: &Path,
    owed: &[Owed],
    held: &dyn Fn(&Owed) -> bool,
) -> Result<Vec<String>> {
    let list = || -> Result<Vec<Value>> {
        let mut cmd = repository(p, dir)?;
        list_contents(&mut cmd);
        serde_json::from_slice(&execute(job, cmd, "thinning", None)?).map_err(|_| FAILED)
    };
    let settled = |o: &&Owed| !o.copy.is_empty() || held(o);
    let owed: Vec<_> = owed.iter().filter(settled).collect();
    // Every change of its marks gives a copy a new ID, but its time stays.
    let holds = |copy: &Value, o: &Owed| copy["id"] == *o.copy || copy["time"] == o.time;
    // The tags that a copy should have, if it has others.
    let change = |copy: &Value| {
        let mut tags: Vec<_> = tags_of(copy).map(str::to_owned).collect();
        for o in &owed {
            let mark = kept_mark(&o.item);
            if o.copy.is_empty() && copy["hostname"] == p.series {
                tags.retain(|t| !t.starts_with(&mark));
            } else if !o.copy.is_empty()
                && holds(copy, o)
                && !tags.iter().any(|t| t.starts_with(&mark))
            {
                tags.push(mark + &data_encoding::HEXLOWER.encode(o.name.as_bytes()));
            }
        }
        (!tags_of(copy).eq(tags.iter().map(String::as_str))).then_some(tags)
    };
    let copies = list()?;
    for o in owed.iter().filter(|o| !o.copy.is_empty()) {
        if !copies.iter().any(|c| holds(c, o)) {
            tracing::warn!(item = o.item, copy = o.copy, "the backup to keep is gone");
        }
    }
    let mut changed = false;
    for copy in &copies {
        if let Some(tags) = change(copy) {
            let mut cmd = repository(p, dir)?;
            let id = copy["id"].as_str().ok_or(FAILED)?;
            cmd.args(["tag", "--set", &tags.join(","), id]);
            execute(job, cmd, "retention", None)?;
            changed = true;
        }
    }
    // restic also ends well when it couldn't change a copy.
    if changed && list()?.iter().any(|c| change(c).is_some()) {
        return Err(FAILED);
    }
    Ok(owed.into_iter().map(|o| o.item.clone()).collect())
}

/// Everything that is whole in one of the copies.
pub(super) fn marks(copies: &[Value]) -> BTreeSet<&str> {
    let tags = copies.iter().flat_map(tags_of);
    tags.filter(|t| t.starts_with("has-")).collect()
}

/// The copies that broke off before it was known what is whole in them.
pub(super) fn broken_off(copies: &[Value]) -> HashSet<&str> {
    let broken = |copy: &&Value| !tags_of(copy).any(|t| t.starts_with("has-"));
    let copies = copies.iter().filter(broken);
    copies.filter_map(|copy| copy["id"].as_str()).collect()
}

/// The copies of the same things that can go: those older than the last `keep`
/// whole ones. Others may have broken off, so they neither count nor go before.
pub(super) fn outdated(copies: &[Value], keep: u16) -> Option<Vec<String>> {
    let time = |copy: &Value| copy["time"].as_str()?.parse::<jiff::Timestamp>().ok();
    let times: Vec<_> = copies.iter().map(time).collect::<Option<_>>()?;
    let whole = |copy: &Value| tags_of(copy).any(|t| t == WHOLE);
    let mut counted: Vec<_> = copies.iter().zip(&times).collect();
    counted.retain(|(copy, _)| whole(copy));
    counted.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
    let Some((_, oldest)) = counted.get(usize::from(keep).checked_sub(1)?) else {
        return Some(Vec::new());
    };
    let gone = copies
        .iter()
        .zip(&times)
        .filter(|(copy, time)| *time < oldest && !tags_of(copy).any(|tag| tag.starts_with(KEPT)));
    gone.map(|(copy, _)| Some(copy["id"].as_str()?.to_owned()))
        .collect()
}

/// The copies that can go, from what restic would remove: all but the last one
/// of anything, which stays also when that is long gone from the server.
pub(super) fn expendable(groups: &Value) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    let mut gone = Vec::new();
    for group in groups.as_array()? {
        let list = |key: &str| group[key].as_array().cloned().unwrap_or_default();
        let remove = list("remove");
        let mut all = list("keep");
        all.extend(remove.iter().cloned());
        let time = |s: &Value| s["time"].as_str()?.parse::<jiff::Timestamp>().ok();
        if all.iter().any(|s| time(s).is_none()) {
            return None;
        }
        all.sort_by_key(|s| std::cmp::Reverse(time(s)));
        for copy in all {
            let mut last = false;
            for mark in tags_of(&copy) {
                last |= mark.starts_with(KEPT);
                if mark.starts_with("has-") {
                    last |= seen.insert((group["host"].to_string(), mark.to_owned()));
                }
            }
            if !last && remove.iter().any(|r| r["id"] == copy["id"]) {
                gone.push(copy["id"].as_str()?.to_owned());
            }
        }
    }
    Some(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_unreadable_machine_is_not_waiting_for_another_pool_to_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().into(),
            storage: storage::state::StateFiles::new(
                dir.path().join("state"),
                dir.path().join("runtime"),
            ),
        };
        apps.storage
            .update_runtime(|state| {
                state
                    .locked_pools
                    .insert("vault".into(), "manual-unlock-required".into());
                Ok(())
            })
            .unwrap();
        let mut req = Request::default();
        req.names.insert("pool:vault".into(), "vault".into());
        req.plan.sources = vec!["vm:broken".into(), "vm:away".into()];
        assert_eq!(
            resting(&apps, &req, &[], &["vm:broken".into()]),
            ["vm:away"]
        );
    }

    #[test]
    fn selections_with_contents_are_restorable_and_keep_pending_restores() {
        let tags = marked(WHOLE, &["app:notes".into(), "vm:work".into()]);
        let mut old = json!({"tags":[WHOLE],"time":"2024-01-01T00:00:00Z","id":"old"});
        assert!(!described(&old));
        let next = json!({"tags":tags.split(',').collect::<Vec<_>>(),"time":"2024-01-02T00:00:00Z","id":"new"});
        assert!(described(&next));
        assert!(described(&json!({"tags":[ALL_TAG]})));
        old["tags"] = json!([WHOLE, "keep-one"]);
        assert!(outdated(&[old, next], 1).unwrap().is_empty());
    }

    #[test]
    fn a_copy_that_broke_off_never_replaces_a_whole_one() {
        let copy = |id: &str, day: u8, tags: &[&str]| json!({"id":id,"time":format!("2026-01-{day:02}T03:00:00+01:00"),"tags":tags});
        let mut copies = vec![
            copy("earlier", 1, &[TAG]),
            copy("a", 2, &[TAG, WHOLE]),
            copy("broken", 3, &[TAG]),
            copy("b", 4, &[TAG, WHOLE]),
        ];
        assert_eq!(outdated(&copies, 2).unwrap(), ["earlier"]);
        assert!(outdated(&copies, 3).unwrap().is_empty());
        copies.push(copy("c", 5, &[TAG, WHOLE]));
        assert_eq!(outdated(&copies, 2).unwrap(), ["earlier", "a", "broken"]);
    }

    #[test]
    fn the_last_copy_of_anything_stays() {
        let copy = |id: &str, day: u8, held: &[&str]| {
            let held: Vec<_> = held.iter().map(|s| (*s).to_owned()).collect();
            let tags = tags(&held);
            json!({"id":id,"time":format!("2026-01-{day:02}T03:00:00+01:00"),"tags":tags.split(',').collect::<Vec<_>>()})
        };
        // It didn't come back, and something new took its name.
        let mut kept = copy("kept", 1, &["share:Docs"]);
        let mark = kept_mark("share:Docs") + "446f6373";
        kept["tags"].as_array_mut().unwrap().push(json!(mark));
        assert_eq!(kept_for(&kept), ["Docs"]);
        let groups = json!([{"host":"server","keep":[copy("broken", 10, &[])],"remove":[
            kept,
            copy("d", 9, &["config", "share:Docs"]),
            copy("a", 1, &["config", "vm:old"]),
            copy("c", 3, &["config", "share:Docs"]),
            copy("b", 2, &["config", "vm:old", "share:Docs"]),
        ]}]);
        assert_eq!(expendable(&groups).unwrap(), ["c", "a"]);
    }
}

#[test]
#[ignore = "requires restic and a temporary directory on a managed pool"]
fn releasing_a_mark_keeps_the_other_servers_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let plan = Plan {
        kind: "local".into(),
        series: "one".into(),
        keep: 7,
        endpoint: path.join("repo").display().to_string(),
        password: "example for restore".into(),
        ..Plan::default()
    };
    let run = |args: &[&str]| {
        let out = repository(&plan, path)
            .unwrap()
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        out.stdout
    };
    run(&["init"]);
    std::fs::write(path.join("item"), "data").unwrap();
    let tags = format!("{ALL_TAG},{}41", kept_mark("app:a"));
    for host in ["one", "two"] {
        run(&["backup", "--host", host, "--tag", &tags, "item"]);
    }
    let owed = Owed {
        item: "app:a".into(),
        ..Owed::default()
    };
    pin(&Job::default(), &plan, path, &[owed], &|_| true).unwrap();
    let rows: Vec<Value> = serde_json::from_slice(&run(&["snapshots", "--json"])).unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(kept_for(&row).is_empty(), row["hostname"] == "one");
    }
}
