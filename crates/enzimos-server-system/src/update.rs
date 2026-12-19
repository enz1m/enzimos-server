//! Updates of the server's own system: packages from a signed channel, with
//! one restore point and a boot that falls back to it.
//!
//! The system partition holds a btrfs file system whose subvolume `@` is the
//! operating system: `/usr`, `/etc` and `/var` except logs, caches and automation authority,
//! which have subvolumes of their own. Data pools are on other disks and are
//! never part of a restore point.
//!
//! An update:
//! 1. verifies the channel file (`CHANNEL.json` and its detached signature by
//!    the archive key), whose sequence must not go backwards and which must
//!    not have expired;
//! 2. downloads every package first (`pacman -Syuw`), with the Arch packages
//!    from the dated archive snapshot the channel names, so the kernel and
//!    the ZFS module that matches it always move in one transaction;
//! 3. stops the running apps and remembers them;
//! 4. snapshots `@` as `@restore` and builds a signed "before the update"
//!    kernel image that boots it;
//! 5. marks the normal kernel image as failed for the time being, so a power
//!    cut from here on starts the restore point;
//! 6. installs the packages (`pacman -Su`), builds the new kernel image
//!    outside the boot menu, records the new release, and only then puts the
//!    image in the menu with three tries (systemd-boot's boot counting);
//! 7. restarts. The new system counts as good once the dashboard answers
//!    (`boot-complete.target`); if it fails to start three times, the
//!    firmware starts the restore point instead.
//!
//! Starting the restore point always makes it the system again: `@restore`
//! becomes `@` and the kernel images are rebuilt. The same path serves an
//! administrator's roll back, a failed start and an interrupted update.
//! Every image is signed with this server's owner key and its PCR 11 policy
//! with its PCR key, so the TPM unlocks the disk for each of them.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;

/// Update state. It lives in `@`, so it rolls back with the system.
pub const STATE: &str = "/var/lib/enzimos-server-system/update";
/// The production archive key, for `gpgv`.
pub const KEYRING: &str = "/usr/share/enzimos-server/update-keyring.gpg";
pub const DEFAULT_CHANNEL: &str = "https://packages.enzim.dev/server/channel/alpha.json";
/// pacman includes the channel controls.
pub const INCLUDE_REPOSITORY: &str = "/etc/pacman.d/enzimos-server-repository";
pub const INCLUDE_ARCHIVE: &str = "/etc/pacman.d/enzimos-server-archive";
const SECURE_BOOT: &str = "/usr/lib/enzimos-server/secure-boot";
const ESP_LINUX: &str = "/boot/EFI/Linux";
/// Where an update's new kernel image waits, outside the boot menu.
const STAGED_IMAGE: &str = "/boot/EFI/enzimos-server-staged.efi";
/// Where the top of the btrfs file system is mounted while subvolumes change.
const TOP: &str = "/run/enzimos-server/btrfs";
/// Where mkinitcpio finds the kernel. It is on the boot partition, outside
/// any restore point, so images are built from the kernel of the tree itself.
const BOOT_KERNEL: &str = "/boot/vmlinuz-linux";
const INITRAMFS: &str = "/var/lib/enzimos-server/boot/initramfs-linux.img";
/// While this exists, the kernel image hook stages the new image outside the
/// boot menu; `secure-boot trial` puts it in the menu with three tries.
pub const TRIAL_FLAG: &str = "/run/enzimos-server/update-trial";
const ROOT: &str = "@";
const RESTORE: &str = "@restore";
/// A channel file is small; anything bigger is refused.
const CHANNEL_MAX_BYTES: &str = "65536";

fn refuse(code: &'static str, message: impl Into<String>) -> Refusal {
    Refusal(code, message.into())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

// ---------------------------------------------------------------- channel

/// The signed channel file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Channel {
    pub schema: u32,
    pub channel: String,
    /// Increases with every release on the channel.
    pub sequence: u64,
    /// `YYYY-MM-DD`.
    pub released: String,
    /// Unix seconds. A channel file this old is refused, so a stale or
    /// replayed one cannot hold a server back for long.
    pub expires: i64,
    /// The Arch archive snapshot: `https://archive.archlinux.org/repos/YYYY/MM/DD`.
    pub arch: String,
    /// The `enzimos-server` repository: `https://…/x86_64`.
    pub repository: String,
    #[serde(default)]
    pub summary: String,
}

fn url_ok(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|r| {
        !r.is_empty()
            && r.len() < 400
            && r.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._~/:%$".contains(c))
    })
}

impl Channel {
    /// Checks a verified channel file against what this server runs.
    pub fn check(&self, installed: Option<u64>, now: i64) -> Result<(), Refusal> {
        if self.schema != 1 {
            return Err(refuse("channel-invalid", "unknown channel format"));
        }
        if !url_ok(&self.arch) || !url_ok(&self.repository) {
            return Err(refuse(
                "channel-invalid",
                "the channel names an invalid address",
            ));
        }
        if self.expires <= now {
            return Err(refuse(
                "channel-expired",
                "the update channel has expired; check the server's clock",
            ));
        }
        if let Some(installed) = installed
            && self.sequence < installed
        {
            return Err(refuse(
                "channel-older",
                "the update channel offers an older release than this server runs",
            ));
        }
        Ok(())
    }

    fn pacman_includes(&self) -> (String, String) {
        (
            format!("Server = {}\n", self.repository.trim_end_matches('/')),
            format!(
                "Server = {}/$repo/os/$arch\n",
                self.arch.trim_end_matches('/')
            ),
        )
    }
}

/// Where updates come from: the default channel and archive key, or a source
/// an administrator set (a test channel, a mirror).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub url: String,
    /// Fingerprint of the key that signs it; the key itself is in
    /// `source.gpg`.
    pub fingerprint: String,
}

fn state(name: &str) -> PathBuf {
    Path::new(STATE).join(name)
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), Refusal> {
    let dir = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(dir).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let temp = path.with_extension("new");
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| refuse("internal", e.to_string()))?;
    std::fs::write(&temp, bytes)
        .and_then(|()| std::fs::File::open(&temp)?.sync_all())
        .and_then(|()| std::fs::rename(&temp, path))
        .and_then(|()| std::fs::File::open(dir)?.sync_all())
        .map_err(|e| refuse("state-write-failed", format!("{}: {e}", path.display())))
}

fn source() -> (String, PathBuf, Option<Source>) {
    let (url, keyring, custom) = pinned_source();
    if let Some(mirror) = read_json::<String>(&state("mirror.json"))
        && !mirror.is_empty()
    {
        let fingerprint = custom
            .map(|s| s.fingerprint)
            .unwrap_or_else(|| "Installed archive key".into());
        return (
            mirror.clone(),
            keyring,
            Some(Source {
                url: mirror,
                fingerprint,
            }),
        );
    }
    (url, keyring, custom)
}
fn pinned_source() -> (String, PathBuf, Option<Source>) {
    match read_json::<Source>(&state("source.json")) {
        Some(s) if state("source.gpg").exists() => (s.url.clone(), state("source.gpg"), Some(s)),
        _ => (DEFAULT_CHANNEL.into(), KEYRING.into(), None),
    }
}

/// What this server runs, by channel sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub channel: String,
    pub sequence: u64,
    pub released: String,
}

fn installed() -> Option<Installed> {
    read_json(&state("installed.json"))
}

fn run(program: &str, args: &[&str]) -> Result<String, Refusal> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| refuse("command-failed", format!("{program}: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let tail: String = err
            .chars()
            .rev()
            .take(600)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(refuse(
            "command-failed",
            format!("{program}: {}", tail.trim()),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Downloads and verifies the channel file into `dir`.
fn fetch_channel(dir: &Path) -> Result<Channel, Refusal> {
    let (url, keyring, _) = source();
    if !url_ok(&url) {
        return Err(refuse(
            "source-invalid",
            "the update source is not a web address",
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let file = dir.join("channel.json");
    let sig = dir.join("channel.json.sig");
    for (from, to) in [(url.clone(), &file), (format!("{url}.sig"), &sig)] {
        let _ = std::fs::remove_file(to);
        run(
            "curl",
            &[
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https,http",
                "--max-time",
                "60",
                "--max-filesize",
                CHANNEL_MAX_BYTES,
                "--output",
                &to.to_string_lossy(),
                &from,
            ],
        )
        .map_err(|e| refuse("channel-unreachable", e.1))?;
    }
    run(
        "gpgv",
        &[
            "--keyring",
            &keyring.to_string_lossy(),
            &sig.to_string_lossy(),
            &file.to_string_lossy(),
        ],
    )
    .map_err(|_| {
        refuse(
            "channel-signature",
            "the update channel's signature is not valid",
        )
    })?;
    let channel: Channel = serde_json::from_slice(
        &std::fs::read(&file).map_err(|e| refuse("channel-invalid", e.to_string()))?,
    )
    .map_err(|e| refuse("channel-invalid", e.to_string()))?;
    channel.check(installed().map(|i| i.sequence), now())?;
    Ok(channel)
}

// ---------------------------------------------------------------- changes

/// One package the update installs or changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: String,
}

/// `name version` lines (pacman's `--print-format '%n %v'`) against the
/// installed `name version` lines (`pacman -Q`).
pub fn changes(planned: &str, local: &str) -> Vec<Change> {
    let installed: std::collections::HashMap<&str, &str> =
        local.lines().filter_map(|l| l.split_once(' ')).collect();
    let mut out: Vec<Change> = planned
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(name, to)| installed.get(name) != Some(to))
        .map(|(name, to)| Change {
            name: name.to_owned(),
            from: installed.get(name).map(|v| (*v).to_owned()),
            to: to.trim().to_owned(),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn pacman_conf(dbpath: Option<&Path>, repository: &str, archive: &str) -> String {
    let db = dbpath.map_or(String::new(), |p| format!("DBPath = {}\n", p.display()));
    format!(
        "[options]\nArchitecture = auto\n{db}SigLevel = Required DatabaseOptional\nLocalFileSigLevel = Optional\n\n\
         [enzimos-server]\nSigLevel = Required DatabaseRequired\nInclude = {repository}\n\n\
         [core]\nInclude = {archive}\n\n[extra]\nInclude = {archive}\n"
    )
}

const MODULE_SIG_MAGIC: &[u8] = b"~Module signature appended~\n";

pub fn has_module_signature(module_bytes: &[u8]) -> bool {
    module_bytes.ends_with(MODULE_SIG_MAGIC)
}

pub fn check_kernel_zfs_plan(planned: &[Change], zfs_info: Option<&str>) -> Result<(), Refusal> {
    let Some(kernel) = planned.iter().find(|c| c.name == "linux") else {
        return Ok(());
    };
    let zfs_planned = planned.iter().any(|c| c.name == "enzimos-driver-zfs");
    let wanted = format!("linux={}", kernel.to);
    let matches_depends = zfs_info.is_some_and(|info| {
        info.lines()
            .find(|l| l.starts_with("Depends On"))
            .is_some_and(|line| line.split_whitespace().any(|tok| tok == wanted))
    });
    if !zfs_planned || !matches_depends {
        return Err(refuse(
            "kernel-zfs-held",
            format!(
                "Kernel update to linux {} held: matching signed ZFS module is not available",
                kernel.to
            ),
        ));
    }
    Ok(())
}

fn verify_downloaded_zfs_modules(kernel_ver: &str, zfs_ver: &str) -> Result<(), Refusal> {
    let pkg = format!("/var/cache/pacman/pkg/enzimos-driver-zfs-{zfs_ver}-x86_64.pkg.tar.zst");
    let hold = |detail: &str| {
        refuse(
            "kernel-zfs-held",
            format!("Kernel update to linux {kernel_ver} held: {detail}"),
        )
    };
    let pkginfo = run("tar", &["-xOf", &pkg, ".PKGINFO"])
        .map_err(|_| hold("matching ZFS module package is not in cache"))?;
    let wanted = format!("depend = linux={kernel_ver}");
    if !pkginfo.lines().any(|l| l.trim() == wanted) {
        return Err(hold("ZFS module package targets a different kernel"));
    }
    let listing = run("tar", &["-tf", &pkg]).map_err(|_| hold("cannot inspect ZFS package"))?;
    for module in ["zfs.ko.zst", "spl.ko.zst"] {
        let entry = listing
            .lines()
            .find(|l| l.ends_with(&format!("/extra/{module}")))
            .ok_or_else(|| hold("missing required ZFS kernel module"))?;
        let compressed = Command::new("tar")
            .args(["-xOf", &pkg, entry])
            .output()
            .map_err(|_| hold("cannot read ZFS kernel module"))?;
        if !compressed.status.success() {
            return Err(hold("cannot extract ZFS kernel module"));
        }
        let mut child = Command::new("zstd")
            .args(["-dc"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| hold("cannot verify ZFS module signature"))?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin
                .write_all(&compressed.stdout)
                .map_err(|_| hold("cannot decompress ZFS module"))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|_| hold("cannot verify ZFS module signature"))?;
        if !out.status.success() || !has_module_signature(&out.stdout) {
            return Err(hold("ZFS kernel module is not signed"));
        }
    }
    Ok(())
}

/// The packages `channel` would change, worked out in a copy of the package
/// database: the system's own is left alone.
fn plan_changes(channel: &Channel, dir: &Path) -> Result<Vec<Change>, Refusal> {
    let db = dir.join("db");
    let _ = std::fs::remove_dir_all(&db);
    std::fs::create_dir_all(&db).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    run(
        "cp",
        &["-a", "/var/lib/pacman/local", &db.to_string_lossy()],
    )?;
    let (repository, archive) = channel.pacman_includes();
    let (repo_file, archive_file) = (dir.join("repository"), dir.join("archive"));
    for (path, body) in [(&repo_file, &repository), (&archive_file, &archive)] {
        std::fs::write(path, body).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    }
    let conf = dir.join("pacman.conf");
    std::fs::write(
        &conf,
        pacman_conf(
            Some(&db),
            &repo_file.to_string_lossy(),
            &archive_file.to_string_lossy(),
        ),
    )
    .map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let conf = conf.to_string_lossy();
    run("pacman", &["--config", &conf, "-Sy", "--noconfirm"])
        .map_err(|e| refuse("channel-unreachable", e.1))?;
    let planned = run(
        "pacman",
        &[
            "--config",
            &conf,
            "-Sup",
            "--noconfirm",
            "--print-format",
            "%n %v",
        ],
    )
    .map_err(|e| refuse("update-unresolvable", e.1))?;
    let local = run("pacman", &["-Q"])?;
    let diff = changes(&planned, &local);
    let zfs_info = if diff.iter().any(|c| c.name == "linux") {
        run("pacman", &["--config", &conf, "-Si", "enzimos-driver-zfs"]).ok()
    } else {
        None
    };
    check_kernel_zfs_plan(&diff, zfs_info.as_deref())?;
    Ok(diff)
}

/// The last check, for the dashboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCheck {
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    pub changes: Vec<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn check_now() -> LastCheck {
    let dir = state("check");
    let result = fetch_channel(&dir).and_then(|channel| {
        let current = installed().map(|i| i.sequence);
        let changes = if Some(channel.sequence) == current {
            Vec::new()
        } else {
            plan_changes(&channel, &dir)?
        };
        Ok((channel, changes))
    });
    let check = match result {
        Ok((channel, changes)) => LastCheck {
            at: now(),
            channel: Some(channel),
            changes,
            error: None,
        },
        Err(e) => LastCheck {
            at: now(),
            channel: None,
            changes: Vec::new(),
            error: Some(e.to_string()),
        },
    };
    let _ = write_json(&state("last-check.json"), &check);
    check
}

// ---------------------------------------------------------------- boot

/// The kernel image files in `EFI/Linux` that belong to the normal entry:
/// `enzimos-server.efi`, or with boot counting `enzimos-server+LEFT[-DONE].efi`.
pub fn is_main_image(name: &str) -> bool {
    name == "enzimos-server.efi"
        || name
            .strip_prefix("enzimos-server+")
            .and_then(|r| r.strip_suffix(".efi"))
            .is_some_and(|r| {
                let mut parts = r.splitn(2, '-');
                parts
                    .next()
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                    && parts
                        .next()
                        .is_none_or(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
            })
}

/// Whether a main image has used up its tries.
pub fn is_failed_image(name: &str) -> bool {
    is_main_image(name) && name.starts_with("enzimos-server+0")
}

pub const RESTORE_IMAGE: &str = "enzimos-server-restore.efi";
/// The name the normal image gets while an update is in progress: no tries
/// left, so the firmware starts the restore point instead.
pub const SUSPENDED_IMAGE: &str = "enzimos-server+0-3.efi";

fn images() -> Vec<String> {
    std::fs::read_dir(ESP_LINUX)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Renames the normal image so it has no tries left.
fn suspend_main() -> Result<(), Refusal> {
    for name in images().into_iter().filter(|n| is_main_image(n)) {
        if name == SUSPENDED_IMAGE {
            continue;
        }
        let from = Path::new(ESP_LINUX).join(&name);
        let to = Path::new(ESP_LINUX).join(SUSPENDED_IMAGE);
        std::fs::rename(&from, &to)
            .and_then(|()| std::fs::File::open(&to)?.sync_all())
            .and_then(|()| std::fs::File::open(ESP_LINUX)?.sync_all())
            .map_err(|e| refuse("boot-update-failed", e.to_string()))?;
    }
    Ok(())
}

/// The subvolume `/` is mounted from: `@` or `@restore`.
pub fn root_subvolume(fsroot: &str) -> String {
    fsroot.trim().trim_start_matches('/').to_owned()
}

fn current_subvolume() -> Option<String> {
    run("findmnt", &["--noheadings", "--output", "FSROOT", "/"])
        .ok()
        .map(|s| root_subvolume(&s))
}

fn root_device() -> Result<String, Refusal> {
    let source = run("findmnt", &["--noheadings", "--output", "SOURCE", "/"])?;
    Ok(source
        .trim()
        .split('[')
        .next()
        .unwrap_or_default()
        .to_owned())
}

fn fstype() -> String {
    run("findmnt", &["--noheadings", "--output", "FSTYPE", "/"])
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

/// Mounts the top of the system file system for subvolume changes.
struct Top;

impl Top {
    fn mount() -> Result<Self, Refusal> {
        std::fs::create_dir_all(TOP).map_err(|e| refuse("state-write-failed", e.to_string()))?;
        let _ = run("umount", &[TOP]);
        run("mount", &["-o", "subvolid=5", &root_device()?, TOP])?;
        Ok(Top)
    }

    fn path(&self, name: &str) -> PathBuf {
        Path::new(TOP).join(name)
    }
}

impl Drop for Top {
    fn drop(&mut self) {
        let _ = run("umount", &[TOP]);
    }
}

fn subvolume_exists(top: &Top, name: &str) -> bool {
    top.path(name).join("etc").exists()
}

fn delete_subvolume(top: &Top, name: &str) -> Result<(), Refusal> {
    let path = top.path(name);
    if path.exists() {
        run("btrfs", &["subvolume", "delete", &path.to_string_lossy()])?;
    }
    Ok(())
}

/// What the restore point is.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePoint {
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Installed>,
}

fn restore_point() -> Option<RestorePoint> {
    let point: RestorePoint = read_json(&state("restore-point.json"))?;
    images().iter().any(|n| n == RESTORE_IMAGE).then_some(point)
}

/// The update in progress, as the restore point sees it after a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Installing; the system may be partly changed.
    Applying,
    /// Installed; the server is restarting into it.
    Restarting,
    /// An administrator asked to return to the restore point.
    RollBack,
    /// Finished: apps are started again once, then this is cleared.
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    pub phase: Phase,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Installed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Installed>,
}

/// How the last update or roll back ended, for the dashboard's notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Updated,
    RolledBack,
    /// The update was cut off; the server returned to the restore point.
    Interrupted,
    /// The updated system did not start; the server returned to the restore
    /// point.
    FailedToStart,
}

/// The outcome as recorded: the release the update tried to install and the
/// release the server runs now.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeRecord {
    pub outcome: Outcome,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempted: Option<Installed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<Installed>,
}

/// Why the restore point was started, from the updated system's journal.
pub fn reason(journal: Option<&Journal>) -> Outcome {
    match journal.map(|j| j.phase) {
        Some(Phase::RollBack) => Outcome::RolledBack,
        Some(Phase::Applying) | None => Outcome::Interrupted,
        Some(Phase::Restarting) | Some(Phase::Done) => Outcome::FailedToStart,
    }
}

/// The kernel `linux` installed in this tree, from `pacman -Qlq linux`.
pub fn kernel_in(listing: &str) -> Option<String> {
    listing
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("/usr/lib/modules/") && l.ends_with("/vmlinuz"))
        .map(str::to_owned)
}

/// The kernel that matches this tree's initramfs and modules. The copy on
/// the boot partition may belong to another tree: after a return to the
/// restore point it is still the updated one.
fn tree_kernel() -> Result<String, Refusal> {
    let listing = run("pacman", &["-Qlq", "linux"])?;
    kernel_in(&listing).ok_or_else(|| refuse("boot-update-failed", "linux has no kernel image"))
}

fn build_image(restore: bool) -> Result<(), Refusal> {
    let kernel = tree_kernel()?;
    let mut command = Command::new(SECURE_BOOT);
    command
        .arg(if restore { "restore-uki" } else { "uki" })
        .args([kernel.as_str(), INITRAMFS]);
    let output = command
        .output()
        .map_err(|e| refuse("boot-update-failed", e.to_string()))?;
    if !output.status.success() {
        return Err(refuse(
            "boot-update-failed",
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(())
}

/// Starting from `@restore`: make it the system. Safe to repeat after a
/// power cut at any step.
pub fn recover() -> Result<Option<Outcome>, Refusal> {
    if fstype() != "btrfs" {
        return Ok(None);
    }
    let current = current_subvolume().unwrap_or_default();
    let top = Top::mount()?;
    if current != RESTORE {
        // A promotion that was cut off after the rename leaves a stale
        // restore image behind.
        if !subvolume_exists(&top, RESTORE) {
            let _ = std::fs::remove_file(Path::new(ESP_LINUX).join(RESTORE_IMAGE));
        }
        return Ok(None);
    }
    // The updated system's journal says why we are here.
    let journal: Option<Journal> = read_json(
        &top.path(ROOT)
            .join(STATE.trim_start_matches('/'))
            .join("journal.json"),
    );
    write_json(&state("recovering"), &true)?;
    let outcome = reason(journal.as_ref());
    suspend_main()?;
    if subvolume_exists(&top, ROOT) {
        let old = format!("@old-{}", now());
        std::fs::rename(top.path(ROOT), top.path(&old))
            .map_err(|e| refuse("restore-failed", e.to_string()))?;
    }
    std::fs::rename(top.path(RESTORE), top.path(ROOT))
        .map_err(|e| refuse("restore-failed", e.to_string()))?;
    run("sync", &[])?;
    // The normal image now boots `@` again: this tree, with its own kernel,
    // which goes back on the boot partition for mkinitcpio too.
    let _ = std::fs::remove_file(TRIAL_FLAG);
    let _ = std::fs::remove_file(STAGED_IMAGE);
    let kernel = tree_kernel()?;
    let staged = format!("{BOOT_KERNEL}.new");
    std::fs::copy(&kernel, &staged)
        .and_then(|_| std::fs::File::open(&staged)?.sync_all())
        .and_then(|()| std::fs::rename(&staged, BOOT_KERNEL))
        .and_then(|()| std::fs::File::open(BOOT_KERNEL)?.sync_all())
        .map_err(|e| refuse("restore-failed", format!("{BOOT_KERNEL}: {e}")))?;
    build_image(false)?;
    for name in images() {
        if (is_main_image(&name) && name != "enzimos-server.efi") || name == RESTORE_IMAGE {
            let _ = std::fs::remove_file(Path::new(ESP_LINUX).join(&name));
        }
    }
    run("sync", &[])?;
    if let Ok(entries) = std::fs::read_dir(TOP) {
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("@old-") {
                let _ = delete_subvolume(&top, &name);
            }
        }
    }
    let before = installed();
    write_json(
        &state("outcome.json"),
        &OutcomeRecord {
            outcome,
            at: now(),
            attempted: journal.as_ref().and_then(|j| j.to.clone()),
            running: before.clone(),
        },
    )?;
    write_json(
        &state("journal.json"),
        &Journal {
            phase: Phase::Done,
            at: now(),
            from: None,
            to: before,
        },
    )?;
    let _ = std::fs::remove_file(state("restore-point.json"));
    std::fs::remove_file(state("recovering"))
        .map_err(|e| refuse("restore-failed", e.to_string()))?;
    Ok(Some(outcome))
}

/// On the service's start: after an update or a return to the restore
/// point, start the apps that were running before it.
pub fn finish_start(start_app: impl Fn(&str) -> bool) {
    let Some(mut journal) = read_json::<Journal>(&state("journal.json")) else {
        return;
    };
    if journal.phase == Phase::Restarting && current_subvolume().as_deref() == Some(ROOT) {
        let _ = write_json(
            &state("outcome.json"),
            &OutcomeRecord {
                outcome: Outcome::Updated,
                at: now(),
                attempted: journal.to.clone(),
                running: journal.to.clone(),
            },
        );
        journal.phase = Phase::Done;
        let _ = write_json(&state("journal.json"), &journal);
    }
    if journal.phase != Phase::Done {
        return;
    }
    if let Some(apps) = read_json::<Vec<String>>(&state("apps.json")) {
        let failed: Vec<&String> = apps.iter().filter(|id| !start_app(id)).collect();
        if !failed.is_empty() {
            tracing::warn!(?failed, "apps did not start after the update");
        }
        let _ = std::fs::remove_file(state("apps.json"));
    }
}

/// Waits until the dashboard answers on this machine.
pub fn wait_until_healthy(limit: std::time::Duration) -> bool {
    let end = std::time::Instant::now() + limit;
    while std::time::Instant::now() < end {
        let ok = Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--insecure",
                "--max-time",
                "5",
                "--output",
                "/dev/null",
                "https://127.0.0.1/api/v1/health",
            ])
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
    false
}

// ---------------------------------------------------------------- queries

/// `update-status`: what runs, the last check, the restore point and how the
/// last update ended.
pub struct UpdateStatus;

impl Query for UpdateStatus {
    fn name(&self) -> &'static str {
        "update-status"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let (url, _, custom) = source();
        let supported = fstype() == "btrfs";
        Ok(json!({
            "supported": supported,
            "checking": CHECKING.load(std::sync::atomic::Ordering::SeqCst),
            "installed": installed(),
            "lastCheck": read_json::<LastCheck>(&state("last-check.json")).map(|c| json!({
                "at": c.at,
                "release": c.channel.as_ref().map(|ch| json!({
                    "channel": ch.channel, "sequence": ch.sequence, "released": ch.released,
                })),
                "summary": c.channel.as_ref().map(|ch| ch.summary.clone()).unwrap_or_default(),
                "changes": c.changes,
                "error": c.error,
            })),
            "restorePoint": if supported { restore_point() } else { None },
            "outcome": read_json::<OutcomeRecord>(&state("outcome.json")),
            "source": { "url": url, "custom": custom.is_some(), "fingerprint": custom.map(|s| s.fingerprint) },
            "runningFrom": current_subvolume(),
            "kernel": std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|k| k.trim().to_owned()).unwrap_or_default(),
        }))
    }
}

/// Whether a check runs now. A check downloads package databases, which can
/// take longer than a call may wait, so it runs in the background and
/// `update-status` reports it.
static CHECKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `update-check`: asks the channel now, in the background.
pub struct UpdateCheck;

impl Query for UpdateCheck {
    fn name(&self) -> &'static str {
        "update-check"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        if fstype() != "btrfs" {
            return Err(refuse(
                "update-unsupported",
                "this server was installed before updates were possible; reinstall it to get updates (pools on other disks can be imported again)",
            ));
        }
        use std::sync::atomic::Ordering;
        if CHECKING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            std::thread::spawn(|| {
                check_now();
                CHECKING.store(false, Ordering::SeqCst);
            });
        }
        Ok(json!({ "checking": true }))
    }
}

// ---------------------------------------------------------------- operations

/// Stops and starts apps for an update; implemented by the apps module.
pub trait AppControl: Send + Sync {
    /// The ids of the apps running now.
    fn running(&self) -> Vec<String>;
    fn stop(&self, id: &str) -> bool;
}

/// `system-update`: `{sequence}`. Installs the release the last check
/// found, then restarts.
pub struct SystemUpdate(pub std::sync::Arc<dyn AppControl>);

impl Provider for SystemUpdate {
    fn name(&self) -> &'static str {
        "system-update"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        if fstype() != "btrfs" {
            return Err(refuse(
                "update-unsupported",
                "this server cannot be updated in place",
            ));
        }
        let wanted = params["sequence"]
            .as_u64()
            .ok_or_else(|| refuse("request-invalid", "sequence"))?;
        let check: LastCheck = read_json(&state("last-check.json"))
            .ok_or_else(|| refuse("check-first", "check for updates first"))?;
        let channel = check
            .channel
            .filter(|c| c.sequence == wanted)
            .ok_or_else(|| refuse("check-first", "check for updates again"))?;
        if installed().is_some_and(|i| i.sequence >= channel.sequence) {
            return Err(refuse(
                "up-to-date",
                "this server already runs this release",
            ));
        }
        Ok(json!({
            "sequence": channel.sequence,
            "released": channel.released,
            "summary": channel.summary,
            "changes": check.changes,
            "apps": self.0.running(),
            "restart": true,
            "replacesRestorePoint": restore_point().is_some(),
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || apply(&plan, &*apps, &*progress))
                .await
                .map_err(|e| refuse("internal", e.to_string()))?
        })
    }
}

fn apply(
    plan: &Value,
    apps: &dyn AppControl,
    progress: &(dyn Fn(&str) + Send + Sync),
) -> Result<Value, Refusal> {
    progress("update-verify");
    let wanted = plan["sequence"].as_u64().unwrap_or_default();
    let dir = state("apply");
    let channel = fetch_channel(&dir)?;
    if channel.sequence != wanted {
        return Err(refuse(
            "plan-stale",
            "the channel changed; check for updates again",
        ));
    }
    let from = installed();
    let to = Installed {
        channel: channel.channel.clone(),
        sequence: channel.sequence,
        released: channel.released.clone(),
    };
    // Downloads first: nothing on the system changes if this fails.
    progress("update-download");
    let saved: Vec<(String, Option<Vec<u8>>)> = [INCLUDE_REPOSITORY, INCLUDE_ARCHIVE]
        .iter()
        .map(|p| ((*p).to_owned(), std::fs::read(p).ok()))
        .collect();
    let (repository, archive) = channel.pacman_includes();
    let restore_includes = || {
        for (path, bytes) in &saved {
            if let Some(bytes) = bytes {
                let _ = std::fs::write(path, bytes);
            }
        }
    };
    for (path, body) in [
        (INCLUDE_REPOSITORY, &repository),
        (INCLUDE_ARCHIVE, &archive),
    ] {
        std::fs::write(path, body).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    }
    if let Err(e) = run("pacman", &["-Syuw", "--noconfirm"]) {
        restore_includes();
        return Err(refuse("update-download-failed", e.1));
    }
    if let Ok(planned) = run(
        "pacman",
        &["-Sup", "--noconfirm", "--print-format", "%n %v"],
    ) && let Ok(local) = run("pacman", &["-Q"])
    {
        let diff = changes(&planned, &local);
        if let Some(kernel) = diff.iter().find(|c| c.name == "linux") {
            let zfs_info = run("pacman", &["-Si", "enzimos-driver-zfs"]).ok();
            let verify = check_kernel_zfs_plan(&diff, zfs_info.as_deref()).and_then(|()| {
                let zfs_pkg = diff
                    .iter()
                    .find(|c| c.name == "enzimos-driver-zfs")
                    .ok_or_else(|| {
                        refuse(
                            "kernel-zfs-held",
                            "Kernel update held: matching ZFS module is not in transaction",
                        )
                    })?;
                verify_downloaded_zfs_modules(&kernel.to, &zfs_pkg.to)
            });
            if let Err(e) = verify {
                restore_includes();
                return Err(e);
            }
        }
    }
    // Apps stop cleanly; the list survives in the restore point too.
    progress("apps-stop");
    let running = apps.running();
    write_json(&state("apps.json"), &running)?;
    for id in &running {
        if !apps.stop(id) {
            tracing::warn!(id, "app did not stop cleanly");
        }
    }
    let _ = std::fs::remove_file(state("journal.json"));
    let _ = std::fs::remove_file(state("outcome.json"));
    let _ = std::fs::remove_file(STAGED_IMAGE);
    // The restore point: `@` as it is now, and an image that boots it.
    progress("restore-point");
    {
        let top = Top::mount()?;
        delete_subvolume(&top, RESTORE)?;
        run("sync", &[])?;
        run(
            "btrfs",
            &[
                "subvolume",
                "snapshot",
                &top.path(ROOT).to_string_lossy(),
                &top.path(RESTORE).to_string_lossy(),
            ],
        )?;
    }
    build_image(true)?;
    write_json(
        &state("restore-point.json"),
        &RestorePoint {
            created_at: now(),
            before: from.clone(),
        },
    )?;
    write_json(
        &state("journal.json"),
        &Journal {
            phase: Phase::Applying,
            at: now(),
            from: from.clone(),
            to: Some(to.clone()),
        },
    )?;
    suspend_main()?;
    run("sync", &[])?;
    progress("update-install");
    std::fs::create_dir_all("/run/enzimos-server").ok();
    std::fs::write(TRIAL_FLAG, b"").map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let installed_ok = run("pacman", &["-Su", "--noconfirm"]);
    if let Err(e) = installed_ok {
        // The system may be partly updated: return to the restore point.
        restart_soon();
        return Err(refuse(
            "update-install-failed",
            format!(
                "{}; the server restarts and returns to how it was before the update",
                e.1
            ),
        ));
    }
    progress("boot-update");
    build_image(false)?;
    let _ = std::fs::remove_file(TRIAL_FLAG);
    write_json(&state("installed.json"), &to)?;
    write_json(
        &state("journal.json"),
        &Journal {
            phase: Phase::Restarting,
            at: now(),
            from,
            to: Some(to.clone()),
        },
    )?;
    run("sync", &[])?;
    // Until here a power cut starts the restore point; from here the new
    // system, with three tries.
    run(SECURE_BOOT, &["trial"]).map_err(|e| refuse("boot-update-failed", e.1))?;
    progress("restart");
    restart_soon();
    Ok(json!({ "sequence": to.sequence, "released": to.released, "restart": true }))
}

/// Restarts in a few seconds, after the operation's outcome is recorded.
fn restart_soon() {
    let _ = Command::new("systemd-run")
        .args([
            "--on-active=8",
            "--unit=enzimos-server-update-restart",
            "systemctl",
            "reboot",
        ])
        .output();
}

/// `system-rollback`: returns to the restore point.
pub struct SystemRollback(pub std::sync::Arc<dyn AppControl>);

impl Provider for SystemRollback {
    fn name(&self) -> &'static str {
        "system-rollback"
    }

    fn plan(&self, _params: &Value) -> Result<Value, Refusal> {
        let point = restore_point()
            .ok_or_else(|| refuse("no-restore-point", "there is no restore point"))?;
        Ok(json!({
            "restorePoint": point,
            "current": installed(),
            "apps": self.0.running(),
            "restart": true,
        }))
    }

    fn run(&self, _plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                restore_point()
                    .ok_or_else(|| refuse("no-restore-point", "there is no restore point"))?;
                progress("apps-stop");
                let running = apps.running();
                {
                    // The restore point starts these apps once it is the system.
                    let top = Top::mount()?;
                    let list = top
                        .path(RESTORE)
                        .join(STATE.trim_start_matches('/'))
                        .join("apps.json");
                    write_json(&list, &running)?;
                }
                for id in &running {
                    apps.stop(id);
                }
                write_json(
                    &state("journal.json"),
                    &Journal {
                        phase: Phase::RollBack,
                        at: now(),
                        from: installed(),
                        to: None,
                    },
                )?;
                suspend_main()?;
                run("sync", &[])?;
                progress("restart");
                restart_soon();
                Ok(json!({ "restart": true }))
            })
            .await
            .map_err(|e| refuse("internal", e.to_string()))?
        })
    }
}

/// The API may change the mirror, never the trusted signing authority.
pub struct UpdateSource;

fn import_fingerprint(armoured: &str, dir: &Path) -> Result<(PathBuf, String), Refusal> {
    let home = dir.join("gnupg");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let _ = std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let asc = dir.join("key.asc");
    std::fs::write(&asc, armoured).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let home_s = home.to_string_lossy().into_owned();
    run(
        "gpg",
        &[
            "--homedir",
            &home_s,
            "--batch",
            "--quiet",
            "--import",
            &asc.to_string_lossy(),
        ],
    )
    .map_err(|_| refuse("key-invalid", "the key is not an OpenPGP public key"))?;
    let listing = run(
        "gpg",
        &[
            "--homedir",
            &home_s,
            "--batch",
            "--with-colons",
            "--fingerprint",
        ],
    )?;
    let fingerprints: Vec<&str> = listing
        .lines()
        .filter(|l| l.starts_with("fpr:"))
        .filter_map(|l| l.split(':').nth(9))
        .collect();
    let keys = listing.lines().filter(|l| l.starts_with("pub:")).count();
    if keys != 1 || fingerprints.is_empty() {
        return Err(refuse("key-invalid", "give exactly one public key"));
    }
    let keyring = dir.join("source.gpg.new");
    let exported = Command::new("gpg")
        .args(["--homedir", &home_s, "--batch", "--export"])
        .output()
        .map_err(|e| refuse("command-failed", e.to_string()))?;
    std::fs::write(&keyring, &exported.stdout)
        .map_err(|e| refuse("state-write-failed", e.to_string()))?;
    Ok((keyring, fingerprints[0].to_owned()))
}

/// Invoked only by the real-root console executable. No provider, bus
/// method or generic operation accepts a public key.
pub fn local_source(url: &str, key_path: &str, expected: &str) -> Result<(), Refusal> {
    if !nix::unistd::Uid::effective().is_root() || !url_ok(url) || expected.is_empty() {
        return Err(refuse(
            "request-invalid",
            "Root, URL and expected fingerprint required",
        ));
    }
    let dir = state("source-local");
    let key =
        std::fs::read_to_string(key_path).map_err(|e| refuse("key-invalid", e.to_string()))?;
    let (keyring, fingerprint) = import_fingerprint(&key, &dir)?;
    if fingerprint != expected.to_ascii_uppercase() {
        return Err(refuse("key-invalid", "The fingerprint does not match"));
    }
    run(
        "pacman-key",
        &["--add", &dir.join("key.asc").to_string_lossy()],
    )?;
    run("pacman-key", &["--lsign-key", &fingerprint])?;
    std::fs::rename(keyring, state("source.gpg"))
        .map_err(|e| refuse("state-write-failed", e.to_string()))?;
    write_json(
        &state("source.json"),
        &Source {
            url: url.into(),
            fingerprint,
        },
    )?;
    write_json(&state("mirror.json"), &"")
}

fn mirror(params: &Value) -> Result<Value, Refusal> {
    if !params
        .as_object()
        .is_some_and(|p| p.keys().all(|k| k == "url"))
    {
        return Err(refuse(
            "request-invalid",
            "Signing keys require the local root console",
        ));
    }
    let url = match params.get("url") {
        Some(Value::String(url)) if url_ok(url) => url.as_str(),
        None => "",
        _ => return Err(refuse("request-invalid", "Invalid mirror address")),
    };
    Ok(json!({"mirror":url}))
}
fn validate_mirror(plan: &Value) -> Result<&str, Refusal> {
    let url = plan["mirror"]
        .as_str()
        .ok_or_else(|| refuse("request-invalid", "Invalid mirror plan"))?;
    if plan != &json!({"mirror":url}) || (!url.is_empty() && !url_ok(url)) {
        return Err(refuse("request-invalid", "Review the mirror again"));
    }
    Ok(url)
}
impl Provider for UpdateSource {
    fn name(&self) -> &'static str {
        "update-source"
    }
    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        mirror(params)
    }
    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        Box::pin(async move {
            let url = validate_mirror(&plan)?;
            write_json(&state("mirror.json"), &url)?;
            let _ = std::fs::remove_file(state("last-check.json"));
            Ok(plan)
        })
    }
}

// A successful boot is blessed by systemd only after boot-complete.target
// (including our dashboard health check). Until then the UKI retains its
// +tries[-done] name, independently of the supervisor's update journal.
fn confirmed_boot(directory: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    let mut confirmed = false;
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        if name.starts_with("enzimos-server+") && name.ends_with(".efi") {
            return false;
        }
        if name == "enzimos-server.efi" {
            confirmed = entry.file_type().is_ok_and(|t| t.is_file());
        }
    }
    confirmed
}

/// A rename to @ alone is insufficient proof that promotion finished.
/// The durable marker is in the promoted tree and survives another reboot.
pub fn automation_ready() -> bool {
    if !confirmed_boot(Path::new("/boot/EFI/Linux")) {
        return false;
    }
    if [
        PathBuf::from(TRIAL_FLAG),
        PathBuf::from(STAGED_IMAGE),
        state("recovering"),
    ]
    .iter()
    .any(|p| p.try_exists().unwrap_or(true))
    {
        return false;
    }
    match std::fs::read(state("journal.json")) {
        Ok(bytes) => {
            serde_json::from_slice::<Journal>(&bytes).is_ok_and(|j| j.phase == Phase::Done)
        }
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_is_blocked_until_the_boot_entry_is_blessed() {
        let d = tempfile::tempdir().unwrap();
        let boot = d.path();
        let stable = boot.join("enzimos-server.efi");
        let counted = boot.join("enzimos-server+2-1.efi");
        assert!(!confirmed_boot(boot));
        std::fs::write(&counted, b"trial").unwrap();
        assert!(!confirmed_boot(boot));
        std::fs::write(&stable, b"old").unwrap();
        assert!(!confirmed_boot(boot));
        std::fs::rename(counted, stable).unwrap();
        assert!(confirmed_boot(boot));
    }

    #[test]
    fn mirrors_never_install_a_key_even_from_a_queued_plan() {
        let old = json!({"url":"https://mirror.invalid/channel","key":"untrusted","fingerprint":"caller-controlled","default":false});
        assert!(UpdateSource.plan(&old).is_err());
        assert!(validate_mirror(&old).is_err());
        assert!(validate_mirror(&json!({"mirror":"","key":"x"})).is_err());
        assert_eq!(validate_mirror(&mirror(&json!({})).unwrap()).unwrap(), "");
    }
    fn channel() -> Channel {
        Channel {
            schema: 1,
            channel: "alpha".into(),
            sequence: 3,
            released: "2030-03-15".into(),
            expires: 2_000,
            arch: "https://archive.archlinux.org/repos/2030/03/15".into(),
            repository: "https://packages.enzim.dev/server/repo/x86_64".into(),
            summary: String::new(),
        }
    }

    #[test]
    fn channel_checks() {
        assert!(channel().check(Some(2), 1_000).is_ok());
        assert!(channel().check(Some(3), 1_000).is_ok());
        assert!(channel().check(None, 1_000).is_ok());
        assert_eq!(
            channel().check(Some(4), 1_000).unwrap_err().0,
            "channel-older"
        );
        assert_eq!(
            channel().check(Some(2), 2_000).unwrap_err().0,
            "channel-expired"
        );
        let mut bad = channel();
        bad.repository = "https://x/\"\nServer = evil".into();
        assert_eq!(bad.check(None, 1_000).unwrap_err().0, "channel-invalid");
        bad = channel();
        bad.arch = "file:///etc".into();
        assert_eq!(bad.check(None, 1_000).unwrap_err().0, "channel-invalid");
        bad = channel();
        bad.schema = 2;
        assert!(bad.check(None, 1_000).is_err());
        assert!(serde_json::from_str::<Channel>(r#"{"schema":1,"channel":"a","sequence":1,"released":"x","expires":1,"arch":"https://a","repository":"https://b","extra":1}"#).is_err());
    }

    #[test]
    fn includes() {
        let (repo, archive) = channel().pacman_includes();
        assert_eq!(
            repo,
            "Server = https://packages.enzim.dev/server/repo/x86_64\n"
        );
        assert_eq!(
            archive,
            "Server = https://archive.archlinux.org/repos/2030/03/15/$repo/os/$arch\n"
        );
    }

    #[test]
    fn package_changes() {
        let planned = "linux 7.3.9.arch1-1\nenzimos-driver-zfs 2.4.5-2\nnewdep 1.0-1\n";
        let local = "linux 7.3.8.arch1-1\nenzimos-driver-zfs 2.4.5-1\nbash 5.3-1\n";
        assert_eq!(
            changes(planned, local),
            vec![
                Change {
                    name: "enzimos-driver-zfs".into(),
                    from: Some("2.4.5-1".into()),
                    to: "2.4.5-2".into()
                },
                Change {
                    name: "linux".into(),
                    from: Some("7.3.8.arch1-1".into()),
                    to: "7.3.9.arch1-1".into()
                },
                Change {
                    name: "newdep".into(),
                    from: None,
                    to: "1.0-1".into()
                },
            ]
        );
        assert!(changes("bash 5.3-1\n", local).is_empty());
    }

    #[test]
    fn kernel_update_is_held_without_matching_signed_zfs_module() {
        let matching = vec![
            Change {
                name: "linux".into(),
                from: Some("7.3.8.arch1-1".into()),
                to: "7.3.9.arch1-1".into(),
            },
            Change {
                name: "enzimos-driver-zfs".into(),
                from: Some("2.4.5-1".into()),
                to: "2.4.5-2".into(),
            },
        ];
        let ok_info = "Name : enzimos-driver-zfs\nDepends On : linux=7.3.9.arch1-1\n";
        let old_info = "Name : enzimos-driver-zfs\nDepends On : linux=7.3.8.arch1-1\n";
        assert!(check_kernel_zfs_plan(&matching, Some(ok_info)).is_ok());
        assert_eq!(
            check_kernel_zfs_plan(&matching, Some(old_info))
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        assert_eq!(
            check_kernel_zfs_plan(&matching[..1], Some(ok_info))
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        let non_kernel = vec![Change {
            name: "bash".into(),
            from: Some("5.3-1".into()),
            to: "5.3-2".into(),
        }];
        assert!(check_kernel_zfs_plan(&non_kernel, None).is_ok());
        assert!(has_module_signature(
            b"\x7fELF...~Module signature appended~\n"
        ));
        assert!(!has_module_signature(b"\x7fELF...unsigned"));
    }

    #[test]
    fn images() {
        for good in [
            "enzimos-server.efi",
            "enzimos-server+3.efi",
            "enzimos-server+2-1.efi",
            "enzimos-server+0-3.efi",
        ] {
            assert!(is_main_image(good), "{good}");
        }
        for other in [
            "enzimos-server-restore.efi",
            "enzimos-server+.efi",
            "enzimos-server+a.efi",
            "enzimos-server+1-.efi",
            "other.efi",
        ] {
            assert!(!is_main_image(other), "{other}");
        }
        assert!(is_failed_image(SUSPENDED_IMAGE));
        assert!(is_failed_image("enzimos-server+0.efi"));
        assert!(!is_failed_image("enzimos-server+1-2.efi"));
        assert!(!is_failed_image("enzimos-server.efi"));
    }

    #[test]
    fn why_the_restore_point_started() {
        let journal = |phase| Journal {
            phase,
            at: 0,
            from: None,
            to: None,
        };
        assert_eq!(reason(Some(&journal(Phase::RollBack))), Outcome::RolledBack);
        assert_eq!(
            reason(Some(&journal(Phase::Applying))),
            Outcome::Interrupted
        );
        assert_eq!(reason(None), Outcome::Interrupted);
        assert_eq!(
            reason(Some(&journal(Phase::Restarting))),
            Outcome::FailedToStart
        );
        assert_eq!(reason(Some(&journal(Phase::Done))), Outcome::FailedToStart);
    }

    #[test]
    fn the_kernel_of_the_tree() {
        let listing = "/usr/lib/modules/\n/usr/lib/modules/7.3.9-arch1-1/\n/usr/lib/modules/7.3.9-arch1-1/modules.order\n/usr/lib/modules/7.3.9-arch1-1/vmlinuz\n/usr/share/licenses/linux/\n";
        assert_eq!(
            kernel_in(listing).as_deref(),
            Some("/usr/lib/modules/7.3.9-arch1-1/vmlinuz")
        );
        assert_eq!(kernel_in("/usr/lib/modules/\n"), None);
    }

    #[test]
    fn subvolumes() {
        assert_eq!(root_subvolume("/@\n"), "@");
        assert_eq!(root_subvolume("/@restore"), "@restore");
    }

    #[test]
    fn pacman_configuration() {
        let conf = pacman_conf(Some(Path::new("/tmp/db")), "/r", "/a");
        assert!(conf.contains("DBPath = /tmp/db\n"));
        let repo = conf.find("[enzimos-server]").unwrap();
        assert!(
            repo < conf.find("[core]").unwrap(),
            "our repository comes first"
        );
        assert!(
            conf[repo..].starts_with("[enzimos-server]\nSigLevel = Required DatabaseRequired\n")
        );
    }
}
