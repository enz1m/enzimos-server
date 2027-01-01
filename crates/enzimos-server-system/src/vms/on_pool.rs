//! The VMs that a pool's deletion takes with it.

use std::collections::BTreeSet;
use std::io::{ErrorKind, Read};
use std::path::Path;

use enzimos_server_protocol::{PoolKind, VmConfig};
use enzimos_server_vms::layout::{LIBRARY_MARKER, LIBRARY_PATH, POOL_ROOT, VmPaths};
use enzimos_server_vms::names::valid_vm_name;

use super::{CONNECT, Vms, effective_config, trust, virsh};
use crate::operation::Refusal;
use crate::safe_fs;
use crate::storage::{
    mounted_at, pool_mounted, run, state::ManagedPool, state::StateFiles, try_run,
};

const LIBRARY: &str = "vm-library";
const LIBRARY_UNIT: &str = "/etc/systemd/system/srv-vm\\x2dlibrary.mount";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct OnPool {
    /// VMs with their disks and settings on the pool, usable or not.
    pub vms: BTreeSet<String>,
    pub library: bool,
}

pub fn library(pool: &str) -> String {
    format!("{pool}/{LIBRARY}")
}

pub fn is_library(dataset: &str, pool: &str, mountpoint: &str) -> bool {
    dataset == library(pool) && mountpoint == LIBRARY_PATH
}

/// Mounts the library folder of a btrfs or Smart Pool at the library path, now and at every start.
pub fn bind_library(pool: &str) -> Result<(), Refusal> {
    let source = format!("{POOL_ROOT}/{}", library(pool));
    let only_when_open = crate::storage::mirror::only_when_open(&source);
    let unit = format!(
        "# Written by enzimOS Server.\n[Unit]\nDescription=enzimOS Server ISO library\nRequiresMountsFor={source}\n{only_when_open}\n[Mount]\nWhat={source}\nWhere={LIBRARY_PATH}\nType=none\nOptions=bind\n\n[Install]\nWantedBy=local-fs.target\n"
    );
    std::fs::write(LIBRARY_UNIT, unit).map_err(|e| Refusal("command-failed", e.to_string()))?;
    run("command-failed", "systemctl", &["daemon-reload"])?;
    run(
        "command-failed",
        "systemctl",
        &["enable", "--now", "srv-vm\\x2dlibrary.mount"],
    )?;
    Ok(())
}

/// Takes over the library of a pool that comes from another system disk, unless there is one.
pub fn adopt_library(pool: &str) {
    let dataset = library(pool);
    let named = safe_fs::open_dir(&Path::new(POOL_ROOT).join(&dataset))
        .and_then(|dir| safe_fs::open_file_beneath(&dir, Path::new(LIBRARY_MARKER)))
        .and_then(|file| std::io::read_to_string(file.take(1024)));
    if named.is_ok_and(|named| named.trim() == dataset)
        && !Path::new(LIBRARY_UNIT).exists()
        && !mounted_at(LIBRARY_PATH)
        && let Err(e) = bind_library(pool)
    {
        tracing::warn!(pool, %e, "the VM library of a pool can't be used");
    }
}

fn unreadable(what: impl std::fmt::Display, why: impl std::fmt::Display) -> Refusal {
    Refusal(
        "vms-unreadable",
        format!("the list of virtual machines can't be read, so nothing is deleted: {what}: {why}"),
    )
}

/// What the folder that holds a pool's VMs contains.
pub fn in_folder(root: &Path) -> Result<OnPool, Refusal> {
    let dir = root.join(trust::VMS);
    let fail = |e: std::io::Error| unreadable(dir.display(), e);
    let mut found = OnPool {
        library: root.join(LIBRARY).try_exists().map_err(fail)?,
        ..OnPool::default()
    };
    let entries = match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(found),
        entries => entries.map_err(fail)?,
    };
    for entry in entries {
        let name = entry.map_err(fail)?.file_name();
        let name = name.to_string_lossy();
        if valid_vm_name(&name) {
            found.vms.insert(name.into_owned());
        }
    }
    Ok(found)
}

/// The same from the names of a ZFS pool's datasets, which a locked pool shows too.
fn in_datasets(pool: &str, names: &str) -> OnPool {
    let vms = format!("{pool}/{}/", trust::VMS);
    OnPool {
        vms: names
            .lines()
            .filter_map(|n| n.strip_prefix(&vms))
            .filter(|n| valid_vm_name(n))
            .map(str::to_owned)
            .collect(),
        library: names.lines().any(|n| n == format!("{pool}/{LIBRARY}")),
    }
}

/// Forgets the VMs of deleted pools, here and in libvirt, so that their names
/// and disks are free again. VMs that weren't made here stay.
pub fn forget(storage: &StateFiles, deleted: impl Fn(&str) -> bool) {
    super::disks::forget(storage, &deleted);
    let Some(names) = try_run("virsh", &["-c", CONNECT, "-q", "list", "--all", "--name"]) else {
        return;
    };
    for name in names.lines().map(str::trim).filter(|n| !n.is_empty()) {
        let xml = try_run("virsh", &["-c", CONNECT, "dumpxml", "--inactive", name]);
        if xml.as_deref().and_then(pool_in).is_some_and(&deleted)
            && let Err(e) = virsh("vm-delete-failed", &["undefine", name, "--keep-nvram"])
        {
            tracing::warn!(vm = name, %e, "a VM of a deleted pool is still defined");
        }
    }
}

/// The VMs that are defined for a pool, whether or not it is open.
pub fn defined(pool: &str) -> Result<BTreeSet<String>, Refusal> {
    let names = virsh("vms-unreadable", &["list", "--all", "--name"])?;
    let mut found = BTreeSet::new();
    for name in names.lines().map(str::trim).filter(|n| !n.is_empty()) {
        let xml = virsh("vms-unreadable", &["dumpxml", "--inactive", name])?;
        if pool_in(&xml) == Some(pool) {
            found.insert(name.to_owned());
        }
    }
    Ok(found)
}

/// Removes the definitions of the VMs `names` of a pool that is no longer used here.
pub fn undefine(pool: &str, names: &[String]) -> Result<(), Refusal> {
    if names.is_empty() {
        return Ok(());
    }
    let defined = defined(pool)?;
    for name in names.iter().filter(|n| defined.contains(*n)) {
        virsh("vm-delete-failed", &["undefine", name, "--keep-nvram"])?;
    }
    Ok(())
}

fn pool_in(xml: &str) -> Option<&str> {
    let (_, rest) = xml.split_once("<enzim:vm pool=")?;
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest[1..].split_once(quote).map(|(pool, _)| pool)
}

/// What is on an ordinary pool. Nothing for one whose disks aren't open.
pub fn on(pool: &ManagedPool) -> Result<OnPool, Refusal> {
    let root = format!("{POOL_ROOT}/{}", pool.name);
    match pool.kind {
        PoolKind::Zfs => {
            let pools = run("vms-unreadable", "zpool", &["list", "-H", "-o", "name"])?;
            if !pools.lines().any(|p| p == pool.name) {
                return Ok(OnPool::default());
            }
            let names = run(
                "vms-unreadable",
                "zfs",
                &[
                    "list",
                    "-H",
                    "-o",
                    "name",
                    "-t",
                    "filesystem",
                    "-r",
                    &pool.name,
                ],
            )?;
            let mut found = in_datasets(&pool.name, &names);
            if pool_mounted(&pool.name) {
                let folder = in_folder(Path::new(&root))?;
                found.vms.extend(folder.vms);
                found.library |= folder.library;
            }
            Ok(found)
        }
        PoolKind::Btrfs if mounted_at(&root) => in_folder(Path::new(&root)),
        PoolKind::Btrfs | PoolKind::Array => Ok(OnPool::default()),
    }
}

pub(super) fn uses_library(config: &VmConfig) -> bool {
    config.cdroms.iter().any(|c| !c.iso.is_empty()) || config.pci.iter().any(|p| !p.rom.is_empty())
}

/// The VMs on other pools whose CD images or ROM files can go with the library on
/// one of the pools `gone`, and whether pools that aren't open can hold more.
/// `closed` are homes that wait to be opened.
pub fn library_users(
    storage: &StateFiles,
    gone: &[String],
    closed: &[String],
) -> Result<(Vec<String>, bool), Refusal> {
    if let Ok(dataset) = std::fs::read_to_string(Path::new(LIBRARY_PATH).join(LIBRARY_MARKER))
        && let Some((pool, _)) = dataset.trim().split_once('/')
        && !gone.iter().any(|g| g == pool)
    {
        return Ok(Default::default());
    }
    let mut hidden = closed.iter().any(|h| !gone.contains(h));
    storage.durable_checked()?;
    let mut users = Vec::new();
    for (pool, kind) in Vms::system(storage.clone()).pools() {
        if gone.contains(&pool) {
            continue;
        }
        if !pool_mounted(&pool) {
            hidden = true;
            continue;
        }
        let found = in_folder(&Path::new(POOL_ROOT).join(&pool))?;
        if trust::root_state(&pool) != trust::Root::Trusted {
            // Those have to be imported before they can use anything.
            continue;
        }
        for name in found.vms {
            let paths = VmPaths::new(kind, &pool, &name);
            // One that can't be read may use the library, and keeps its disks.
            if effective_config(&paths, || trust::read_config(&paths))
                .map_or(true, |config| uses_library(&config))
            {
                users.push(name);
            }
        }
    }
    users.sort();
    Ok((users, hidden))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_vms_made_here_name_their_pool() {
        let ours = "<metadata>\n <enzim:vm pool='tank' os='linux'/>\n</metadata>";
        assert_eq!(pool_in(ours), Some("tank"));
        assert_eq!(pool_in(&ours.replace('\'', "\"")), Some("tank"));
        assert_eq!(pool_in("<title>tank</title>"), None);
    }

    #[test]
    fn every_vm_on_a_pool_is_listed_or_the_review_is_refused() {
        let pool = tempfile::tempdir().unwrap();
        assert_eq!(in_folder(pool.path()).unwrap(), OnPool::default());
        for dir in ["vms/router", "vms/desk", "vms/.snapshots", LIBRARY] {
            std::fs::create_dir_all(pool.path().join(dir)).unwrap();
        }
        let both = OnPool {
            vms: ["desk", "router"].map(String::from).into(),
            library: true,
        };
        assert_eq!(in_folder(pool.path()).unwrap(), both);
        let names = "tank\ntank/vms\ntank/vms/desk\ntank/vms/router\ntank/vm-library\ntank/vms2/no";
        assert_eq!(in_datasets("tank", names), both);

        std::fs::remove_dir_all(pool.path().join("vms")).unwrap();
        std::fs::write(pool.path().join("vms"), "").unwrap();
        assert_eq!(in_folder(pool.path()).unwrap_err().0, "vms-unreadable");
    }
}
