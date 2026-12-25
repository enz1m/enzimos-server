//! The encrypted cache disk of an Unraid server, used as it is.
//!
//! Unraid keeps each of its other pools in `config/pools/NAME.cfg` on the
//! flash drive. Only a disk named there is offered: any other encrypted disk
//! can belong to something else. It is one LUKS partition that holds a Btrfs
//! file system. Adopted, it is an ordinary encrypted Btrfs pool with the
//! passphrase it has. Nothing on it is formatted, moved or deleted.

use std::path::Path;

use enzimos_server_protocol::{
    DiskRole, ImportCandidate, ImportKind, PoolKind, PoolLayout, ShareAccess, StorageDisk,
};
use serde_json::{Value, json};

use super::import::{ImportDisk, check_import_identities, import_disk};
use super::state::{LuksMember, ManagedPool, ShareConfig, StateFiles};
use super::{POOL_ROOT, inventory, mirror, param_str, pool_crypto, pools, run, shares, unraid};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::safe_fs;

/// Folders that Docker, apps and VMs keep their own data in. They get no
/// share.
const PRIVATE: [&str; 3] = ["appdata", "system", "domains"];

/// An Unraid pool of one encrypted Btrfs disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheConfig {
    pub name: String,
    /// The disk as Unraid names it (`MODEL_SERIAL`).
    pub disk: String,
    /// The Btrfs file system's UUID.
    pub uuid: String,
}

/// Reads `config/pools/NAME.cfg`; none when it isn't a single encrypted Btrfs
/// disk.
pub fn parse_pool_cfg(name: &str, text: &str) -> Option<CacheConfig> {
    let value = |key: &str| {
        text.lines()
            .filter_map(|l| l.trim().split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.trim().trim_matches('"').to_owned())
            .filter(|v| !v.is_empty() && v != "-")
    };
    let more_disks = text.lines().any(|l| {
        l.trim()
            .strip_prefix("diskId.")
            .and_then(|l| l.split_once('='))
            .is_some_and(|(_, v)| !["", "-"].contains(&v.trim().trim_matches('"')))
    });
    (!more_disks && value("diskFsType").as_deref() == Some("luks:btrfs"))
        .then(|| {
            Some(CacheConfig {
                name: name.to_owned(),
                disk: value("diskId")?,
                uuid: value("diskUUID").unwrap_or_default(),
            })
        })
        .flatten()
}

/// The import offered for each connected cache disk.
pub fn candidates(inventory: &[StorageDisk]) -> Vec<ImportCandidate> {
    inventory
        .iter()
        .filter_map(|d| match &d.role {
            DiskRole::UnraidCache { pool, unlocked, .. } => Some(ImportCandidate {
                id: format!("unraid-cache-{pool}"),
                kind: ImportKind::UnraidCache,
                name: pool.clone(),
                import_name: pool.clone(),
                disks: vec![d.disk.id.clone()],
                untouched_disks: Vec::new(),
                importable: true,
                notes: Vec::new(),
                imported: false,
                shares: Vec::new(),
                missing: Vec::new(),
                encrypted: true,
                unlocked: unlocked.clone(),
                locked_datasets: Vec::new(),
            }),
            _ => None,
        })
        .collect()
}

/// `cache-adopt`: `{candidate, name, access: [{user, level}]}`.
pub struct CacheAdopt {
    pub state: StateFiles,
}

impl Provider for CacheAdopt {
    fn name(&self) -> &'static str {
        "cache-adopt"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "candidate")?;
        let name = param_str(params, "name")?;
        pools::check_name(name)?;
        let access = shares::parse_access(params)?;
        let durable = self.state.durable_checked()?;
        pools::check_name_free(&durable, name)?;
        let inventory = inventory::gather(&durable)?;
        let disk = inventory
            .iter()
            .find(|d| matches!(&d.role, DiskRole::UnraidCache { pool, .. } if format!("unraid-cache-{pool}") == id))
            .ok_or_else(|| Refusal("import-not-found", id.to_owned()))?;
        usable(disk)?;
        Ok(json!({
            "candidate": id,
            "name": name,
            "path": format!("{POOL_ROOT}/{name}"),
            "disks": [import_disk(disk)],
            "access": access,
            "adoptsCache": true,
            "stepIds": ["cache-check", "cache-mount", "cache-shares"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || adopt(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// The disk's open mapping and the file system's expected UUID.
fn usable(disk: &StorageDisk) -> Result<(String, &str), Refusal> {
    let DiskRole::UnraidCache { unlocked, uuid, .. } = &disk.role else {
        return Err(Refusal(
            "plan-stale",
            format!("{} changed since the plan", disk.disk.model),
        ));
    };
    if disk.by_id.is_empty() {
        return Err(Refusal("disk-no-identity", disk.disk.model.clone()));
    }
    if disk.identity_shared {
        return Err(super::erase::shared_identity(disk));
    }
    if unlocked != "read-write" {
        return Err(Refusal(
            "locked",
            "unlock the encrypted disks for adoption with the Unraid passphrase first".into(),
        ));
    }
    Ok((unraid::mapper_name(&disk.disk.serial), uuid))
}

/// Checks that the open disk holds the one Btrfs file system it should, and
/// returns its UUID.
fn check_contents(mapping: &str, expected: &str) -> Result<String, Refusal> {
    let shown = run(
        "not-importable",
        "btrfs",
        &["inspect-internal", "dump-super", mapping],
    )?;
    let field = |name: &str| {
        shown
            .lines()
            .filter_map(|l| l.split_once(char::is_whitespace))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.trim().to_owned())
            .unwrap_or_default()
    };
    let uuid = field("fsid");
    if field("num_devices") != "1" {
        return Err(Refusal(
            "not-importable",
            "it uses more than one disk, which can't be adopted yet".into(),
        ));
    }
    if uuid.is_empty() || (!expected.is_empty() && !expected.eq_ignore_ascii_case(&uuid)) {
        return Err(Refusal(
            "not-importable",
            "what is on the disk is not what the Unraid flash drive says".into(),
        ));
    }
    Ok(uuid)
}

fn adopt(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let name = param_str(plan, "name")?.to_owned();
    pools::check_name(&name)?;
    let disks: Vec<ImportDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    let access: Vec<ShareAccess> =
        serde_json::from_value(plan["access"].clone()).unwrap_or_default();
    let [planned] = disks.as_slice() else {
        return Err(Refusal("plan-invalid", "disks".into()));
    };
    if access.iter().any(|a| !shares::valid_user(&a.user)) {
        return Err(Refusal("plan-invalid", "access".into()));
    }
    progress("cache-check");
    let durable = state.durable_checked()?;
    pools::check_name_free(&durable, &name)?;
    let inventory = inventory::gather(&durable)?;
    check_import_identities(&disks, &inventory)?;
    let disk = inventory
        .iter()
        .find(|d| d.disk.id == planned.id)
        .ok_or_else(|| Refusal("plan-stale", planned.model.clone()))?;
    durable.refuse_vm_disk(disk)?;
    let (opened, expected) = usable(disk)?;
    let uuid = check_contents(&format!("/dev/mapper/{opened}"), expected)?;
    let partition = format!("{}-part1", disk.by_id);
    let luks_uuid = run("command-failed", "cryptsetup", &["luksUUID", &partition])?
        .trim()
        .to_owned();
    let member = LuksMember {
        id: disk.disk.id.clone(),
        by_id: partition,
        mapper: pool_crypto::mapper_name(&name, &luks_uuid),
        luks_uuid,
    };
    let pool = ManagedPool {
        name: name.clone(),
        kind: PoolKind::Btrfs,
        layout: PoolLayout::Single,
        disks: vec![disk.disk.id.clone()],
        uuid,
        datasets: Vec::new(),
        array: None,
        encrypted: true,
        tpm_auto_unlock: false,
        pool_guid: String::new(),
        luks_members: vec![member.clone()],
    };
    progress("cache-mount");
    run(
        "mount-failed",
        "dmsetup",
        &["rename", &opened, &member.mapper],
    )?;
    let _ = super::try_run("udevadm", &["settle"]);
    let device = format!("/dev/mapper/{}", member.mapper);
    let shared = mirror::mount_directly(&pool, mirror::OPTIONS, &[device]).and_then(|()| {
        progress("cache-shares");
        record(state, &pool, &access)
    });
    let names = match shared {
        Ok(names) => names,
        Err(e) => {
            // Locked again, as before it was unlocked.
            let path = format!("{POOL_ROOT}/{name}");
            let _ = super::try_run("umount", &[&path]);
            let _ = std::fs::remove_dir(&path);
            mirror::close_mapper(&member.mapper);
            return Err(e);
        }
    };
    shares::apply(state)?;
    Ok(json!({ "pool": name, "shares": names }))
}

/// Saves the pool, with a share for each of its folders that isn't private.
fn record(
    state: &StateFiles,
    pool: &ManagedPool,
    access: &[ShareAccess],
) -> Result<Vec<String>, Refusal> {
    let held = super::smart_pools::names::hold()?;
    let mut taken = super::smart_pools::names::taken(state)?;
    taken.extend(state.durable_checked()?.shares.into_iter().map(|s| s.name));
    let root = safe_fs::open_dir(Path::new(&format!("{POOL_ROOT}/{}", pool.name)))
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    let group = nix::unistd::Group::from_name(shares::GROUP)
        .ok()
        .flatten()
        .ok_or_else(|| Refusal("share-config-failed", "Missing share group".into()))?;
    let mut new_shares = Vec::new();
    for folder in folders(&pool.name) {
        if PRIVATE.iter().any(|p| folder.eq_ignore_ascii_case(p)) {
            continue;
        }
        // The array can have a folder with the same name.
        let wanted = super::import::share_name(&folder, &[]);
        let base = match wanted {
            Some(name) if taken.contains(&name) => format!("{folder}-{}", pool.name),
            _ => folder.clone(),
        };
        let Some(share) = super::import::share_name(&base, &taken) else {
            continue;
        };
        let fd = safe_fs::open_dir_beneath(&root, Path::new(&folder))
            .map_err(|e| Refusal("command-failed", format!("{folder}: {e}")))?;
        nix::unistd::fchown(&fd, None, Some(group.gid))
            .and_then(|()| {
                nix::sys::stat::fchmod(&fd, nix::sys::stat::Mode::from_bits_truncate(0o2770))
            })
            .map_err(|e| Refusal("share-config-failed", format!("{folder}: {e}")))?;
        taken.push(share.clone());
        let source = format!("{}/{folder}", pool.name);
        new_shares.push(ShareConfig {
            name: share,
            path: format!("{POOL_ROOT}/{source}"),
            source,
            read_only: false,
            access: access.to_vec(),
            groups: vec![],
            nfs: None,
            time_machine: None,
            previous_versions: Some(false),
            recycle_days: 0,
            guest: None,
        });
    }
    // A power cut must not leave recorded shares whose folders refuse everyone.
    rustix::fs::syncfs(&root).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let names = new_shares.iter().map(|s| s.name.clone()).collect();
    state.update_durable(|s| {
        s.pools.push(pool.clone());
        s.shares.extend(new_shares);
        s.shares.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    })?;
    drop(held);
    Ok(names)
}

/// Whether `path` is a folder on the adopted cache while its disk is open.
/// Unraid's folders are ordinary ones, no subvolumes.
pub fn shows(pool: &ManagedPool, path: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let [member] = pool.luks_members.as_slice() else {
        return false;
    };
    let root = format!("{POOL_ROOT}/{}", pool.name);
    let mounted = super::try_run("findmnt", &["-n", "-o", "SOURCE", "--mountpoint", &root])
        .is_some_and(|source| source.trim() == format!("/dev/mapper/{}", member.mapper));
    let folder = std::fs::symlink_metadata(path).ok().filter(|m| m.is_dir());
    pool.is_adopted_cache()
        && mounted
        && Path::new(path).starts_with(&root)
        && folder.is_some_and(|f| std::fs::metadata(&root).is_ok_and(|r| r.dev() == f.dev()))
}

/// The top-level folders that came with an adopted cache, sorted.
fn folders(pool: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(format!("{POOL_ROOT}/{pool}"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| super::array::folder_name(n))
        .collect();
    names.sort();
    names
}

/// Whether `dataset` (`pool/folder`) is a folder that came with an adopted
/// cache.
pub fn has_folder(pool: &ManagedPool, dataset: &str) -> bool {
    pool.is_adopted_cache()
        && dataset
            .strip_prefix(&format!("{}/", pool.name))
            .is_some_and(|folder| folders(&pool.name).iter().any(|f| f == folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_encrypted_btrfs_disk_is_a_cache_to_adopt() {
        let cfg = "diskFsType=\"luks:btrfs\"\ndiskUUID=\"eed0\"\ndiskFsProfile=\"single\"\n\
                   diskId=\"Model_1TB_S1\"\ndiskIdSlot=\"-\"\ndiskId.1=\"\"\n";
        assert_eq!(
            parse_pool_cfg("cache", cfg),
            Some(CacheConfig {
                name: "cache".into(),
                disk: "Model_1TB_S1".into(),
                uuid: "eed0".into(),
            })
        );
        let two = cfg.replace("diskId.1=\"\"", "diskId.1=\"Model_1TB_S2\"");
        assert_eq!(parse_pool_cfg("cache", &two), None);
        assert_eq!(
            parse_pool_cfg("cache", &cfg.replace("luks:btrfs", "zfs")),
            None
        );
        assert_eq!(
            parse_pool_cfg("cache", &cfg.replace("Model_1TB_S1", "")),
            None
        );
    }
}
