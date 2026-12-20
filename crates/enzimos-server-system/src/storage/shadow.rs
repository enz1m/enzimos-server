//! Samba requires reversible UTC names, while retention and replication own the actual names.
use super::{
    POOL_ROOT, shares, snapshots,
    state::{ShareConfig, StateFiles},
};
use crate::operation::Refusal;
use enzimos_server_protocol::PoolKind;
use std::{collections::BTreeMap, fs, os::unix::fs::symlink, path::Path};

pub(super) const ROOT: &str = "/run/enzimos-shadow";

pub(super) fn enabled(share: &ShareConfig) -> bool {
    !share.read_only
        && share.previous_versions.unwrap_or(true)
        && share
            .source
            .split_once('/')
            .is_some_and(|(pool, dataset)| super::valid_name(pool) && super::valid_name(dataset))
}

pub(super) fn sync(state: &StateFiles) -> Result<(), Refusal> {
    refresh(state, &shares::eligible_shares(state)?)
}

pub(super) fn refresh(state: &StateFiles, shares: &[ShareConfig]) -> Result<(), Refusal> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let durable = state.durable_checked()?;
    for share in shares.iter().filter(|s| enabled(s)) {
        let Some((pool, dataset)) = share.source.split_once('/') else {
            continue;
        };
        let base = match durable
            .pools
            .iter()
            .find(|p| p.name == pool)
            .map(|p| p.kind)
        {
            Some(PoolKind::Zfs) => format!("{}/.zfs/snapshot", share.path),
            Some(PoolKind::Btrfs) => format!("{POOL_ROOT}/{pool}/.snapshots/{dataset}"),
            _ => continue,
        };
        let entries = snapshots::list_snapshots(&durable, &share.source);
        reconcile(&Path::new(ROOT).join(&share.source), &base, entries)
            .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    }
    Ok(())
}

pub(super) fn timestamps(mut entries: Vec<(String, i64)>) -> BTreeMap<String, String> {
    entries.sort_by_key(|(name, ts)| (*ts, name.clone()));
    let mut aliases = BTreeMap::new();
    for (name, mut ts) in entries {
        if name.starts_with('.') || crate::files::valid_name(&name).is_err() {
            continue;
        }
        while aliases.contains_key(&ts) {
            ts = ts.saturating_add(1);
        }
        if jiff::Timestamp::from_second(ts).is_ok() {
            aliases.insert(ts, name);
        }
    }
    aliases
        .into_iter()
        .map(|(ts, path)| {
            let stamp = jiff::Timestamp::from_second(ts)
                .unwrap()
                .strftime("@GMT-%Y.%m.%d-%H.%M.%S")
                .to_string();
            (stamp, path)
        })
        .collect()
}

fn reconcile(dir: &Path, base: &str, entries: Vec<(String, i64)>) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let wanted = timestamps(entries);
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_symlink()
            && !wanted.contains_key::<str>(entry.file_name().to_string_lossy().as_ref())
        {
            fs::remove_file(entry.path())?;
        }
    }
    for (name, snapshot) in wanted {
        let target = format!("{base}/{snapshot}");
        let link = dir.join(name);
        if fs::read_link(&link).is_ok_and(|p| p == Path::new(&target)) {
            continue;
        }
        let tmp = dir.join(".next");
        if tmp.is_symlink() {
            fs::remove_file(&tmp)?;
        }
        symlink(target, &tmp)?;
        fs::rename(tmp, link)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_handle_collisions_and_pruning() {
        let dir = tempfile::tempdir().unwrap();
        reconcile(
            dir.path(),
            "snapshots",
            vec![("a".into(), 1), ("b".into(), 1), ("../escape".into(), 2)],
        )
        .unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        reconcile(dir.path(), "snapshots", vec![("b".into(), 1)]).unwrap();
        let links = fs::read_dir(dir.path())
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(links.len(), 1);
        assert!(links[0].file_name().to_string_lossy().starts_with("@GMT-"));
        assert_eq!(
            fs::read_link(links[0].path()).unwrap(),
            Path::new("snapshots/b")
        );
    }
}
