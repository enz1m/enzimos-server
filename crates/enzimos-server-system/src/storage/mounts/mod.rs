//! Separate from managed pools. Keep secrets out of the replayable plan log.
mod local;
mod state;
use super::{
    nfs, shares,
    state::{ShareConfig, StateFiles},
    try_run,
};
use enzimos_server_protocol::{AccessLevel, NfsExport, ShareAccess};
use nix::mount::{MsFlags, mount, umount};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use state::{load, save};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(crate) const ROOT: &str = "/srv/enzimos-mounts";
pub(crate) const PREFIX: &str = "mount:";
#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(default, deny_unknown_fields)]
struct Profile {
    name: String,
    kind: String,
    disk: String,
    server: String,
    share: String,
    username: String,
    password: String,
    write: bool,
    smb: String,
    nfs: String,
    device: String,
    sequence: String,
    identity: String,
    generation: String,
    by_id: String,
    volume: String,
    uuid: String,
    part_uuid: String,
    failures: u8,
    retry_at: u64,
    needs_credentials: bool,
    published: bool,
    filesystem: String,
    boot: String,
    mount_id: String,
    error: String,
    withdrawn: bool,
}
fn boot() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default()
}
fn mount_id(info: &str, path: &str) -> Option<String> {
    info.lines().rev().find_map(|line| {
        let mut parts = line.split_whitespace();
        let id = parts.next()?;
        (parts.nth(3)? == path).then(|| id.to_owned())
    })
}
const SILENT: &str =
    "The other server doesn't answer. Check that it is on and working. This server keeps trying.";
/// The kernel can wait minutes for a server that takes the connection and then
/// says nothing, and everything else waits with it.
fn answers(mut server: TcpStream, hello: &[u8], seconds: u64) -> bool {
    let limit = Some(Duration::from_secs(seconds));
    server.set_read_timeout(limit).is_ok()
        && server.set_write_timeout(limit).is_ok()
        && server.write_all(hello).is_ok()
        && server.read(&mut [0; 64]).is_ok_and(|n| n > 0)
}
/// An NFS 4 call that does nothing.
fn nfs_hello() -> Vec<u8> {
    let call = [1u32, 0, 2, 100_003, 4, 0, 0, 0, 0, 0];
    let last_part = 1 << 31 | 40;
    std::iter::once(last_part)
        .chain(call)
        .flat_map(u32::to_be_bytes)
        .collect()
}
/// An SMB 2 request for the version to use.
fn smb_hello() -> Vec<u8> {
    let mut hello = vec![0; 4 + 64 + 38];
    hello[3] = 64 + 38;
    hello[4..10].copy_from_slice(b"\xfeSMB\x40\0");
    hello[18] = 1; // credits
    hello[68] = 36; // size of the request
    hello[70] = 1; // number of versions
    hello[72] = 1; // signing
    hello[104..106].copy_from_slice(&[0x02, 0x03]);
    hello
}
fn gid() -> Result<u32> {
    Ok(nix::unistd::Group::from_name(shares::GROUP)?
        .ok_or("Share group unavailable")?
        .gid
        .as_raw())
}
fn mount_fs(source: &str, p: &Profile, driver: &str, options: &str) -> Result<()> {
    let mut flags = MsFlags::MS_NODEV | MsFlags::MS_NOEXEC | MsFlags::MS_NOSUID;
    if !p.write {
        flags |= MsFlags::MS_RDONLY;
    }
    mount(
        Some(source),
        p.path().as_str(),
        Some(driver),
        flags,
        Some(options),
    )
    .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
        if driver == "cifs" {
            e.into()
        } else {
            format!("Cannot mount {driver} ({e}). Check access and filesystem support.").into()
        }
    })?;
    Ok(())
}
fn simple(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !matches!(s, "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-$@".contains(&b))
}
impl Profile {
    fn path(&self) -> String {
        format!("{ROOT}/{}", self.name)
    }
    fn local(&self) -> bool {
        self.kind == "local"
    }
    fn shared(&self) -> bool {
        !self.smb.is_empty() || !self.nfs.is_empty()
    }
    fn validate(&self) -> Result<()> {
        if !shares::valid_share_name(&self.name) {
            return Err("Use a unique lowercase mount name of up to 32 characters".into());
        }
        if !self.smb.is_empty() && (self.smb == shares::GUEST || !shares::valid_user(&self.smb)) {
            return Err("Enter a server account".into());
        }
        if !self.nfs.is_empty() && (!self.local() || !nfs::valid_client(&self.nfs)) {
            return Err("NFS export requires a local disk and a client address or subnet".into());
        }
        if self.local() {
            if self.disk.is_empty() {
                return Err("Choose a disk".into());
            }
            return Ok(());
        }
        let ip = self
            .server
            .parse::<Ipv4Addr>()
            .map_err(|_| "Enter the server IPv4 address")?;
        if ip.is_unspecified()
            || ip.is_loopback()
            || ip.is_multicast()
            || ip.is_broadcast()
            || ip.is_link_local()
        {
            return Err("Choose a remote server address".into());
        }
        match self.kind.as_str() {
            "smb" => {
                if !simple(&self.share)
                    || !simple(&self.username)
                    || self.password.is_empty()
                    || self.password.len() > 256
                    || self.password.contains(',')
                    || self.password.chars().any(char::is_control)
                {
                    return Err("Enter the SMB share, username and password. Commas and control characters are unsupported.".into());
                }
            }
            "nfs"
                if self.share.len() <= 512
                    && self
                        .share
                        .strip_prefix('/')
                        .is_some_and(|s| s.split('/').all(simple)) => {}
            _ => return Err("Enter an absolute NFS export path".into()),
        }
        Ok(())
    }
    fn current(&self) -> Result<Option<String>> {
        Ok(mount_id(
            &fs::read_to_string("/proc/self/mountinfo")?,
            &self.path(),
        ))
    }
    fn owns(&self) -> bool {
        !self.boot.is_empty()
            && self.boot == boot()
            && self.current().ok().flatten().as_ref() == Some(&self.mount_id)
    }
    fn connected(&self) -> bool {
        self.connected_within(2)
    }
    /// A folder that is already mounted can work although a new connection is slow.
    fn connected_or_slow(&self) -> bool {
        self.connected() || self.connected_within(5)
    }
    fn connected_within(&self, seconds: u64) -> bool {
        if self.local() {
            return local::present(self);
        }
        let (port, hello) = if self.kind == "smb" {
            (445, smb_hello())
        } else {
            (2049, nfs_hello())
        };
        self.server.parse::<Ipv4Addr>().is_ok_and(|ip| {
            TcpStream::connect_timeout(&(ip, port).into(), Duration::from_millis(450))
                .is_ok_and(|server| answers(server, &hello, seconds))
        })
    }
    fn failed(&mut self, error: &(dyn std::error::Error + Send + Sync + 'static), at: u64) {
        use nix::errno::Errno;
        self.failures = self.failures.saturating_add(1);
        if self.kind == "smb"
            && matches!(
                error.downcast_ref::<Errno>().copied(),
                Some(
                    Errno::EACCES
                        | Errno::EPERM
                        | Errno::EKEYEXPIRED
                        | Errno::EKEYREVOKED
                        | Errno::EKEYREJECTED
                        | Errno::ENOKEY
                )
            )
        {
            self.needs_credentials = true;
            self.password.clear();
            self.error =
                "SMB access denied. Disconnect and add the share again with new credentials."
                    .into();
            self.retry_at = 0;
        } else {
            self.retry_at = at.saturating_add(30 << (self.failures - 1).min(5));
            self.error = if error.is::<Errno>() {
                format!("SMB mount failed ({error}). Check server settings.")
            } else {
                error.to_string()
            };
        }
    }
    fn retry_due(&self, at: u64) -> bool {
        !self.withdrawn && !self.needs_credentials && at >= self.retry_at
    }
    fn view(&self) -> Value {
        let mounted = self.owns();
        let online = mounted && self.connected();
        json!({"name":self.name,"kind":self.kind,"disk":self.disk,"server":self.server,"share":self.share,
         "write":self.write,"filesystem":self.filesystem,"smb":self.smb,"nfs":self.nfs,"path":self.path(),
         "generation":self.generation,"needsCredentials":self.needs_credentials,"retryAt":self.retry_at,"mounted":mounted,"online":online,"error":self.error})
    }
    /// The kernel waits for the other server before it lets go. That goes on
    /// in the background, and unsaved files are still sent if it answers again.
    fn detach(&self) -> Result<()> {
        let mut args = vec!["--quiet", "--collect", "--no-block"];
        let path = self.path();
        args.extend(["umount", "-l", "-i", "-c", &path]);
        super::run("command-failed", "systemd-run", &args).map_err(|e| e.1)?;
        for _ in 0..50 {
            if !self.owns() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("The network folder could not be removed. Try again.".into())
    }
    fn attach(&mut self, state: &StateFiles) -> Result<()> {
        let result = self.mount(state);
        if result.is_err() && self.current().is_ok_and(|mount| mount.is_none()) {
            remove_folder(&self.path());
        }
        result
    }
    fn mount(&mut self, state: &StateFiles) -> Result<()> {
        self.validate()?;
        if self.current()?.is_some() {
            return Err("Mount path already in use".into());
        }
        if !self.local() && !self.connected() {
            return Err(SILENT.into());
        }
        let path = self.path();
        fs::create_dir_all(ROOT)?;
        match fs::create_dir(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            x => x?,
        }
        if fs::canonicalize(&path)? != Path::new(&path) || fs::read_dir(&path)?.next().is_some() {
            return Err("Unsafe or nonempty mount path".into());
        }
        seal(&path, false);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000))?;
        seal(&path, true);
        let returning = self.local() && !self.boot.is_empty();
        self.boot = boot();
        if self.boot.is_empty() {
            return Err("Boot identity unavailable".into());
        }
        if self.local() {
            local::attach(state, self, returning)?;
        } else if self.kind == "smb" {
            // Pass credentials directly to the kernel, never via argv, a
            // shell, a helper environment or a diagnostic command.
            let unc = format!("//{}/{}", self.server, self.share);
            let options = format!(
                "unc={},ip={},vers=3.1.1,seal,nosharesock,uid=0,gid={},file_mode=0660,dir_mode=0770,username={},password={}",
                unc.replace('/', "\\"),
                self.server,
                gid()?,
                self.username,
                self.password
            );
            mount_fs(&unc, self, "cifs", &options)?;
        } else {
            let source = format!("{}:{}", self.server, self.share);
            let mode = if self.write { "rw" } else { "ro" };
            let opts = format!("{mode},nosuid,noexec,nodev,vers=4,proto=tcp,retry=0");
            let done = try_run(
                "timeout",
                &[
                    "-k", "3", "18", "mount", "-t", "nfs", &source, &path, "-o", &opts,
                ],
            );
            // Stopped at the limit, it can have mounted the folder already.
            if done.is_none() && self.current()?.is_none() {
                return Err(
                    "NFS mount failed. Check the export path and client permission.".into(),
                );
            }
        }
        self.mount_id = self.current()?.ok_or("Mount did not appear")?;
        self.error.clear();
        self.failures = 0;
        self.retry_at = 0;
        Ok(())
    }
}

pub(super) fn exports(state: &StateFiles, shares: &mut Vec<ShareConfig>) -> Result<()> {
    for p in load(state)? {
        if p.withdrawn || !p.shared() || !p.owns() || (p.local() && !local::present(&p)) {
            continue;
        }
        if shares.iter().any(|s| s.name.eq_ignore_ascii_case(&p.name)) {
            return Err("Mount name conflicts with a share".into());
        }
        let access = if p.smb.is_empty() || shares::is_ours(&p.smb) != Some(true) {
            vec![]
        } else {
            vec![ShareAccess {
                user: p.smb.clone(),
                level: if p.write {
                    AccessLevel::Write
                } else {
                    AccessLevel::Read
                },
            }]
        };
        shares.push(ShareConfig {
            name: p.name.clone(),
            source: format!("{PREFIX}{}", p.name),
            path: p.path(),
            read_only: !p.write,
            access,
            groups: vec![],
            guest: None,
            previous_versions: Some(false),
            recycle_days: 0,
            time_machine: None,
            nfs: (!p.nfs.is_empty()).then(|| NfsExport {
                clients: vec![p.nfs],
                read_only: !p.write,
            }),
            folder: false,
        });
    }
    Ok(())
}
pub(super) fn remove_user(state: &StateFiles, name: &str) -> Result<()> {
    let mut list = load(state)?;
    if list.iter().any(|p| p.smb == name) {
        for p in &mut list {
            if p.smb == name {
                p.smb.clear();
            }
        }
        save(state, &list)?;
    }
    Ok(())
}
pub(super) fn names(state: &StateFiles) -> Result<Vec<String>> {
    Ok(load(state)?.into_iter().map(|p| p.name).collect())
}
pub(super) fn reserved(state: &StateFiles, name: &str) -> bool {
    load(state).is_ok_and(|list| list.iter().any(|p| p.name == name))
}
pub(crate) fn destinations(state: &StateFiles) -> Vec<String> {
    load(state)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.write && !p.shared() && p.owns() && !p.withdrawn)
        .map(|p| format!("{PREFIX}{}", p.name))
        .collect()
}
pub(crate) fn destination(state: &StateFiles, name: &str) -> Result<Option<File>> {
    let Some(name) = name.strip_prefix(PREFIX) else {
        return Ok(None);
    };
    let p = load(state)?
        .into_iter()
        .find(|p| p.name == name && p.write && !p.shared() && !p.withdrawn)
        .ok_or("Select a writable, unshared mount")?;
    if !p.owns() || !p.connected_or_slow() {
        return Err("Backup mount unavailable".into());
    }
    let file = File::from(crate::safe_fs::open_dir(Path::new(&p.path()))?);
    use std::os::fd::AsRawFd;
    let fd = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    if !fd.lines().any(|line| {
        line.strip_prefix("mnt_id:")
            .is_some_and(|s| s.trim() == p.mount_id)
    }) {
        return Err("Backup mount changed".into());
    }
    Ok(Some(file))
}

/// The mounted disk or network folder `name`, and whether it is read-only.
pub(crate) fn mounted(state: &StateFiles, name: &str) -> Option<(String, bool)> {
    load(state)
        .ok()?
        .into_iter()
        .find(|p| p.name == name && !p.withdrawn && p.owns())
        .map(|p| (p.path(), !p.write))
}
/// Names of everything mounted now.
pub(crate) fn mounted_names(state: &StateFiles) -> Vec<String> {
    load(state)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !p.withdrawn && p.owns())
        .map(|p| p.name)
        .collect()
}
/// Containers running as root ignore permissions, so an unmounted folder is
/// also immutable. Without that they would fill the system disk.
fn seal(path: &str, on: bool) {
    let _ = try_run("chattr", &[if on { "+i" } else { "-i" }, path]);
}

fn remove_folder(path: &str) {
    seal(path, false);
    use std::io::ErrorKind::{NotFound, ResourceBusy};
    // Busy means that something is mounted there now, which must stay usable.
    if let Err(e) = fs::remove_dir(path)
        && !matches!(e.kind(), NotFound | ResourceBusy)
    {
        seal(path, true);
    }
}

/// Before Docker starts: removes the folders nothing is mounted on. A
/// container can't start without the folder it uses, but it would start on an
/// empty one and keep it after the mount is back.
pub(crate) fn remove_unmounted() {
    // Without the list of mounts nothing is known to be unmounted.
    if let Ok(info) = fs::read_to_string("/proc/self/mountinfo") {
        remove_unmounted_in(ROOT, &info);
    }
}

fn remove_unmounted_in(root: &str, info: &str) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if let Some(path) = entry.path().to_str()
            && mount_id(info, path).is_none()
        {
            remove_folder(path);
        }
    }
}

fn update_exports(state: &StateFiles) -> Result<()> {
    shares::apply(state).map_err(|e| e.1.into())
}

// Do not release the mount path until the old export and its handles are gone.
fn verify_withdrawal(p: &Profile, run: impl Fn(&str, &[&str]) -> Option<String>) -> Result<()> {
    let failure =
        "Cannot confirm SMB withdrawal. The mount is reserved. Check Samba and retry eject.";
    let status = run(
        "systemctl",
        &["show", "--property=ActiveState", "--value", "smb.service"],
    )
    .ok_or(failure)?;
    match status.trim() {
        "inactive" => return Ok(()),
        "active" => (),
        _ => return Err(failure.into()),
    }
    run("smbcontrol", &["smbd", "reload-config"]).ok_or(failure)?;
    run("smbcontrol", &["smbd", "close-share", &p.name]).ok_or(failure)?;
    for _ in 0..30 {
        let report = run("smbstatus", &["--json", "--numeric"]).ok_or(failure)?;
        if super::smart_pools::readiness::drained(&report, &p.name, &p.path())
            .map_err(|_| failure)?
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(failure.into())
}
/// The device number behind the mount at `path`, from mountinfo.
fn device<'a>(info: &'a str, path: &str) -> Option<&'a str> {
    info.lines().rev().find_map(|line| {
        let fields: Vec<_> = line.split_whitespace().take(5).collect();
        (fields.get(4) == Some(&path)).then(|| fields[2])
    })
}
fn holds(info: &str, device: &str) -> bool {
    info.lines()
        .any(|line| line.split_whitespace().nth(2) == Some(device))
}
/// Whether this service has the folder open, as it does during a backup to it.
fn held(path: &str) -> Result<bool> {
    for entry in fs::read_dir("/proc/self/fd")? {
        match fs::read_link(entry?.path()) {
            Ok(to) if to.starts_with(path) => return Ok(true),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(false)
}

fn detach_unused(p: &Profile) -> Result<()> {
    if used_by(p, true)?.is_some() || held(&p.path())? || !p.owns() {
        return Err("The mount changed or is still in use".into());
    }
    umount(p.path().as_str())?;
    Ok(())
}
/// A running container that has `p` mounted. Containers keep their own copy
/// of a mount, so the server could unmount the disk while an app still uses it.
fn used_by(p: &Profile, automatic: bool) -> Result<Option<String>> {
    let own = fs::read_to_string("/proc/self/mountinfo")?;
    let device = device(&own, &p.path()).ok_or("Mount identity unavailable")?;
    let Some(ids) = try_run("docker", &["ps", "--quiet", "--no-trunc"]) else {
        return if automatic {
            Err("Cannot check running apps".into())
        } else {
            Ok(None)
        };
    };
    for id in ids.split_whitespace() {
        let format =
            r#"{{.State.Pid}} {{index .Config.Labels "com.docker.compose.project"}}{{.Name}}"#;
        let out = try_run("docker", &["inspect", "--format", format, id]);
        let Some((name, mounts)) = out.as_deref().and_then(|out| {
            let (pid, name) = out.trim().split_once(' ')?;
            Some((
                name,
                fs::read_to_string(format!("/proc/{pid}/mountinfo")).ok()?,
            ))
        }) else {
            if automatic {
                return Err("Cannot inspect a running app".into());
            }
            continue;
        };
        if holds(&mounts, device) {
            let (project, container) = name.split_once('/').unwrap_or((name, name));
            let name = if project.is_empty() {
                container
            } else {
                project
            };
            return Ok(Some(name.trim_start_matches("enzimos-app-").to_owned()));
        }
    }
    Ok(None)
}
/// Whether a running container of a Compose project started before the mount
/// it uses was there. It has the empty folder until it is restarted. `None`
/// when Docker doesn't answer in time.
pub(crate) fn missed_by(project: &str) -> Option<bool> {
    let docker = |args: &[&str]| {
        let limit = ["--kill-after=1s", "15s", "docker"];
        try_run("timeout", &[&limit, args].concat())
    };
    let own = fs::read_to_string("/proc/self/mountinfo").ok()?;
    let filter = format!("label=com.docker.compose.project={project}");
    let ids = docker(&["ps", "--quiet", "--no-trunc", "--filter", &filter])?;
    let ids: Vec<_> = ids.split_whitespace().collect();
    if ids.is_empty() {
        return Some(false);
    }
    let format = "{{.State.Pid}}{{range .Mounts}}\t{{.Source}}{{end}}";
    let shown = docker(&[&["inspect", "--format", format], ids.as_slice()].concat())?;
    Some(shown.lines().any(|line| {
        let mut parts = line.split('\t');
        let pid = parts.next().unwrap_or_default();
        let Ok(inside) = fs::read_to_string(format!("/proc/{pid}/mountinfo")) else {
            return false;
        };
        parts
            .filter_map(|source| {
                Path::new(source)
                    .strip_prefix(ROOT)
                    .ok()?
                    .iter()
                    .next()?
                    .to_str()
            })
            .filter_map(|name| device(&own, &format!("{ROOT}/{name}")))
            .any(|device| !holds(&inside, device))
    }))
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn change(state: &StateFiles, raw: &str) -> Result<Value> {
    let mut req: Value = serde_json::from_str(raw).map_err(|_| "Invalid mount request")?;
    let action = req["action"].as_str().unwrap_or_default().to_owned();
    let mut list = load(state)?;
    if action == "list" {
        // Each one that doesn't answer takes a while.
        let views: Vec<_> = std::thread::scope(|all| {
            let asked: Vec<_> = list.iter().map(|p| all.spawn(|| p.view())).collect();
            asked.into_iter().filter_map(|v| v.join().ok()).collect()
        });
        return Ok(json!({"identities":local::identities()?,"mounts":views}));
    }
    let name = req["name"].as_str().unwrap_or_default().to_owned();
    if action == "eject" {
        let i = list
            .iter()
            .position(|p| p.name == name)
            .ok_or("Unknown mount")?;
        let p = list[i].clone();
        if req["generation"].as_str() != Some(&p.generation) {
            return Err("The mount has changed. Refresh and retry.".into());
        }
        if p.owns()
            && let Some(app) = used_by(&p, false)?
        {
            return Err(format!("An app is using it ({app}). Stop the app, then eject.").into());
        }
        if held(&p.path())? {
            return Err("A backup is using it. Stop the backup, then try again.".into());
        }
        if p.current()?.is_some() && !p.owns() {
            return Err("Mount identity changed. Nothing was unmounted.".into());
        }
        if p.shared() || p.published {
            list[i].withdrawn = true;
            save(state, &list)?;
            update_exports(state)?;
            if p.published || !p.smb.is_empty() {
                if fs::read_to_string(shares::RUNTIME_SHARES_CONF)?
                    .lines()
                    .any(|line| line.trim().eq_ignore_ascii_case(&format!("[{}]", p.name)))
                {
                    return Err("SMB share is still configured".into());
                }
                verify_withdrawal(&p, try_run)?;
            }
        }
        let release = || -> Result<Value> {
            let mut result = json!({});
            if p.owns() {
                let answers = p.connected_or_slow();
                if p.write && answers {
                    rustix::fs::syncfs(File::open(p.path())?)?;
                }
                // A disconnected disk can leave a dead mount. Only detach
                // the recorded mount, never act on the replacement device.
                if !p.owns() {
                    return Err("Mount changed during eject".into());
                }
                if answers || p.local() {
                    umount(p.path().as_str())
                        .map_err(|_| "Still in use. Close open files and try again.")?;
                } else {
                    p.detach()?;
                    if p.write {
                        result["note"] = "Disconnected. The other server didn't answer, so files that were not sent yet may be missing there.".into();
                    }
                }
            }
            Ok(result)
        };
        let result = match release() {
            Ok(result) => result,
            Err(e) => {
                list[i].withdrawn = false;
                save(state, &list)?;
                if p.shared() {
                    update_exports(state)?
                }
                return Err(e);
            }
        };
        list.remove(i);
        save(state, &list)?;
        // Samba refuses clients at the name as long as the mount is listed.
        if let Err(e) = update_exports(state) {
            tracing::warn!(name = p.name, %e, "shares not applied");
        }
        remove_folder(&p.path());
        return Ok(result);
    }
    if action != "mount" || list.len() >= 16 {
        return Err("Choose a mount operation. Up to 16 mounts are supported.".into());
    }
    req.as_object_mut()
        .ok_or("Invalid request")?
        .remove("action");
    let mut p: Profile = serde_json::from_value(req).map_err(|_| "Invalid mount request")?;
    p.mount_id.clear();
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| "Random source unavailable")?;
    p.generation = data_encoding::HEXLOWER.encode(&random);
    p.published = !p.smb.is_empty();
    p.failures = 0;
    p.retry_at = 0;
    p.needs_credentials = false;
    p.boot.clear();
    p.error.clear();
    p.withdrawn = false;
    p.device.clear();
    p.sequence.clear();
    p.filesystem.clear();
    p.validate()?;
    if !p.smb.is_empty() && shares::is_ours(&p.smb) != Some(true) {
        return Err("Select an existing server account with file access".into());
    }
    if list.iter().any(|other| other.name == name)
        || state
            .durable_checked()
            .map_err(|e| e.1)?
            .shares
            .iter()
            .chain(state.runtime().imports.iter().flat_map(|i| &i.shares))
            .any(|s| s.name.eq_ignore_ascii_case(&name))
    {
        return Err("That name is already in use".into());
    }
    shares::check_free(state, &name).map_err(|e| e.1)?;
    if let Err(e) = p.attach(state) {
        if p.local() {
            return Err(e);
        }
        p.failed(e.as_ref(), now());
    }
    list.push(p.clone());
    // Connecting took a while, so the name may be gone by now.
    let saved = match shares::reserve(state, &name) {
        Ok(_name) => save(state, &list),
        Err(e) => Err(e.1.into()),
    };
    if let Err(e) = saved {
        if p.owns() {
            let _ = umount(p.path().as_str());
        }
        return Err(e);
    }
    if p.shared() && p.owns() && update_exports(state).is_err() {
        let last = list.last_mut().unwrap();
        last.error = "Mounted, but sharing failed. Eject and check sharing settings.".into();
        last.withdrawn = true;
        save(state, &list)?;
        let _ = update_exports(state);
    }
    Ok(list.last().unwrap().view())
}

pub(crate) fn request(state: &StateFiles, raw: &str) -> Result<Value> {
    if serde_json::from_str::<Value>(raw).is_ok_and(|v| v["action"] == "list") {
        return change(state, raw);
    }
    let _guard = crate::apps::backup::CHANGE
        .try_lock()
        .map_err(|_| "Wait for the current storage or backup operation")?;
    change(state, raw)
}

/// The servers of folders to reconnect that say nothing.
fn silent_servers(state: &StateFiles) -> HashSet<(String, String)> {
    let mut asked = HashMap::new();
    for p in load(state).unwrap_or_default() {
        if !p.local() && p.retry_due(now()) && p.current().ok() == Some(None) {
            asked.insert((p.kind.clone(), p.server.clone()), p);
        }
    }
    std::thread::scope(|all| {
        let asked: Vec<_> = asked
            .into_iter()
            .map(|(server, p)| all.spawn(move || (!p.connected()).then_some(server)))
            .collect();
        asked.into_iter().filter_map(|a| a.join().ok()?).collect()
    })
}
pub(crate) fn reconnect_backups(state: &StateFiles, names: HashSet<&str>) -> bool {
    let Ok(_guard) = crate::apps::backup::CHANGE.try_lock() else {
        return false;
    };
    let Ok(mut list) = load(state) else {
        return false;
    };
    let boot = boot();
    if boot.is_empty() {
        return false;
    }
    let mut attached = Vec::new();
    let mut done = true;
    let mut changed = false;
    list.retain_mut(|p| {
        if !p.local() || p.boot == boot || p.shared() {
            return true;
        }
        if p.boot.is_empty()
            || p.mount_id.is_empty()
            || !p.write
            || !names.contains(p.name.as_str())
        {
            changed = true;
            return false;
        }
        if now() < p.retry_at {
            done = false;
            return true;
        }
        changed = true;
        let mut next = p.clone();
        match next.attach(state) {
            Ok(()) => {
                next.withdrawn = false;
                attached.push(next.clone());
                *p = next;
            }
            Err(e) => {
                p.withdrawn = true;
                p.failed(e.as_ref(), now());
                done = false;
            }
        }
        true
    });
    if changed && save(state, &list).is_err() {
        for p in attached {
            let _ = detach_unused(&p);
        }
        return false;
    }
    done
}

/// Mounts the disks in `names` again that were unplugged and are back. Nobody has to eject the old
/// mount of a disk that backups wait for.
pub(crate) fn reconnect_returned(state: &StateFiles, names: &HashSet<String>) {
    let back = |p: &Profile| {
        p.withdrawn
            && now() >= p.retry_at
            && p.local()
            && p.write
            && !p.shared()
            && names.contains(&p.name)
            && !p.uuid.is_empty()
            && Path::new("/dev/disk/by-uuid").join(&p.uuid).exists()
            && Path::new(&p.by_id).exists()
    };
    if !load(state).is_ok_and(|list| list.iter().any(back)) {
        return;
    }
    let Ok(_guard) = crate::apps::backup::CHANGE.try_lock() else {
        return;
    };
    let Ok(mut list) = load(state) else { return };
    for i in 0..list.len() {
        if !back(&list[i]) {
            continue;
        }
        let mut next = list[i].clone();
        if next.owns() {
            if local::present(&next) {
                list[i].withdrawn = false;
                list[i].error.clear();
                if save(state, &list).is_err() {
                    return;
                }
                continue;
            }
            if detach_unused(&next).is_err() {
                continue;
            }
        }
        match next.attach(state) {
            Ok(()) => {
                next.withdrawn = false;
                list[i] = next.clone();
                if save(state, &list).is_err() {
                    let _ = detach_unused(&next);
                    return;
                }
            }
            Err(e) => {
                list[i].failed(e.as_ref(), now());
                let _ = save(state, &list);
            }
        }
    }
}
pub fn reconnect(state: &StateFiles) {
    // Other storage and backup jobs wait for the lock below.
    let mut silent = silent_servers(state);
    let Ok(_guard) = crate::apps::backup::CHANGE.try_lock() else {
        return;
    };
    let Ok(mut list) = load(state) else { return };
    let before = list.len();
    let boot = boot();
    let gone = |p: &Profile| p.local() && p.boot != boot && (p.shared() || !p.write);
    let mut refresh = list.iter().any(|p| gone(p) && p.shared());
    list.retain(|p| !gone(p));
    let mut changed = list.len() != before;
    for p in &mut list {
        if !p.retry_due(now()) {
            continue;
        }
        if p.local() {
            if p.boot != boot {
                continue;
            }
            if !local::present(p) || !p.owns() {
                p.withdrawn = true;
                p.error = "Device disconnected.".into();
                refresh |= p.shared();
                changed = true;
            }
            continue;
        }
        if p.current().ok() != Some(None) {
            continue;
        }
        changed = true;
        let server = (p.kind.clone(), p.server.clone());
        let result = if silent.contains(&server) {
            Err(SILENT.into())
        } else {
            p.attach(state)
        };
        if let Err(e) = result {
            if e.to_string() == SILENT {
                silent.insert(server);
            }
            p.failed(e.as_ref(), now());
        } else {
            refresh |= p.shared();
        }
    }
    if changed && save(state, &list).is_ok() && refresh && update_exports(state).is_err() {
        for p in list
            .iter_mut()
            .filter(|p| p.shared() && p.owns() && !p.withdrawn)
        {
            p.error = "Could not refresh sharing. Check export settings.".into();
        }
        let _ = save(state, &list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn remote() -> Profile {
        Profile {
            name: "vault".into(),
            kind: "smb".into(),
            server: "192.168.10.1".into(),
            share: "docs".into(),
            username: "user".into(),
            password: "confidential-value".into(),
            ..Profile::default()
        }
    }

    #[test]
    fn only_folders_without_a_mount_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        for name in ["away", "nas", "files"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        fs::write(dir.path().join("files/one"), "").unwrap();
        let info = format!("90 1 0:50 / {root}/nas rw - cifs //nas/docs rw\n");
        remove_unmounted_in(root, &info);
        let left = |name| dir.path().join(name).exists();
        assert!(!left("away") && left("nas") && left("files/one"));
    }

    #[test]
    fn a_server_that_says_nothing_is_not_connected() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let connect = || TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        assert!(!answers(connect(), &nfs_hello(), 2));
        let server = connect();
        let _silent = listener.accept().unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.write_all(b"yes").unwrap();
        assert!(answers(server, &nfs_hello(), 2));
    }

    #[test]
    fn withdrawal_requires_controls_and_complete_status_or_stopped_service() {
        for failed in ["reload-config", "close-share", "smbstatus", "none"] {
            let result = verify_withdrawal(&remote(), |cmd, args| match cmd {
                "systemctl" => Some("active".into()),
                "smbcontrol" if args[1] != failed => Some(String::new()),
                "smbstatus" if failed != "smbstatus" => {
                    Some(r#"{"tcons":{},"open_files":{}}"#.into())
                }
                _ => None,
            });
            assert_eq!(result.is_ok(), failed == "none");
        }
        assert!(verify_withdrawal(&remote(), |_, _| Some("inactive".into())).is_ok());
        assert!(verify_withdrawal(&remote(), |_, _| None).is_err());
    }
    #[test]
    fn credentials_are_private_and_authenticated() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateFiles::new(dir.path().join("storage"), dir.path().join("runtime"));
        let p = remote();
        save(&state, std::slice::from_ref(&p)).unwrap();
        let path = state.mounts_dir().join("profiles");
        let mut data = fs::read(&path).unwrap();
        assert!(
            !data
                .windows(p.password.len())
                .any(|s| s == p.password.as_bytes())
        );
        assert_eq!(load(&state).unwrap()[0].password, p.password);
        // Saved but not mounted: apps must not get the empty folder.
        assert!(mounted(&state, &p.name).is_none() && mounted_names(&state).is_empty());
        assert!(!p.view().to_string().contains(&p.password));
        assert!(p.view().get("username").is_none());
        assert_eq!(
            fs::metadata(state.mounts_dir().join("key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
        data[25] ^= 1;
        fs::write(path, data).unwrap();
        assert!(load(&state).is_err());
    }
    #[test]
    fn requests_cannot_supply_options_or_escape_the_mount_root() {
        assert!(remote().validate().is_ok());
        for name in ["..", "global", "homes", "printers", "a/b", "x\n[y]"] {
            assert!(
                Profile {
                    name: name.into(),
                    ..remote()
                }
                .validate()
                .is_err()
            );
        }
        for share in ["share,guest", "a/b", "..", "\\host"] {
            assert!(
                Profile {
                    share: share.into(),
                    ..remote()
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Profile {
                password: "hi,uid=0".into(),
                ..remote()
            }
            .validate()
            .is_err()
        );
        assert!(
            Profile {
                nfs: "192.168.10.1".into(),
                ..remote()
            }
            .validate()
            .is_err()
        );
        for path in ["/data/../home", "/data,exec", "relative", "/home//files"] {
            assert!(
                Profile {
                    kind: "nfs".into(),
                    share: path.into(),
                    ..remote()
                }
                .validate()
                .is_err()
            );
        }
    }
    #[test]
    fn missing_mount_has_no_exports_or_backup_target() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateFiles::new(dir.path().join("storage"), dir.path().join("runtime"));
        save(
            &state,
            &[Profile {
                write: true,
                ..remote()
            }],
        )
        .unwrap();
        assert!(destinations(&state).is_empty());
        assert!(destination(&state, "mount:vault").is_err());
        save(
            &state,
            &[Profile {
                smb: "anna".into(),
                ..remote()
            }],
        )
        .unwrap();
        let mut shares = vec![];
        exports(&state, &mut shares).unwrap();
        assert!(shares.is_empty());
        let info = "8 1 1:2 / /srv/enzimos-mounts/vault2 rw - ext4 /dev/sdb rw";
        assert!(mount_id(info, &remote().path()).is_none());
        assert_eq!(
            mount_id(&info.replace("vault2", "vault"), &remote().path()).as_deref(),
            Some("8")
        );
        let container = "965 956 1:2 / /disk ro - ext4 /dev/sdb ro";
        assert!(holds(
            container,
            device(info, "/srv/enzimos-mounts/vault2").unwrap()
        ));
        assert!(!holds(container, "1:20") && device(info, &remote().path()).is_none());
    }
}
