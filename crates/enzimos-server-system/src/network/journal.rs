//! NetworkManager persists keyfiles as it applies each command. A single
//! durable undo record covers both those files and our original UUID map.
//! Removing the record is the commit point. Recovery is idempotent.
use super::{Pending, Refusal, STATE, Saved};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const PROFILES: &str = "/etc/NetworkManager/system-connections";
const RECORD: &str = "/var/lib/enzimos-server-system/network-pending.json";
fn failed(e: io::Error) -> Refusal {
    Refusal("network-state", e.to_string())
}
pub(super) fn atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap();
    let tmp = dir.join(".enzimos-transaction.tmp");
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(tmp, path)?;
    File::open(dir)?.sync_all()
}
fn read<T: serde::de::DeserializeOwned>(path: &str) -> Result<Option<T>, Refusal> {
    match fs::read(path) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| failed(e.into())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed(e)),
    }
}
pub(super) fn saved() -> Result<Saved, Refusal> {
    Ok(read(STATE)?.unwrap_or_default())
}
pub(super) fn save(s: &Saved) -> Result<(), Refusal> {
    atomic(Path::new(STATE), &serde_json::to_vec(s).expect("saved")).map_err(failed)
}
pub(super) fn pending() -> Result<Option<Pending>, Refusal> {
    read(RECORD)
}
pub(super) fn write(p: &Pending) -> Result<(), Refusal> {
    atomic(Path::new(RECORD), &serde_json::to_vec(p).expect("pending")).map_err(failed)
}
pub(super) fn clear() -> Result<(), Refusal> {
    fs::remove_file(RECORD)
        .and_then(|_| File::open(Path::new(RECORD).parent().unwrap())?.sync_all())
        .map_err(failed)
}
type Profiles = BTreeMap<String, Vec<u8>>;
fn valid(name: &str) -> bool {
    !name.starts_with('.') && !name.contains('/') && name.ends_with(".nmconnection")
}
fn snapshot(dir: &Path) -> io::Result<Profiles> {
    let mut profiles = Profiles::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| io::Error::other("invalid profile name"))?;
        if valid(&name) {
            if !entry.file_type()?.is_file() {
                return Err(io::Error::other("invalid profile type"));
            }
            profiles.insert(name, fs::read(entry.path())?);
        } else if !name.starts_with('.') {
            return Err(io::Error::other("unexpected NetworkManager profile format"));
        }
    }
    Ok(profiles)
}
pub(super) fn capture() -> Result<Profiles, Refusal> {
    snapshot(Path::new(PROFILES)).map_err(failed)
}
fn restore(dir: &Path, profiles: &Profiles) -> io::Result<()> {
    let current = snapshot(dir)?;
    for (name, data) in profiles {
        if !valid(name) {
            return Err(io::Error::other("invalid saved profile"));
        }
        atomic(&dir.join(name), data)?;
    }
    for name in current.keys().filter(|n| !profiles.contains_key(*n)) {
        fs::remove_file(dir.join(name))?;
    }
    File::open(dir)?.sync_all()
}
pub(super) fn restore_files(p: &Pending) -> Result<(), Refusal> {
    restore(Path::new(PROFILES), &p.profiles).map_err(failed)?;
    save(&p.before)
}
pub(super) fn sync_profiles() -> Result<(), Refusal> {
    for name in capture()?.keys() {
        File::open(Path::new(PROFILES).join(name))
            .and_then(|f| f.sync_all())
            .map_err(failed)?;
    }
    File::open(PROFILES)
        .and_then(|f| f.sync_all())
        .map_err(failed)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_recovery_can_be_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::write(d.join("wired.nmconnection"), b"confirmed").unwrap();
        let before = snapshot(d).unwrap();
        fs::remove_file(d.join("wired.nmconnection")).unwrap();
        fs::write(d.join("bond.nmconnection"), b"trial").unwrap();
        restore(d, &before).unwrap();
        restore(d, &before).unwrap();
        assert_eq!(snapshot(d).unwrap(), before);
        assert!(!valid("../bad.nmconnection"));
    }
}
