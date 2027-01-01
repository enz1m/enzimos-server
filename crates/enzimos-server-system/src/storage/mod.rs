//! Storage: disk inventory, pools, read-only imports, shares and snapshots.
//!
//! Pool creation accepts only empty disks. Imports stay read-only. Writing
//! a foreign filesystem requires an explicit unassigned-device mount.

pub mod access;
pub mod adopt;
pub mod array;
pub mod backups;
pub(crate) mod btrfs_mounts;
pub mod burnin;
pub mod cache;
pub mod closed;
pub mod encryption;
pub mod erase;
pub mod error_time;
pub mod file_rights;
pub mod groups;
pub mod health;
pub mod import;
pub mod inventory;
pub mod keyed;
pub mod layout;
pub mod lvm;
pub mod mirror;
pub mod mounts;
pub mod nfs;
pub mod pool_crypto;
pub mod pools;
pub mod queries;
pub mod release;
pub mod replace;
pub mod set_aside;
mod shadow;
pub mod shares;
pub mod silent;
pub mod smart;
pub mod smart_pools;
pub mod snapshots;
pub mod state;
pub mod unraid;
pub mod unreadable;
pub mod way;
pub mod zfs_keys;
pub mod zfs_older;
pub mod zfs_return;

use std::process::Command;

use crate::operation::Refusal;

/// Where pools are mounted.
pub const POOL_ROOT: &str = "/srv/pools";
/// Where imported storage is mounted, read-only. Gone after a reboot.
pub const IMPORT_ROOT: &str = "/run/enzimos-server/import";

static ZPOOL_IMPORT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Two `zpool import` at the same time miss pools and disks of each other, so each waits for its
/// turn. One that hangs on a disk doesn't hold up the others for good.
fn import_turn(program: &str, args: &[&str]) -> Option<std::sync::MutexGuard<'static, ()>> {
    if program != "zpool" || args.first() != Some(&"import") {
        return None;
    }
    let start = std::time::Instant::now();
    loop {
        match ZPOOL_IMPORT.try_lock() {
            Ok(turn) => return Some(turn),
            Err(std::sync::TryLockError::Poisoned(turn)) => return Some(turn.into_inner()),
            Err(_) if start.elapsed() >= silent::LIMIT => return None,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}

pub fn run(code: &'static str, program: &str, args: &[&str]) -> Result<String, Refusal> {
    tracing::debug!(program, ?args, "running");
    let _turn = import_turn(program, args);
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| Refusal(code, format!("{program}: {e}")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else if matches!(program, "zpool" | "zfs") && !zfs_loaded() {
        Err(Refusal(
            ZFS_NOT_LOADED,
            "the kernel module is missing".into(),
        ))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(Refusal(
            code,
            format!("{program} {}: {}", args.join(" "), stderr.trim()),
        ))
    }
}

pub const ZFS_NOT_LOADED: &str = "zfs-not-loaded";

/// With Secure Boot on, the kernel refuses the ZFS module when its key isn't
/// enrolled.
pub fn zfs_loaded() -> bool {
    std::path::Path::new("/sys/module/zfs").exists()
}

/// When memory runs out, the kernel stops this program first, not the service.
pub fn stop_first(child: &std::process::Child) {
    let _ = std::fs::write(format!("/proc/{}/oom_score_adj", child.id()), "900");
}

/// Writes what was just made in `folder` to its disks. Btrfs and arrays return
/// before that, and a power cut could still undo what is said to be done.
/// An array needs its `pool`: the merged view doesn't pass this on.
pub fn settle(pool: Option<&state::ManagedPool>, folder: &std::path::Path) -> Result<(), Refusal> {
    let sync = |path: &std::path::Path| {
        crate::safe_fs::open_dir(path)
            .and_then(|dir| Ok(rustix::fs::syncfs(&dir)?))
            .map_err(|e| Refusal("command-failed", format!("{}: {e}", path.display())))
    };
    let Some((pool, config)) = pool.and_then(|p| Some((p, p.array.as_ref()?))) else {
        return sync(folder);
    };
    let inside = folder
        .strip_prefix(std::path::Path::new(POOL_ROOT).join(&pool.name))
        .map_err(|_| Refusal("internal", folder.display().to_string()))?;
    config
        .disks
        .iter()
        .map(|disk| std::path::Path::new(&disk.mount).join(inside))
        .filter(|part| part.is_dir())
        .try_for_each(|part| sync(&part))?;
    // A disk that was pulled out can still seem to take it.
    let missing = || {
        Refusal(
            "disk-missing",
            format!("a disk of {} is missing", pool.name),
        )
    };
    array::whole(pool).then_some(()).ok_or_else(missing)
}

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Like [`run`], but a missing program or a failure yields `None`.
pub fn try_run(program: &str, args: &[&str]) -> Option<String> {
    run("internal", program, args).ok()
}

/// The next start opens the pools in this file.
pub const CACHE_FILE: &str = "cachefile=/etc/zfs/zpool.cache";

/// Closes a ZFS pool. Its event daemon reads a pool that has just been opened, which refuses this
/// for a moment.
pub fn export_pool(code: &'static str, pool: &str) -> Result<(), Refusal> {
    let mut left = 20;
    loop {
        match run(code, "zpool", &["export", pool]) {
            Err(e) if left > 0 && e.1.contains("pool is busy") => {
                left -= 1;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            done => return done.map(drop),
        }
    }
}

/// `SOURCE FSTYPE` from findmnt, split.
fn source_and_type(out: &str) -> (String, String) {
    let line = out.lines().next().unwrap_or_default().trim();
    let (source, fstype) = line.rsplit_once(char::is_whitespace).unwrap_or_default();
    (source.trim().to_owned(), fstype.trim().to_owned())
}

fn btrfs_device(source: &str) -> &str {
    source.split('[').next().unwrap_or(source)
}

/// True only when `dataset` is mounted as its own ZFS mount or real btrfs subvolume at `path` (never a plain folder or system disk).
pub fn mounted_exactly(state: &state::StateFiles, dataset: &str, path: &str) -> bool {
    mounted_exactly_in(&state.workloads().pools, dataset, path)
}

/// True when `path` is an active mountpoint.
pub fn mounted_at(path: &str) -> bool {
    try_run("findmnt", &["-n", "--mountpoint", path]).is_some_and(|out| !out.trim().is_empty())
}

/// Whether a pool is mounted at its folder. While it isn't, that folder is on
/// the system disk.
pub fn pool_mounted(pool: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &std::path::Path| std::fs::metadata(path).map(|m| m.dev());
    let root = std::path::Path::new(POOL_ROOT);
    match (device(&root.join(pool)), device(root)) {
        (Ok(pool), Ok(root)) => pool != root,
        _ => false,
    }
}

/// [`mounted_exactly`] against a list of pools.
pub fn mounted_exactly_in(pools: &[state::ManagedPool], dataset: &str, path: &str) -> bool {
    let Some(pool) = pools
        .iter()
        .find(|p| Some(p.name.as_str()) == dataset.split('/').next())
    else {
        return false;
    };
    if path != format!("{POOL_ROOT}/{dataset}") {
        return false;
    }
    let is_dir = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    match pool.kind {
        enzimos_server_protocol::PoolKind::Zfs => {
            let out = try_run(
                "findmnt",
                &["-n", "-o", "SOURCE,FSTYPE", "--mountpoint", path],
            )
            .unwrap_or_default();
            let (source, fstype) = source_and_type(&out);
            is_dir && fstype == "zfs" && source == dataset
        }
        enzimos_server_protocol::PoolKind::Btrfs => {
            use std::os::unix::fs::MetadataExt;
            let pool_path = format!("{POOL_ROOT}/{}", pool.name);
            let mount = try_run(
                "findmnt",
                &["-n", "-o", "SOURCE,FSTYPE", "--mountpoint", &pool_path],
            )
            .unwrap_or_default();
            let (pool_source, pool_type) = source_and_type(&mount);
            let here =
                try_run("findmnt", &["-n", "-o", "SOURCE,FSTYPE", "-T", path]).unwrap_or_default();
            let (source, fstype) = source_and_type(&here);
            // A subvolume's top folder has inode 256.
            let subvolume = std::fs::symlink_metadata(path).is_ok_and(|m| m.ino() == 256);
            is_dir
                && subvolume
                && pool_type == "btrfs"
                && fstype == "btrfs"
                && !pool_source.is_empty()
                && btrfs_device(&source) == btrfs_device(&pool_source)
                && try_run("findmnt", &["-n", "-o", "SOURCE", "/"])
                    .is_some_and(|root| btrfs_device(root.trim()) != btrfs_device(&pool_source))
        }
        enzimos_server_protocol::PoolKind::Array => false,
    }
}

pub fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && name.len() <= 32
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

fn replication_dataset(dataset: &str) -> bool {
    dataset.contains("/.enzimos-replica-")
        || dataset.contains("/.enzimos-restore-")
        || dataset.contains("/.enzimos-dest-")
}

/// Pool names ZFS keeps for itself: `zpool create` refuses them.
pub fn reserved_pool_name(name: &str) -> bool {
    ["mirror", "raidz", "draid", "spare"]
        .iter()
        .any(|p| name.starts_with(p))
        || name == "log"
        || (name.starts_with('c') && name[1..].starts_with(|c: char| c.is_ascii_digit()))
}

pub(crate) fn param_str<'a>(params: &'a serde_json::Value, key: &str) -> Result<&'a str, Refusal> {
    params[key]
        .as_str()
        .ok_or_else(|| Refusal("request-invalid", format!("{key} is required")))
}

// dump-super can exit successfully even when the checksum is wrong.
fn superblock_verified(output: &str) -> bool {
    let mut checksums = output.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("csum")).then_some(words)
    });
    let Some(mut fields) = checksums.next() else {
        return false;
    };
    fields.next().is_some() && fields.eq(["[match]"]) && checksums.next().is_none()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_one_matching_superblock_checksum_counts() {
        let good = "csum\t0x12345678 [match]\n";
        assert!(super::superblock_verified(good));
        assert!(!super::superblock_verified("csum 0x12345678 [DON'T MATCH]"));
        assert!(!super::superblock_verified("magic _BHRfS_M [match]"));
        assert!(!super::superblock_verified(&good.repeat(2)));
    }

    #[test]
    fn only_plain_names_zfs_does_not_keep_are_accepted() {
        for name in [
            "spare", "spares", "mirror2", "raidz", "draid1", "log", "c0", "c1t0",
        ] {
            assert!(super::reserved_pool_name(name), "{name}");
        }
        for name in ["tank", "logs", "cold", "extra", "c", "cache"] {
            assert!(!super::reserved_pool_name(name), "{name}");
        }
        for good in ["tank", "media-2", "a_b", "x"] {
            assert!(super::valid_name(good), "{good}");
        }
        for bad in ["", "2tank", "Tank", "a/b", "a b", "../x", &"a".repeat(33)] {
            assert!(!super::valid_name(bad), "{bad}");
        }
    }
}
