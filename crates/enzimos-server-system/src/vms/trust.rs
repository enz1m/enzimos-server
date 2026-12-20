//! Which VM state the root service may act on.
//!
//! A VM's configuration decides what QEMU opens as root's delegate (block
//! devices, files, PCI devices), so it is trusted only from a VM root this
//! server created: `POOL/vms`, owned by root, writable by nobody else, with
//! a marker naming this server. Every directory from the pool's mount point
//! down to `vm.json` must be root's and not writable by group or others, and
//! none may be a symbolic link, so no unprivileged user (a share writer, an
//! app) can create, swap or edit any of it. A `vms` dataset from elsewhere
//! (another server's pool, files copied in) is listed as foreign and used
//! only after an administrator imports it, which checks every
//! configuration, strips devices and resets ownership.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use enzimos_server_protocol::VmConfig;
use enzimos_server_vms::layout::{self, VmPaths};

use crate::operation::Refusal;

/// The marker file in a VM root, holding this installation's VM identity.
pub const ROOT_MARKER: &str = ".enzimos-vm-root";

const OWNER: &str = "var/lib/enzimos-server-system/vm-owner";

/// Legacy roots and rollback journals use the machine ID. Rotate only the
/// VM identity in the staged root, including for pools currently offline.
pub(crate) fn retire_roots(root: &Path) -> std::io::Result<()> {
    std::fs::write(
        root.join(OWNER),
        std::fs::read("/proc/sys/kernel/random/uuid")?,
    )
}

fn owner(root: &Path) -> String {
    match std::fs::read_to_string(root.join(OWNER)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::read_to_string(root.join("etc/machine-id"))
        }
        result => result,
    }
    .map(|s| s.trim().to_owned())
    .unwrap_or_default()
}

pub fn machine_id() -> String {
    owner(Path::new("/"))
}

/// Why `path` cannot be trusted, if it cannot: it must exist as `dir` says,
/// not be a link, belong to root and not be writable by group or others.
pub fn untrusted(path: &Path, dir: bool) -> Option<String> {
    let m = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return Some(format!("{}: {e}", path.display())),
    };
    let kind_ok = if dir {
        m.file_type().is_dir()
    } else {
        m.file_type().is_file()
    };
    if m.file_type().is_symlink() || !kind_ok {
        return Some(format!(
            "{} is not a plain {}",
            path.display(),
            if dir { "directory" } else { "file" }
        ));
    }
    if m.uid() != 0 {
        return Some(format!("{} does not belong to root", path.display()));
    }
    if m.mode() & 0o022 != 0 {
        return Some(format!("{} is writable by others", path.display()));
    }
    None
}

/// The chain from the pool's mount point to `path`, all trusted.
fn chain_untrusted(pool: &str, path: &Path) -> Option<String> {
    let base = Path::new(layout::POOL_ROOT).join(pool);
    let rel = path.strip_prefix(&base).ok()?;
    let mut current = base.clone();
    if let Some(why) = untrusted(&current, true) {
        return Some(why);
    }
    let parts: Vec<_> = rel.components().collect();
    for (i, part) in parts.iter().enumerate() {
        current.push(part);
        let last = i + 1 == parts.len();
        if let Some(why) = untrusted(&current, !(last && path.extension().is_some())) {
            return Some(why);
        }
    }
    None
}

/// The state of a pool's VM root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Root {
    /// No `vms` dataset yet.
    Missing,
    /// Created by this server and safe.
    Trusted,
    /// Present but not usable as it is, with the reason.
    Foreign(String),
}

/// The two roots: VM state and VM backups.
pub const VMS: &str = "vms";
pub const BACKUPS: &str = "vm-backups";

pub fn root_dir(pool: &str) -> PathBuf {
    Path::new(layout::POOL_ROOT).join(pool).join(VMS)
}

/// Whether a pool's VM root may be used.
pub fn root_state(pool: &str) -> Root {
    named_state(pool, VMS)
}

/// A directory under a pool, with every directory from the pool's mount
/// point down trusted.
pub fn chain_untrusted_dir(pool: &str, dir: &Path) -> Option<String> {
    let base = Path::new(layout::POOL_ROOT).join(pool);
    let rel = dir.strip_prefix(&base).ok().map(Path::to_owned)?;
    let mut current = base;
    if let Some(why) = untrusted(&current, true) {
        return Some(why);
    }
    for part in rel.components() {
        current.push(part);
        if let Some(why) = untrusted(&current, true) {
            return Some(why);
        }
    }
    None
}

/// Whether a pool's root named `name` (`vms`, `vm-backups`) may be used.
pub fn named_state(pool: &str, name: &str) -> Root {
    let dir = Path::new(layout::POOL_ROOT).join(pool).join(name);
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Root::Missing,
        Err(e) => return Root::Foreign(e.to_string()),
        Ok(_) => {}
    }
    if let Some(why) = chain_untrusted(pool, &dir) {
        return Root::Foreign(why);
    }
    let marker = dir.join(ROOT_MARKER);
    if let Some(why) = untrusted(&marker, false) {
        return Root::Foreign(format!("it was not created by this server ({why})"));
    }
    let id = std::fs::read_to_string(&marker).unwrap_or_default();
    if id.trim().is_empty() || id.trim() != machine_id() {
        return Root::Foreign("it was created by another server".into());
    }
    Root::Trusted
}

/// Reads a VM's configuration from a trusted root, refusing links, foreign
/// owners and writable files on the way.
pub fn read_config(paths: &VmPaths) -> Result<VmConfig, String> {
    let config = read_config_unbound(paths)?;
    if config.name != paths.name || config.pool != paths.pool {
        return Err("its name or pool differs from its place".into());
    }
    Ok(config)
}

/// Like [`read_config`], but the configuration may name another pool or
/// VM: what a snapshot brings back, before it is bound to its place again.
pub fn read_config_unbound(paths: &VmPaths) -> Result<VmConfig, String> {
    let file = PathBuf::from(paths.config());
    if let Some(why) = chain_untrusted(&paths.pool, &file) {
        return Err(why);
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits())
        .open(&file)
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut bytes).map_err(|e| e.to_string())?;
    let config: VmConfig = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    enzimos_server_vms::backup::check_config_shape(&config).map_err(|p| p.1)?;
    Ok(config)
}

/// Removes the rollback journals imported content brought along: they were
/// written elsewhere and must not decide anything here.
pub fn remove_rollback_journals(root: &Path) -> Result<(), Refusal> {
    let dir = root.join(".snapshots");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(());
    };
    for e in entries.flatten() {
        let is_journal = e.file_name().to_string_lossy().ends_with(".rollback");
        let plain = e.file_type().is_ok_and(|t| !t.is_dir());
        if is_journal && plain {
            std::fs::remove_file(e.path()).map_err(|err| {
                Refusal("vm-import-failed", format!("{}: {err}", e.path().display()))
            })?;
        }
    }
    sync_dir(&dir).map_err(|err| Refusal("vm-import-failed", err.to_string()))
}

/// Makes `POOL/vms` a trusted root: created if missing, root's, with this
/// server's marker. Refuses a root that exists but is foreign.
pub fn ensure_root(
    pool: &str,
    create: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    ensure_named(pool, VMS, create)
}

/// Like [`ensure_root`] for any of the roots.
pub fn ensure_named(
    pool: &str,
    name: &str,
    create: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let dir = Path::new(layout::POOL_ROOT).join(pool).join(name);
    match named_state(pool, name) {
        Root::Trusted => Ok(()),
        Root::Foreign(why) => Err(Refusal(
            "vm-root-untrusted",
            format!("{pool}/{name} exists but cannot be used: {why}"),
        )),
        Root::Missing => {
            create()?;
            stamp(&dir, root_mode(name), root_group(name)?)
        }
    }
}

/// The group QEMU's and swtpm's accounts are in, and nobody else: it may
/// pass through `vms` and the VMs' directories to the files libvirt hands to
/// those accounts when a VM starts.
pub const VM_GROUP: &str = "enzimos-vm";

pub fn vm_group() -> Result<u32, Refusal> {
    nix::unistd::Group::from_name(VM_GROUP)
        .ok()
        .flatten()
        .map(|g| g.gid.as_raw())
        .ok_or_else(|| Refusal("user-not-found", VM_GROUP.into()))
}

/// The mode of a root: `vms` lets the VM group pass through, nobody list it;
/// backups are root's alone.
pub fn root_mode(name: &str) -> u32 {
    if name == VMS { 0o710 } else { 0o700 }
}

/// The group of a root.
pub fn root_group(name: &str) -> Result<u32, Refusal> {
    if name == VMS { vm_group() } else { Ok(0) }
}

/// Gives a directory to root and `gid` with `mode`, and writes the marker.
pub fn stamp(dir: &Path, mode: u32, gid: u32) -> Result<(), Refusal> {
    use std::os::unix::fs::PermissionsExt;
    let fail = |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", dir.display()));
    std::os::unix::fs::lchown(dir, Some(0), Some(gid)).map_err(fail)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).map_err(fail)?;
    // Complete or absent: written aside, then renamed into place.
    let marker = dir.join(ROOT_MARKER);
    let aside = dir.join(format!("{ROOT_MARKER}.new"));
    let _ = std::fs::remove_file(&aside);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&aside)
        .map_err(fail)?;
    let id = machine_id();
    if id.is_empty() {
        return Err(Refusal(
            "state-write-failed",
            "VM identity unavailable".into(),
        ));
    }
    std::io::Write::write_all(&mut f, id.as_bytes()).map_err(fail)?;
    f.sync_all().map_err(fail)?;
    std::fs::rename(&aside, &marker).map_err(fail)?;
    sync_dir(dir).map_err(fail)
}

fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

/// Removes any trust marker in `dir`, durably, before anything there is
/// changed: imported content may carry this server's own marker, which must
/// not become valid while its files are made safe.
pub fn invalidate_marker(dir: &Path) -> Result<(), Refusal> {
    let fail = |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", dir.display()));
    for name in [ROOT_MARKER.to_owned(), format!("{ROOT_MARKER}.new")] {
        let path = dir.join(name);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(fail(e)),
            Ok(m) if m.is_dir() => {
                return Err(Refusal(
                    "vm-import-failed",
                    format!("{} is a folder", path.display()),
                ));
            }
            Ok(_) => std::fs::remove_file(&path).map_err(fail)?,
        }
    }
    sync_dir(dir).map_err(fail)
}

/// Makes a VM's directory reachable only for the VM group and everything in
/// it private: the directory is `owner`'s (root and the VM group) with mode
/// 0710, directories below it 0700, files 0600. The TPM state keeps its
/// owner (swtpm's account); links and special files are refused.
pub fn seal_vm(dir: &Path, owner: Option<(u32, u32)>) -> Result<(), Refusal> {
    use std::os::unix::fs::PermissionsExt;
    let fail = |p: &Path, e: std::io::Error| {
        Refusal("state-write-failed", format!("{}: {e}", p.display()))
    };
    let mut entries = Vec::new();
    walk(dir, &mut entries).map_err(|e| Refusal("vm-damaged", e))?;
    for (path, is_dir) in entries {
        let mode = if is_dir { 0o700 } else { 0o600 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| fail(&path, e))?;
    }
    if let Some((uid, gid)) = owner {
        std::os::unix::fs::lchown(dir, Some(uid), Some(gid)).map_err(|e| fail(dir, e))?;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o710)).map_err(|e| fail(dir, e))
}

/// A real directory, not a link to one.
pub fn plain_dir(dir: &Path) -> Result<(), String> {
    let m = std::fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if m.file_type().is_symlink() {
        return Err(format!("{} is a link", dir.display()));
    }
    if !m.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    Ok(())
}

/// A fingerprint of a walked tree: every entry's path, kind, size, owner,
/// mode and modification time. Any change between review and import
/// changes it.
pub fn tree_fingerprint(root: &Path, entries: &[(PathBuf, bool)]) -> Result<String, String> {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    let mut sorted: Vec<&(PathBuf, bool)> = entries.iter().collect();
    sorted.sort();
    for (path, is_dir) in sorted {
        let m = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let rel = path.strip_prefix(root).unwrap_or(path);
        h.update(format!(
            "{}\0{is_dir}\0{}\0{}:{}\0{:o}\0{}.{}\n",
            rel.display(),
            m.len(),
            m.uid(),
            m.gid(),
            m.mode(),
            m.mtime(),
            m.mtime_nsec()
        ));
    }
    Ok(format!("{:x}", h.finalize()))
}

/// For an import: every entry below `dir`, refusing links and anything but
/// directories and regular files.
pub fn walk(dir: &Path, out: &mut Vec<(PathBuf, bool)>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let t = entry.file_type().map_err(|e| e.to_string())?;
        if t.is_symlink() {
            return Err(format!("{} is a link", path.display()));
        }
        if t.is_dir() {
            out.push((path.clone(), true));
            walk(&path, out)?;
        } else if t.is_file() {
            out.push((path, false));
        } else {
            return Err(format!("{} is not a regular file", path.display()));
        }
    }
    Ok(())
}

/// What an adoption changes: everything below `dir` except snapshot
/// history. btrfs snapshots are read-only and stay as they are; their
/// folders (`.snapshots`, `.snapshots/NAME`) are root's and private, and a
/// roll back adopts what it restores.
pub fn adopt_targets(dir: &Path) -> Result<Vec<(PathBuf, bool)>, String> {
    let mut entries = vec![(dir.to_owned(), true)];
    walk(dir, &mut entries)?;
    entries.retain(|(path, _)| {
        let rel: Vec<_> = path
            .strip_prefix(dir)
            .map(|r| r.components().collect())
            .unwrap_or_default();
        !(rel.len() >= 3 && rel[0].as_os_str() == ".snapshots")
    });
    Ok(entries)
}

/// The extended attributes libvirt keeps on the files it gives to QEMU.
const LIBVIRT_XATTRS: &str = "trusted.libvirt.security.";

/// Removes the extended attributes of `path` whose names start with
/// `prefix`, without following links.
pub fn strip_xattrs(path: &Path, prefix: &str) -> Result<(), String> {
    let fail = |what: &str, e: rustix::io::Errno| format!("{}: {what}: {e}", path.display());
    let mut names = vec![0u8; 4096];
    let len = match rustix::fs::llistxattr(path, &mut names) {
        Ok(n) => n,
        // A file system without extended attributes has none to remove.
        Err(rustix::io::Errno::NOTSUP) => return Ok(()),
        Err(rustix::io::Errno::RANGE) => {
            names = vec![0u8; 1 << 16];
            rustix::fs::llistxattr(path, &mut names).map_err(|e| fail("list", e))?
        }
        Err(e) => return Err(fail("list", e)),
    };
    names.truncate(len);
    for name in names
        .split(|b| *b == 0)
        .filter(|n| n.starts_with(prefix.as_bytes()))
    {
        let name = std::ffi::OsStr::from_bytes(name);
        rustix::fs::lremovexattr(path, name).map_err(|e| fail("remove", e))?;
    }
    Ok(())
}

/// swtpm's account, which owns TPM state.
pub fn tss_ids() -> Result<(u32, u32), Refusal> {
    nix::unistd::User::from_name("tss")
        .ok()
        .flatten()
        .map(|u| (u.uid.as_raw(), u.gid.as_raw()))
        .ok_or_else(|| Refusal("user-not-found", "tss".into()))
}

/// For an import: gives every entry to root (the TPM state to `tss`) and
/// takes write access from group and others.
pub fn adopt(dir: &Path, tss: (u32, u32)) -> Result<(), String> {
    adopt_with(
        dir,
        |path, in_tpm| {
            let (uid, gid) = if in_tpm { tss } else { (0, 0) };
            std::os::unix::fs::lchown(path, Some(uid), Some(gid))
                .map_err(|e| format!("{}: {e}", path.display()))
        },
        LIBVIRT_XATTRS,
    )
}

fn adopt_with(
    dir: &Path,
    chown: impl Fn(&Path, bool) -> Result<(), String>,
    xattrs: &str,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    for (path, is_dir) in adopt_targets(dir)? {
        let in_tpm = path.components().any(|c| c.as_os_str() == layout::TPM_DIR);
        chown(&path, in_tpm)?;
        // libvirt's record of an earlier start (the owner to give back, how
        // many VMs use the file) describes another moment; it writes a new
        // one when the VM starts.
        strip_xattrs(&path, xattrs)?;
        let mode = std::fs::symlink_metadata(&path)
            .map_err(|e| e.to_string())?
            .mode()
            & 0o7777;
        let mode = (mode & !0o7022) | if is_dir { 0o700 } else { 0 };
        let mode = if is_dir { mode } else { mode & 0o600 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libvirts_records_go_with_an_adoption() {
        // libvirt's own prefix needs privileges; the same code with a user
        // prefix shows what goes and what stays.
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("nvram.fd");
        std::fs::write(&f, b"x").unwrap();
        let set =
            |name: &str| rustix::fs::lsetxattr(&f, name, b"1", rustix::fs::XattrFlags::empty());
        if set("user.libvirt.security.ref_dac").is_err() {
            return; // the test file system has no user attributes
        }
        set("user.keep").unwrap();
        adopt_with(d.path(), |_, _| Ok(()), "user.libvirt.security.").unwrap();
        let mut buf = vec![0u8; 256];
        let n = rustix::fs::llistxattr(&f, &mut buf).unwrap();
        let left = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(
            !left.contains("libvirt") && left.contains("user.keep"),
            "{left:?}"
        );
    }

    #[test]
    fn adoption_leaves_read_only_snapshots_alone() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::create_dir_all(root.join("win11/tpm")).unwrap();
        std::fs::write(root.join("win11/vm.json"), b"{}").unwrap();
        std::fs::create_dir_all(root.join(".snapshots/win11/vm-20261218-101500/tpm")).unwrap();
        std::fs::write(
            root.join(".snapshots/win11/vm-20261218-101500/vm.json"),
            b"{}",
        )
        .unwrap();
        std::fs::write(root.join(".snapshots/win11.json"), b"{}").unwrap();
        let targets: Vec<PathBuf> = adopt_targets(root)
            .unwrap()
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert!(targets.contains(&root.join("win11/vm.json")));
        assert!(
            targets.contains(&root.join(".snapshots"))
                && targets.contains(&root.join(".snapshots/win11"))
        );
        assert!(targets.contains(&root.join(".snapshots/win11.json")));
        assert!(
            !targets
                .iter()
                .any(|p| p.starts_with(root.join(".snapshots/win11/vm-20261218-101500"))),
            "{targets:?}"
        );
    }

    #[test]
    fn reset_retires_offline_vm_roots_and_rollback_journals() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::create_dir_all(root.join(OWNER).parent().unwrap()).unwrap();
        std::fs::create_dir(root.join("etc")).unwrap();
        std::fs::write(root.join("etc/machine-id"), "legacy").unwrap();
        assert_eq!(owner(root), "legacy");
        retire_roots(root).unwrap();
        let first = owner(root);
        assert!(!first.is_empty() && first != "legacy");
        retire_roots(root).unwrap();
        assert_ne!(owner(root), first);
        assert_eq!(
            std::fs::read_to_string(root.join("etc/machine-id")).unwrap(),
            "legacy"
        );
    }
    #[test]
    fn imported_content_loses_its_marker_before_anything_changes() {
        let d = tempfile::tempdir().unwrap();
        // A copy of this server's own VM folder, with its marker.
        std::fs::write(d.path().join(ROOT_MARKER), machine_id()).unwrap();
        std::fs::write(d.path().join(format!("{ROOT_MARKER}.new")), "x").unwrap();
        invalidate_marker(d.path()).unwrap();
        assert!(!d.path().join(ROOT_MARKER).exists());
        assert!(!d.path().join(format!("{ROOT_MARKER}.new")).exists());
        // A link named like the marker goes too, without being followed.
        let target = d.path().join("elsewhere");
        std::fs::write(&target, machine_id()).unwrap();
        std::os::unix::fs::symlink(&target, d.path().join(ROOT_MARKER)).unwrap();
        invalidate_marker(d.path()).unwrap();
        assert!(std::fs::symlink_metadata(d.path().join(ROOT_MARKER)).is_err());
        assert!(target.exists());
        std::fs::create_dir(d.path().join(ROOT_MARKER)).unwrap();
        assert!(
            invalidate_marker(d.path()).is_err(),
            "a folder named like the marker is refused"
        );
    }

    #[test]
    fn imports_refuse_a_linked_folder_and_see_every_change() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("elsewhere");
        std::fs::create_dir_all(real.join("win11")).unwrap();
        std::fs::write(real.join("win11/vm.json"), b"{}").unwrap();
        let linked = d.path().join("vms");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        assert!(plain_dir(&linked).unwrap_err().contains("link"));
        assert!(plain_dir(&real).is_ok());
        let fingerprint = |root: &Path| {
            let mut e = Vec::new();
            walk(root, &mut e).unwrap();
            tree_fingerprint(root, &e).unwrap()
        };
        let before = fingerprint(&real);
        assert_eq!(fingerprint(&real), before);
        std::fs::write(real.join("win11/autostart.json"), b"{}").unwrap();
        assert_ne!(fingerprint(&real), before, "a new entry after planning");
        let before = fingerprint(&real);
        std::fs::write(real.join("win11/vm.json"), b"{\"x\":1}").unwrap();
        assert_ne!(fingerprint(&real), before, "a changed configuration");
    }

    #[test]
    fn vm_files_are_private_and_only_the_vm_group_passes_through() {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            root_mode(VMS),
            0o710,
            "nobody outside the VM group enters vms"
        );
        assert_eq!(root_mode(BACKUPS), 0o700);
        let d = tempfile::tempdir().unwrap();
        let vm = d.path().join("win11");
        std::fs::create_dir_all(vm.join("disks")).unwrap();
        for f in ["disk0.raw", "vm.json", "nvram.fd", "disks/disk1.qcow2"] {
            std::fs::write(vm.join(f), b"x").unwrap();
            std::fs::set_permissions(vm.join(f), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        std::fs::set_permissions(&vm, std::fs::Permissions::from_mode(0o755)).unwrap();
        seal_vm(&vm, None).unwrap();
        let mode = |p: &Path| std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&vm), 0o710);
        assert_eq!(mode(&vm.join("disks")), 0o700);
        for f in ["disk0.raw", "vm.json", "nvram.fd", "disks/disk1.qcow2"] {
            assert_eq!(mode(&vm.join(f)), 0o600, "{f}");
        }
        std::os::unix::fs::symlink("/etc/shadow", vm.join("link")).unwrap();
        assert!(seal_vm(&vm, None).is_err(), "links are refused");
    }

    #[test]
    fn writable_links_and_foreign_owners_are_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("f"), b"x").unwrap();
        std::os::unix::fs::symlink(d.join("f"), d.join("l")).unwrap();
        // Tests do not run as root: the owner check refuses everything,
        // and the link and type checks come first.
        assert!(
            untrusted(&d.join("l"), false)
                .unwrap()
                .contains("not a plain")
        );
        assert!(
            untrusted(&d.join("f"), true)
                .unwrap()
                .contains("not a plain directory")
        );
        let owner = untrusted(&d.join("f"), false);
        if nix::unistd::getuid().is_root() {
            assert_eq!(owner, None);
        } else {
            assert!(owner.unwrap().contains("root"));
        }
        assert!(untrusted(&d.join("missing"), true).is_some());
    }

    #[test]
    fn imports_refuse_links_and_special_files() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("win11/tpm")).unwrap();
        std::fs::write(d.join("win11/vm.json"), b"{}").unwrap();
        let mut out = Vec::new();
        walk(d, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        std::os::unix::fs::symlink("/dev/sda", d.join("win11/disk0.raw")).unwrap();
        let mut out = Vec::new();
        assert!(walk(d, &mut out).unwrap_err().contains("is a link"));
    }
}
