//! What is kept on the disk: the person's settings, and for each sandbox its
//! record, its disk and the key the server signs in with.

use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::command::{Refusal, run};
use crate::network::Reach;

/// The account `ubuntu` in the image.
const PERSON: u32 = 1000;
pub const GIB: u64 = 1 << 30;

/// Set when sandboxes are turned on. Without them, none runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// Where sandboxes and images are.
    pub folder: PathBuf,
    pub max_running: usize,
    pub max_existing: usize,
    pub max_running_per_agent: usize,
    pub max_existing_per_agent: usize,
    /// How long a stopped sandbox may be kept before it is deleted.
    pub max_keep_days: u32,
    /// For all running sandboxes together.
    pub max_memory_mib: u64,
    /// For all running sandboxes together.
    pub max_cpus: u32,
    /// For the disks of all sandboxes together.
    pub max_storage_gib: u64,
    /// Whether a sandbox may reach the home network.
    pub home_allowed: bool,
}

impl Settings {
    /// # Errors
    ///
    /// `sandboxes-off` without a settings file.
    pub fn read(path: &Path) -> Result<Self, Refusal> {
        let bytes = match std::fs::read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Refusal("sandboxes-off", "sandboxes are turned off".into()));
            }
            read => read?,
        };
        let settings: Self = serde_json::from_slice(&bytes)
            .map_err(|e| Refusal("settings-unreadable", e.to_string()))?;
        let folder = &settings.folder;
        let names = folder.strip_prefix("/").ok().and_then(Path::to_str);
        if !names.is_some_and(|names| names.split('/').all(plain)) {
            return Err(Refusal("settings-unreadable", "folder".into()));
        }
        let meta = std::fs::symlink_metadata(folder)
            .map_err(|e| Refusal("storage-missing", format!("{}: {e}", folder.display())))?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o077 != 0 {
            return Err(Refusal(
                "storage-unsafe",
                format!("{} must belong to root alone", folder.display()),
            ));
        }
        Ok(settings)
    }

    pub fn image(&self, version: &str) -> PathBuf {
        self.folder.join("images").join(version)
    }
}

/// Whether `name` can be part of a path in a list that `:` and spaces
/// separate, and stays where it is put.
pub(crate) fn plain(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// What sandboxes may still take where they are, in bytes. The last 5% are for
/// everything else there, and at least 1 GB.
pub fn spare_storage(settings: &Settings) -> std::io::Result<u64> {
    let storage = rustix::fs::statvfs(&settings.folder)?;
    let bytes = |blocks: u64| blocks * storage.f_frsize;
    let kept = (bytes(storage.f_blocks) / 20).max(GIB);
    Ok(bytes(storage.f_bavail).saturating_sub(kept))
}

/// What a new sandbox should be like.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Wish {
    /// Also the machine's own name.
    pub name: String,
    pub cpus: u32,
    pub memory_mib: u64,
    pub disk_gib: u64,
    pub reach: Reach,
    /// The agent it is for. `None` when a person made it, which must be said,
    /// because the limits for one agent don't apply then.
    #[serde(deserialize_with = "Option::deserialize")]
    pub owner: Option<String>,
    #[serde(flatten)]
    pub span: Span,
}

/// How long a sandbox runs and stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Span {
    /// Stopped after this time without use or work.
    pub idle_minutes: u32,
    /// Deleted this long after it stopped.
    pub keep_days: u32,
}

impl Span {
    /// # Errors
    ///
    /// When it is above a limit.
    pub fn check(self, settings: &Settings) -> Result<(), Refusal> {
        within("idle-limit", self.idle_minutes.into(), 5, 480)?;
        let most = settings.max_keep_days;
        within("keep-limit", self.keep_days.into(), 0, most.into())
    }
}

fn within(what: &'static str, value: u64, least: u64, most: u64) -> Result<(), Refusal> {
    if (least..=most).contains(&value) {
        return Ok(());
    }
    Err(Refusal(what, format!("{least} to {most}")))
}

impl Wish {
    /// # Errors
    ///
    /// When it is impossible or above a limit; the limit is in the text.
    pub fn check(&self, settings: &Settings) -> Result<(), Refusal> {
        let name = self.name.as_bytes();
        let letter = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        if !(1..=40).contains(&name.len())
            || !name.iter().all(|b| letter(b) || *b == b'-')
            || !name.first().is_some_and(letter)
            || !name.last().is_some_and(letter)
        {
            return Err(Refusal(
                "name-invalid",
                "use 1 to 40 small letters, digits and hyphens".into(),
            ));
        }
        if !self.owner.as_deref().is_none_or(plain) {
            return Err(Refusal("owner-invalid", "not the ID of an agent".into()));
        }
        self.span.check(settings)?;
        within(
            "cpus-limit",
            self.cpus.into(),
            1,
            settings.max_cpus.min(16).into(),
        )?;
        within(
            "memory-limit",
            self.memory_mib,
            512,
            settings.max_memory_mib,
        )?;
        within("disk-limit", self.disk_gib, 5, settings.max_storage_gib)?;
        check_reach(self.reach, settings)
    }
}

/// # Errors
///
/// When the person didn't allow the home network.
pub fn check_reach(reach: Reach, settings: &Settings) -> Result<(), Refusal> {
    if reach == Reach::InternetAndHome && !settings.home_allowed {
        return Err(Refusal(
            "home-not-allowed",
            "allow it in the settings".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub name: String,
    pub cpus: u32,
    pub memory_mib: u64,
    pub disk_gib: u64,
    pub reach: Reach,
    /// Its disk only fits the image it was made with.
    pub image: String,
    /// The machine's own SSH key, to recognise it by.
    pub host_key: String,
    pub owner: Option<String>,
    #[serde(flatten)]
    pub span: Span,
    pub created_at: u64,
    /// `None` while it runs, and until the clock can be trusted.
    pub stopped_at: Option<u64>,
    /// Its file can't be read, and this stands in for it.
    #[serde(skip)]
    pub damaged: bool,
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Eight letters and digits nobody can guess.
fn new_id() -> Result<String, Refusal> {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| Refusal("internal", e.to_string()))?;
    Ok(random
        .iter()
        .map(|b| char::from(LETTERS[usize::from(b % 32)]))
        .collect())
}

fn valid_id(id: &str) -> bool {
    id.len() == 8
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Replaces the record in `folder`, so that a power cut leaves the old or the
/// new one.
fn write_record(folder: &Path, record: &Record) -> Result<(), Refusal> {
    let new = folder.join("sandbox.json.new");
    std::fs::write(&new, serde_json::to_vec(record).expect("json"))?;
    std::fs::File::open(&new)?.sync_all()?;
    std::fs::rename(new, folder.join("sandbox.json"))?;
    std::fs::File::open(folder)?.sync_all()?;
    Ok(())
}

fn private_folder(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

const LEAVING: &str = ".old-";

/// The sandboxes in the folder of the settings.
pub struct Store<'a>(pub &'a Settings);

impl Store<'_> {
    pub fn folder(&self, id: &str) -> PathBuf {
        self.0.folder.join(id)
    }

    /// # Errors
    ///
    /// `not-found` for anything but the ID of a sandbox.
    pub fn read(&self, id: &str) -> Result<Record, Refusal> {
        let missing = || Refusal("not-found", "no such sandbox".into());
        if !valid_id(id) {
            return Err(missing());
        }
        let bytes = std::fs::read(self.folder(id).join("sandbox.json")).map_err(|_| missing())?;
        let record: Record = serde_json::from_slice(&bytes)
            .map_err(|e| Refusal("record-unreadable", e.to_string()))?;
        if record.id != id {
            return Err(Refusal("record-unreadable", "it names another one".into()));
        }
        Ok(record)
    }

    /// Where one goes while its files are removed.
    fn leaving(&self, id: &str) -> PathBuf {
        self.0.folder.join(format!("{LEAVING}{id}"))
    }

    /// Whether files are left of a sandbox that was deleted.
    pub fn is_leaving(&self, id: &str) -> bool {
        valid_id(id) && self.leaving(id).exists()
    }

    /// Whether there is a sandbox `id`, also with a damaged record or partly
    /// deleted.
    pub fn exists(&self, id: &str) -> bool {
        valid_id(id) && self.folder(id).join("key").exists() || self.is_leaving(id)
    }

    /// Stands in for a record that can't be read. It takes as much storage as
    /// its disk may. One that is partly deleted is shown like this too.
    fn damaged(&self, id: &str) -> Record {
        let disk = std::fs::metadata(self.folder(id).join("disk"))
            .or_else(|_| std::fs::metadata(self.leaving(id).join("disk")));
        Record {
            id: id.to_owned(),
            name: id.to_owned(),
            cpus: 0,
            memory_mib: 0,
            disk_gib: disk.map_or(0, |d| d.len().div_ceil(GIB)),
            reach: Reach::Nothing,
            image: String::new(),
            host_key: String::new(),
            owner: None,
            span: Span {
                idle_minutes: 0,
                keep_days: 0,
            },
            created_at: 0,
            stopped_at: None,
            damaged: true,
        }
    }

    /// Every sandbox, the oldest first.
    ///
    /// # Errors
    ///
    /// When the folder can't be read.
    pub fn list(&self) -> Result<Vec<Record>, Refusal> {
        let mut all = Vec::new();
        for entry in std::fs::read_dir(&self.0.folder)? {
            let name = entry?.file_name();
            let id = name.to_str().map(|n| n.strip_prefix(LEAVING).unwrap_or(n));
            if let Some(id) = id.filter(|id| self.exists(id)) {
                all.push(self.read(id).unwrap_or_else(|_| self.damaged(id)));
            }
        }
        all.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        Ok(all)
    }

    /// # Errors
    ///
    /// When the record isn't safely on the disk.
    pub fn write(&self, record: &Record) -> Result<(), Refusal> {
        write_record(&self.folder(&record.id), record)
    }

    /// Makes the files of a new sandbox under a name no list shows, and
    /// publishes them when they are complete.
    ///
    /// # Errors
    ///
    /// When it can't be made; nothing is left then.
    pub fn create(&self, wish: &Wish, image: String) -> Result<Record, Refusal> {
        let id = new_id()?;
        let folder = self.folder(&id);
        let unfinished = self.0.folder.join(format!(".new-{id}"));
        private_folder(&unfinished)?;
        let made = self.fill(&unfinished, id, wish, image).and_then(|record| {
            std::fs::rename(&unfinished, &folder)?;
            Ok(record)
        });
        if made.is_err() {
            let _ = std::fs::remove_dir_all(&unfinished);
        }
        made
    }

    fn fill(
        &self,
        folder: &Path,
        id: String,
        wish: &Wish,
        image: String,
    ) -> Result<Record, Refusal> {
        // Copies of every changed block are a waste for something throwaway.
        // Only btrfs knows the attribute.
        let _ = run("chattr", &["+C", path(folder)]);
        let key = folder.join("key");
        new_key(&key)?;
        let seed = folder.join("seed");
        let upper = seed.join("upper");
        for directory in ["etc/ssh", "home/ubuntu/.ssh"] {
            std::fs::create_dir_all(upper.join(directory))?;
        }
        for (directory, mode, owner) in [
            ("", 0o755, 0),
            ("etc", 0o755, 0),
            ("etc/ssh", 0o755, 0),
            ("home", 0o755, 0),
            ("home/ubuntu", 0o750, PERSON),
            ("home/ubuntu/.ssh", 0o700, PERSON),
        ] {
            let directory = upper.join(directory);
            std::fs::set_permissions(&directory, PermissionsExt::from_mode(mode))?;
            chown(&directory, Some(owner), Some(owner))?;
        }
        let host_key = upper.join("etc/ssh/ssh_host_ed25519_key");
        new_key(&host_key)?;
        let host_key = std::fs::read_to_string(host_key.with_extension("pub"))?;
        let mut machine_id = [0u8; 16];
        getrandom::fill(&mut machine_id).map_err(|e| Refusal("internal", e.to_string()))?;
        let machine_id = u128::from_ne_bytes(machine_id);
        let name = &wish.name;
        let authorized = std::fs::read_to_string(key.with_extension("pub"))?;
        for (file, text, owner) in [
            ("etc/machine-id", format!("{machine_id:032x}\n"), 0),
            ("etc/hostname", format!("{name}\n"), 0),
            (
                "etc/hosts",
                format!("127.0.0.1 localhost {name}\n::1 localhost\n"),
                0,
            ),
            ("home/ubuntu/.ssh/authorized_keys", authorized, PERSON),
        ] {
            let file = upper.join(file);
            std::fs::write(&file, text)?;
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o644))?;
            chown(&file, Some(owner), Some(owner))?;
        }

        let disk = folder.join("disk");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&disk)?
            .set_len(wish.disk_gib * GIB)?;
        run(
            "mke2fs",
            &[
                "-q",
                "-F",
                "-t",
                "ext4",
                "-m0",
                "-d",
                path(&seed),
                path(&disk),
            ],
        )?;
        std::fs::remove_dir_all(seed)?;

        let record = Record {
            id,
            name: name.clone(),
            cpus: wish.cpus,
            memory_mib: wish.memory_mib,
            disk_gib: wish.disk_gib,
            reach: wish.reach,
            image,
            host_key: host_key.trim().to_owned(),
            owner: wish.owner.clone(),
            span: wish.span,
            created_at: now(),
            stopped_at: None,
            damaged: false,
        };
        std::fs::File::open(&key)?.sync_all()?;
        write_record(folder, &record)?;
        Ok(record)
    }

    /// Removes a sandbox with everything in it. Only one that doesn't run.
    ///
    /// # Errors
    ///
    /// When files are left. It stays in the list, and can be deleted again.
    pub fn delete(&self, id: &str) -> Result<(), Refusal> {
        let leaving = self.leaving(id);
        if !leaving.exists() {
            std::fs::rename(self.folder(id), &leaving)?;
        }
        std::fs::remove_dir_all(leaving)?;
        Ok(())
    }

    /// Removes what an interrupted [`Self::create`] or [`Self::delete`] left.
    ///
    /// # Errors
    ///
    /// When some of it is still there.
    pub fn tidy(&self) -> Result<(), Refusal> {
        for entry in std::fs::read_dir(&self.0.folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let id = name
                .to_str()
                .and_then(|n| n.strip_prefix(".new-").or(n.strip_prefix(LEAVING)));
            if id.is_some_and(valid_id) {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }
}

/// Every path here is made of the settings' plain folder and our own names.
pub(crate) fn path(path: &Path) -> &str {
    path.to_str().unwrap_or_default()
}

fn new_key(file: &Path) -> Result<(), Refusal> {
    run(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "sandbox",
            "-f",
            path(file),
        ],
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(folder: &Path) -> Settings {
        Settings {
            folder: folder.into(),
            max_running: 4,
            max_existing: 12,
            max_running_per_agent: 3,
            max_existing_per_agent: 6,
            max_keep_days: 14,
            max_memory_mib: 6144,
            max_cpus: 4,
            max_storage_gib: 100,
            home_allowed: false,
        }
    }

    #[test]
    fn a_wish_above_a_limit_or_with_a_strange_name_is_refused() {
        let settings = settings(Path::new("/srv/sandboxes"));
        let wish = Wish {
            name: "photo-site".into(),
            cpus: 2,
            memory_mib: 4096,
            disk_gib: 20,
            reach: Reach::Internet,
            owner: None,
            span: Span {
                idle_minutes: 30,
                keep_days: 3,
            },
        };
        assert_eq!(wish.check(&settings), Ok(()));
        let code = |change: fn(&mut Wish)| {
            let mut wish = wish.clone();
            change(&mut wish);
            wish.check(&settings).unwrap_err().0
        };
        assert_eq!(code(|w| w.name = "a b".into()), "name-invalid");
        assert_eq!(code(|w| w.name = "a\n127.0.0.1".into()), "name-invalid");
        assert_eq!(code(|w| w.name = "-a".into()), "name-invalid");
        assert_eq!(code(|w| w.cpus = 5), "cpus-limit");
        assert_eq!(code(|w| w.memory_mib = 8192), "memory-limit");
        assert_eq!(code(|w| w.disk_gib = 101), "disk-limit");
        assert_eq!(
            code(|w| w.reach = Reach::InternetAndHome),
            "home-not-allowed"
        );
    }

    #[test]
    fn a_damaged_record_is_listed_and_can_be_deleted() {
        let folder = std::env::temp_dir().join(format!("sandboxes-{}", new_id().unwrap()));
        for id in ["aaaaaaaa", "bbbbbbbb"] {
            std::fs::create_dir_all(folder.join(id)).unwrap();
            std::fs::write(folder.join(id).join("key"), "").unwrap();
            std::fs::write(folder.join(id).join("sandbox.json"), "").unwrap();
        }
        let settings = settings(&folder);
        let store = Store(&settings);
        let mut good = store.damaged("aaaaaaaa");
        good.created_at = 1;
        store.write(&good).unwrap();
        let listed = || -> Vec<(String, bool)> {
            let all = store.list().unwrap();
            all.into_iter().map(|r| (r.id, r.damaged)).collect()
        };
        let [bad, good] = [("bbbbbbbb".into(), true), ("aaaaaaaa".into(), false)];
        assert_eq!(listed(), [bad.clone(), good.clone()]);
        // Some of its files couldn't be removed.
        std::fs::rename(folder.join("bbbbbbbb"), folder.join(".old-bbbbbbbb")).unwrap();
        assert_eq!(listed(), [bad.clone(), good.clone()]);
        store.delete("bbbbbbbb").unwrap();
        assert_eq!(listed(), [good]);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
