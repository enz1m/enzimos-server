//! Which bytes a VM's drives and option ROMs hold.
//!
//! A drive is bound to an image's content, not its name: to its SHA-256
//! when the image is in the library, or, while it downloads, to that
//! download's transfer id (an image uploaded later under the same name has
//! another). Before every start the root service hashes the file itself
//! (once per inode, size and change time) and refuses a mismatch, so a
//! replaced file never boots.

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Mutex;

use enzimos_server_protocol::{VmCdrom, VmConfig, VmPci};
use enzimos_server_vms::layout::LIBRARY_PATH;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::operation::Refusal;

/// What the dashboard records about a library file in `.meta/NAME.json`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Meta {
    pub sha256: String,
    pub transfer: String,
}

pub fn meta(key: &str) -> Meta {
    std::fs::read(format!("{LIBRARY_PATH}/.meta/{key}.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn pending(name: &str) -> bool {
    Path::new(&format!("{LIBRARY_PATH}/.transfers/{name}.partial")).exists()
}

/// Fills in what each drive is bound to when it is given an image. An image
/// already bound keeps its binding.
pub fn bind_drives(drives: &mut [VmCdrom], before: &[VmCdrom]) -> Result<(), Refusal> {
    for d in drives.iter_mut() {
        if d.iso.is_empty() {
            d.sha256.clear();
            d.transfer.clear();
            continue;
        }
        if let Some(old) = before
            .iter()
            .find(|b| b.iso == d.iso && (!b.sha256.is_empty() || !b.transfer.is_empty()))
        {
            d.sha256 = old.sha256.clone();
            d.transfer = old.transfer.clone();
            continue;
        }
        let m = meta(&d.iso);
        if pending(&d.iso) {
            if m.transfer.is_empty() {
                return Err(Refusal(
                    "iso-not-ready",
                    format!("{} is still arriving", d.iso),
                ));
            }
            d.sha256.clear();
            d.transfer = m.transfer;
        } else if Path::new(&format!("{LIBRARY_PATH}/{}", d.iso)).is_file() {
            d.sha256 = sha256_of(&format!("{LIBRARY_PATH}/{}", d.iso))?;
            d.transfer.clear();
        } else {
            return Err(Refusal(
                "iso-not-found",
                format!("{} is not in the ISO library", d.iso),
            ));
        }
    }
    Ok(())
}

/// Binds each option ROM to its content when it is chosen.
pub fn bind_roms(devices: &mut [VmPci], before: &[VmPci]) -> Result<(), Refusal> {
    for d in devices.iter_mut() {
        if d.rom.is_empty() {
            d.rom_sha256.clear();
            continue;
        }
        if let Some(old) = before
            .iter()
            .find(|b| b.address == d.address && b.rom == d.rom && !b.rom_sha256.is_empty())
        {
            d.rom_sha256 = old.rom_sha256.clone();
            continue;
        }
        d.rom_sha256 = sha256_of(&format!("{LIBRARY_PATH}/vbios/{}", d.rom)).map_err(|_| {
            Refusal(
                "rom-not-found",
                format!("{} is not in the vBIOS library", d.rom),
            )
        })?;
    }
    Ok(())
}

/// A file's device, inode, size, and change and modification times to the
/// nanosecond.
type FileKey = (u64, u64, u64, i64, i64, i64, i64);

static HASHES: Mutex<Option<HashMap<FileKey, String>>> = Mutex::new(None);

/// The SHA-256 of a file, cached by its identity and change time.
pub fn sha256_of(path: &str) -> Result<String, Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    // The file is opened first and described from that open file, so the
    // bytes hashed are those of the file the key names.
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| Refusal("iso-not-found", format!("{path}: {e}")))?;
    let m = f
        .metadata()
        .map_err(|e| Refusal("iso-not-found", format!("{path}: {e}")))?;
    if !m.file_type().is_file() {
        return Err(Refusal(
            "iso-not-found",
            format!("{path} is not a regular file"),
        ));
    }
    let key = (
        m.dev(),
        m.ino(),
        m.size(),
        m.ctime(),
        m.ctime_nsec(),
        m.mtime(),
        m.mtime_nsec(),
    );
    if let Some(sum) = HASHES
        .lock()
        .expect("hashes")
        .as_ref()
        .and_then(|h| h.get(&key))
        .cloned()
    {
        return Ok(sum);
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| Refusal("iso-not-found", e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let sum: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    HASHES
        .lock()
        .expect("hashes")
        .get_or_insert_with(HashMap::new)
        .insert(key, sum.clone());
    Ok(sum)
}

/// Before a start: every drive and ROM holds the bytes it was given. A
/// drive bound to a download is bound to the result once it arrived.
/// Returns whether the configuration changed (and must be saved).
pub fn verify(config: &mut VmConfig) -> Result<bool, Refusal> {
    let mut changed = false;
    for d in config.cdroms.iter_mut().filter(|d| !d.iso.is_empty()) {
        if pending(&d.iso) {
            return Err(Refusal(
                "iso-not-ready",
                format!("{} is still downloading", d.iso),
            ));
        }
        let path = format!("{LIBRARY_PATH}/{}", d.iso);
        if !Path::new(&path).is_file() {
            return Err(Refusal(
                "iso-not-found",
                format!("{} is not in the ISO library; eject it or add it", d.iso),
            ));
        }
        if d.sha256.is_empty() {
            let m = meta(&d.iso);
            if d.transfer.is_empty() || m.transfer != d.transfer {
                return Err(Refusal(
                    "iso-changed",
                    format!(
                        "{} is not the image this drive was given; choose it again",
                        d.iso
                    ),
                ));
            }
            d.sha256 = sha256_of(&path)?;
            if !m.sha256.is_empty() && m.sha256 != d.sha256 {
                return Err(Refusal(
                    "iso-changed",
                    format!("{} does not match its checksum", d.iso),
                ));
            }
            d.transfer.clear();
            changed = true;
        } else if sha256_of(&path)? != d.sha256 {
            return Err(Refusal(
                "iso-changed",
                format!(
                    "{} changed since it was put in the drive; choose it again",
                    d.iso
                ),
            ));
        }
    }
    for p in config.pci.iter().filter(|p| !p.rom.is_empty()) {
        let sum = sha256_of(&format!("{LIBRARY_PATH}/vbios/{}", p.rom)).map_err(|_| {
            Refusal(
                "rom-not-found",
                format!("{} is not in the vBIOS library", p.rom),
            )
        })?;
        if sum != p.rom_sha256 {
            return Err(Refusal(
                "rom-changed",
                format!("{} changed since it was chosen; choose it again", p.rom),
            ));
        }
    }
    Ok(changed)
}

/// Only the API account lists the library. QEMU can traverse it to open
/// a named disk, and only its account can read a generated seed.
pub(crate) fn publish_seed(name: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let account = |user: &str| {
        nix::unistd::User::from_name(user)
            .ok()
            .flatten()
            .map(|u| u.uid.as_raw())
            .ok_or_else(|| Refusal("user-not-found", user.into()))
    };
    let dir = Path::new(LIBRARY_PATH);
    if !dir
        .join(enzimos_server_vms::layout::LIBRARY_MARKER)
        .is_file()
    {
        return Err(Refusal(
            "not-found",
            "Set up the image library first.".into(),
        ));
    }
    store_seed(
        dir,
        name,
        bytes,
        account("enzimos-server")?,
        account("libvirt-qemu")?,
        super::trust::vm_group()?,
    )
    .map_err(|e| {
        Refusal(
            "state-write-failed",
            format!("Cannot publish private seed: {e}"),
        )
    })
}

fn store_seed(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    api: u32,
    qemu: u32,
    group: u32,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, fchown};
    if !name
        .strip_prefix("seed-")
        .and_then(|v| v.strip_suffix(".iso"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        || bytes.is_empty()
        || bytes.len() > 2 * 1024 * 1024
    {
        return Err(std::io::Error::other("Invalid seed"));
    }
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    if folder.metadata()?.uid() != api {
        return Err(std::io::Error::other("Unexpected library owner"));
    }
    // Also tighten libraries created before private seeds were supported.
    fchown(&folder, None, Some(group))?;
    folder.set_permissions(std::fs::Permissions::from_mode(0o710))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    tmp.write_all(bytes)?;
    fchown(tmp.as_file(), Some(qemu), Some(group))?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dir.join(name))?;
    folder.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires isolated root accounts"]
    fn guest_private_seed() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::os::unix::fs::chown(dir, Some(200), Some(200)).unwrap();
        let name = "seed-0123456789abcdef0123456789abcdef.iso";
        store_seed(dir, name, b"private", 200, 201, 202).unwrap();
        let m = dir.metadata().unwrap();
        assert_eq!((m.uid(), m.gid(), m.mode() & 0o777), (200, 202, 0o710));
        let m = dir.join(name).metadata().unwrap();
        assert_eq!((m.uid(), m.gid(), m.mode() & 0o777), (201, 202, 0o600));
        assert!(store_seed(dir, name, b"replacement", 200, 201, 202).is_err());
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), b"private");
        assert!(store_seed(dir, "../seed.iso", b"a", 200, 201, 202).is_err());
    }
    #[test]
    fn hashes_follow_the_file_not_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.iso");
        std::fs::write(&p, b"abc").unwrap();
        let path = p.to_str().unwrap();
        assert_eq!(
            sha256_of(path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // A replacement under the same name has another inode and hash.
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, b"abd").unwrap();
        assert_ne!(
            sha256_of(path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::os::unix::fs::symlink(&p, dir.path().join("l.iso")).unwrap();
        assert!(sha256_of(dir.path().join("l.iso").to_str().unwrap()).is_err());
        // The same file rewritten in place, same size, within the same second.
        let first = sha256_of(path).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .and_then(|mut f| std::io::Write::write_all(&mut f, b"xyz"))
            .unwrap();
        assert_ne!(sha256_of(path).unwrap(), first);
    }
}
