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

use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use enzimos_server_protocol::VmConfig;
use enzimos_server_vms::layout::{self, VmPaths};

use crate::operation::Refusal;

/// The marker file in a VM root, holding this server's machine id.
pub const ROOT_MARKER: &str = ".enzimos-vm-root";

/// This machine's id, which marks the VM roots it created.
pub fn machine_id() -> String {
    std::fs::read_to_string("/etc/machine-id")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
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
    if config.name != paths.name || config.pool != paths.pool {
        return Err("its name or pool differs from its place".into());
    }
    Ok(config)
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
            stamp(&dir, root_mode(name))
        }
    }
}

/// The mode of a root. QEMU runs as its own user and opens the VMs' files
/// below `vms`, so others may pass through that root but not list or change
/// it. Backups are root's alone.
pub fn root_mode(name: &str) -> u32 {
    if name == VMS { 0o711 } else { 0o700 }
}

/// Gives a directory to root with `mode` and writes the marker.
pub fn stamp(dir: &Path, mode: u32) -> Result<(), Refusal> {
    use std::os::unix::fs::PermissionsExt;
    let fail = |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", dir.display()));
    std::os::unix::fs::lchown(dir, Some(0), Some(0)).map_err(fail)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).map_err(fail)?;
    let marker = dir.join(ROOT_MARKER);
    let _ = std::fs::remove_file(&marker);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&marker)
        .map_err(fail)?;
    std::io::Write::write_all(&mut f, machine_id().as_bytes()).map_err(fail)?;
    f.sync_all().map_err(fail)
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

/// For an import: gives every entry to root (the TPM state to `tss`) and
/// takes write access from group and others.
pub fn adopt(dir: &Path, tss: (u32, u32)) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut entries = vec![(dir.to_owned(), true)];
    walk(dir, &mut entries)?;
    for (path, is_dir) in entries {
        let in_tpm = path.components().any(|c| c.as_os_str() == layout::TPM_DIR);
        let (uid, gid) = if in_tpm { tss } else { (0, 0) };
        std::os::unix::fs::lchown(&path, Some(uid), Some(gid))
            .map_err(|e| format!("{}: {e}", path.display()))?;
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
    fn qemu_can_reach_vm_files_but_not_list_or_change_the_root() {
        let vms = root_mode(VMS);
        assert_eq!(
            vms & 0o001,
            0o001,
            "others may pass through to a VM's files"
        );
        assert_eq!(vms & 0o066, 0, "nobody else may list or change the root");
        assert_eq!(root_mode(BACKUPS) & 0o077, 0, "backups are root's alone");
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
