//! A plan that saves everything, what is new included, except what somebody
//! left out.
use super::{ALL_TAG, Apps, Request, Source, TAG, own_folders, storage};
use enzimos_server_protocol::PoolKind;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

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
pub(super) fn resting(apps: &Apps, req: &Request, found: &[Source]) -> Vec<String> {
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
            None => only_locked && id.starts_with("vm:"),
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
    let marks: Vec<_> = saved.iter().map(|id| mark(id)).collect();
    format!("{TAG},{ALL_TAG},{}", marks.join(","))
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
            let marks = copy["tags"].as_array().into_iter().flatten();
            let mut last = false;
            for mark in marks.filter_map(Value::as_str) {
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
    fn the_last_copy_of_anything_stays() {
        let copy = |id: &str, day: u8, held: &[&str]| {
            let held: Vec<_> = held.iter().map(|s| (*s).to_owned()).collect();
            let tags = tags(&held);
            json!({"id":id,"time":format!("2026-01-{day:02}T03:00:00+01:00"),"tags":tags.split(',').collect::<Vec<_>>()})
        };
        let groups = json!([{"host":"server","keep":[copy("broken", 10, &[])],"remove":[
            copy("d", 9, &["config", "share:Docs"]),
            copy("a", 1, &["config", "vm:old"]),
            copy("c", 3, &["config", "share:Docs"]),
            copy("b", 2, &["config", "vm:old", "share:Docs"]),
        ]}]);
        assert_eq!(expendable(&groups).unwrap(), ["c", "a"]);
    }
}
