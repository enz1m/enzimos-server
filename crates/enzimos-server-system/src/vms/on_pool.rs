//! The VMs that a pool's deletion takes with it.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use enzimos_server_protocol::{PoolKind, VmConfig};
use enzimos_server_vms::layout::{LIBRARY_MARKER, LIBRARY_PATH, POOL_ROOT, VmPaths};
use enzimos_server_vms::names::valid_vm_name;

use super::{CONNECT, Vms, effective_config, trust, virsh};
use crate::operation::Refusal;
use crate::storage::{
    mounted_at, pool_mounted, run, state::ManagedPool, state::StateFiles, try_run,
};

/// The dataset or subvolume with the images, below its pool.
const LIBRARY: &str = "vm-library";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct OnPool {
    /// VMs with their disks and settings on the pool, usable or not.
    pub vms: BTreeSet<String>,
    /// Whether a library of images is there.
    pub library: bool,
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

/// The same from the names of a ZFS pool's datasets, which a locked pool
/// shows too.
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

/// The pool that a domain made here keeps its files on.
fn pool_in(xml: &str) -> Option<&str> {
    let (_, rest) = xml.split_once("<enzim:vm pool=")?;
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest[1..].split_once(quote).map(|(pool, _)| pool)
}

/// What is on an ordinary pool. Nothing for a btrfs pool that isn't open,
/// which its review says.
pub fn on(pool: &ManagedPool) -> Result<OnPool, Refusal> {
    let root = format!("{POOL_ROOT}/{}", pool.name);
    match pool.kind {
        PoolKind::Zfs => {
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

fn uses_library(config: &VmConfig) -> bool {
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
        // The library in use is another one.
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
        // A VM without a readable configuration is lost all the same.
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
