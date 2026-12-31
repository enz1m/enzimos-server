//! Runtime-only share publication. The readiness unit binds to the exact
//! mount unit. Its stop hook uses its own lock so the job can hold the
//! intent mount lock while waiting for consumers to stop.
use super::linux::{command, mounted};
use super::{Folder, Layout, Result, Revision, Store, invalid, require, unavailable};
use crate::operation::valid_id;
use crate::storage::{btrfs_mounts, shares, state::StateFiles, valid_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

const ROOT: &str = "/run/enzimos-server-system/smart";
pub const INCLUDE: &str = "/run/enzimos-server-system/smart/smb-smart.conf";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    #[serde(default)]
    history_home: Option<String>,
    #[serde(default)]
    pool_id: String,
    #[serde(default)]
    generation: u64,
    pool: String,
    folder: Folder,
    /// Its name on the network. Shares published by older versions don't say
    /// it, `read` fills it in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    share: String,
    mount_id: u64,
    users: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    editors: Vec<String>,
}

fn runtime() -> Result<File> {
    let run = crate::safe_fs::open_dir(Path::new("/run")).map_err(unavailable)?;
    let dir = File::from(
        crate::safe_fs::ensure_dirs(&run, Path::new("enzimos-server-system/smart"), 0o700)
            .map_err(unavailable)?,
    );
    let meta = dir.metadata().map_err(unavailable)?;
    require(
        meta.uid() == 0 && meta.mode() & 0o077 == 0,
        "untrusted readiness folder",
    )?;
    dir.lock().map_err(unavailable)?;
    Ok(dir)
}

/// Moves whenever a share is published, withdrawn or bound again.
pub(super) fn stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(ROOT).ok()?.modified().ok()
}

fn replace(path: &str, bytes: &[u8]) -> Result<()> {
    let temp = format!("{path}.{}", super::nonce()?);
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)
        .map_err(unavailable)?;
    // Only /run bindings, markers and units. Reboot rebuilds them from
    // the durable grants. Readers still need atomic publication.
    f.write_all(bytes)
        .and_then(|_| std::fs::rename(&temp, path))
        .map_err(unavailable)
}

fn unit(id: &str) -> String {
    format!("enzimos-server-folder@{id}.service")
}
pub(super) fn target(pool: &str, name: &str) -> String {
    format!("/srv/pools/{pool}/{name}")
}
pub(super) fn mount_id(path: &str) -> Result<u64> {
    let id = command("findmnt", &["-rn", "-o", "ID", "--mountpoint", path])?;
    id.trim().parse().map_err(invalid)
}

impl Binding {
    fn validate(&self, id: &str) -> Result<()> {
        let f = &self.folder;
        require(
            valid_id(id)
                && self.generation > 0
                && valid_id(&self.pool_id)
                && f.id == id
                && valid_name(&self.pool)
                && super::names::valid(&self.share)
                && valid_name(&f.name)
                && f.retained_until.is_none()
                && self.mount_id != 0
                && !self.users.is_empty()
                && (self.editors.is_empty()
                    || (writer_build()
                        && self.editors.iter().all(|name| {
                            self.users.values().any(|n| n == name)
                                && f.grants
                                    .iter()
                                    .any(|g| g.edit == Some(true) && g.name_at_grant == *name)
                        })))
                && self.users.iter().all(|(uid, name)| {
                    valid_id(uid)
                        && valid_name(name)
                        && f.grants
                            .iter()
                            .any(|g| g.account_uid == *uid && g.name_at_grant == *name)
                }),
            "invalid share binding",
        )
    }

    fn verify(&self, id: &str) -> Result<()> {
        self.validate(id)?;
        let f = &self.folder;
        let path = target(&self.pool, &f.name);
        // The file browser needs this for every request, and others wait for the runtime lock
        // meanwhile. So this starts no programs and never waits for a disk.
        let now = btrfs_mounts::shown(&path, &f.area, f.subvolume_id).map_err(unavailable)?;
        require(
            now == Some((self.mount_id, self.editors.is_empty())),
            "mount or subvolume changed",
        )
    }

    fn history_enabled(&self) -> bool {
        self.history_home.is_some()
            && self.folder.previous_versions.unwrap_or(true)
            && !self.folder.snapshots.is_empty()
    }

    fn render(&self) -> String {
        let users = self.users.values().cloned().collect::<Vec<_>>().join(" ");
        let mut edit = if self.editors.is_empty() {
            String::new()
        } else {
            format!(
                "\tenzimos:folder = {}\n\twrite list = {}\n\tvfs objects = enzim_list enzim_smart\n\toplocks = yes\n\tkernel oplocks = no\n\tkernel share modes = no\n\tposix locking = no\n\tstrict allocate = no\n\tea support = no\n\taio write size = 1\n\taio read size = 1\n\tuse sendfile = no\n\tstrict sync = yes\n\tsync always = no\n\tinherit acls = yes\n\tmap archive = no\n\tcreate mask = 0660\n\tforce create mode = 0660\n\tdirectory mask = 0770\n\tforce directory mode = 0770\n\tstore dos attributes = no\n\tnt acl support = no\n\tdurable handles = yes\n",
                self.folder.id,
                self.editors.join(" ")
            )
        };
        if self.history_enabled() {
            if self.editors.is_empty() {
                edit.push_str("\tvfs objects = enzim_list shadow_copy2\n");
            } else {
                edit = edit.replace(
                    "vfs objects = enzim_list enzim_smart\n",
                    "vfs objects = enzim_list enzim_smart shadow_copy2\n",
                );
            }
            edit.push_str(&format!(
                "\tshadow:snapdir = {}/{}\n\tshadow:mountpoint = {}\n\tshadow:fixinodes = yes\n",
                HISTORY_ROOT,
                self.folder.id,
                target(&self.pool, &self.folder.name)
            ));
        }
        format!(
            "[{}]\n\tpath = {}\n\taccess based share enum = yes\n\tguest ok = no\n\tvalid users = {users}\n\tread only = yes\n\tsmb3 unix extensions = no\n\twide links = no\n\tfollow symlinks = no\n\tveto files = /.enzimos-restore-*/\n{edit}",
            self.share,
            target(&self.pool, &self.folder.name)
        )
    }
}

/// Whether the disks have this folder at the path. Waits for them.
pub(crate) fn holds(path: &str, f: &Folder) -> bool {
    super::keep::subvolume(path).is_ok_and(|now| now == (f.subvolume_id, f.subvolume_uuid.clone()))
}

fn read(id: &str) -> Result<Binding> {
    require(valid_id(id), "bad readiness ID")?;
    parse(
        id,
        &std::fs::read(format!("{ROOT}/{id}.json")).map_err(unavailable)?,
    )
}
fn parse(id: &str, raw: &[u8]) -> Result<Binding> {
    let mut b: Binding = super::records::decode(raw)?;
    if b.share.is_empty() {
        b.share = format!("sp-{id}");
    }
    Ok(b)
}
fn markers(suffix: &str) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for file in std::fs::read_dir(ROOT).map_err(unavailable)? {
        let file = file.map_err(unavailable)?;
        if let Some(id) = file
            .file_name()
            .to_str()
            .and_then(|n| n.strip_suffix(suffix))
        {
            require(valid_id(id), "bad ready marker")?;
            ids.insert(id.into());
        }
    }
    Ok(ids)
}
fn active() -> Result<BTreeSet<String>> {
    markers(".ready")
}
fn tracked() -> Result<BTreeSet<String>> {
    let mut ids = active()?;
    ids.extend(markers(".closing")?);
    Ok(ids)
}
fn rewrite_include() -> Result<bool> {
    include(&runtime()?)
}
fn include(_lock: &File) -> Result<bool> {
    let mut config = String::new();
    for id in active()? {
        let b = read(&id)?;
        if b.verify(&id).is_ok() {
            config += &b.render();
        }
    }
    replace(INCLUDE, config.as_bytes())?;
    Ok(!config.is_empty())
}

fn reload() -> Result<()> {
    reload_within(None)
}

fn reload_within(limit: Option<std::time::Duration>) -> Result<()> {
    // Another folder can be withdrawn between the two steps.
    for _ in 0..3 {
        let has_exports = rewrite_include()?;
        if shares::apply_config(&StateFiles::system(), limit)? || !has_exports {
            return Ok(());
        }
    }
    Err(invalid("Smart exports rejected by Samba"))
}

pub(super) fn publication(
    pool_id: &str,
    pool: &str,
    folder: &super::Folder,
) -> Result<(Vec<String>, Vec<String>)> {
    let _lock = runtime()?;
    if !active()?.contains(&folder.id) {
        return Ok((vec![], vec![]));
    }
    let binding = read(&folder.id)?;
    require(
        binding.pool_id == pool_id && binding.pool == pool && binding.folder == *folder,
        "publication changed",
    )?;
    binding.verify(&folder.id)?;
    command("systemctl", &["is-active", "--quiet", &unit(&folder.id)])?;
    command("systemctl", &["is-active", "--quiet", "smb.service"])?;
    require(
        std::fs::read_to_string(INCLUDE)
            .map_err(unavailable)?
            .contains(&binding.render())
            && std::fs::read_to_string("/etc/samba/smb.conf")
                .map_err(unavailable)?
                .lines()
                .any(|l| l.trim() == format!("include = {INCLUDE}")),
        "sharing configuration changed",
    )?;
    Ok((binding.users.into_values().collect(), binding.editors))
}

const HISTORY_ROOT: &str = "/run/enzimos-smart-history";

// Smart exports prohibit following links. Bind only verified immutable subvolumes,
// and drain SMB handles before unmounting them during withdrawal.
fn publish_history(binding: &Binding) -> Result<()> {
    detach_history(&binding.folder.id)?;
    attach_history(binding)
}

fn attach_history(binding: &Binding) -> Result<()> {
    let folder = &binding.folder;
    if !binding.history_enabled() {
        return Ok(());
    }
    let dir = format!("{HISTORY_ROOT}/{}", folder.id);
    let home = binding
        .history_home
        .as_deref()
        .ok_or_else(|| invalid("missing snapshot home"))?;
    let entries = folder
        .snapshots
        .iter()
        .map(|s| (s.id.clone(), s.created))
        .collect();
    for (stamp, id) in super::super::shadow::timestamps(entries) {
        let path = history_root(home, folder, &id)?;
        let dest = format!("{dir}/{stamp}");
        if super::super::mounted_at(&dest) {
            continue;
        }
        std::fs::create_dir_all(&dest).map_err(unavailable)?;
        command(
            "mount",
            &["-o", "bind,ro,nodev,nosuid,noexec", &path, &dest],
        )?;
        require(
            super::activation::option(&dest, "ro")?
                && super::folders::identity(&dest)? == super::folders::identity(&path)?,
            "wrong snapshot mount",
        )?;
    }
    Ok(())
}

fn detach_history(id: &str) -> Result<()> {
    require(valid_id(id), "invalid folder")?;
    let dir = format!("{HISTORY_ROOT}/{id}");
    if !Path::new(&dir).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    for entry in std::fs::read_dir(&dir).map_err(unavailable)? {
        let entry = entry.map_err(unavailable)?;
        let path = entry.path();
        let dest = path
            .to_str()
            .ok_or_else(|| invalid("invalid snapshot mount"))?;
        require(
            entry.file_name().to_string_lossy().starts_with("@GMT-")
                && entry.file_type().map_err(unavailable)?.is_dir(),
            "unexpected snapshot entry",
        )?;
        if super::super::mounted_at(dest) {
            command("umount", &[dest])?;
        }
        std::fs::remove_dir(path).map_err(unavailable)?;
    }
    std::fs::remove_dir(dir).map_err(unavailable)
}

/// Take a snapshot out of its share before it is deleted. False while someone
/// has it open. It is shown again if it stays in the records.
pub(super) fn release_snapshot(id: &str) -> Result<bool> {
    require(valid_id(id), "invalid snapshot")?;
    let _lock = runtime()?;
    if super::schedule::in_use(id)? {
        return Ok(false);
    }
    let mounts = std::fs::read_to_string("/proc/thread-self/mountinfo").map_err(unavailable)?;
    let shown = mounts.lines().filter_map(|l| {
        let mut cols = l.split(' ').skip(3);
        let (root, at) = (cols.next()?, cols.next()?);
        (root.ends_with(&format!("/.history-{id}")) && at.starts_with(HISTORY_ROOT)).then_some(at)
    });
    for at in shown {
        STALE.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Err(e) = command("umount", &[at]) {
            tracing::debug!(at, %e, "snapshot still open");
            return Ok(false);
        }
        std::fs::remove_dir(at).map_err(unavailable)?;
    }
    Ok(true)
}

pub(crate) fn writable_folders() -> Result<Vec<(String, String)>> {
    if !Path::new(ROOT).is_dir() {
        return Ok(Vec::new());
    }
    let _lock = runtime()?;
    let mut folders = Vec::new();
    for id in active()? {
        let binding = read(&id)?;
        if !binding.editors.is_empty()
            && binding.history_home.is_some()
            && binding.verify(&id).is_ok()
        {
            folders.push((
                target(&binding.pool, &binding.folder.name),
                format!("smart:{id}"),
            ));
        }
    }
    Ok(folders)
}

pub(crate) fn browser_shares(uid: &str, account: &str) -> Result<Vec<crate::files::Visible>> {
    if !valid_id(uid) || !Path::new(ROOT).is_dir() {
        return Ok(Vec::new());
    }
    let mut shares = Vec::new();
    // Not under the runtime lock, whose holder can wait for a disk. Each marker is a new file.
    let ready = |id: &str| std::fs::metadata(format!("{ROOT}/{id}.ready")).map(|m| m.ino());
    for id in active()? {
        let Ok(marker) = ready(&id) else { continue };
        let Ok(binding) = read(&id) else { continue };
        if binding.users.get(uid).map(String::as_str) != Some(account)
            || binding.verify(&id).is_err()
            || !ready(&id).is_ok_and(|now| now == marker)
        {
            continue;
        }
        let Some(home) = binding.history_home else {
            continue;
        };
        let writable = binding.editors.iter().any(|e| e == account);
        let folder = binding.folder;
        shares.push(crate::files::Visible {
            name: format!("sp-{id}"),
            display_name: Some(folder.name.clone()),
            path: target(&binding.pool, &folder.name),
            source: format!("smart:{id}"),
            level: if writable {
                enzimos_server_protocol::ShareLevel::Write
            } else {
                enzimos_server_protocol::ShareLevel::Read
            },
            read_only: !writable,
            history: Some((home, folder)),
        });
    }
    Ok(shares)
}

/// Every folder this person was given, also while it can't be opened, and whether no pool is
/// missing. This reads only what the server has recorded, without the storage lock, whose holder
/// can wait for a disk.
pub(crate) fn given_folders(
    uid: &str,
    account: &str,
) -> Result<(Vec<crate::files::Visible>, bool)> {
    let Some(mount) = super::super::inventory::SMART.get() else {
        return Ok((Vec::new(), true));
    };
    require(
        ACCOUNTS_READ.load(std::sync::atomic::Ordering::SeqCst),
        "accounts not known yet",
    )?;
    if CURRENT
        .read()
        .map_err(unavailable)?
        .get(uid)
        .map(String::as_str)
        != Some(account)
    {
        return Ok((Vec::new(), true));
    }
    let mut journal = super::journal::Journal::pin(mount.clone(), false)?;
    journal.review = true;
    let store = Store::load(journal)?;
    let layouts = store.enrolled_pools()?.into_iter().filter_map(|pool| {
        let history = match store.history(&pool) {
            Ok(history) => history,
            Err(e) => return Some(Err(e)),
        };
        let head = history.head.as_ref().filter(|_| !history.destroyed)?;
        let layout = super::absence::layout_of(&store.journal, &pool, head);
        Some(layout.ok_or_else(|| invalid("folders not known yet")))
    });
    Ok(given_in(layouts, uid, account))
}

/// A pool that can't be read right now doesn't hide the folders of the others.
fn given_in(
    layouts: impl Iterator<Item = Result<Layout>>,
    uid: &str,
    account: &str,
) -> (Vec<crate::files::Visible>, bool) {
    let mut complete = true;
    let mut given = Vec::new();
    for layout in layouts {
        let layout = match layout {
            Ok(layout) => layout,
            Err(e) => {
                tracing::debug!("a pool's shared folders aren't known: {e:#}");
                complete = false;
                continue;
            }
        };
        let folders = { layout.folders.iter() }.filter(|f| f.retained_until.is_none());
        given.extend(folders.filter_map(|f| {
            let mut grants = f.grants.iter();
            let grant = grants.find(|g| g.account_uid == uid && g.name_at_grant == account)?;
            let writable = grant.edit == Some(true);
            Some(crate::files::Visible {
                name: format!("sp-{}", f.id),
                display_name: Some(f.name.clone()),
                path: target(&layout.name, &f.name),
                source: format!("smart:{}", f.id),
                level: if writable {
                    enzimos_server_protocol::ShareLevel::Write
                } else {
                    enzimos_server_protocol::ShareLevel::Read
                },
                read_only: !writable,
                history: None,
            })
        }));
    }
    (given, complete)
}

#[test]
fn a_paused_folder_is_named_only_to_the_people_it_was_given_to() {
    let folder = |name: &str, uid: &str, retained_until| Folder {
        previous_versions: None,
        snapshots: vec![],
        retained_from: None,
        id: name.into(),
        name: name.into(),
        area: "area".into(),
        subvolume_id: 257,
        subvolume_uuid: "uuid".into(),
        grants: vec![enzimos_server_protocol::SmartGrant {
            account_uid: uid.into(),
            name_at_grant: "ben".into(),
            installation_id: "installation".into(),
            epoch: 1,
            edit: Some(true),
        }],
        retained_until,
    };
    let folders = [
        folder("docs", "ben", None),
        folder("deleted", "ben", Some(500)),
        folder("private", "anna", None),
    ];
    let layout: Layout = serde_json::from_value(serde_json::json!({
        "name":"pool","members":[],"retired":[],"areas":[],"folders":folders,
    }))
    .unwrap();
    let names = |uid, account| {
        let pools = [Err(invalid("unreadable")), Ok(layout.clone())];
        let (given, complete) = given_in(pools.into_iter(), uid, account);
        assert!(!complete);
        given.into_iter().map(|s| s.name).collect::<Vec<_>>()
    };
    assert_eq!(names("ben", "ben"), ["sp-docs"]);
    assert!(names("ben", "renamed").is_empty());
}

pub(crate) fn save_before_restore(state: &StateFiles, f: &Folder) -> Result<String> {
    let mount = super::super::inventory::SMART
        .get()
        .ok_or_else(|| invalid("Storage unavailable"))?;
    let op = super::backend::Operation::new("smart-folder-snapshot", mount, state);
    let params = serde_json::json!({"pool":read(&f.id)?.pool_id,"folder":f.id,"confirm":f.name});
    op.run_now(&params)?["snapshot"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| invalid("Could not save an earlier version"))
}

pub(crate) fn history_root(home: &str, folder: &Folder, snapshot: &str) -> Result<String> {
    let entry = folder
        .snapshots
        .iter()
        .find(|s| s.id == snapshot && valid_id(snapshot))
        .ok_or_else(|| invalid("unknown folder snapshot"))?;
    require(mounted(home, &folder.area, 5)?, "snapshot home unavailable")?;
    let path = format!("{home}/.history-{snapshot}");
    require(
        super::folders::identity(&path)?
            == Some((entry.subvolume_id, entry.subvolume_uuid.clone())),
        "snapshot binding changed",
    )?;
    super::snapshots::immutable(&path)?;
    Ok(path)
}

/// Only currently published, identity-checked mounts are readable by backup.
pub(crate) fn backup_sources() -> Result<Vec<(Folder, String)>> {
    let _lock = runtime()?;
    let mut paths = Vec::new();
    for id in active()? {
        let binding = read(&id)?;
        if binding.verify(&id).is_ok() {
            let path = target(&binding.pool, &binding.folder.name);
            paths.push((binding.folder, path));
        }
    }
    Ok(paths)
}

pub fn check(id: &str) -> Result<()> {
    let _lock = runtime()?;
    read(id)?.verify(id)
}

/// True once only these Unix accounts are still in the share.
fn only_open_for(report: &str, service: &str, path: &str, uids: &BTreeSet<u64>) -> Result<bool> {
    let v: serde_json::Value = serde_json::from_str(report).map_err(invalid)?;
    let rows = |v: &serde_json::Value| {
        v.as_object()
            .cloned()
            .ok_or_else(|| invalid("missing SMB status section"))
    };
    let text = |v: &serde_json::Value| {
        v.as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("unknown SMB entry"))
    };
    let allowed = |v: &serde_json::Value| v.as_u64().is_some_and(|uid| uids.contains(&uid));
    for row in rows(&v["tcons"])?.values() {
        if text(&row["service"])?.eq_ignore_ascii_case(service)
            && !allowed(&v["sessions"][text(&row["session_id"])?]["uid"])
        {
            return Ok(false);
        }
    }
    for row in rows(&v["open_files"])?.values() {
        if Path::new(&text(&row["service_path"])?).starts_with(path)
            && !rows(&row["opens"])?.values().all(|o| allowed(&o["uid"]))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn drained(report: &str, service: &str, path: &str) -> Result<bool> {
    let v: serde_json::Value = serde_json::from_str(report).map_err(invalid)?;
    let rows = |section: &str| {
        v[section]
            .as_object()
            .ok_or_else(|| invalid("missing SMB status section"))
    };
    for row in rows("tcons")?.values() {
        let name = row["service"]
            .as_str()
            .ok_or_else(|| invalid("unknown SMB tree"))?;
        if name.eq_ignore_ascii_case(service) {
            return Ok(false);
        }
    }
    for row in rows("open_files")?.values() {
        let dir = row["service_path"]
            .as_str()
            .ok_or_else(|| invalid("unknown SMB file"))?;
        if Path::new(dir).starts_with(path) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Who has a file of the share open, and on which device. A folder that is
/// only shown in a window doesn't count: it is closed with the share.
fn open_files(
    report: &str,
    path: &str,
    users: &BTreeMap<String, String>,
    folder: impl Fn(&Path) -> bool,
) -> Result<BTreeSet<String>> {
    let v: serde_json::Value = serde_json::from_str(report).map_err(invalid)?;
    let rows = |v: &serde_json::Value| v.as_object().cloned().unwrap_or_default();
    let sessions = rows(&v["sessions"]);
    let mut people = BTreeSet::new();
    for row in rows(&v["open_files"]).values() {
        let dir = Path::new(row["service_path"].as_str().unwrap_or_default());
        let name = row["filename"].as_str().unwrap_or_default();
        if !dir.starts_with(path) || folder(&dir.join(name)) {
            continue;
        }
        for open in rows(&row["opens"]).values() {
            let pid = &open["server_id"]["pid"];
            let session = sessions.values().find(|s| &s["server_id"]["pid"] == pid);
            let text = |key: &str| {
                session
                    .and_then(|s| s[key].as_str())
                    .unwrap_or_default()
                    .to_owned()
            };
            let user = text("username");
            let user = users.values().find(|u| u.eq_ignore_ascii_case(&user));
            people.insert(match (user, text("remote_machine")) {
                (Some(user), device) if !device.is_empty() => format!("{user} ({device})"),
                (Some(user), _) => user.clone(),
                (None, device) if !device.is_empty() => device,
                _ => "Someone".into(),
            });
        }
    }
    Ok(people)
}

fn people_with_files(id: &str) -> Result<BTreeSet<String>> {
    let (path, users) = {
        let _lock = runtime()?;
        if !active()?.contains(id) {
            return Ok(BTreeSet::new());
        }
        let b = read(id)?;
        b.validate(id)?;
        (target(&b.pool, &b.folder.name), b.users)
    };
    if command(
        "systemctl",
        &["show", "--property=ActiveState", "--value", "smb.service"],
    )?
    .trim()
        != "active"
    {
        return Ok(BTreeSet::new());
    }
    let report = smb_report(REPORT_LIMIT, false)?;
    open_files(&report, &path, &users, |p| p.is_dir())
}

/// Gives people a moment to close their files, before anything is closed.
pub(super) fn await_files(id: &str, patience: std::time::Duration) -> Result<()> {
    let start = std::time::Instant::now();
    loop {
        let people = people_with_files(id)?;
        if people.is_empty() {
            return Ok(());
        }
        if start.elapsed() >= patience {
            let people = people.into_iter().collect::<Vec<_>>().join(", ");
            return Err(crate::operation::Refusal(
                "smart-folder-open",
                format!(
                    "Files in this folder are still open: {people}. Nothing was changed. Close them, then try again."
                ),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

fn await_close(id: &str) -> Result<()> {
    await_smb(id, |report, share, path| {
        if !drained(report, share, path)? {
            return Ok(false);
        }
        // Samba has closed the handles. A prefetch thread can still be in
        // the kernel with a duplicate. Its shared lock ends after close.
        match File::open(format!("{ROOT}/{id}.reading")) {
            Ok(file) => match file.try_lock() {
                Ok(()) => Ok(true),
                Err(std::fs::TryLockError::WouldBlock) => Err(crate::operation::Refusal(
                    "smart-folder-busy",
                    "The server is still reading this folder. Try again shortly.".into(),
                )),
                Err(std::fs::TryLockError::Error(e)) => Err(unavailable(e)),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(unavailable(e)),
        }
    })
}

/// Longer than a save can keep Samba waiting, see `WAIT` in enzim_smart.c.
const SAMBA_WAIT: std::time::Duration = std::time::Duration::from_secs(12);

const REPORT_LIMIT: Duration = Duration::from_secs(2);

fn smb_report(remaining: Duration, numeric: bool) -> Result<String> {
    // A zero timeout disables the limit in coreutils.
    let limit = format!("{}s", remaining.min(REPORT_LIMIT).as_secs_f64().max(0.001));
    let mut args = vec!["--signal=KILL", &limit, "smbstatus", "--json"];
    if numeric {
        args.push("--numeric");
    }
    command("timeout", &args)
}

fn await_smb(id: &str, closed: impl Fn(&str, &str, &str) -> Result<bool>) -> Result<()> {
    let b = read(id)?;
    b.validate(id)?;
    let path = target(&b.pool, &b.folder.name);
    await_report(|remaining| {
        let report = smb_report(remaining, true)?;
        closed(&report, &b.share, &path)
    })
}

fn await_report(mut check: impl FnMut(Duration) -> Result<bool>) -> Result<()> {
    let start = std::time::Instant::now();
    let mut last = None;
    while let Some(remaining) = SAMBA_WAIT.checked_sub(start.elapsed()) {
        match check(remaining) {
            Ok(true) => return Ok(()),
            Ok(false) => last = None,
            Err(e) => last = Some(e),
        }
        std::thread::sleep(
            Duration::from_millis(100).min(SAMBA_WAIT.saturating_sub(start.elapsed())),
        );
    }
    Err(last.unwrap_or_else(|| invalid("SMB handles still open")))
}

#[test]
fn a_removed_person_must_hold_no_connection_or_file() {
    let check = |tcon: &str, uid: u64| {
        let report = format!(
            r#"{{"sessions":{{"7":{{"uid":1001}},"8":{{"uid":1002}}}},
            "tcons":{{"1":{{"service":"SP-A","session_id":"7"}},"2":{{"service":"{tcon}","session_id":"8"}}}},
            "open_files":{{"x":{{"service_path":"/srv/pools/p/docs","opens":{{"1":{{"uid":{uid}}}}}}}}}}}"#
        );
        only_open_for(
            &report,
            "sp-a",
            "/srv/pools/p/docs",
            &BTreeSet::from([1001]),
        )
        .unwrap()
    };
    assert!(check("sp-b", 1001));
    assert!(!check("sp-a", 1001));
    assert!(!check("sp-b", 1002));
}

#[test]
fn withdrawal_needs_complete_tree_and_handle_evidence() {
    let check = |s| drained(s, "sp-a", "/srv/pools/p/docs");
    assert!(check(r#"{"tcons":{}}"#).is_err());
    assert!(check(r#"{"tcons":{},"open_files":{"1":{}}}"#).is_err());
    assert!(!check(r#"{"tcons":{"1":{"service":"SP-A"}},"open_files":{}}"#).unwrap());
    assert!(
        !check(r#"{"tcons":{},"open_files":{"2":{"service_path":"/srv/pools/p/docs/"}}}"#).unwrap()
    );
    assert!(check(r#"{"tcons":{"1":{"service":"classic"}},"open_files":{"2":{"service_path":"/srv/pools/p/docs2"}}}"#).unwrap());
}

pub fn withdraw(id: &str) -> Result<()> {
    require(valid_id(id), "bad readiness ID")?;
    // Commit withdrawal before any interaction with Samba. Its workers
    // can be synchronously waiting on bound_folder() in this process.
    let closing = format!("{ROOT}/{id}.closing");
    let (share, binding, token) = {
        let _lock = runtime()?;
        mark_closing(id)?;
        if !Path::new(&closing).try_exists().map_err(unavailable)? {
            drop(_lock);
            return super::app_folders::withdraw(id);
        }
        let b = read(id)?;
        (
            b.share.clone(),
            super::records::encode(&b)?,
            File::open(&closing).map_err(unavailable)?,
        )
    };
    // While the system or this server stops, systemd queues a reload of Samba
    // behind that stop. Still withdraw and drain every export.
    let state = |args: &[&str]| {
        command("systemctl", &[&["show", "--value"], args].concat()).unwrap_or_default()
    };
    if state(&["--property=SystemState"]).trim() == "stopping"
        || state(&["--property=ActiveState", "enzimos-server-system.service"]).trim()
            == "deactivating"
    {
        rewrite_include()?;
    } else {
        // Another change can hang on a disk. Samba already reads the list that
        // this folder was just taken out of.
        match reload_within(Some(std::time::Duration::from_secs(10))) {
            Err(e) if e.0 == shares::BUSY => tracing::warn!(id, "closing without a new smb.conf"),
            done => done?,
        }
    }
    let apps = super::app_folders::withdraw(id);
    let mut confirmed = false;
    for _ in 0..50 {
        match command(
            "systemctl",
            &["show", "--property=ActiveState", "--value", "smb.service"],
        )?
        .trim()
        {
            "active" => {
                command("smbcontrol", &["smbd", "reload-config"])?;
                super::failpoint("share-close")?;
                command("smbcontrol", &["smbd", "close-share", &share])?;
                // An accepted control message is not proof of withdrawal.
                // Leave .closing in place on timeout or incomplete evidence.
                await_close(id)?;
                confirmed = true;
                break;
            }
            "inactive" => {
                confirmed = true;
                break;
            }
            "deactivating" => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            _ => return Err(invalid("Samba withdrawal unconfirmed")),
        }
    }
    require(confirmed, "Samba withdrawal unconfirmed")?;
    apps?;
    let _lock = runtime()?;
    if Path::new(&closing).try_exists().map_err(unavailable)? {
        require(
            !active()?.contains(id)
                && super::records::encode(&read(id)?)? == binding
                && std::fs::metadata(&closing).map_err(unavailable)?.ino()
                    == token.metadata().map_err(unavailable)?.ino(),
            "binding changed during withdrawal",
        )?;
        detach_history(id)?;
        let _ = std::fs::remove_file(format!("{ROOT}/{id}.people"));
        std::fs::remove_file(closing).map_err(unavailable)?;
    }
    Ok(())
}

/// Change who may use a published share without closing it for the others.
/// The marker stays until Samba let go of everybody else, so that an
/// interrupted change is finished by the next publication.
fn set_people(
    lock: &File,
    id: &str,
    mut b: Binding,
    users: BTreeMap<String, String>,
    editors: Vec<String>,
) -> Result<()> {
    require(
        !users.is_empty() && b.editors.is_empty() == editors.is_empty(),
        "share needs another mount",
    )?;
    replace(&format!("{ROOT}/{id}.people"), b"")?;
    b.users = users;
    b.editors = editors;
    replace(&format!("{ROOT}/{id}.json"), &super::records::encode(&b)?)?;
    include(lock)?;
    super::writers::permits::withdraw_others(id, &b.users);
    Ok(())
}

/// Shares whose removed people are being disconnected without Store. Whoever
/// holds Store must not wait for that, because Samba may be waiting for Store.
static SETTLING: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());

struct Settling(String);

impl Settling {
    fn list() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
        SETTLING.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn begin(id: &str) -> Option<Self> {
        Self::list()
            .insert(id.to_owned())
            .then(|| Self(id.to_owned()))
    }
}

impl Drop for Settling {
    fn drop(&mut self) {
        Self::list().remove(&self.0);
    }
}

/// Samba closes only the connections that the new list no longer allows.
fn settle_people(id: &str) -> Result<()> {
    let marker = format!("{ROOT}/{id}.people");
    let (share, token, uids) = {
        let _lock = runtime()?;
        if active()?.contains(id) && !markers(".people")?.contains(id) {
            return Ok(());
        }
        let token = File::open(&marker).map_err(unavailable)?;
        let mut uids = BTreeSet::new();
        let b = read(id)?;
        for name in b.users.values() {
            if let Some(user) = nix::unistd::User::from_name(name).map_err(unavailable)? {
                uids.insert(user.uid.as_raw().into());
            }
        }
        (b.share, token, uids)
    };
    reload()?;
    command("smbcontrol", &["smbd", "reload-config"])?;
    super::failpoint("share-people")?;
    command("smbcontrol", &["smbd", "close-denied-share", &share])?;
    await_smb(id, |report, name, path| {
        only_open_for(report, name, path, &uids)
    })?;
    let _lock = runtime()?;
    require(active()?.contains(id), "share closed meanwhile")?;
    // A later change has its own marker and finishes itself.
    if std::fs::metadata(&marker).is_ok_and(|m| token.metadata().is_ok_and(|t| t.ino() == m.ino()))
    {
        std::fs::remove_file(marker).map_err(unavailable)?;
    }
    Ok(())
}

pub(super) fn stop_area_folders(pool: &str, area: &str) -> Result<()> {
    let ids = {
        let _lock = runtime()?;
        tracked()?
    };
    let mut result = Ok(());
    for id in ids {
        match read(&id) {
            Ok(b) if b.validate(&id).is_ok() && (b.pool_id != pool || b.folder.area != area) => {
                continue;
            }
            Err(e) => result = Err(e),
            _ => {}
        }
        // An unreadable binding cannot safely be attributed to another area.
        if let Err(e) = stop(&id) {
            result = Err(e);
        }
    }
    result
}

// A share can lose its .closing marker before its systemd unit stops.
// Finish that withdrawal for the reviewed home only, outside the Store lock.
pub(super) fn stop_replacing(pool: &str, layout: &Layout, area: &str) -> Result<()> {
    stop_area_folders(pool, area)?;
    for f in undeleted(layout).filter(|f| f.area == area) {
        if !super::linux::inactive(&f.id)? {
            let b = read(&f.id)?;
            b.validate(&f.id)?;
            require(
                b.pool_id == pool && b.folder.area == area,
                "binding changed",
            )?;
            withdraw(&f.id)?;
            command("systemctl", &["stop", &unit(&f.id)])?;
            require(!published(&f.id)?, STILL_SHARED)?;
        }
    }
    Ok(())
}

pub(super) fn stop_pool(pool: &str) -> Result<()> {
    let ids = {
        let _lock = runtime()?;
        tracked()?
    };
    let mut result = Ok(());
    for id in ids {
        match read(&id) {
            Ok(b) if b.validate(&id).is_ok() && b.pool_id != pool => continue,
            Err(e) => result = Err(e),
            _ => {}
        }
        // An unreadable binding cannot safely be attributed to another pool.
        // Never skip later shares on a partial withdrawal.
        if let Err(e) = stop(&id) {
            result = Err(e);
        }
    }
    result
}

/// `systemctl show` quotes a name that contains a backslash and doubles it.
fn lists_unit(list: &str, unit: &str) -> bool {
    list.split_whitespace()
        .any(|u| u.trim_matches('"').replace(r"\\", r"\") == unit)
}

/// A deleted folder is unmounted before that is recorded, and a new folder may
/// already be mounted under its name.
fn undeleted(layout: &Layout) -> impl Iterator<Item = &Folder> {
    layout.folders.iter().filter(|f| f.retained_until.is_none())
}

// Cache transitions require all old exports of this home to be gone before switching devices.
pub(super) fn detach_area_folders(layout: &Layout, area: &str) -> Result<()> {
    for f in undeleted(layout).filter(|f| f.area == area) {
        detach_folder(layout, f)?;
    }
    Ok(())
}

/// Only for folders that nobody can save to. The caller waits until nothing uses
/// their disks any more.
pub(super) fn detach_readers(layout: &Layout, area: &str) -> Result<()> {
    for f in undeleted(layout).filter(|f| f.area == area) {
        let path = target(&layout.name, &f.name);
        if mounted(&path, &f.area, f.subvolume_id)? {
            require(
                super::activation::option(&path, "ro")?,
                "folder not read-only",
            )?;
            command("umount", &["-l", &path])?;
        }
    }
    Ok(())
}

/// Never use a lazy unmount. An old consumer pinning a folder blocks
/// verification even after Samba accepted a close-share request.
pub(super) fn detach_folders(layout: &Layout) -> Result<()> {
    for f in undeleted(layout) {
        detach_folder(layout, f)?;
    }
    Ok(())
}

pub(super) fn any_shared(layout: &Layout, home: &str) -> Result<bool> {
    let _lock = runtime()?;
    let active = active()?;
    Ok(undeleted(layout).any(|f| f.area == home && active.contains(&f.id)))
}

pub(super) fn users_of_home(pool: &str, layout: &Layout, home: &str) -> Result<BTreeSet<String>> {
    let mut names: BTreeSet<_> = program_inside(pool, layout, Some(home))?
        .into_iter()
        .collect();
    for f in undeleted(layout).filter(|f| f.area == home) {
        names.extend(people_with_files(&f.id)?);
    }
    Ok(names)
}

pub(super) fn program_holds(pool: &str, layout: &Layout, home: &str) -> bool {
    program_inside(pool, layout, Some(home)).is_ok_and(|program| program.is_some())
}

fn program_inside(pool: &str, layout: &Layout, of: Option<&str>) -> Result<Option<String>> {
    let is = |id: &str| of.is_none_or(|of| of == id);
    let mut paths = Vec::new();
    for area in layout.homes().filter(|a| is(a)) {
        paths.push(super::writers::home_mount_path(pool, layout, area)?);
    }
    let folders = undeleted(layout).filter(|f| is(&f.area) || is(&f.id));
    paths.extend(folders.map(|f| target(&layout.name, &f.name)));
    Ok(super::linux::open_in(&paths))
}

/// Whether a program on the server keeps this home from being closed for
/// saving. Its file system stays writable until the last such file is closed.
pub(super) fn held_open(pool: &str, layout: &Layout, area: &str) -> Result<bool> {
    let root = super::writers::home_mount_path(pool, layout, area)?;
    let closed = mounted(&root, area, 5)?
        && command(
            "findmnt",
            &["-rn", "-o", "FS-OPTIONS", "--mountpoint", &root],
        )?
        .trim()
        .split(',')
        .any(|v| v == "ro");
    Ok(!closed && program_inside(pool, layout, Some(area))?.is_some())
}

/// Refuse while a program has something of a home or folder open, before
/// anything is closed. Without one, the whole pool counts.
pub(super) fn require_closed(pool: &str, layout: &Layout, of: Option<&str>) -> Result<()> {
    // A backup or restore of the server goes on by itself later.
    for home in layout.homes().filter(|a| of.is_none_or(|of| of == *a)) {
        super::audit::Reading::end(&super::writers::home_mount_path(pool, layout, home)?);
    }
    let start = std::time::Instant::now();
    while let Some(program) = program_inside(pool, layout, of)? {
        if start.elapsed() < std::time::Duration::from_secs(2) {
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        }
        return Err(crate::operation::Refusal(
            "smart-folder-busy",
            format!(
                "The program \"{program}\" on this server still has files or folders open here. Nothing was changed. Close it, then try again."
            ),
        ));
    }
    Ok(())
}

fn detach_folder(layout: &Layout, f: &Folder) -> Result<()> {
    let path = target(&layout.name, &f.name);
    require(
        !published(&f.id)? && super::linux::inactive(&f.id)?,
        "folder still active",
    )?;
    require(
        !super::app_folders::mounted(&f.id)?,
        "an app still uses the folder",
    )?;
    if mounted(&path, &f.area, f.subvolume_id)? {
        command("umount", &[&path])?;
        require(
            !mounted(&path, &f.area, f.subvolume_id)?,
            "folder still mounted",
        )?;
    }
    Ok(())
}

/// Only the server itself can still use a folder whose share is closed.
pub(super) fn release_folder(layout: &Layout, f: &Folder) -> Result<()> {
    let start = std::time::Instant::now();
    while let Err(e) = detach_folder(layout, f) {
        if start.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(500));
            continue;
        }
        tracing::warn!(folder = %f.id, %e, "folder still in use");
        return Err(crate::operation::Refusal(
            "smart-folder-busy",
            format!(
                "The server is still reading or saving files in {}, for example for a backup or a restore. Nothing was changed. Try again when it has finished.",
                f.name
            ),
        ));
    }
    Ok(())
}

/// The name of a deleted folder can be used again.
pub(super) fn forget_export(id: &str) -> Result<()> {
    let _lock = runtime()?;
    match std::fs::remove_file(format!("{ROOT}/{id}.export")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(unavailable(e)),
        _ => Ok(()),
    }
}

pub(super) const STILL_SHARED: &str = "share remains published";

fn shared(id: &str) -> Result<bool> {
    let _lock = runtime()?;
    Ok(active()?.contains(id) || markers(".closing")?.contains(id))
}

pub fn stop(id: &str) -> Result<()> {
    require(valid_id(id), "bad readiness ID")?;
    if shared(id)? {
        // Revoke admission and drain the share here. A failed stop or an
        // already inactive unit may never run ExecStop.
        withdraw(id)?;
        command("systemctl", &["stop", &unit(id)])?;
        let _lock = runtime()?;
        require(!tracked()?.contains(id), STILL_SHARED)?;
    }
    super::app_folders::withdraw(id)
}

fn mark_closing(id: &str) -> Result<()> {
    let ready = format!("{ROOT}/{id}.ready");
    if Path::new(&ready).try_exists().map_err(unavailable)? {
        std::fs::rename(ready, format!("{ROOT}/{id}.closing")).map_err(unavailable)?;
    }
    super::writers::permits::withdraw_folder(id);
    Ok(())
}

/// Lock order: policy turn, Store, runtime marker. Release all three
/// before contacting systemd or waiting on a synchronous Samba worker.
pub(crate) fn revoke_account(mount: super::IntentMount, uid: &str) -> Result<()> {
    let list = {
        let _turn = super::writers::priority::policy("smart-folder-share")?;
        let mut store = Store::for_dispatch(mount)?;
        store.revoke(uid, super::AccountEvent::Deleted)?;
        let lock = runtime()?;
        let mut list = Vec::new();
        for id in tracked()? {
            let b = read(&id)?;
            if b.users.contains_key(uid) {
                let mut users = b.users.clone();
                let name = users.remove(uid);
                let mut editors = b.editors.clone();
                editors.retain(|e| Some(e) != name.as_ref());
                let open = Settling::begin(&id).filter(|_| {
                    active().is_ok_and(|a| a.contains(&id))
                        && set_people(&lock, &id, b, users, editors).is_ok()
                });
                if open.is_none() {
                    mark_closing(&id)?;
                }
                list.push((id, open));
            }
        }
        list
    };
    let mut result = Ok(());
    for (id, open) in list {
        if open.is_some() {
            match settle_people(&id) {
                Ok(()) => continue,
                Err(e) => tracing::warn!(folder = id, %e, "Share closed to remove a person"),
            }
            let _lock = runtime()?;
            mark_closing(&id)?;
        }
        if let Err(e) = stop(&id) {
            result = Err(e);
        }
    }
    result
}

/// Keeps programs from writing below the path of a folder that isn't shared.
pub(crate) fn keep_empty(at: &Path) -> Result<()> {
    let _lock = runtime()?;
    // Never protect the shared folder itself.
    if crate::safe_fs::open_dir(at).is_ok_and(|dir| crate::cloud::mount_root(&dir)) {
        return Ok(());
    }
    guard_mountpoint(at.to_str().ok_or_else(|| invalid("invalid path"))?)
}

fn guard_mountpoint(path: &str) -> Result<()> {
    let root = crate::safe_fs::open_dir(Path::new("/srv")).map_err(unavailable)?;
    let rel = Path::new(path).strip_prefix("/srv").map_err(invalid)?;
    let dir = File::from(crate::safe_fs::ensure_dirs(&root, rel, 0o755).map_err(unavailable)?);
    let meta = dir.metadata().map_err(unavailable)?;
    require(
        meta.uid() == 0
            && meta.mode() & 0o022 == 0
            && std::fs::read_dir(path)
                .map_err(unavailable)?
                .next()
                .is_none(),
        "mountpoint not private or empty",
    )?;
    command("chattr", &["+i", path])?;
    let flags = command("lsattr", &["-d", path])?;
    require(
        flags
            .split_whitespace()
            .next()
            .is_some_and(|s| s.contains('i')),
        "mountpoint is not immutable",
    )
}

fn live<'a>(layout: &'a Layout, id: &str) -> Result<&'a Folder> {
    layout
        .folders
        .iter()
        .find(|f| f.id == id && f.retained_until.is_none())
        .ok_or_else(|| invalid("folder not live"))
}

impl Store {
    pub fn publish(
        &mut self,
        revision: &Revision,
        layout: &Layout,
        id: &str,
        enabled: &BTreeMap<String, String>,
    ) -> Result<()> {
        super::jobs::verify_layout(revision, layout)?;
        match self.reconcile(&revision.pool)? {
            super::Assembly::Ready { revision: r, .. } if r == *revision => {
                self.publish_ready(revision, layout, id, enabled, &mut Turn::default())
            }
            // An interrupted relocation closes only the areas it moves.
            super::Assembly::Fenced(_) => {
                let f = live(layout, id)?;
                require(
                    self.unmoved(&revision.pool)?
                        .is_some_and(|(r, _, moving)| r == *revision && !moving.contains(&f.area)),
                    "pool not ready",
                )?;
                self.publish_folder(revision, layout, f, enabled, &mut Turn::default())
            }
            _ => Err(invalid("pool not ready")),
        }
    }

    /// The pool's records were verified since Store was taken, and the devices
    /// in `turn` as well.
    fn publish_ready(
        &self,
        revision: &Revision,
        layout: &Layout,
        id: &str,
        enabled: &BTreeMap<String, String>,
        turn: &mut Turn,
    ) -> Result<()> {
        let f = live(layout, id)?;
        if let Some(job) = super::disk_move::open_job(self, &revision.pool)?
            && f.area == job.area_uuid
        {
            // Its files can be on the old and the new disks.
            let devices = super::disk_move::devices(&revision.pool, layout, &job)?;
            turn.devices.insert(job.area_uuid, devices);
        }
        self.publish_folder(revision, layout, f, enabled, turn)
    }

    fn publish_folder(
        &self,
        revision: &Revision,
        layout: &Layout,
        f: &Folder,
        enabled: &BTreeMap<String, String>,
        turn: &mut Turn,
    ) -> Result<()> {
        let mut users = BTreeMap::new();
        for grant in &f.grants {
            let uid = &grant.account_uid;
            let current = enabled.get(uid).map(|name| (uid.as_str(), name.as_str()));
            if self.permits(&f.id, grant, current)? {
                users.insert(uid.clone(), grant.name_at_grant.clone());
            }
        }
        super::activation::check_mappers(layout, &f.area)?;
        // Storage that nobody may write to can still be read.
        let reading = super::parity::rebuild::reading(&revision.pool, &f.area);
        let saving = reading.is_none()
            && super::activation::home_writable(&revision.pool, layout, &f.area).is_ok();
        let parity = layout.parity_sets.iter().find(|p| p.fs_uuid == f.area);
        if let Some(ps) = parity {
            // A repair can mount it only to look at the files, and stops the
            // arrays later.
            let job = super::parity::rebuild::current(&self.journal, &revision.pool, layout)?;
            require(
                !job.is_some_and(|job| {
                    job.unattended()
                        && job.holds(&ps.home_id)
                        && !job.live(&revision.pool, ps)
                        && reading != Some(super::parity::rebuild::Reading::Open)
                }),
                "the disks of this folder are being changed",
            )?;
            // The editor's ACL check needs the folder offline. Sharing it now
            // would disconnect readers as soon as the restart check finishes.
            if turn.refreshing
                && !saving
                && reading.is_none()
                && editing_available()
                && !layout.home_degraded(&f.area)
                && f.grants
                    .iter()
                    .any(|g| g.edit == Some(true) && users.contains_key(&g.account_uid))
                && !published(&f.id)?
                && super::parity::session::defer_share(&revision.pool, &ps.home_id)
            {
                turn.deferred = true;
                return Ok(());
            }
        }
        let publish = || self.publish_home(revision, layout, f, users, turn, saving);
        if !saving {
            // A change of the disks closes these shares and takes the set offline.
            require(
                layout.home_degraded(&f.area)
                    || !parity.is_some_and(|ps| {
                        super::parity::session::changing(&revision.pool, &ps.home_id)
                    }),
                "the disks of this folder are being changed",
            )?;
            publish()
        } else if let Some(ps) = parity {
            // A client that keeps a file open says nothing about the array.
            super::parity::session::validate(&self.journal, &revision.pool, ps, || Ok(publish()))?
        } else {
            publish()
        }
    }

    fn publish_home(
        &self,
        revision: &Revision,
        layout: &Layout,
        f: &Folder,
        users: BTreeMap<String, String>,
        turn: &mut Turn,
        saving: bool,
    ) -> Result<()> {
        let id = f.id.as_str();
        let (source, allowed_devs) = if let Some(a) =
            layout.areas.iter().find(|a| a.fs_uuid == f.area)
        {
            let home = super::activation::path(&revision.pool, &f.area);
            require(mounted(&home, &f.area, 5)?, "area unavailable")?;
            let bare_id = a.fs_uuid.replace('-', "");
            if let Some(ca) = layout.cache_attachments.iter().find(|c| {
                (c.home_id == bare_id || c.home_id == a.fs_uuid)
                    && matches!(
                        c.ownership,
                        super::ssd_tier::CacheOwnership::Attached { .. }
                    )
            }) {
                let dm = format!(
                    "/dev/mapper/{}",
                    super::ssd_tier::cache_dm_name(&revision.pool, &ca.home_id)
                );
                require(
                    verify_mount_backing_device_in_set(&home, &[dm.as_str()])?,
                    "cached area root backing device mismatch",
                )?;
                (dm.clone(), vec![dm])
            } else {
                let paths = self.area_devices(&revision.pool, layout, a, &mut turn.devices)?;
                let allowed_refs: Vec<&str> = paths.iter().map(String::as_str).collect();
                require(
                    verify_mount_backing_device_in_set(&home, &allowed_refs)?,
                    "area root backing device mismatch",
                )?;
                (paths[0].clone(), paths)
            }
        } else if let Some(ps) = layout.parity_sets.iter().find(|ps| ps.fs_uuid == f.area) {
            let home = super::parity::mount_path(&revision.pool, &ps.home_id);
            require(mounted(&home, &f.area, 5)?, "parity set unavailable")?;
            let dev = if let Some(ca) = layout.cache_attachments.iter().find(|c| {
                c.home_id == ps.home_id
                    && matches!(
                        c.ownership,
                        super::ssd_tier::CacheOwnership::Attached { .. }
                    )
            }) {
                format!(
                    "/dev/mapper/{}",
                    super::ssd_tier::cache_dm_name(&revision.pool, &ca.home_id)
                )
            } else if !saving
                && let Some(view) = super::parity::rebuild::pending(&self.journal, &revision.pool)?
                    .and_then(|job| job.read_view(layout, &f.area))
                && super::activation::option(&home, "ro")?
            {
                view
            } else {
                super::parity::md_device_path(&revision.pool, &ps.home_id)
            };
            require(
                verify_mount_backing_device_in_set(&home, &[dev.as_str()])?,
                "parity root backing device mismatch",
            )?;
            (dev.clone(), vec![dev])
        } else if let Some(fm) = layout.fast_mirrors.iter().find(|fm| fm.fs_uuid == f.area) {
            let home = super::ssd_tier::fast_mirror_mount_path(&revision.pool, &fm.home_id);
            require(mounted(&home, &f.area, 5)?, "fast mirror unavailable")?;
            let md = super::ssd_tier::fast_mirror_md_path(&revision.pool, &fm.home_id);
            require(
                verify_mount_backing_device_in_set(&home, &[md.as_str()])?,
                "fast mirror root backing device mismatch",
            )?;
            (md.clone(), vec![md])
        } else {
            return Err(invalid("missing home"));
        };
        let allowed_refs: Vec<&str> = allowed_devs.iter().map(String::as_str).collect();
        let editors = if editing_available()
            && saving
            && super::writers::cohort::Cohort::lookup_home(&revision.pool, &f.area).is_some_and(
                |c| {
                    c.head().is_ok_and(|h| h == *revision)
                        && c.area == f.area
                        && c.permits_folder(id)
                },
            ) {
            f.grants
                .iter()
                .filter(|g| g.edit == Some(true) && users.contains_key(&g.account_uid))
                .map(|g| g.name_at_grant.clone())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let path = target(&layout.name, &f.name);
        let share = super::names::claim(&revision.pool, &layout.name, &f.name)?;
        let ready = {
            let _lock = runtime()?;
            active()?.contains(id)
        };
        if ready
            && !users.is_empty()
            && let Ok(current) = read(id)
            && current.pool_id == revision.pool
            && (current.generation == revision.generation && current.folder == *f
                || editors.is_empty() && follows(&current, revision.generation, f))
            && current.pool == layout.name
            && current.share == share
            && current.editors.is_empty() == editors.is_empty()
            && current.verify(id).is_ok()
            && verify_mount_backing_device_in_set(&path, &allowed_refs).unwrap_or(false)
            && command("systemctl", &["is-active", "--quiet", &unit(id)]).is_ok()
        {
            let current = if current.generation == revision.generation {
                current
            } else {
                self.journal.still()?;
                {
                    let _lock = runtime()?;
                    require(active()?.contains(id), "withdrawal in progress")?;
                    store_writers(vec![(id.into(), current, f.clone())], revision.generation)?;
                }
                refresh_history();
                read(id)?
            };
            let same = current.editors == editors && current.users == users;
            if same && (!markers(".people")?.contains(id) || Settling::list().contains(id)) {
                return Ok(());
            }
            self.journal.still()?;
            if editors.is_empty() && !same {
                super::audit::check_readers(self, &revision.pool, layout, f, &users)?;
            }
            let settled = {
                let lock = runtime()?;
                require(active()?.contains(id), "withdrawal in progress")
                    .and_then(|()| set_people(&lock, id, current, users.clone(), editors.clone()))
            }
            .and_then(|()| settle_people(id));
            match settled {
                Ok(()) => return Ok(()),
                Err(e) => tracing::warn!(folder = id, %e, "Share closed to change its people"),
            }
        }
        self.journal.still()?;
        require(!turn.closes_first || !shared(id)?, CLOSE_FIRST)?;
        stop(id)?;
        if users.is_empty() {
            return Ok(());
        }
        // Nothing can be written during a repair, and its newest files are not
        // there yet. This follows before the folder opens for saving again.
        if super::parity::rebuild::reading(&revision.pool, &f.area).is_none() {
            super::app_folders::settle(&revision.pool, layout, f)?;
        }
        if editors.is_empty() {
            super::audit::check_readers(self, &revision.pool, layout, f, &users)?;
        }
        {
            let _lock = runtime()?;
            let export = Export {
                pool: revision.pool.clone(),
                name: layout.name.clone(),
                folder: f.name.clone(),
                area: f.area.clone(),
                sub: f.subvolume_id,
            };
            replace(
                &format!("{ROOT}/{id}.export"),
                &super::records::encode(&export)?,
            )?;
        }
        let mode = if editors.is_empty() { "ro" } else { "rw" };
        if mounted(&path, &f.area, f.subvolume_id)?
            && (!super::activation::option(&path, mode)?
                || !verify_mount_backing_device_in_set(&path, &allowed_refs).unwrap_or(false))
        {
            command("umount", &[&path])?;
        }
        if !mounted(&path, &f.area, f.subvolume_id)? {
            guard_mountpoint(&path)?;
            command(
                "mount",
                &[
                    "-t",
                    "btrfs",
                    "-o",
                    &format!(
                        "{mode},noatime,nodev,nosuid,noexec,subvolid={}",
                        f.subvolume_id
                    ),
                    &source,
                    &path,
                ],
            )?;
        }
        require(
            verify_mount_backing_device_in_set(&path, &allowed_refs)?,
            "published SMB export backing device mismatch",
        )?;
        let b = Binding {
            history_home: Some(super::snapshots::home_root(
                &revision.pool,
                layout,
                &f.area,
            )?),
            pool_id: revision.pool.clone(),
            generation: revision.generation,
            pool: layout.name.clone(),
            folder: f.clone(),
            share,
            mount_id: mount_id(&path)?,
            users,
            editors,
        };
        b.verify(id)?;
        require(holds(&path, f), "subvolume replaced")?;
        let mount = command("systemd-escape", &["--path", "--suffix=mount", &path])?;
        let mount = mount.trim();
        require(
            !mount.is_empty()
                && mount
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.\\".contains(&c)),
            "invalid mount unit",
        )?;
        let bin = "/usr/lib/enzimos-server/enzimos-server-system";
        let service = format!(
            "[Unit]\nBindsTo={mount}\nAfter={mount}\n[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart={bin} --smart-folder-check {id}\nExecStop={bin} --smart-folder-stop {id}\n"
        );
        let fragment = format!("/run/systemd/system/{}", unit(id));
        let changed = {
            let _lock = runtime()?;
            replace(&format!("{ROOT}/{id}.json"), &super::records::encode(&b)?)?;
            match std::fs::read(&fragment) {
                Ok(bytes) if bytes == service.as_bytes() => false,
                prior => {
                    let new = prior.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                    replace(&fragment, service.as_bytes())?;
                    !new
                }
            }
        };
        // PID 1 can discover a new unit on start. A changed definition
        // or a cached miss needs a reload. Check the live dependencies
        // before publishing, including on a retry after an interruption.
        // A fresh reload has read the definition, so a mismatch after it
        // must not keep the folder closed.
        let start = |reloaded: bool| {
            command("systemctl", &["start", &unit(id)])?;
            // Hold the runtime lock from the active check through marking
            // ready, so ExecStop cannot complete between the two.
            let lock = runtime()?;
            let properties = command(
                "systemctl",
                &[
                    "show",
                    "--property=ActiveState,FragmentPath,BindsTo,After,NeedDaemonReload",
                    &unit(id),
                ],
            )?;
            let field = |key: &str| {
                properties
                    .lines()
                    .find_map(|line| line.strip_prefix(key))
                    .unwrap_or_default()
            };
            require(
                field("ActiveState=") == "active"
                    && (reloaded
                        || field("FragmentPath=") == fragment
                            && field("NeedDaemonReload=") == "no"
                            && ["BindsTo=", "After="]
                                .iter()
                                .all(|key| lists_unit(field(key), mount))),
                "folder mount unit changed",
            )?;
            Ok::<_, crate::operation::Refusal>(lock)
        };
        let _lock = match (!changed).then(|| start(false)) {
            Some(Ok(lock)) => lock,
            _ => {
                command("systemctl", &["daemon-reload"])?;
                start(true)?
            }
        };
        b.verify(id)?;
        let ready = format!("{ROOT}/{id}.ready");
        require(
            !markers(".closing")?.contains(id)
                && super::records::encode(&read(id)?)? == super::records::encode(&b)?,
            "withdrawal in progress",
        )?;
        if !layout.home_closed(&f.area) {
            self.check_home_loss(&revision.pool, layout, &f.area)?;
        }
        if let Err(e) = publish_history(&b).and_then(|_| replace(&ready, b"")) {
            detach_history(id)?;
            return Err(e);
        }
        drop(_lock);
        // A failed reload may have reached some Samba workers. Never
        // take the unchanged binding fast path until withdrawal succeeds.
        if let Err(e) =
            reload().and_then(|_| command("smbcontrol", &["smbd", "reload-config"]).map(|_| ()))
        {
            withdraw(id)?;
            return Err(e);
        }
        Ok(())
    }
}

/// Pure helper for comparing canonical block device `st_rdev` identities (major:minor).
pub fn same_block_rdev(actual_rdev: Option<u64>, expected_rdev: Option<u64>) -> bool {
    matches!((actual_rdev, expected_rdev), (Some(a), Some(b)) if a != 0 && a == b)
}

// Verifies `mount_dir`'s canonical backing block `st_rdev` matches `allowed_devs`; never relies on fs UUID alone.
pub(super) fn verify_mount_backing_device_in_set(
    mount_dir: &str,
    allowed_devs: &[&str],
) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    if allowed_devs.is_empty() {
        return Ok(false);
    }
    let src_out = command(
        "findmnt",
        &["-rn", "-o", "SOURCE", "--mountpoint", mount_dir],
    )?;
    let raw_src = src_out.lines().next().map(str::trim).unwrap_or_default();
    let actual_dev = raw_src.split('[').next().unwrap_or(raw_src).trim();
    if actual_dev.is_empty() {
        return Ok(false);
    }
    let actual_rdev = std::fs::canonicalize(actual_dev)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.rdev());
    Ok(allowed_devs.iter().any(|expected_dev| {
        let expected_rdev = std::fs::canonicalize(expected_dev)
            .ok()
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| m.rdev());
        same_block_rdev(actual_rdev, expected_rdev)
    }))
}

pub(super) struct Published {
    pub(super) folder: Folder,
    pub(super) users: BTreeMap<String, String>,
    pub(super) editing: bool,
}

pub(super) fn published_shares(pool: &str) -> Result<Vec<Published>> {
    let _lock = runtime()?;
    let mut shares = Vec::new();
    for id in active()? {
        let b = read(&id)?;
        if b.pool_id == pool {
            shares.push(Published {
                editing: !b.editors.is_empty(),
                folder: b.folder,
                users: b.users,
            });
        }
    }
    Ok(shares)
}

pub(super) struct Open {
    pub(super) path: String,
    pub(super) pool: String,
    pub(super) pool_name: String,
    pub(super) folder: Folder,
    /// The names of those who may read it, and of those who may edit it.
    pub(super) people: Vec<String>,
    pub(super) editors: Vec<String>,
}

fn opened(b: Binding) -> Open {
    Open {
        path: target(&b.pool, &b.folder.name),
        pool: b.pool_id,
        pool_name: b.pool,
        folder: b.folder,
        people: b.users.into_values().collect(),
        editors: b.editors,
    }
}

/// The folder can't be withdrawn while `use_it` runs, nor can Samba ask for it.
pub(super) fn while_open<T>(id: &str, use_it: impl FnOnce(Open) -> Result<T>) -> Result<T> {
    let _lock = runtime()?;
    require(active()?.contains(id), "folder not shared")?;
    let b = read(id)?;
    b.verify(id)?;
    use_it(opened(b))
}

/// Without a look at the mount itself.
pub(super) fn open_folder(id: &str) -> Result<Option<Open>> {
    if !Path::new(ROOT).is_dir() {
        return Ok(None);
    }
    let _lock = runtime()?;
    if !active()?.contains(id) {
        return Ok(None);
    }
    read(id).map(|b| Some(opened(b)))
}

pub(super) fn open_folders() -> Result<Vec<Open>> {
    if !Path::new(ROOT).is_dir() {
        return Ok(Vec::new());
    }
    let _lock = runtime()?;
    active()?.iter().map(|id| read(id).map(opened)).collect()
}

pub(super) fn intact(id: &str) -> Result<bool> {
    let _lock = runtime()?;
    Ok(active()?.contains(id) && read(id)?.verify(id).is_ok())
}

pub(super) fn published(id: &str) -> Result<bool> {
    let _lock = runtime()?;
    Ok(tracked()?.contains(id))
}

/// An epoch without its writers still has to be verified.
pub(super) fn accepts_editors(pool: &str, layout: &Layout, area: &str) -> bool {
    layout.writer_epoch_for(area).is_none()
        || super::writers::cohort::Cohort::lookup_home(pool, area)
            .is_some_and(|c| c.recorded_in(layout))
}
pub(super) fn validate(
    layout: &Layout,
    p: &serde_json::Value,
) -> Result<(String, BTreeMap<String, String>)> {
    require(
        p.get("previousVersions")
            .is_none_or(serde_json::Value::is_boolean),
        "invalid previous versions setting",
    )?;
    let folder = layout
        .folders
        .iter()
        .find(|f| p["folder"] == f.id && f.retained_until.is_none())
        .ok_or_else(|| invalid("unknown live folder"))?;
    let mut users: BTreeMap<String, String> =
        serde_json::from_value(p["principals"].clone()).map_err(invalid)?;
    let names: Vec<String> = serde_json::from_value(p["users"].clone()).map_err(invalid)?;
    require(
        users.len() == names.len()
            && users.len() <= 1024
            && users.values().collect::<BTreeSet<_>>().len() == users.len()
            && users
                .iter()
                .all(|(uid, name)| valid_id(uid) && valid_name(name))
            && users.values().collect::<BTreeSet<_>>() == names.iter().collect::<BTreeSet<_>>(),
        "account mapping changed",
    )?;
    // Keep an existing identity, never a new account with the same name.
    // The operation also checks that the grant is still issued.
    if let Some(keep) = p.get("keepGrants") {
        let ids: Vec<String> = serde_json::from_value(keep.clone()).map_err(invalid)?;
        for id in ids {
            let grant = folder
                .grants
                .iter()
                .find(|g| g.account_uid == id)
                .ok_or_else(|| {
                    invalid("This share was changed somewhere else. Reload and try again.")
                })?;
            let name = &grant.name_at_grant;
            let edit = p["editors"]
                .as_array()
                .is_some_and(|v| v.iter().any(|e| e == name));
            require(
                edit == (grant.edit == Some(true))
                    && users.len() < 1024
                    && !users.values().any(|n| n == name)
                    && users.insert(id, name.clone()).is_none(),
                "This share was changed somewhere else. Reload and try again.",
            )?;
        }
    }
    // File ACLs in these folders name each person, so a change of members
    // would have to rewrite every file.
    require(
        p.get("groups")
            .is_none_or(|g| g.as_array().is_some_and(Vec::is_empty)),
        "groups can't be used with Smart Pool folders; choose people instead",
    )?;
    if let Some(value) = p.get("editors") {
        let names: Vec<String> = serde_json::from_value(value.clone()).map_err(invalid)?;
        require(
            editing_available()
                && accepts_editors(p["pool"].as_str().unwrap_or_default(), layout, &folder.area)
                && !names.is_empty()
                && names.iter().all(|name| users.values().any(|n| n == name))
                && (super::writers::home_eligible_static(layout, &folder.area)
                    || layout.home_degraded(&folder.area)),
            "SMB editing unavailable",
        )?;
    }
    Ok((folder.id.clone(), users))
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn set_folder_access(
        &mut self,
        base: &Revision,
        mut layout: Layout,
        users: &BTreeMap<String, String>,
        params: &serde_json::Value,
        review: &str,
        open: Option<&str>,
    ) -> Result<(Layout, Revision)> {
        let folder = params["folder"]
            .as_str()
            .ok_or_else(|| invalid("missing folder"))?;
        super::jobs::verify_layout(base, &layout)?;
        require(
            self.history(&base.pool)?.tip() == Some(base)
                && self.pending_job(&base.pool)?.is_none(),
            "pool changed",
        )?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(super::RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let f_snap = layout
            .folders
            .iter()
            .find(|f| f.id == folder && f.retained_until.is_none())
            .ok_or_else(|| invalid("missing folder"))?
            .clone();
        if params.get("editors").is_none() {
            super::audit::check_readers(self, &base.pool, &layout, &f_snap, users)?;
        }
        let f = layout
            .folders
            .iter_mut()
            .find(|f| f.id == folder && f.retained_until.is_none())
            .ok_or_else(|| invalid("missing folder"))?;
        stop(folder)?;
        let mut editors = BTreeSet::new();
        if let Some(names) = params["editors"].as_array() {
            require(editing_available(), "editing unavailable")?;
            for (uid, name) in users {
                if names.iter().any(|n| n == name) {
                    editors.insert(uid.clone());
                }
            }
        }
        if let Some(enabled) = params["previousVersions"].as_bool() {
            f.previous_versions = (!enabled).then_some(false);
        }
        f.grants = self.replace_grants(folder, users, &editors)?;
        if let Some(area) = open {
            layout.set_writer_home(area.to_owned(), super::nonce()?);
            layout.settle_writers();
        }
        let r = self.commit(
            &base.pool,
            Some(base),
            enzimos_server_protocol::SmartOperation::SmartPoolPrincipalMap,
            review,
            &layout,
            &disks,
        )?;
        if open.is_some() {
            self.verify_writer_commit(&r, &layout, disks)?;
        }
        Ok((layout, r))
    }
}

#[test]
fn runtime_share_is_bound_to_the_recorded_uid_and_folder() {
    use enzimos_server_protocol::SmartGrant;
    let id = super::nonce().unwrap();
    let uid = super::nonce().unwrap();
    let mut b = Binding {
        history_home: None,
        editors: Vec::new(),
        pool_id: super::nonce().unwrap(),
        generation: 1,
        pool: "pool".into(),
        share: "docs".into(),
        mount_id: 18,
        users: BTreeMap::from([(uid.clone(), "anna".into())]),
        folder: Folder {
            previous_versions: None,
            snapshots: vec![],
            retained_from: None,
            id: id.clone(),
            name: "docs".into(),
            area: "area".into(),
            subvolume_id: 257,
            subvolume_uuid: "uuid".into(),
            grants: vec![SmartGrant {
                account_uid: uid.clone(),
                installation_id: super::nonce().unwrap(),
                name_at_grant: "anna".into(),
                edit: None,
                epoch: 2,
            }],
            retained_until: None,
        },
    };
    b.validate(&id).unwrap();
    let old = Binding {
        share: String::new(),
        ..serde_json::from_value(serde_json::to_value(&b).unwrap()).unwrap()
    };
    let old = parse(&id, &super::records::encode(&old).unwrap()).unwrap();
    old.validate(&id).unwrap();
    assert!(old.render().starts_with(&format!("[sp-{id}]\n")));
    assert!(b.render().contains("valid users = anna\n"));
    assert!(b.render().contains("read only = yes"));
    assert!(b.render().contains("smb3 unix extensions = no\n"));
    assert!(!b.render().contains("vfs objects"));
    assert!(b.render().contains("veto files = /.enzimos-restore-*/\n"));
    for line in shares::refusals(["docs"]).lines().skip(1) {
        assert!(b.render().contains(line.split_once(" = ").unwrap().0));
    }
    b.editors.push("anna".into());
    assert!(b.validate(&id).is_err());
    let conf = b.render();
    for directive in [
        "vfs objects = enzim_list enzim_smart",
        "write list = anna",
        "smb3 unix extensions = no",
        "veto files = /.enzimos-restore-*/",
        "durable handles = yes",
        "strict sync = yes",
        "sync always = no",
        "kernel oplocks = no",
        "kernel share modes = no",
        "posix locking = no",
        "aio write size = 1",
    ] {
        assert!(conf.lines().any(|l| l.trim() == directive), "{directive}");
    }
    b.editors.clear();
    b.users = BTreeMap::from([(super::nonce().unwrap(), "anna".into())]);
    assert!(b.validate(&id).is_err());
    b.users = BTreeMap::from([(uid, "anna".into())]);
    b.folder.retained_until = Some(500);
    assert!(b.validate(&id).is_err());
}

impl Store {
    /// The verified devices of an area, looked up once per refresh.
    fn area_devices(
        &self,
        pool: &str,
        layout: &Layout,
        a: &super::Area,
        known: &mut BTreeMap<String, Vec<String>>,
    ) -> Result<Vec<String>> {
        if let Some(paths) = known.get(&a.fs_uuid) {
            return Ok(paths.clone());
        }
        let verified = self.probe(pool, layout, a)?;
        require(verified.status.readable, "unreadable folder")?;
        require(!verified.paths.is_empty(), "empty area")?;
        known.insert(a.fs_uuid.clone(), verified.paths.clone());
        Ok(verified.paths)
    }
}

struct Refreshed {
    members: Vec<super::Member>,
    disks: Option<Vec<super::quiet::Disk>>,
    changes: u64,
    at: std::time::Instant,
    enabled: BTreeMap<String, String>,
    shares: BTreeSet<String>,
}
static REFRESHED: std::sync::Mutex<BTreeMap<String, Refreshed>> =
    std::sync::Mutex::new(BTreeMap::new());

// Do not renew the grace period or clear an earlier change.
pub(super) fn account_probe(pool: &str, members: &[super::Member], probe: &super::quiet::Probe) {
    if let Ok(shares) = pool_shares(pool)
        && let Ok(enabled) = CURRENT.read()
        && let Ok(mut last) = REFRESHED.lock()
        && let Some(r) = last.get_mut(pool)
        && r.members == members
        && r.changes == super::journal::changes()
        && r.enabled == *enabled
        && r.shares == shares
    {
        probe.account(&mut r.disks);
    }
}

impl Refreshed {
    fn current(pool: &str, enabled: &BTreeMap<String, String>) -> Result<bool> {
        let shares = pool_shares(pool)?;
        Ok(REFRESHED
            .lock()
            .map_err(unavailable)?
            .get(pool)
            .is_some_and(|r| {
                let now = super::quiet::disks(&r.members);
                let quiet = now.is_some() && now == r.disks;
                r.changes == super::journal::changes()
                    && (quiet || r.at.elapsed() < std::time::Duration::from_secs(600))
                    && r.enabled == *enabled
                    && r.shares == shares
            })
            && super::writers::cohort::Cohort::lookup_all(pool)
                .iter()
                .all(|c| c.admitting())
            // Programs that save directly close no home when that fails.
            && !super::damage::any_stopped(pool)?)
    }
}

/// Every export must still be the mount it was published from.
fn pool_shares(pool: &str) -> Result<BTreeSet<String>> {
    use super::writers::recent::Export;
    let _lock = runtime()?;
    Ok(tracked()?
        .into_iter()
        .filter(|id| {
            read(id).is_ok_and(|b| {
                b.pool_id == pool
                    && Export::read(&target(&b.pool, &b.folder.name))
                        .is_ok_and(|e| e.mount() == b.mount_id)
            })
        })
        .collect())
}

static ACCOUNTS_READ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Enabled share accounts by ID, from the last refresh and from the access
/// changes planned since then.
static CURRENT: std::sync::RwLock<BTreeMap<String, String>> =
    std::sync::RwLock::new(BTreeMap::new());

pub(super) fn check_enabled(users: &BTreeMap<String, String>) -> Result<()> {
    let current = CURRENT.read().map_err(unavailable)?;
    require(
        users
            .iter()
            .all(|(uid, name)| current.get(uid) == Some(name)),
        "share account no longer enabled",
    )
}

/// The API looks people up in the account store when a change is planned. A
/// new account can get a folder before the next refresh names it.
pub(super) fn just_verified(users: BTreeMap<String, String>) -> Result<()> {
    CURRENT.write().map_err(unavailable)?.extend(users);
    Ok(())
}

#[test]
fn a_new_account_can_get_a_folder_before_the_next_refresh() {
    let new = BTreeMap::from([(super::nonce().unwrap(), "new".to_owned())]);
    assert!(check_enabled(&new).is_err());
    just_verified(new.clone()).unwrap();
    check_enabled(&new).unwrap();
}

/// The accounts of the last refresh. Held during a refresh, so that none runs
/// with accounts that have been changed since.
static ENABLED: std::sync::Mutex<Option<BTreeMap<String, String>>> = std::sync::Mutex::new(None);

pub(super) fn refresh_soon(mount: &super::IntentMount) {
    schedule_refresh(mount, false);
}

pub(super) fn schedule_refresh(mount: &super::IntentMount, immediate: bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static WAITING: AtomicBool = AtomicBool::new(false);
    if WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let mount = mount.clone();
    let started = std::thread::Builder::new()
        .name("share-refresh".into())
        .spawn(move || {
            for attempt in 0..5 {
                if !immediate || attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                WAITING.store(false, Ordering::SeqCst);
                let enabled = ENABLED.lock().unwrap_or_else(|e| e.into_inner());
                if enabled
                    .as_ref()
                    .is_none_or(|enabled| refresh(mount.clone(), enabled).is_ok())
                {
                    return;
                }
            }
        });
    if started.is_err() {
        WAITING.store(false, Ordering::SeqCst);
    }
}

/// Publish the shares each pool's recorded grants call for. Storage is let go
/// between pools so that writes to one never wait for the others.
pub fn refresh_shares(mount: super::IntentMount, enabled: &BTreeMap<String, String>) -> Result<()> {
    *CURRENT.write().map_err(unavailable)? = enabled.clone();
    ACCOUNTS_READ.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut last = ENABLED.lock().unwrap_or_else(|e| e.into_inner());
    *last = Some(enabled.clone());
    refresh(mount, enabled)
}

fn refresh(mount: super::IntentMount, enabled: &BTreeMap<String, String>) -> Result<()> {
    require(
        enabled
            .iter()
            .all(|(uid, name)| valid_id(uid) && valid_name(name)),
        "invalid enabled account",
    )?;
    let review = Store::review(mount.clone())?;
    let pools = review.enrolled_pools()?;
    let refill = matches!(review.journal.exists("reserve"), Ok(false));
    drop(review);
    if refill && let Ok(store) = Store::until_change(mount.clone()) {
        let _ = store.journal.admit();
    }
    let mut failure = None;
    'pools: for pool in &pools {
        if Refreshed::current(pool, enabled)? {
            continue;
        }
        // Whoever lost their access must not keep it until the disks answer.
        if !shrinks(pool, enabled)? && !answers(pool) {
            failure = Some(super::parity::slow());
            continue;
        }
        let changes = super::journal::changes();
        let mut round = Round::new(std::time::Duration::from_secs(1));
        let (store, refreshed) = loop {
            let mut store = Store::until_change(mount.clone())?;
            require(
                !super::writers::cohort::stopping(),
                "the server is stopping",
            )?;
            store.journal.answer_in = super::media::PROMPT;
            let refreshed = store.refresh_pool_shares(pool, enabled, &mut round);
            let late = store.journal.unanswered().cloned();
            if !std::mem::take(&mut round.left) && late.is_none() {
                break (store, refreshed.and(round.failure.map_or(Ok(()), Err)));
            }
            if let Err(e) = refreshed
                && !(late.is_some() && super::parity::is_slow(&e))
            {
                round.failure = Some(e);
            }
            // The checks that let the waiting saves go on get in line first.
            drop(store);
            require(
                !super::writers::cohort::stopping(),
                "the server is stopping",
            )?;
            // The next check gets the time that this one needed.
            if let Some(check) = late
                && !(super::media::ends(&check, super::media::AWAKE) && answers(pool))
            {
                failure = Some(super::parity::slow());
                continue 'pools;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        let rewriting = refreshed.is_ok() && super::backend::rewrite::resume(&store, &mount, pool);
        let mut last = REFRESHED.lock().map_err(unavailable)?;
        last.remove(pool);
        match refreshed {
            // Trying again at once can't open the pool, it only keeps the others
            // busy.
            Err(e) if store.waits_for_owner(pool).unwrap_or(false) => {
                if let Some(e) = super::news(pool, "shares", &Err::<(), _>(e)) {
                    tracing::warn!(%pool, %e, "folders not opened until its disks or its key are back");
                }
            }
            Err(e) => failure = Some(e),
            Ok(())
                if !round.deferred
                    && !rewriting
                    && store.settled_shares(pool)
                    && !store.member_gone(pool)? =>
            {
                let members = store.expected_members(pool).unwrap_or_default();
                last.insert(
                    pool.clone(),
                    Refreshed {
                        disks: super::quiet::disks(&members),
                        members,
                        changes,
                        at: std::time::Instant::now(),
                        enabled: enabled.clone(),
                        shares: pool_shares(pool)?,
                    },
                );
            }
            Ok(()) => {}
        }
    }
    let foreign = || -> Result<Vec<String>> {
        let _lock = runtime()?;
        Ok(tracked()?
            .into_iter()
            .filter(|id| !read(id).is_ok_and(|b| pools.contains(&b.pool_id)))
            .collect())
    };
    if !foreign()?.is_empty() {
        let _store = Store::open(mount)?;
        for id in foreign()? {
            stop(&id)?;
        }
    }
    failure.map_or(Ok(()), Err)
}

/// Whether every volume on the pool's disks can be read. Asked without the
/// lock, because the shares are checked with it and one hanging disk would hold
/// up the folders of all other pools. A volume that fails still answers.
fn answers(pool: &str) -> bool {
    let volumes = format!("ez{pool}d");
    let all = std::fs::read_dir("/dev/mapper").into_iter().flatten();
    let all = all.flatten().map(|volume| volume.path()).filter(|volume| {
        let name = volume.file_name().unwrap_or_default();
        name.to_string_lossy().starts_with(&volumes)
    });
    all_answer(all.collect(), |volume| {
        let _ = super::checksums::read_block(volume);
    })
}

/// Asks all at once, because each disk may need the whole time to start.
fn all_answer(volumes: Vec<std::path::PathBuf>, ask: fn(&Path)) -> bool {
    let ask = |volume: std::path::PathBuf| {
        let key = format!("volume {}", volume.display());
        super::media::in_time(&key, super::media::AWAKE, move || ask(&volume)).is_some()
    };
    std::thread::scope(|s| {
        let asked: Vec<_> = volumes
            .into_iter()
            .map(|v| s.spawn(move || ask(v)))
            .collect();
        asked.into_iter().all(|a| a.join().unwrap_or(false))
    })
}

#[test]
fn disks_that_start_slowly_are_asked_together() {
    let volumes = ["a", "b", "c"].map(|v| Path::new(v).to_owned()).to_vec();
    let slow = |_: &Path| std::thread::sleep(super::media::AWAKE / 2);
    assert!(all_answer(volumes.clone(), slow));
    assert!(!all_answer(volumes, |v| if v == Path::new("b") {
        std::thread::sleep(super::media::AWAKE * 3)
    }));
}

/// Whether someone who has a folder of the pool is no longer enabled, or a
/// folder shared at the last refresh isn't any more.
fn shrinks(pool: &str, enabled: &BTreeMap<String, String>) -> Result<bool> {
    let shares = pool_shares(pool)?;
    let gone = REFRESHED
        .lock()
        .map_err(unavailable)?
        .get(pool)
        .is_some_and(|r| !r.shares.is_subset(&shares));
    let _lock = runtime()?;
    Ok(gone
        || tracked()?.iter().filter_map(|id| read(id).ok()).any(|b| {
            b.pool_id == pool
                && b.users
                    .iter()
                    .any(|(uid, name)| enabled.get(uid) != Some(name))
        }))
}

const CLOSE_FIRST: &str = "still shared the way it was";

#[derive(Default)]
struct Turn {
    refreshing: bool,
    deferred: bool,
    devices: BTreeMap<String, Vec<String>>,
    /// A folder that is shared another way is left for now. It gets closed
    /// while saves elsewhere go on.
    closes_first: bool,
}

/// Opening a folder takes seconds, and saves in every open folder wait while
/// Store is held. So a refresh lets go of it before it opens more of them.
struct Round {
    limit: std::time::Duration,
    tried: BTreeMap<String, bool>,
    left: bool,
    deferred: bool,
    /// Folders to close before they are shared again, if a turn asks for them.
    outdated: Option<Vec<String>>,
    failure: Option<crate::operation::Refusal>,
}

impl Round {
    fn new(limit: std::time::Duration) -> Self {
        Self {
            limit,
            tried: BTreeMap::new(),
            left: false,
            deferred: false,
            outdated: None,
            failure: None,
        }
    }

    /// New folders come first, so that every turn gets further. One that is
    /// left stays as it is.
    fn publish(
        &mut self,
        mut folders: Vec<&Folder>,
        keep: &mut BTreeSet<String>,
        mut publish: impl FnMut(&Folder) -> Result<()>,
    ) -> Result<()> {
        folders.sort_by_key(|f| self.tried.contains_key(&f.id));
        let start = std::time::Instant::now();
        let mut result = Ok(());
        for (i, f) in folders.into_iter().enumerate() {
            match self.tried.get(&f.id) {
                Some(false) => continue,
                None if i > 0 && start.elapsed() >= self.limit => {
                    self.left = true;
                    keep.insert(f.id.clone());
                    continue;
                }
                _ => {}
            }
            let published = publish(f);
            if let Some(outdated) = &mut self.outdated
                && matches!(&published, Err(e) if e.1 == CLOSE_FIRST)
            {
                outdated.push(f.id.clone());
                keep.insert(f.id.clone());
                continue;
            }
            // One that waits for a disk stays as it is and may try again.
            let waits = matches!(&published, Err(e) if super::parity::pending(e));
            if waits {
                keep.insert(f.id.clone());
            }
            self.tried.insert(f.id.clone(), waits || published.is_ok());
            match published {
                Ok(()) => {
                    keep.insert(f.id.clone());
                }
                Err(e) => result = worst(result, Err(e)),
            }
        }
        result
    }
}

/// An error that proves something goes before one of a disk that hasn't
/// answered yet.
fn worst(a: Result<()>, b: Result<()>) -> Result<()> {
    match (&a, &b) {
        (Err(x), Err(y)) if super::parity::pending(x) || !super::parity::pending(y) => b,
        (Ok(()), _) => b,
        _ => a,
    }
}

impl Store {
    fn refresh_pool_shares(
        &mut self,
        pool: &str,
        enabled: &BTreeMap<String, String>,
        round: &mut Round,
    ) -> Result<()> {
        if super::access::Changing::active(pool) {
            return Ok(());
        }
        let current: BTreeSet<_> = {
            let _lock = runtime()?;
            tracked()?
                .into_iter()
                .filter(|id| read(id).is_ok_and(|b| b.pool_id == pool))
                .collect()
        };
        let mut keep = BTreeSet::new();
        let mut live = None;
        let mut left = self.member_left(pool)?;
        let tried = round.tried.clone();
        let mut result = self.share_pool(pool, enabled, &mut keep, &mut live, round);
        // A disk that is busy with saves can answer too late. No folder may
        // close for that. One that is closed already, such as during the
        // rebuild of its disks, is no reason to pause the others.
        if result.is_err() && !current.is_subset(&keep) && self.journal.edits_go_on() {
            self.journal.still()?;
            round.tried.clone_from(&tried);
            round.left = false;
            result = self.share_pool(pool, enabled, &mut keep, &mut live, round);
        }
        // Reads fail while a disk is being pulled out. Its loss is on record a
        // moment later, and folders without a part on it must not close for that.
        for _ in 0..3 {
            left |= self.member_left(pool)?;
            if result.is_ok() || !left {
                break;
            }
            tracing::info!(%pool, "a disk is gone, checking the folders again");
            self.unlocked(|_| {
                std::thread::sleep(std::time::Duration::from_secs(1));
                Ok(())
            })?;
            if super::access::Changing::active(pool) {
                return Ok(());
            }
            round.tried.clone_from(&tried);
            round.left = false;
            result = self.share_pool(pool, enabled, &mut keep, &mut live, round);
        }
        // One that can't be closed leaves none of the others open.
        let left: Vec<_> = current.difference(&keep).collect();
        let waits = matches!(&result, Err(e) if super::parity::pending(e));
        if !left.is_empty() && !waits {
            let _changing = super::access::Changing::begin(pool)?;
            self.unlocked(|_| {
                let mut stopped = Ok(());
                for id in left {
                    stopped = stop(id).and(stopped);
                }
                stopped
            })?;
        }
        // Samba refuses clients at a name until it is let go.
        if let Some(live) = live
            && super::names::release(pool, &live)?
            && let Err(e) = reload()
        {
            tracing::warn!(%pool, %e, "shares not applied");
        }
        result
    }

    fn share_pool(
        &mut self,
        pool: &str,
        enabled: &BTreeMap<String, String>,
        keep: &mut BTreeSet<String>,
        live: &mut Option<BTreeSet<String>>,
        round: &mut Round,
    ) -> Result<()> {
        round.outdated = Some(Vec::new());
        let result = self.publish_pool(pool, enabled, keep, live, round);
        let outdated = round.outdated.take().unwrap_or_default();
        if outdated.is_empty() {
            return result;
        }
        // Whatever fails from here on, none stays shared the way it was.
        keep.retain(|id| !outdated.contains(id));
        let changing = super::access::Changing::begin(pool)?;
        let mut stopped = Ok(());
        self.unlocked(|_| {
            for id in outdated {
                if let Err(e) = stop(&id) {
                    round.tried.insert(id, false);
                    stopped = Err(e);
                }
            }
            Ok(())
        })?;
        drop(changing);
        let published = self.publish_pool(pool, enabled, keep, live, round);
        worst(worst(stopped, result), published)
    }

    fn publish_pool(
        &mut self,
        pool: &str,
        enabled: &BTreeMap<String, String>,
        keep: &mut BTreeSet<String>,
        live: &mut Option<BTreeSet<String>>,
        round: &mut Round,
    ) -> Result<()> {
        if !super::pool_busy(pool) && self.give_up_area(pool)? {
            self.activate_at_start(pool)?;
        }
        if !super::pool_busy(pool)
            && let Ok(Some(loss)) = self.growth_loss(pool)
            && loss.due(pool)
        {
            self.review_growth(pool, loss);
        }
        if !super::pool_busy(pool)
            && let Some(e) = super::news(pool, "return", &self.take_back(pool))
        {
            tracing::warn!(%pool, %e, "returned disk not checked");
        }
        if !super::pool_busy(pool)
            && let Some(e) = super::news(pool, "loss", &self.go_on(pool))
        {
            tracing::warn!(%pool, %e, "saving can't go on without the missing disk");
        }
        if !super::pool_busy(pool)
            && let Some(e) = super::news(pool, "leftovers", &self.release_leftovers(pool))
        {
            tracing::warn!(%pool, %e, "volumes of a lost disk still open");
        }
        let assembly = self.reconcile(pool)?;
        let (unmoved, layout, moving) = match assembly {
            super::Assembly::Ready { layout, .. } => (None, layout, BTreeSet::new()),
            super::Assembly::Fenced(_) => {
                let Some((revision, layout, moving)) = self.unmoved(pool)? else {
                    return Ok(());
                };
                // Keep the existing bindings on pinned mounts until publication.
                // The old layout cannot authorize a fresh mount of the target.
                if self
                    .pending_job(pool)?
                    .as_ref()
                    .is_some_and(super::topology::live)
                {
                    keep.extend(
                        layout
                            .folders
                            .iter()
                            .filter(|f| {
                                moving.contains(&f.area)
                                    && f.retained_until.is_none()
                                    && !f.grants.is_empty()
                            })
                            .map(|f| f.id.clone()),
                    );
                }
                (Some(revision), Box::new(layout), moving)
            }
            super::Assembly::Destroyed => {
                *live = Some(BTreeSet::new());
                return Ok(());
            }
            _ => return Ok(()),
        };
        let names = layout.folders.iter().filter(|f| f.retained_until.is_none());
        *live = Some(names.map(|f| f.name.clone()).collect());
        let mut layout = layout;
        super::damage::record(&self.journal, pool, &layout)?;
        super::damage::note_reads(&self.journal, pool, &layout)?;
        if let Err(e) = self.note_disk_errors(pool, &layout) {
            tracing::warn!(pool, %e, "disk errors not looked at");
        }
        layout.local.damaged = super::damage::recorded(&self.journal, pool)?;
        if unmoved.is_none()
            && let Some(e) = super::news(pool, "stopped", &self.reopen_stopped(pool, &layout))
        {
            tracing::warn!(%pool, %e, "stopped storage not opened for reading yet");
        }
        let mut sets = layout.parity_sets.iter();
        let stuck = sets.any(|s| self.stuck(pool, &layout, s).unwrap_or(false));
        if unmoved.is_none()
            && !super::pool_busy(pool)
            && (stuck || !self.all_served(pool, &layout)?)
        {
            let key = (pool.to_owned(), "without".to_owned());
            if stuck || super::writers::due(&key) {
                // A home that can't be opened again keeps no other folder from
                // being shared. Each one is verified before it is published.
                let opened = self.activate(pool, false).map(drop);
                // A program can close its files at any time.
                let busy = matches!(&opened, Err(e) if e.1.contains("target is busy")
                    || super::ssd_tier::is_mount_withdrawal_error(e));
                let left = !busy && (opened.is_err() || !self.all_served(pool, &layout)?);
                super::writers::settled(key, left);
                if let Some(e) = super::news(pool, "open", &opened) {
                    tracing::warn!(%pool, %e, "not every folder can be opened again");
                }
            }
        }
        let fenced = unmoved.is_some();
        let (revision, layout) = if let Some(revision) = unmoved {
            (revision, layout)
        } else {
            if let Some(e) = super::news(pool, "access", &self.resume_access_change(pool)) {
                tracing::warn!(%pool, %e, "interrupted access change not settled");
            }
            self.reopen_writers(pool, enabled)?
        };
        let mut turn = Turn {
            refreshing: true,
            closes_first: round.outdated.is_some(),
            ..Default::default()
        };
        // A folder whose files move opens only if all its disks are there.
        let closed = super::disk_move::open_job(self, pool)?
            .filter(|job| super::disk_move::devices(pool, &layout, job).is_err())
            .map(|job| job.area_uuid);
        let waits = |area: &str| {
            (layout.fast_mirrors.iter())
                .any(|m| m.fs_uuid == area && layout.local.closed.contains(&m.home_id))
        };
        let folders = layout.folders.iter().filter(|f| {
            f.retained_until.is_none()
                && !f.grants.is_empty()
                && !waits(&f.area)
                && !moving.contains(&f.area)
                && closed.as_ref() != Some(&f.area)
                && (layout.home_readable(&f.area, |id| layout.lost(id))
                    || self.shows_source(pool, &layout, &f.area))
        });
        let result = round.publish(folders.collect(), keep, |f| {
            if fenced {
                self.publish(&revision, &layout, &f.id, enabled)
            } else {
                self.publish_ready(&revision, &layout, &f.id, enabled, &mut turn)
            }
        });
        round.deferred |= turn.deferred;
        result
    }
}

#[test]
fn a_refresh_opens_slow_folders_in_turns_and_tries_each_once() {
    let folder = |id: &str| Folder {
        previous_versions: None,
        snapshots: vec![],
        retained_from: None,
        id: id.into(),
        name: id.into(),
        area: "area".into(),
        subvolume_id: 257,
        subvolume_uuid: "uuid".into(),
        grants: vec![],
        retained_until: None,
    };
    let folders = ["a", "b", "c"].map(folder);
    let mut round = Round::new(std::time::Duration::ZERO);
    let mut turns = Vec::new();
    loop {
        let (mut keep, mut opened) = (BTreeSet::new(), Vec::new());
        let result = round.publish(folders.iter().collect(), &mut keep, |f| {
            opened.push(f.id.clone());
            require(f.id != "b", "no disk")
        });
        turns.push((
            opened.concat(),
            result.is_ok(),
            Vec::from_iter(keep).concat(),
        ));
        if !std::mem::take(&mut round.left) {
            break;
        }
    }
    let expected = [("a", true, "abc"), ("ba", false, "ac"), ("ca", true, "ac")];
    assert_eq!(turns, expected.map(|(o, r, k)| (o.into(), r, k.into())));
}

/// Resolve a session against the live share, independently issued role and
/// current passwd/passdb identity. Never trust a login supplied by a client.
pub(super) fn writer_binding(
    store: &Store,
    head: &Revision,
    layout: &Layout,
    request: &super::writers::request::Request,
    known: &mut super::writers::recent::Known,
) -> Result<(String, u64)> {
    let b = {
        let _lock = runtime()?;
        require(active()?.contains(&request.folder), "share withdrawn")?;
        read(&request.folder)?
    };
    b.validate(&request.folder)?;
    let f = &b.folder;
    require(
        b.pool_id == head.pool
            && b.generation == head.generation
            && b.pool == layout.name
            && layout.folders.contains(f)
            && layout.writer_epoch_for(&f.area).is_some(),
        "stale writer binding",
    )?;
    let export = target(&layout.name, &f.name);
    let live = super::writers::recent::Export::read(&export)?;
    require(live.mount() == b.mount_id, "mount or subvolume changed")?;
    if known.exports.get(&export) != Some(&live) {
        b.verify(&request.folder)?;
        let allowed = super::writers::home_expected_backing_devs(&head.pool, layout, &f.area)?;
        let allowed_refs = allowed.iter().map(String::as_str).collect::<Vec<_>>();
        require(
            verify_mount_backing_device_in_set(&export, &allowed_refs)?,
            "export backing device mismatch",
        )?;
        known.exports.insert(export, live);
    }
    let account = nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(request.uid))
        .map_err(unavailable)?
        .ok_or_else(|| invalid("missing Unix identity"))?;
    let mut matched = b.users.iter().filter(|(_, name)| **name == account.name);
    let (uid, name) = matched.next().ok_or_else(|| invalid("no active grant"))?;
    require(matched.next().is_none(), "Samba identity changed")?;
    let identity = (request.uid, request.sid.clone(), name.clone());
    if !known.accounts.contains(&identity) {
        require(request.matches_account(name)?, "Samba identity changed")?;
        known.accounts.insert(identity);
    }
    let grant = f
        .grants
        .iter()
        .find(|g| g.account_uid == *uid && g.name_at_grant == *name)
        .ok_or_else(|| invalid("missing recorded grant"))?;
    require(
        store.permits(&f.id, grant, Some((uid, name)))?
            && (request.edits == 0 || grant.edit == Some(true)),
        "insufficient current grant",
    )?;
    Ok((uid.clone(), b.mount_id))
}

pub fn writer_build() -> bool {
    (!cfg!(feature = "m0-guest") || qualification_guest()) && super::writers::package::available()
}

/// A successful package check alone does not mean the broker started.
pub(super) fn editing_available() -> bool {
    super::writers::cohort::listening() && writer_build()
}

/// Only disposable guests may inject faults or collect admission samples.
pub fn qualification_guest() -> bool {
    cfg!(all(feature = "m0-guest", debug_assertions, not(test)))
        && Path::new("/run/spf-manifest.json").is_file()
        && Path::new("/root/spf/smart-vfs-verified").is_file()
}

pub(super) fn socket() -> Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::FileTypeExt;
    let _lock = runtime()?;
    let path = format!("{ROOT}/admit.sock");
    if Path::new(&path).try_exists().map_err(unavailable)? {
        let meta = std::fs::symlink_metadata(&path).map_err(unavailable)?;
        require(
            meta.uid() == 0 && meta.file_type().is_socket(),
            "unexpected writer socket",
        )?;
        std::fs::remove_file(&path).map_err(unavailable)?;
    }
    std::os::unix::net::UnixListener::bind(path).map_err(unavailable)
}
/// Needs no Store: Samba must learn quickly that somebody was removed.
pub(super) fn bound_folder(id: &str, uid: u32) -> Result<(String, Folder)> {
    let account = nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(uid))
        .map_err(unavailable)?
        .ok_or_else(|| invalid("missing Unix identity"))?;
    let _lock = runtime()?;
    require(active()?.contains(id), "unpublished Smart share")?;
    let binding = read(id)?;
    binding.validate(id)?;
    require(
        binding.users.values().any(|name| *name == account.name),
        "no active grant",
    )?;
    Ok((binding.pool_id, binding.folder))
}

fn is_writer_binding_for_pool(b: &Binding, pool_id: &str) -> bool {
    b.pool_id == pool_id && !b.editors.is_empty()
}

// Live writers keep the folder only if nothing but its snapshots changed.
fn current(binding: &Binding, layout: &Layout) -> Result<Folder> {
    let recorded = layout
        .folders
        .iter()
        .find(|f| f.id == binding.folder.id)
        .ok_or_else(|| invalid("live folder is gone"))?;
    let same = Folder {
        snapshots: binding.folder.snapshots.clone(),
        ..recorded.clone()
    };
    require(same == binding.folder, "live folder changed")?;
    Ok(recorded.clone())
}

fn follows(binding: &Binding, generation: u64, recorded: &Folder) -> bool {
    let shown = &binding.folder.snapshots;
    binding.editors.is_empty()
        && binding.generation < generation
        && shown.iter().all(|s| recorded.snapshots.contains(s))
        && binding.folder
            == Folder {
                snapshots: shown.clone(),
                ..recorded.clone()
            }
}

/// Set when a live share could not show its latest snapshots.
static STALE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record the revision each live share now belongs to. The records already
/// changed, so a share that cannot show a new snapshot yet keeps working.
fn store_writers(bindings: Vec<(String, Binding, Folder)>, generation: u64) -> Result<()> {
    let mut changed = false;
    for (id, mut b, folder) in bindings {
        changed |= b.folder.snapshots != folder.snapshots;
        b.generation = generation;
        b.folder = folder;
        replace(&format!("{ROOT}/{id}.json"), &super::records::encode(&b)?)?;
    }
    if changed {
        STALE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

pub(super) fn refresh_history() {
    use std::sync::atomic::Ordering::Relaxed;
    if !STALE.swap(false, Relaxed) {
        return;
    }
    let refreshed = (|| {
        super::failpoint("history")?;
        {
            let _lock = runtime()?;
            for id in active()? {
                attach_history(&read(&id)?)?;
            }
        }
        rewrite_include()?;
        command("smbcontrol", &["smbd", "reload-config"])
    })();
    if let Err(e) = refreshed {
        STALE.store(true, Relaxed);
        tracing::warn!(%e, "new snapshots not shown yet, trying again");
    }
}

pub(super) fn advance_writers(old: &Revision, new: &Revision, layout: &Layout) -> Result<()> {
    // While a disk is missing, an epoch is kept without a new revision.
    if old == new {
        return Ok(());
    }
    require(
        old.pool == new.pool && new.parent.as_ref() == Some(&old.digest),
        "unrelated writer heads",
    )?;
    {
        let _lock = runtime()?;
        let mut updates = Vec::new();
        for id in active()? {
            let b = read(&id)?;
            if !is_writer_binding_for_pool(&b, &old.pool) {
                // A share that people only read stays open if it can follow.
                // Otherwise the next refresh opens it again.
                if b.pool_id == old.pool
                    && b.generation == old.generation
                    && b.verify(&id).is_ok()
                    && let Ok(folder) = current(&b, layout)
                {
                    updates.push((id, b, folder));
                }
                continue;
            }
            b.verify(&id)?;
            require(b.generation == old.generation, "live folder changed")?;
            let folder = current(&b, layout)?;
            updates.push((id, b, folder));
        }
        store_writers(updates, new.generation)?;
    }
    refresh_history();
    Ok(())
}

/// Move live writers to a revision that a failed change committed without
/// telling them. Their folders and epochs must be the ones recorded there.
pub(super) fn catch_up_writers(tip: &Revision, layout: &Layout) -> Result<()> {
    use super::writers::cohort::Cohort;
    let cohorts = Cohort::lookup_all(&tip.pool);
    if cohorts.is_empty() {
        return Ok(());
    }
    require(
        cohorts.iter().all(|c| c.recorded_in(layout)),
        "writer epoch changed",
    )?;
    let mut lost = Vec::new();
    {
        let _lock = runtime()?;
        let mut updates = Vec::new();
        for id in active()? {
            let b = read(&id)?;
            if !is_writer_binding_for_pool(&b, &tip.pool) || b.generation == tip.generation {
                continue;
            }
            if let Err(e) = b.verify(&id) {
                // The others must not wait for a folder that can't be saved to.
                tracing::warn!(pool = %tip.pool, folder = %id, %e, "folder closed until its storage is back");
                mark_closing(&id)?;
                lost.push(id);
                continue;
            }
            require(b.generation < tip.generation, "live folder changed")?;
            let folder = current(&b, layout)?;
            updates.push((id, b, folder));
        }
        store_writers(updates, tip.generation)?;
    }
    for id in &lost {
        cohorts.iter().for_each(|c| c.unprepare_folder(id));
    }
    refresh_history();
    Cohort::advance_pool_heads(&tip.pool, tip);
    Ok(())
}

#[test]
fn only_editor_bindings_are_checked_strictly() {
    use enzimos_server_protocol::SmartGrant;
    let pool_id = super::nonce().unwrap();
    let other_pool = super::nonce().unwrap();
    let uid = super::nonce().unwrap();
    let mk = |pool: &str, generation: u64, editors: Vec<String>| Binding {
        history_home: None,
        editors,
        pool_id: pool.into(),
        generation,
        pool: "pool".into(),
        share: "docs".into(),
        mount_id: 18,
        users: BTreeMap::from([(uid.clone(), "anna".into())]),
        folder: Folder {
            previous_versions: None,
            snapshots: vec![],
            retained_from: None,
            id: super::nonce().unwrap(),
            name: "docs".into(),
            area: "area".into(),
            subvolume_id: 257,
            subvolume_uuid: "uuid".into(),
            grants: vec![SmartGrant {
                account_uid: uid.clone(),
                installation_id: super::nonce().unwrap(),
                name_at_grant: "anna".into(),
                edit: None,
                epoch: 2,
            }],
            retained_until: None,
        },
    };
    let ro = mk(&pool_id, 5, vec![]);
    assert!(!is_writer_binding_for_pool(&ro, &pool_id));
    // It follows a later revision as long as its folder stays the same.
    assert!(follows(&ro, 6, &ro.folder));
    assert!(!follows(&ro, 4, &ro.folder));
    let mut other_people = ro.folder.clone();
    other_people.grants.clear();
    assert!(!follows(&ro, 6, &other_people));
    // Active editor binding A in the same pool IS selected for strict generation advancement.
    let rw = mk(&pool_id, 6, vec!["anna".into()]);
    assert!(is_writer_binding_for_pool(&rw, &pool_id));
    // Active editor binding in a different pool is skipped.
    let other = mk(&other_pool, 6, vec!["anna".into()]);
    assert!(!is_writer_binding_for_pool(&other, &pool_id));
}

// Keep the mount inventory independently of .ready/.closing. A process
// crash can otherwise lose the subvolume between mount and publication.
#[derive(Serialize, Deserialize)]
struct Export {
    pool: String,
    name: String,
    folder: String,
    area: String,
    sub: u64,
}

impl Export {
    fn isolate(&self, detach: bool) -> Result<()> {
        require(
            valid_name(&self.name)
                && valid_name(&self.folder)
                && super::records::guid(&self.area)
                && self.sub >= 256,
            "invalid export identity",
        )?;
        let path = target(&self.name, &self.folder);
        if !mounted(&path, &self.area, self.sub)? {
            return Ok(());
        }
        if !super::activation::option(&path, "ro")? {
            let point = if detach {
                "folder-remount-retry"
            } else {
                "folder-remount"
            };
            let _ = super::failpoint(point).and_then(|_| {
                command(
                    "mount",
                    &["-o", "remount,bind,ro,nodev,nosuid,noexec", &path],
                )
            });
        }
        if !detach {
            return require(
                super::activation::option(&path, "ro")?,
                "folder remount failed",
            );
        }
        // A lazy detach alone cannot prove cessation of I/O. Use it only
        // after withdrawal and a verified worker exit, or a read-only bind.
        if super::failpoint("folder-unmount")
            .and_then(|_| command("umount", &[&path]))
            .is_err()
            && !super::activation::option(&path, "ro")?
        {
            command("umount", &["-l", &path])?;
        }
        require(
            !mounted(&path, &self.area, self.sub)? || super::activation::option(&path, "ro")?,
            "folder isolation incomplete",
        )
    }
}

pub(super) fn withdraw_home(pool: &str, area: &str) -> Result<()> {
    if !Path::new(ROOT).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    let ids = {
        let _lock = runtime()?;
        let mut ids = markers(".export")?;
        ids.extend(tracked()?);
        ids
    };
    let mut result = Ok(());
    for id in ids {
        let isolate = || {
            let record: Export = super::records::decode(
                &std::fs::read(format!("{ROOT}/{id}.export")).map_err(unavailable)?,
            )?;
            if record.pool != pool || record.area != area {
                return Ok(());
            }
            let stop_result = stop(&id);
            record.isolate(false)?;
            stop_result?;
            require(
                !published(&id)? && super::linux::inactive(&id)?,
                "parity export still active",
            )?;
            let path = target(&record.name, &record.folder);
            if mounted(&path, area, record.sub)? {
                command("umount", &[&path])?;
                require(
                    !mounted(&path, area, record.sub)?,
                    "parity export still mounted",
                )?;
            }
            Ok(())
        };
        result = isolate().and(result);
    }
    result
}

pub(super) fn protect_exports(pool: &str, detach: bool) -> Result<()> {
    let ids = {
        let _lock = runtime()?;
        markers(".export")?
    };
    let mut result = Ok(());
    for id in ids {
        let isolate = || -> Result<()> {
            let record: Export = super::records::decode(
                &std::fs::read(format!("{ROOT}/{id}.export")).map_err(unavailable)?,
            )?;
            if record.pool == pool {
                record.isolate(detach)?;
            }
            Ok(())
        };
        if let Err(e) = isolate() {
            result = Err(e);
        }
    }
    result
}

pub(crate) fn can_restore(f: &Folder, uid: &str, account: &str) -> bool {
    let Ok(b) = read(&f.id) else { return false };
    editor(&b, f, uid, account)
}

fn editor(b: &Binding, f: &Folder, uid: &str, account: &str) -> bool {
    // A snapshot taken meanwhile doesn't end a restore.
    let same = Folder {
        snapshots: f.snapshots.clone(),
        ..b.folder.clone()
    };
    same == *f
        && b.users.get(uid).is_some_and(|u| u == account)
        && b.editors.iter().any(|u| u == account)
        && super::writers::cohort::Cohort::lookup_home(&b.pool_id, &f.area)
            .is_some_and(|c| c.permits_folder(&f.id))
}
// Keep the identity, never the global journal lock, across network reads.
// Cohort::restore checks the live grant, mount and disk errors every turn.
pub(crate) struct Restore<'a> {
    folder: &'a Folder,
    uid: &'a str,
    account: &'a str,
    request: super::writers::request::Request,
    binding: Binding,
    verified: std::time::Instant,
}

impl<'a> Restore<'a> {
    pub(crate) fn new(folder: &'a Folder, uid: &'a str, account: &'a str) -> Result<Self> {
        let binding = read(&folder.id)?;
        binding.verify(&folder.id)?;
        let request = super::writers::request::Request::restore(&folder.id, account)?;
        Ok(Self {
            folder,
            uid,
            account,
            request,
            binding,
            verified: std::time::Instant::now(),
        })
    }

    pub(crate) fn turn<T>(
        &mut self,
        publish: bool,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        copy: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let mount = super::super::inventory::SMART
            .get()
            .ok_or_else(|| invalid("Smart storage unavailable"))?;
        // A scan of unrelated missing pools can outlast one admission wait.
        // Only retry before dispatch, never replay a write.
        let start = std::time::Instant::now();
        let store = loop {
            require(
                !cancelled.load(std::sync::atomic::Ordering::Relaxed),
                "restore cancelled",
            )?;
            match Store::open_wait(mount.clone(), Duration::from_secs(3)) {
                Err(e) if e.1 == super::BUSY && start.elapsed() < Duration::from_secs(60) => {
                    tracing::debug!("Smart restore waiting for the storage journal");
                }
                result => break result?,
            }
        };
        let f = self.folder;
        let b = read(&f.id)?;
        require(
            b.pool_id == self.binding.pool_id && b.mount_id == self.binding.mount_id,
            "restore mount changed",
        )?;
        if publish || self.verified.elapsed() >= Duration::from_secs(5) {
            b.verify(&f.id)?;
            require(
                self.request.matches_account(self.account)?,
                "share account changed",
            )?;
            self.verified = std::time::Instant::now();
        }
        require(
            editor(&b, f, self.uid, self.account),
            "editor access required",
        )?;
        let cohort = super::writers::cohort::Cohort::lookup_home(&b.pool_id, &f.area)
            .ok_or_else(|| invalid("writer fenced"))?;
        cohort.restore(&store, &self.request, self.uid, publish, cancelled, copy)
    }
}

#[test]
fn samba_must_confirm_closure_after_a_failed_report() {
    let mut reports = [Err(unavailable("no report")), Ok(false), Ok(true)].into_iter();
    await_report(|_| reports.next().unwrap()).unwrap();
    assert_eq!(reports.len(), 0);
}

#[test]
fn a_folder_waits_for_samba_longer_than_a_save_does() {
    let module = include_str!("../../../../../packaging/samba/enzim_smart.c");
    let wait = module.split_once("#define WAIT ").unwrap().1;
    let nanos = wait.split_once('U').unwrap().0.parse().unwrap();
    assert!(SAMBA_WAIT > std::time::Duration::from_nanos(nanos));
}

#[test]
fn a_quoted_mount_unit_is_recognised() {
    let mount = r"srv-pools-tank-my\x2dfiles.mount";
    assert!(lists_unit(
        r#"basic.target "srv-pools-tank-my\\x2dfiles.mount""#,
        mount
    ));
    assert!(lists_unit(mount, mount));
    assert!(!lists_unit(
        r#""srv-pools-tank-other\\x2dfiles.mount""#,
        mount
    ));
}
