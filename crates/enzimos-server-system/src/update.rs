//! Updates of the server's own system: packages from a signed channel, with one restore point and
//! a boot that falls back to it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;

pub mod reset;

pub const STATE: &str = "/var/lib/enzimos-server-system/update";
/// The production archive key, for `gpgv`.
pub const KEYRING: &str = "/usr/share/enzimos-server/update-keyring.gpg";
pub const DEFAULT_CHANNEL: &str = "https://packages.enzim.dev/server/channel/alpha.json";
/// pacman includes the channel controls.
pub const INCLUDE_REPOSITORY: &str = "/etc/pacman.d/enzimos-server-repository";
pub const INCLUDE_ARCHIVE: &str = "/etc/pacman.d/enzimos-server-archive";
pub const SECURE_BOOT: &str = "/usr/lib/enzimos-server/secure-boot";
pub const ESP_LINUX: &str = "/boot/EFI/Linux";
/// Where an update's new kernel image waits, outside the boot menu.
pub const STAGED_IMAGE: &str = "/boot/EFI/enzimos-server-staged.efi";
/// Where the top of the btrfs file system is mounted while subvolumes change.
const TOP: &str = "/run/enzimos-server/btrfs";
/// Where mkinitcpio finds the kernel. It is on the boot partition, outside
/// any restore point, so images are built from the kernel of the tree itself.
const BOOT_KERNEL: &str = "/boot/vmlinuz-linux";
pub const INITRAMFS: &str = "/var/lib/enzimos-server-system/boot/initramfs-linux.img";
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Channel {
    pub schema: u32,
    pub channel: String,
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
        let arch = self.arch.trim_end_matches('/');
        let mut archive = format!("Server = {arch}/$repo/os/$arch\n");
        if let Some(day) = arch.strip_prefix("https://archive.archlinux.org/repos/")
            && day.len() == 10
            && day.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 => b == b'/',
                _ => b.is_ascii_digit(),
            })
        {
            archive.push_str(&format!(
                "Server = https://umea.archive.pkgbuild.com/repos/{day}/$repo/os/$arch\n"
            ));
        }
        (
            format!("Server = {}\n", self.repository.trim_end_matches('/')),
            archive,
        )
    }
}

/// Where updates come from: the default channel and archive key, or a source
/// an administrator set (a test channel, a mirror).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub url: String,
    /// Fingerprint of the key that signs it; the key itself is in `source.gpg`.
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
            "timeout",
            &[
                "60",
                "curl",
                "--retry",
                "2",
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
const MODULE_SIGNER_CERT: &str = "/etc/enzimos-server/secure-boot/module-signer.crt";
const PACMAN_SYNC_DIR: &str = "/var/lib/pacman/sync";
// /var/cache is a separate subvolume, so @restore never pins the staged copies.
const STAGES: &str = "/var/cache/pacman/enzimos-server";
const EXTRA_BOOT_KERNELS: [&str; 3] = ["linux-lts", "linux-zen", "linux-hardened"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncDesc {
    pub name: String,
    pub version: String,
    pub depends: Vec<String>,
}

/// Parses pacman's canonical locale-independent `desc` file from a sync `.db` archive.
pub fn parse_sync_desc(desc: &str) -> Option<SyncDesc> {
    let mut section = "";
    let mut name = String::new();
    let mut version = String::new();
    let mut depends = Vec::new();
    for line in desc.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            section = "";
            continue;
        }
        if trimmed.starts_with('%') && trimmed.ends_with('%') {
            section = trimmed;
            continue;
        }
        match section {
            "%NAME%" => name = trimmed.to_owned(),
            "%VERSION%" => version = trimmed.to_owned(),
            "%DEPENDS%" => depends.push(trimmed.to_owned()),
            _ => {}
        }
    }
    if name.is_empty() || version.is_empty() {
        None
    } else {
        Some(SyncDesc {
            name,
            version,
            depends,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescLookup {
    Found(SyncDesc),
    Missing,
    Unreadable,
}

impl DescLookup {
    pub fn as_found(&self) -> Option<&SyncDesc> {
        match self {
            Self::Found(d) => Some(d),
            Self::Missing | Self::Unreadable => None,
        }
    }
}

fn read_sync_desc(sync_dir: &Path, db_name: &str, pkg_name: &str) -> DescLookup {
    let db = sync_dir.join(format!("{db_name}.db"));
    let Ok(listing) = run("tar", &["-tf", &db.to_string_lossy()]) else {
        return DescLookup::Unreadable;
    };
    let prefix = format!("{pkg_name}-");
    let Some(entry) = listing.lines().find(|l| {
        let norm = l.strip_prefix("./").unwrap_or(l);
        norm.starts_with(&prefix)
            && norm.ends_with("/desc")
            && norm[prefix.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
    }) else {
        return DescLookup::Missing;
    };
    let Ok(body) = run("tar", &["-xOf", &db.to_string_lossy(), entry]) else {
        return DescLookup::Unreadable;
    };
    match parse_sync_desc(&body) {
        Some(desc) => DescLookup::Found(desc),
        None => DescLookup::Unreadable,
    }
}

/// Classifies a kernel/ZFS dependency mismatch from structured sync-db metadata
/// as `kernel-zfs-held`, even when pacman fails before returning a transaction.
/// Unreadable or corrupt sync metadata is never misclassified as a missing rebuild.
pub fn classify_repo_kernel_zfs(
    installed_linux: Option<&str>,
    repo_linux: &DescLookup,
    repo_zfs: &DescLookup,
) -> Result<(), Refusal> {
    if matches!(repo_linux, DescLookup::Unreadable) || matches!(repo_zfs, DescLookup::Unreadable) {
        return Ok(());
    }
    let target_linux = match (installed_linux, repo_linux.as_found()) {
        (Some(cur), Some(next)) if cur != next.version => Some(next.version.as_str()),
        (None, Some(next)) => Some(next.version.as_str()),
        _ => None,
    };
    if let Some(target) = target_linux {
        let wanted = format!("linux={target}");
        let has_match = repo_zfs
            .as_found()
            .is_some_and(|z| z.depends.iter().any(|d| d == &wanted));
        if !has_match {
            return Err(refuse(
                "kernel-zfs-held",
                format!(
                    "Kernel update to linux {target} held: matching signed ZFS module is not available"
                ),
            ));
        }
    } else if let (Some(cur), Some(zfs)) = (installed_linux, repo_zfs.as_found()) {
        let wanted = format!("linux={cur}");
        if !zfs.depends.iter().any(|d| d == &wanted) {
            return Err(refuse(
                "kernel-zfs-held",
                format!(
                    "ZFS driver update held: repository module does not match installed linux {cur}"
                ),
            ));
        }
    }
    Ok(())
}

pub fn installed_version<'a>(local: &'a str, pkg: &str) -> Option<&'a str> {
    local
        .lines()
        .filter_map(|l| l.split_once(' '))
        .find(|(name, _)| *name == pkg)
        .map(|(_, ver)| ver.trim())
}

pub fn kernel_release_from_tar_listing(listing: &str) -> Option<String> {
    for line in listing.lines().map(str::trim) {
        let norm = line.strip_prefix('/').unwrap_or(line);
        if let Some(rest) = norm.strip_prefix("usr/lib/modules/")
            && let Some(release) = rest.strip_suffix("/vmlinuz")
            && !release.is_empty()
            && !release.contains('/')
        {
            return Some(release.to_owned());
        }
    }
    None
}

pub fn has_vermagic(module_bytes: &[u8], release: &str) -> bool {
    let needle = format!("\0vermagic={release} ");
    module_bytes
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

/// Parses Linux's appended `struct module_signature` trailer + DER CMS blob.
pub fn parse_module_signature(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let before_magic = raw.strip_suffix(MODULE_SIG_MAGIC)?;
    if before_magic.len() < 12 {
        return None;
    }
    let (body, hdr) = before_magic.split_at(before_magic.len() - 12);
    let id_type = hdr[2];
    let sig_len = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
    if id_type != 2 || sig_len == 0 || sig_len > body.len() {
        return None;
    }
    let (payload, sig) = body.split_at(body.len() - sig_len);
    Some((payload, sig))
}

pub fn verify_module_bytes(raw: &[u8], release: &str, trusted_cert: &Path) -> Result<(), Refusal> {
    let hold = |detail: &str| {
        refuse(
            "kernel-zfs-held",
            format!("Kernel/ZFS update held for {release}: {detail}"),
        )
    };
    if !has_vermagic(raw, release) {
        return Err(hold("module vermagic does not match target kernel release"));
    }
    let (payload, sig) = parse_module_signature(raw)
        .ok_or_else(|| hold("module lacks a valid CMS signature trailer"))?;
    if !trusted_cert.is_file() {
        return Err(hold("trusted module signer certificate is unavailable"));
    }
    let work = tempfile::tempdir().map_err(|_| hold("cannot allocate verification workspace"))?;
    let payload_path = work.path().join("module.ko");
    let sig_path = work.path().join("module.sig");
    std::fs::write(&payload_path, payload).map_err(|_| hold("cannot stage module payload"))?;
    std::fs::write(&sig_path, sig).map_err(|_| hold("cannot stage module signature"))?;
    let status = Command::new("openssl")
        .args([
            "cms",
            "-verify",
            "-inform",
            "DER",
            "-in",
            &sig_path.to_string_lossy(),
            "-binary",
            "-content",
            &payload_path.to_string_lossy(),
            "-CAfile",
            &trusted_cert.to_string_lossy(),
            "-certfile",
            &trusted_cert.to_string_lossy(),
            "-purpose",
            "any",
            "-no_check_time",
            "-out",
            "/dev/null",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|_| hold("cannot invoke openssl cms verification"))?;
    if !status.success() {
        return Err(hold("module CMS signature is not trusted"));
    }
    Ok(())
}

/// Streams `tar -xOf <pkg> <entry>` directly into `zstd -dc` and drains stdout
/// while both processes run, avoiding pipe deadlocks on multi-megabyte modules.
fn extract_compressed_module(pkg: &Path, entry: &str) -> Result<Vec<u8>, Refusal> {
    let hold = |detail: &str| {
        refuse(
            "kernel-zfs-held",
            format!("ZFS verification failed: {detail}"),
        )
    };
    let mut tar = Command::new("tar")
        .args(["-xOf", &pkg.to_string_lossy(), entry])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| hold("cannot start tar"))?;
    let tar_stdout = tar
        .stdout
        .take()
        .ok_or_else(|| hold("cannot pipe tar output"))?;
    let zstd = Command::new("zstd")
        .args(["-dc"])
        .stdin(std::process::Stdio::from(tar_stdout))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| {
            let _ = tar.kill();
            let _ = tar.wait();
            hold("cannot start zstd")
        })?;
    let out = zstd.wait_with_output().map_err(|_| {
        let _ = tar.kill();
        let _ = tar.wait();
        hold("cannot read decompressed module")
    })?;
    let tar_status = tar
        .wait()
        .map_err(|_| hold("cannot wait for tar extraction"))?;
    if !tar_status.success() || !out.status.success() {
        return Err(hold("failed to extract or decompress kernel module"));
    }
    Ok(out.stdout)
}

pub fn verify_zfs_package(
    pkg: &Path,
    kernel_ver: &str,
    kernel_release: &str,
    trusted_cert: &Path,
) -> Result<(), Refusal> {
    let hold = |detail: &str| {
        refuse(
            "kernel-zfs-held",
            format!("Kernel/ZFS update for linux {kernel_ver} held: {detail}"),
        )
    };
    let pkginfo = run("tar", &["-xOf", &pkg.to_string_lossy(), ".PKGINFO"])
        .map_err(|_| hold("matching ZFS module package is not in cache"))?;
    let wanted = format!("depend = linux={kernel_ver}");
    if !pkginfo.lines().any(|l| l.trim() == wanted) {
        return Err(hold("ZFS module package targets a different kernel"));
    }
    let listing = run("tar", &["-tf", &pkg.to_string_lossy()])
        .map_err(|_| hold("cannot inspect ZFS package"))?;
    for module in ["spl.ko.zst", "zfs.ko.zst"] {
        let exact = format!("usr/lib/modules/{kernel_release}/extra/{module}");
        if !listing.lines().any(|l| l.trim() == exact) {
            return Err(hold(&format!("missing exact module path {exact}")));
        }
        let raw = extract_compressed_module(pkg, &exact)?;
        verify_module_bytes(&raw, kernel_release, trusted_cert)?;
    }
    Ok(())
}

pub fn check_kernel_zfs_plan(
    planned: &[Change],
    local: &str,
    repo_zfs: &DescLookup,
) -> Result<(), Refusal> {
    if let Some(extra) = planned
        .iter()
        .find(|c| EXTRA_BOOT_KERNELS.contains(&c.name.as_str()))
    {
        return Err(refuse(
            "kernel-zfs-held",
            format!(
                "Update held: unsupported extra boot kernel {} in transaction",
                extra.name
            ),
        ));
    }
    let kernel_change = planned.iter().find(|c| c.name == "linux");
    let zfs_change = planned.iter().find(|c| c.name == "enzimos-driver-zfs");
    if kernel_change.is_none() && zfs_change.is_none() {
        return Ok(());
    }
    let target_linux = if let Some(k) = kernel_change {
        k.to.as_str()
    } else {
        installed_version(local, "linux").ok_or_else(|| {
            refuse(
                "kernel-zfs-held",
                "ZFS driver update held: installed linux version unknown",
            )
        })?
    };
    if kernel_change.is_some() && zfs_change.is_none() {
        return Err(refuse(
            "kernel-zfs-held",
            format!(
                "Kernel update to linux {target_linux} held: matching signed ZFS module is not available"
            ),
        ));
    }
    let wanted = format!("linux={target_linux}");
    let zfs_desc = match repo_zfs {
        DescLookup::Found(z) => z,
        DescLookup::Unreadable => {
            return Err(refuse(
                "update-verify-failed",
                "cannot read ZFS driver metadata from sync database",
            ));
        }
        DescLookup::Missing => {
            return Err(refuse(
                "kernel-zfs-held",
                format!(
                    "Kernel/ZFS update for linux {target_linux} held: matching signed ZFS module is not available"
                ),
            ));
        }
    };
    let matches_depends = zfs_desc.depends.iter().any(|d| d == &wanted);
    if !matches_depends {
        return Err(refuse(
            "kernel-zfs-held",
            format!(
                "Kernel/ZFS update for linux {target_linux} held: matching signed ZFS module is not available"
            ),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedPackage {
    pub name: String,
    pub version: String,
    pub filename: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedTransaction {
    pub sync_db_digests: std::collections::BTreeMap<String, String>,
    pub packages: Vec<PinnedPackage>,
}

fn sha256_file(path: &Path) -> Result<String, Refusal> {
    use sha2::{Digest, Sha256};
    let mut file =
        std::fs::File::open(path).map_err(|e| refuse("update-verify-failed", e.to_string()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .map_err(|e| refuse("update-verify-failed", e.to_string()))?;
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn parse_planned_with_files(planned_lines: &str) -> Result<Vec<(String, String, String)>, Refusal> {
    let mut out = Vec::new();
    for line in planned_lines
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        let mut parts = line.splitn(3, ' ');
        let (Some(name), Some(version), Some(location)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err(refuse(
                "update-verify-failed",
                "could not parse planned pacman transaction",
            ));
        };
        let filename = location
            .rsplit('/')
            .next()
            .filter(|f| !f.is_empty())
            .ok_or_else(|| {
                refuse(
                    "update-verify-failed",
                    "planned package has no archive filename",
                )
            })?;
        out.push((name.to_owned(), version.to_owned(), filename.to_owned()));
    }
    Ok(out)
}

/// Options-only pacman configuration with ALL sync repositories disabled.
/// `pacman --config <this> -U --noconfirm <staged...>` keeps dependency checks
/// enabled while making it impossible to pull any package from a sync repo.
pub fn closed_pacman_conf() -> String {
    "[options]\n\
     Architecture = auto\n\
     SigLevel = Required DatabaseOptional\n\
     LocalFileSigLevel = Optional\n"
        .to_owned()
}

pub struct StagedTransaction {
    pub stage_dir: tempfile::TempDir,
    pub closed_conf: PathBuf,
    pub pinned: PinnedTransaction,
    pub staged: Vec<PathBuf>,
}

impl StagedTransaction {
    pub fn staged_path(&self, pkg_name: &str) -> Option<&Path> {
        self.pinned
            .packages
            .iter()
            .zip(&self.staged)
            .find(|(p, _)| p.name == pkg_name)
            .map(|(_, path)| path.as_path())
    }

    pub fn cleanup(self) -> Result<(), Refusal> {
        self.stage_dir
            .close()
            .map_err(|e| refuse("state-write-failed", format!("cleanup stage dir: {e}")))
    }
}

/// Copies all planned package archives (and any `.sig` sidecars) into a fresh
/// private `0700` staging directory FIRST, writes a repo-free `pacman.conf`,
/// and computes SHA-256 digests over the staged copies so inspection, digest
/// verification, and `pacman -U` all operate on the exact same bytes.
pub fn stage_planned_packages(
    planned_lines: &str,
    sync_dir: &Path,
    cache_dir: &Path,
    stage_parent: &Path,
) -> Result<StagedTransaction, Refusal> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(stage_parent)
        .map_err(|e| refuse("state-write-failed", format!("stage parent: {e}")))?;
    let stage_dir = tempfile::Builder::new()
        .prefix("staged-")
        .tempdir_in(stage_parent)
        .map_err(|e| refuse("state-write-failed", format!("create stage dir: {e}")))?;
    std::fs::set_permissions(stage_dir.path(), std::fs::Permissions::from_mode(0o700))
        .map_err(|e| refuse("state-write-failed", format!("chmod stage dir: {e}")))?;
    let closed_conf = stage_dir.path().join("pacman-closed.conf");
    std::fs::write(&closed_conf, closed_pacman_conf()).map_err(|e| {
        refuse(
            "state-write-failed",
            format!("write closed pacman conf: {e}"),
        )
    })?;
    std::fs::set_permissions(&closed_conf, std::fs::Permissions::from_mode(0o600)).map_err(
        |e| {
            refuse(
                "state-write-failed",
                format!("chmod closed pacman conf: {e}"),
            )
        },
    )?;

    let mut sync_db_digests = std::collections::BTreeMap::new();
    let entries = std::fs::read_dir(sync_dir)
        .map_err(|e| refuse("update-verify-failed", format!("sync db dir: {e}")))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".db") && entry.path().is_file() {
            sync_db_digests.insert(name, sha256_file(&entry.path())?);
        }
    }

    let mut planned = parse_planned_with_files(planned_lines)?;
    planned.sort_by(|a, b| a.0.cmp(&b.0));

    let mut packages = Vec::with_capacity(planned.len());
    let mut staged = Vec::with_capacity(planned.len());
    for (name, version, filename) in planned {
        if filename.contains('/') || filename.is_empty() || filename == "." || filename == ".." {
            return Err(refuse(
                "update-verify-failed",
                "invalid package archive filename",
            ));
        }
        let src = cache_dir.join(&filename);
        let dst = stage_dir.path().join(&filename);
        std::fs::copy(&src, &dst)
            .map_err(|e| refuse("update-verify-failed", format!("stage {filename}: {e}")))?;
        let sig_name = format!("{filename}.sig");
        let sig_src = cache_dir.join(&sig_name);
        if sig_src.is_file() {
            let sig_dst = stage_dir.path().join(&sig_name);
            std::fs::copy(&sig_src, &sig_dst)
                .map_err(|e| refuse("update-verify-failed", format!("stage {sig_name}: {e}")))?;
        }
        let sha256 = sha256_file(&dst)?;
        packages.push(PinnedPackage {
            name,
            version,
            filename,
            sha256,
        });
        staged.push(dst);
    }

    Ok(StagedTransaction {
        stage_dir,
        closed_conf,
        pinned: PinnedTransaction {
            sync_db_digests,
            packages,
        },
        staged,
    })
}

pub fn verify_staged_packages(
    pinned: &PinnedTransaction,
    staged: &[PathBuf],
) -> Result<(), Refusal> {
    if pinned.packages.len() != staged.len() {
        return Err(refuse(
            "update-transaction-changed",
            "staged package count differs from verified transaction",
        ));
    }
    for (pkg, path) in pinned.packages.iter().zip(staged) {
        if sha256_file(path)? != pkg.sha256 {
            return Err(refuse(
                "update-transaction-changed",
                format!(
                    "staged archive {} changed before installation",
                    pkg.filename
                ),
            ));
        }
    }
    Ok(())
}

pub fn pacman_u_args(closed_conf: &Path, staged: &[PathBuf]) -> Vec<String> {
    let mut args = vec![
        "--config".to_owned(),
        closed_conf.to_string_lossy().into_owned(),
        "-U".to_owned(),
        "--noconfirm".to_owned(),
        "--ask=4".to_owned(),
    ];
    for path in staged {
        args.push(path.to_string_lossy().into_owned());
    }
    args
}

fn parse_local_packages(listing: &str) -> std::collections::BTreeMap<&str, &str> {
    let mut map = std::collections::BTreeMap::new();
    for line in listing.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(name), Some(ver)) = (parts.next(), parts.next()) {
            map.insert(name, ver);
        }
    }
    map
}

// A conflict can also come from the old package or a virtual dependency.
// Only the staged packages may authorize removal by name.
fn guard_removals(tx: &StagedTransaction) -> Result<Vec<String>, Refusal> {
    let dir = tx.stage_dir.path();
    let mut allowed = Vec::new();
    for path in &tx.staged {
        let info = run("bsdtar", &["-xOqf", &path.to_string_lossy(), ".PKGINFO"])?;
        for line in info.lines() {
            let Some((field, value)) = line.split_once(" = ") else {
                continue;
            };
            let name = value.split(['=', '<', '>']).next().unwrap_or_default();
            let essential = matches!(name, "linux" | "samba" | "smbclient" | "btrfs-progs")
                || name.starts_with("enzimos-")
                || name.starts_with("zfs");
            if field == "replaces" || (field == "conflict" && !essential) {
                allowed.push(name.to_owned());
            }
        }
    }
    let fail = |e: std::io::Error| refuse("update-verify-failed", e.to_string());
    std::fs::write(dir.join("allowed"), allowed.join("\n")).map_err(fail)?;
    std::fs::write(dir.join("removed"), "").map_err(fail)?;
    std::fs::write(
        dir.join("check-removals"),
        r#"set -eu
cd "$1"
while IFS= read -r name; do
    grep -Fxq -- "$name" allowed || exit 1
    echo "$name" >> removed
done
"#,
    )
    .map_err(fail)?;
    let path = dir.display();
    std::fs::write(dir.join("00-guard-removals.hook"), format!(
        "[Trigger]\nOperation = Remove\nType = Package\nTarget = *\n[Action]\nWhen = PreTransaction\nExec = /bin/sh {path}/check-removals {path}\nNeedsTargets\nAbortOnFail\n"
    )).map_err(fail)?;
    std::fs::write(
        &tx.closed_conf,
        format!("{}HookDir = {path}\n", closed_pacman_conf()),
    )
    .map_err(fail)?;
    Ok(allowed)
}

pub fn verify_installed_matches_pinned(
    pinned: &PinnedTransaction,
    pre_local: &str,
    post_local: &str,
    allowed: &[String],
    removed: &str,
) -> Result<(), Refusal> {
    let mut expected = parse_local_packages(pre_local);
    for name in removed.lines() {
        if !allowed.iter().any(|a| a == name) || expected.remove(name).is_none() {
            return Err(refuse(
                "update-transaction-changed",
                format!("unexpected removal: {name}"),
            ));
        }
    }
    for pkg in &pinned.packages {
        expected.insert(pkg.name.as_str(), pkg.version.as_str());
    }
    let actual = parse_local_packages(post_local);
    for (name, exp_ver) in &expected {
        match actual.get(name) {
            Some(act_ver) if act_ver == exp_ver => {}
            Some(act_ver) => {
                return Err(refuse(
                    "update-transaction-changed",
                    format!(
                        "installed package {name} version mismatch: expected {exp_ver}, got {act_ver}"
                    ),
                ));
            }
            None => {
                return Err(refuse(
                    "update-transaction-changed",
                    format!(
                        "unexpected package removal outside pinned transaction: {name} {exp_ver}"
                    ),
                ));
            }
        }
    }
    for (name, act_ver) in &actual {
        if !expected.contains_key(name) {
            return Err(refuse(
                "update-transaction-changed",
                format!("unexpected package addition outside pinned transaction: {name} {act_ver}"),
            ));
        }
    }
    Ok(())
}

pub fn verify_pinned_transaction(
    expected: &PinnedTransaction,
    current: &PinnedTransaction,
) -> Result<(), Refusal> {
    if expected != current {
        return Err(refuse(
            "update-transaction-changed",
            "package transaction changed between verification and installation",
        ));
    }
    Ok(())
}

fn resolve_apply_queries(
    planned_res: Result<String, Refusal>,
    local_res: Result<String, Refusal>,
) -> Result<(String, String), Refusal> {
    let planned = planned_res.map_err(|e| {
        refuse(
            "update-verify-failed",
            format!("cannot determine update transaction: {}", e.1),
        )
    })?;
    let local = local_res.map_err(|e| {
        refuse(
            "update-verify-failed",
            format!("cannot read installed packages: {}", e.1),
        )
    })?;
    Ok((planned, local))
}

fn transaction_size(planned: &str) -> Result<(String, u64), Refusal> {
    let mut packages = String::new();
    let mut total = 0u64;
    for line in planned.lines() {
        let invalid = || refuse("update-unresolvable", "invalid package download size");
        let (package, size) = line.rsplit_once(' ').ok_or_else(invalid)?;
        total = total
            .checked_add(size.parse().map_err(|_| invalid())?)
            .ok_or_else(invalid)?;
        packages.push_str(package);
        packages.push('\n');
    }
    Ok((packages, total))
}

/// Keep pacman's database and package directories across attempts.
fn download(
    mut fetch: impl FnMut() -> Result<String, Refusal>,
    wait: impl Fn(u64),
) -> Result<String, Refusal> {
    let mut delays = [2, 5, 12].into_iter();
    loop {
        let e = match fetch() {
            Ok(output) => return Ok(output),
            Err(e) => e,
        };
        let message = e.1.to_ascii_lowercase();
        if !message.contains("failed retrieving file")
            || ![
                "timed out",
                "timeout was reached",
                "operation too slow",
                "transfer closed",
                "recv failure",
                "http/2 stream",
                "could not resolve host",
                "failed to connect",
                "connection reset",
                "returned error: 502",
                "returned error: 503",
                "returned error: 504",
            ]
            .iter()
            .any(|why| message.contains(why))
        {
            return Err(e);
        }
        let Some(seconds) = delays.next() else {
            return Err(refuse(
                "download-unavailable",
                "The update download server did not answer.",
            ));
        };
        wait(seconds);
    }
}

fn pacman_download(args: &[&str]) -> Result<String, Refusal> {
    download(
        || run("pacman", args),
        |seconds| std::thread::sleep(std::time::Duration::from_secs(seconds)),
    )
}

#[test]
fn retry_only_interrupted_downloads() {
    let mut calls = 0;
    let waits = std::cell::RefCell::new(Vec::new());
    let fetch = || {
        calls += 1;
        Err(refuse(
            "command-failed",
            "failed retrieving file 'core.db': Connection timed out",
        ))
    };
    assert_eq!(
        download(fetch, |n| waits.borrow_mut().push(n))
            .unwrap_err()
            .0,
        "download-unavailable"
    );
    assert_eq!(calls, 4);
    assert_eq!(*waits.borrow(), [2, 5, 12]);
    let invalid = refuse("command-failed", "invalid signature");
    assert_eq!(
        download(|| Err(invalid.clone()), |_| panic!()),
        Err(invalid)
    );
}

fn plan_changes(channel: &Channel, dir: &Path) -> Result<(Vec<Change>, u64), Refusal> {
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
    let args = ["--config", &conf, "-Sy", "--noconfirm"];
    pacman_download(&args).map_err(|e| {
        if e.0 == "download-unavailable" {
            return e;
        }
        let untrusted = [
            "signature",
            "PGP",
            "unknown trust",
            "required key missing",
            "could not be looked up",
        ];
        if untrusted.iter().any(|text| e.1.contains(text)) {
            refuse(
                "channel-signature",
                "the signature on the update packages is not one this server trusts",
            )
        } else {
            refuse("channel-unreachable", e.1)
        }
    })?;
    let local = run("pacman", &["-Q"])?;
    let sync_dir = db.join("sync");
    let repo_linux = read_sync_desc(&sync_dir, "core", "linux");
    let repo_zfs = read_sync_desc(&sync_dir, "enzimos-server", "enzimos-driver-zfs");
    let planned = match run(
        "pacman",
        &[
            "--config",
            &conf,
            "-Sup",
            "--noconfirm",
            "--print-format",
            "%n %v %s",
        ],
    ) {
        Ok(p) => p,
        Err(e) => {
            classify_repo_kernel_zfs(installed_version(&local, "linux"), &repo_linux, &repo_zfs)?;
            return Err(refuse("update-unresolvable", e.1));
        }
    };
    let (planned, size) = transaction_size(&planned)?;
    let diff = changes(&planned, &local);
    check_kernel_zfs_plan(&diff, &local, &repo_zfs)?;
    Ok((diff, size))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCheck {
    #[serde(default)]
    pub size_bytes: Option<u64>,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    pub changes: Vec<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// Keep only a cache, never a second install plan. The normal update still
// verifies the channel, resolves the transaction and verifies its packages.
enum SetupDownload {
    Checking,
    Downloading,
    Ready(u64, tempfile::TempDir),
    Failed,
}
static SETUP_DOWNLOAD: std::sync::Mutex<Option<SetupDownload>> = std::sync::Mutex::new(None);

fn setup_status() -> Option<&'static str> {
    match SETUP_DOWNLOAD.lock().ok()?.as_ref()? {
        SetupDownload::Checking => Some("checking"),
        SetupDownload::Downloading => Some("downloading"),
        SetupDownload::Ready(..) if !automation_ready() => Some("starting"),
        SetupDownload::Ready(..) => Some("ready"),
        SetupDownload::Failed => Some("failed"),
    }
}

fn download_for_setup(check: &LastCheck) -> Option<SetupDownload> {
    if check.error.is_some() {
        return Some(SetupDownload::Failed);
    }
    let Some(channel) = &check.channel else {
        return Some(SetupDownload::Failed);
    };
    let current = installed()?;
    if channel.sequence <= current.sequence || check.changes.is_empty() {
        return None;
    }
    *SETUP_DOWNLOAD.lock().ok()? = Some(SetupDownload::Downloading);
    let fetch = || -> Option<tempfile::TempDir> {
        std::fs::create_dir_all(STAGES).ok()?;
        let cache = tempfile::Builder::new()
            .prefix("setup-")
            .tempdir_in(STAGES)
            .ok()?;
        let fs = rustix::fs::statvfs(cache.path()).ok()?;
        if fs.f_bavail.saturating_mul(fs.f_frsize)
            < check.size_bytes?.saturating_add(1024 * 1024 * 1024)
        {
            return None;
        }
        let conf = state("check").join("pacman.conf");
        run(
            "timeout",
            &[
                "-k",
                "5",
                "300",
                "pacman",
                "--config",
                &conf.to_string_lossy(),
                "-Suw",
                "--noconfirm",
                "--cachedir",
                &cache.path().to_string_lossy(),
            ],
        )
        .ok()?;
        Some(cache)
    };
    Some(match fetch() {
        Some(cache) => SetupDownload::Ready(channel.sequence, cache),
        None => SetupDownload::Failed,
    })
}

pub fn check_channel() -> Result<LastCheck, Refusal> {
    let dir = state("check");
    let result = fetch_channel(&dir).and_then(|channel| {
        let current = installed().map(|i| i.sequence);
        let (changes, size) = if Some(channel.sequence) == current {
            (Vec::new(), 0)
        } else {
            plan_changes(&channel, &dir)?
        };
        Ok((channel, changes, size))
    });
    result.map(|(channel, changes, size)| LastCheck {
        size_bytes: Some(size),
        at: now(),
        channel: Some(channel),
        changes,
        error: None,
    })
}

fn check_now(setup: bool) -> LastCheck {
    let limit = if setup { "120" } else { "600" };
    let result = run(
        "timeout",
        &[
            "-k",
            "5",
            limit,
            &format!("/proc/{}/exe", std::process::id()),
            "--check-channel",
        ],
    )
    .and_then(|s| serde_json::from_str(&s).map_err(|e| refuse("channel-invalid", e.to_string())));
    let check = match result {
        Ok(check) => check,
        Err(e) => LastCheck {
            at: now(),
            error: Some(if e.1.starts_with("timeout: download-unavailable:") {
                "download-unavailable".into()
            } else {
                e.to_string()
            }),
            ..read_json(&state("last-check.json")).unwrap_or(LastCheck {
                size_bytes: None,
                at: 0,
                channel: None,
                changes: Vec::new(),
                error: None,
            })
        },
    };
    let _ = write_json(&state("last-check.json"), &check);
    check
}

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

pub fn is_failed_image(name: &str) -> bool {
    is_main_image(name) && name.starts_with("enzimos-server+0")
}

pub const RESTORE_IMAGE: &str = "enzimos-server-restore.efi";
/// The name the normal image gets while an update is in progress: no tries
/// left, so the firmware starts the restore point instead.
pub const SUSPENDED_IMAGE: &str = "enzimos-server+0-3.efi";

fn boot_error(e: std::io::Error) -> Refusal {
    refuse("boot-update-failed", e.to_string())
}

fn images() -> Result<Vec<String>, Refusal> {
    std::fs::read_dir(ESP_LINUX)
        .map_err(boot_error)?
        .map(|entry| {
            Ok(entry
                .map_err(boot_error)?
                .file_name()
                .to_string_lossy()
                .into_owned())
        })
        .collect()
}

fn clear_boot_partition(boot: &Path) {
    for name in [
        "vmlinuz-linux.new",
        "EFI/enzimos-server-staged.efi",
        "EFI/enzimos-server-staged.efi.new",
        "EFI/Linux/enzimos-server.efi.new",
        "EFI/Linux/enzimos-server-restore.efi.new",
        "EFI/Linux/enzimos-server-fallback.efi.new",
    ] {
        let _ = std::fs::remove_file(boot.join(name));
    }
}

const TRIAL: &str = "enzimos-server+3.efi";
const MAIN: &str = "enzimos-server.efi";

fn move_image(from: &str, to: &str) -> Result<(), Refusal> {
    let dir = Path::new(ESP_LINUX);
    std::fs::rename(dir.join(from), dir.join(to))
        .and_then(|()| std::fs::File::open(dir.join(to))?.sync_all())
        .and_then(|()| std::fs::File::open(dir)?.sync_all())
        .map_err(boot_error)
}

fn started_trial() -> Option<String> {
    let bytes = std::fs::read(
        "/sys/firmware/efi/efivars/LoaderBootCountPath-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f",
    )
    .ok()?;
    let path = crate::vms::bootctl::decode_entry(&bytes).replace('\\', "/");
    let name = path.strip_prefix("/EFI/Linux/")?;
    matches!(
        name,
        "enzimos-server+2-1.efi" | "enzimos-server+1-2.efi" | SUSPENDED_IMAGE
    )
    .then(|| name.to_owned())
}

// The services have already stopped when the shutdown hook runs.
const BROKEN_TRIAL: &str = "/run/enzimos-server-trial-failed";

pub fn preserve_trial() -> Result<(), Refusal> {
    let _lock = boot_lock()?;
    if trial()?.is_some() && !Path::new(BROKEN_TRIAL).try_exists().map_err(boot_error)? {
        reconcile_trial(true)?;
    }
    Ok(())
}

fn reconcile_trial(refill: bool) -> Result<(), Refusal> {
    let Some(started) = started_trial() else {
        return Ok(());
    };
    let menu = images()?;
    if !menu.contains(&started)
        || menu
            .iter()
            .any(|n| is_main_image(n) && *n != started && n != SUSPENDED_IMAGE)
    {
        return Ok(());
    }
    if refill {
        move_image(&started, TRIAL)?;
    }
    if started != SUSPENDED_IMAGE && menu.iter().any(|n| n == SUSPENDED_IMAGE) {
        std::fs::remove_file(Path::new(ESP_LINUX).join(SUSPENDED_IMAGE)).map_err(boot_error)?;
        std::fs::File::open(ESP_LINUX)
            .and_then(|dir| dir.sync_all())
            .map_err(boot_error)?;
    }
    Ok(())
}

fn validate_restore(top: &Top) -> Result<(), Refusal> {
    let path = top.path(RESTORE);
    let id = run(
        "btrfs",
        &["inspect-internal", "rootid", &path.to_string_lossy()],
    )?;
    let image = Path::new(ESP_LINUX).join(RESTORE_IMAGE);
    let image = image.to_string_lossy();
    run(
        "sbverify",
        &[
            "--cert",
            "/etc/enzimos-server/secure-boot/owner.crt",
            &image,
        ],
    )?;
    let cmdline = run(
        "/usr/lib/systemd/ukify",
        &["inspect", &image, "--section=.cmdline:text"],
    )?;
    let expected = format!("rootflags=subvolid={}", id.trim());
    if !subvolume_exists(top, RESTORE)?
        || id.trim().parse::<u64>().is_err()
        || !cmdline
            .split_ascii_whitespace()
            .any(|arg| arg.trim_end_matches('\0') == expected)
    {
        return Err(refuse(
            "restore-failed",
            "the boot image does not match the restore point",
        ));
    }
    Ok(())
}

fn suspend_main() -> Result<(), Refusal> {
    for name in images()?
        .into_iter()
        .filter(|n| is_main_image(n) && n != SUSPENDED_IMAGE)
    {
        move_image(&name, SUSPENDED_IMAGE)?;
    }
    if !set_aside(&images()?) {
        return Err(refuse(
            "boot-update-failed",
            "could not set aside the normal start",
        ));
    }
    Ok(())
}

/// The subvolume `/` is mounted from: `@` or `@restore`.
pub fn root_subvolume(fsroot: &str) -> String {
    fsroot.trim().trim_start_matches('/').to_owned()
}

fn mounted_root() -> Result<String, Refusal> {
    run("findmnt", &["--noheadings", "--output", "FSROOT", "/"]).map(|s| root_subvolume(&s))
}

pub fn current_subvolume() -> Option<String> {
    mounted_root().ok()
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

fn subvolume_exists(top: &Top, name: &str) -> Result<bool, Refusal> {
    top.path(name).join("etc").try_exists().map_err(boot_error)
}

fn delete_subvolume(top: &Top, name: &str) -> Result<(), Refusal> {
    let path = top.path(name);
    if path.try_exists().map_err(boot_error)? {
        run("btrfs", &["subvolume", "delete", &path.to_string_lossy()])?;
    }
    Ok(())
}

/// The subvolumes to delete, by ID, for the replaced system `name`: the empty
/// ones systemd makes inside it, then itself. An error says why it is kept: a
/// program can have made subvolumes there, which a restore point never holds.
fn replaced_system(
    name: &str,
    listing: &str,
    mountinfo: &str,
    is_empty: impl Fn(&str) -> bool,
) -> Result<Vec<u64>, String> {
    let inside = format!("{name}/");
    let mounted = mountinfo
        .lines()
        .filter_map(|line| line.split(' ').nth(3)?.strip_prefix('/'))
        .any(|root| root == name || root.starts_with(&inside));
    if mounted {
        return Err("it is mounted".into());
    }
    let (mut own, mut ids) = (None, Vec::new());
    for line in listing.lines() {
        let (head, path) = line
            .split_once(" path ")
            .ok_or("the subvolume list is unreadable")?;
        if path != name && !path.starts_with(&inside) {
            continue;
        }
        let id = head
            .strip_prefix("ID ")
            .and_then(|rest| rest.split(' ').next()?.parse().ok())
            .ok_or("the subvolume list is unreadable")?;
        match path.strip_prefix(&inside) {
            None => own = Some(id),
            Some("var/lib/machines" | "var/lib/portables") if is_empty(path) => ids.push(id),
            Some(other) => return Err(format!("it holds the subvolume {other}")),
        }
    }
    ids.push(own.ok_or("it is not a subvolume")?);
    Ok(ids)
}

/// Frees the space of systems that a restore point replaced.
fn delete_replaced_systems(top: &Top) {
    let Ok(entries) = std::fs::read_dir(TOP) else {
        return;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("@old-") {
            continue;
        }
        let deleted = (|| {
            let listing = run("btrfs", &["subvolume", "list", TOP]).map_err(|e| e.to_string())?;
            let mountinfo =
                std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string())?;
            let is_empty = |path: &str| {
                std::fs::read_dir(top.path(path)).is_ok_and(|mut files| files.next().is_none())
            };
            for id in replaced_system(&name, &listing, &mountinfo, is_empty)? {
                run(
                    "btrfs",
                    &["subvolume", "delete", "--subvolid", &id.to_string(), TOP],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok::<_, String>(())
        })();
        match deleted {
            Ok(()) => tracing::info!(name, "deleted the replaced system"),
            Err(reason) => tracing::warn!(name, reason, "kept the replaced system"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePoint {
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Installed>,
}

fn restore_point() -> Option<RestorePoint> {
    let point: RestorePoint = read_json(&state("restore-point.json"))?;
    images()
        .ok()?
        .iter()
        .any(|n| n == RESTORE_IMAGE)
        .then_some(point)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Applying,
    Restarting,
    /// The installation failed by itself, so the same release fails again.
    Refused,
    /// An administrator asked to return to the restore point.
    RollBack,
    /// Finished: apps are started again once, then this is cleared.
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    pub phase: Phase,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Installed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Installed>,
    /// Only a regression can veto a trial, never a pre-existing fault.
    #[serde(default)]
    pub updater_worked: bool,
}

/// How the last update or roll back ended, for the dashboard's notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Updated,
    RolledBack,
    Interrupted,
    /// The release could not be installed.
    NotInstalled,
    /// The updated system did not start; the server returned to the restore point.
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

pub fn reason(journal: Option<&Journal>) -> Outcome {
    match journal.map(|j| j.phase) {
        Some(Phase::RollBack) => Outcome::RolledBack,
        Some(Phase::Refused) => Outcome::NotInstalled,
        Some(Phase::Applying) | None => Outcome::Interrupted,
        // Publication moves the staged image into the counted menu entry.
        Some(Phase::Restarting)
            if Path::new(STAGED_IMAGE).try_exists().unwrap_or(true)
                || !images().is_ok_and(|menu| set_aside(&menu)) =>
        {
            Outcome::Interrupted
        }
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

/// The kernel that matches this tree's initramfs and modules. The copy on the boot partition may
/// belong to another tree: after a return to the restore point it is still the updated one.
pub fn tree_kernel() -> Result<String, Refusal> {
    let listing = run("pacman", &["-Qlq", "linux"])?;
    kernel_in(&listing).ok_or_else(|| refuse("boot-update-failed", "linux has no kernel image"))
}

fn build_image(restore: Option<u64>) -> Result<(), Refusal> {
    let kernel = tree_kernel()?;
    let mut command = Command::new(SECURE_BOOT);
    command
        .arg(if restore.is_some() {
            "restore-uki"
        } else {
            "uki"
        })
        .args([kernel.as_str(), INITRAMFS]);
    if let Some(id) = restore {
        command.arg(id.to_string());
    }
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

/// Starting from `@restore`: make it the system. Safe to repeat after a power cut at any step.
pub fn recover() -> Result<Option<Outcome>, Refusal> {
    if run("findmnt", &["--noheadings", "--output", "FSTYPE", "/"])?.trim() != "btrfs" {
        return Ok(None);
    }
    let current = mounted_root()?;
    let top = Top::mount()?;
    let pending = state("recovering");
    if current != RESTORE && !(current == ROOT && pending.try_exists().map_err(boot_error)?) {
        if current == ROOT && trial()?.is_some() {
            reconcile_trial(false)?;
        }
        if !subvolume_exists(&top, RESTORE)? {
            let _ = std::fs::remove_file(Path::new(ESP_LINUX).join(RESTORE_IMAGE));
        }
        if current == ROOT {
            delete_replaced_systems(&top);
        }
        return Ok(None);
    }
    // The journal moves with the old root. Save the outcome before either rename.
    let record = match read_json::<OutcomeRecord>(&pending) {
        Some(record) => record,
        None => {
            let journal: Option<Journal> = read_json(
                &top.path(ROOT)
                    .join(STATE.trim_start_matches('/'))
                    .join("journal.json"),
            );
            let record = OutcomeRecord {
                outcome: reason(journal.as_ref()),
                at: now(),
                attempted: journal.and_then(|j| {
                    if j.phase == Phase::RollBack {
                        j.to.or(j.from)
                    } else {
                        j.to
                    }
                }),
                running: installed(),
            };
            write_json(&pending, &record)?;
            record
        }
    };
    if current == RESTORE {
        if images()?.iter().any(|name| is_main_image(name)) {
            suspend_main()?;
        }
        if subvolume_exists(&top, ROOT)? {
            let old = format!("@old-{}", now());
            std::fs::rename(top.path(ROOT), top.path(&old))
                .map_err(|e| refuse("restore-failed", e.to_string()))?;
        }
        std::fs::rename(top.path(RESTORE), top.path(ROOT))
            .map_err(|e| refuse("restore-failed", e.to_string()))?;
        run("sync", &[])?;
    }
    // The normal image now boots `@` again: this tree, with its own kernel,
    // which goes back on the boot partition for mkinitcpio too.
    let _ = std::fs::remove_file(TRIAL_FLAG);
    clear_boot_partition(Path::new("/boot"));
    let kernel = tree_kernel()?;
    let staged = format!("{BOOT_KERNEL}.new");
    std::fs::copy(&kernel, &staged)
        .and_then(|_| std::fs::File::open(&staged)?.sync_all())
        .and_then(|()| std::fs::rename(&staged, BOOT_KERNEL))
        .and_then(|()| std::fs::File::open(BOOT_KERNEL)?.sync_all())
        .map_err(|e| refuse("restore-failed", format!("{BOOT_KERNEL}: {e}")))?;
    build_image(None)?;
    for name in images()? {
        if (is_main_image(&name) && name != "enzimos-server.efi") || name == RESTORE_IMAGE {
            let _ = std::fs::remove_file(Path::new(ESP_LINUX).join(&name));
        }
    }
    run("sync", &[])?;
    delete_replaced_systems(&top);
    write_json(&state("outcome.json"), &record)?;
    write_json(
        &state("journal.json"),
        &Journal {
            phase: Phase::Done,
            updater_worked: false,
            at: now(),
            from: None,
            to: record.running,
        },
    )?;
    let _ = std::fs::remove_file(state("restore-point.json"));
    std::fs::remove_file(pending).map_err(|e| refuse("restore-failed", e.to_string()))?;
    Ok(Some(record.outcome))
}

/// On the service's start: notes how the update which restarted the server
/// ended, or restarts it if the service ended during the installation.
pub fn finish_restart() {
    let Ok(journal) = read_journal() else {
        restart_update(None);
        return;
    };
    if let Some(mut journal) = journal
        && journal.phase != Phase::Done
    {
        if restart_needed(&journal).unwrap_or(true) {
            restart_update(None);
            return;
        }
        if current_subvolume().as_deref() != Some(ROOT) {
            return;
        }
        let outcome = match journal.phase {
            Phase::Restarting
                if !confirmed_boot(Path::new(ESP_LINUX))
                    || journal.to.is_none()
                    || journal.to != installed() =>
            {
                return;
            }
            Phase::Restarting => Outcome::Updated,
            _ if !images().is_ok_and(|menu| !set_aside(&menu)) => return,
            // It ended before the normal start was set aside.
            _ => reason(Some(&journal)),
        };
        if outcome != Outcome::RolledBack
            && !(outcome == Outcome::Updated && reported(&journal))
            && write_json(
                &state("outcome.json"),
                &OutcomeRecord {
                    outcome,
                    at: now(),
                    attempted: journal.to.clone(),
                    running: installed(),
                },
            )
            .is_err()
        {
            return;
        }
        journal.phase = Phase::Done;
        let _ = write_json(&state("journal.json"), &journal);
    }
}

const STARTS_AT_ONCE: usize = 2;

fn start_order<'a>(
    apps: &'a [String],
    failed_last_round: &'a BTreeSet<String>,
) -> impl Iterator<Item = &'a str> {
    [false, true].into_iter().flat_map(move |failed| {
        apps.iter()
            .filter(move |id| failed_last_round.contains(*id) == failed)
            .map(String::as_str)
    })
}

fn start_batch<'a>(
    ids: &'a [&str],
    start_app: &(impl Fn(&str) -> bool + Sync),
) -> Vec<(&'a str, bool)> {
    std::thread::scope(|scope| {
        let running: Vec<_> = ids
            .iter()
            .map(|&id| (id, scope.spawn(move || start_app(id))))
            .collect();
        running
            .into_iter()
            .map(|(id, task)| (id, task.join().expect("app start")))
            .collect()
    })
}

/// Restarts the apps recorded by an update. Each batch holds the existing
/// workload guard so backups and manual app changes can't race a start.
pub fn start_apps(
    failed_last_round: &mut BTreeSet<String>,
    start_app: impl Fn(&str) -> bool + Sync,
) -> bool {
    let list = state("apps.json");
    let mut tried = BTreeSet::new();
    let mut failed = BTreeSet::new();
    loop {
        let _turn = crate::apps::backup::CHANGE.blocking_lock();
        // Without a journal, an update was cut off before it changed the system.
        if read_json::<Journal>(&state("journal.json")).is_some_and(|j| {
            j.phase != Phase::Done
                && (j.phase != Phase::Restarting || Path::new(TRIAL_FLAG).exists())
        }) {
            return true;
        }
        let mut apps: Vec<String> = read_json(&list).unwrap_or_default();
        let batch: Vec<_> = start_order(&apps, failed_last_round)
            .filter(|id| tried.insert((*id).to_owned()))
            .take(STARTS_AT_ONCE)
            .collect();
        if batch.is_empty() {
            *failed_last_round = failed;
            return apps.is_empty();
        }

        let mut complete = Vec::new();
        for (id, up) in start_batch(&batch, &start_app) {
            if up {
                complete.push(id.to_owned());
            } else {
                failed.insert(id.to_owned());
                tracing::warn!(id, "app did not start after the update");
            }
        }
        if !complete.is_empty() {
            apps.retain(|id| !complete.contains(id));
            let _ = if apps.is_empty() {
                std::fs::remove_file(&list).map_err(|e| refuse("state-write-failed", e.to_string()))
            } else {
                write_json(&list, &apps)
            };
        }
    }
}

#[test]
fn an_independent_app_can_start_while_another_is_waiting() {
    let (ready, waiting) = std::sync::mpsc::channel();
    let waiting = std::sync::Mutex::new(waiting);
    let queued = ["slow", "ready", "another"].map(str::to_owned);
    let failed = ["slow".to_owned()].into_iter().collect();
    assert_eq!(
        start_order(&queued, &failed).collect::<Vec<_>>(),
        ["ready", "another", "slow"]
    );

    let results = start_batch(&["slow", "ready"], &|id| {
        if id == "slow" {
            waiting
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            false
        } else {
            ready.send(()).unwrap();
            true
        }
    });
    assert!(matches!(
        results.as_slice(),
        [("slow", false), ("ready", true)]
    ));
}

/// The apps to start after a restart: those that run now, and those that
/// still wait since the last one.
fn to_start(running: &[String]) -> Vec<String> {
    let mut apps: Vec<String> = read_json(&state("apps.json")).unwrap_or_default();
    apps.retain(|id| !running.contains(id));
    apps.extend(running.iter().cloned());
    apps
}

// Exercise the same registered query before applying and during the trial.
// A normal asynchronous "checking" reply proves nothing about the updater.
async fn updater_answers(limit: std::time::Duration) -> Option<bool> {
    let query = async {
        let bus = zbus::Connection::system().await.ok()?;
        let proxy = crate::ServerSystemProxy::new(&bus).await.ok()?;
        match proxy.query("update-check", r#"{"offline":true}"#).await {
            Ok(reply) => serde_json::from_str::<Value>(&reply).ok()?["ready"].as_bool(),
            Err(zbus::Error::MethodError(name, ..))
                if name.as_str() == "dev.enzim.ServerSystem1.Error.Refused" =>
            {
                Some(false)
            }
            Err(_) => None,
        }
    };
    tokio::time::timeout(limit, query).await.ok().flatten()
}

fn check_local() -> Result<(), Refusal> {
    let (url, keyring, _) = source();
    let broken = || {
        refuse(
            "update-unavailable",
            "Cannot read the local update settings",
        )
    };
    if state("source.json").try_exists().map_err(|_| broken())? && keyring != state("source.gpg") {
        return Err(broken());
    }
    let home = tempfile::tempdir().map_err(|_| broken())?;
    let keys = run(
        "gpg",
        &[
            "--no-options",
            "--batch",
            "--homedir",
            &home.path().to_string_lossy(),
            "--with-colons",
            "--show-keys",
            &keyring.to_string_lossy(),
        ],
    )?;
    run("gpgv", &["--version"])?;
    let packages = run(
        "gpg",
        &[
            "--no-options",
            "--batch",
            "--homedir",
            "/etc/pacman.d/gnupg",
            "--no-auto-check-trustdb",
            "--with-colons",
            "--list-keys",
        ],
    )?;
    if !url_ok(&url)
        || [keys, packages]
            .iter()
            .any(|keys| !keys.lines().any(|line| line.starts_with("pub:")))
        || run("pacman", &["-Q"])?.is_empty()
    {
        return Err(broken());
    }
    Ok(())
}

fn needs_updater(boot: &Path, journal: &Journal) -> bool {
    journal.updater_worked && !confirmed_boot(boot)
}

fn dashboard_ready() -> bool {
    Command::new("curl")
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
        .is_ok_and(|s| s.success())
}

// A missed health check alone can mean a slow start. A later answer
// takes precedence over the restarts counted since boot.
fn dashboard_failed() -> bool {
    run(
        "systemctl",
        &[
            "show",
            "--property=ActiveState,NRestarts",
            "enzimos-server-api.service",
        ],
    )
    .is_ok_and(|status| {
        status.lines().any(|line| {
            line == "ActiveState=failed"
                || line
                    .strip_prefix("NRestarts=")
                    .and_then(|n| n.parse::<u32>().ok())
                    .is_some_and(|n| n >= 3)
        })
    })
}

// The boot check runs outside the service that handles an owner's rollback.
fn boot_lock() -> Result<std::fs::File, Refusal> {
    let dir = std::fs::File::open(STATE).map_err(boot_error)?;
    dir.lock().map_err(boot_error)?;
    Ok(dir)
}

fn read_journal() -> Result<Option<Journal>, Refusal> {
    match std::fs::read(state("journal.json")) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(journal) => Ok(Some(journal)),
            Err(e)
                if confirmed_boot(Path::new(ESP_LINUX))
                    && !Path::new(TRIAL_FLAG).try_exists().map_err(boot_error)? =>
            {
                tracing::warn!(%e, "ignoring invalid update journal on a confirmed system");
                Ok(None)
            }
            Err(e) => Err(refuse("state-read-failed", e.to_string())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(boot_error(e)),
    }
}

fn trial() -> Result<Option<Journal>, Refusal> {
    let Some(j) = read_journal()? else {
        return Ok(None);
    };
    if j.phase != Phase::Restarting || Path::new(TRIAL_FLAG).try_exists().map_err(boot_error)? {
        return Ok(None);
    }
    // Restarting is written after installed.json, with the same release.
    if installed().is_none()
        && let Some(target) = &j.to
        && (started_trial().is_some() || confirmed_boot(Path::new(ESP_LINUX)))
        && mounted_root()? == ROOT
    {
        write_json(&state("installed.json"), target)?;
    }
    if j.to.is_none() || j.to != installed() {
        return Err(refuse(
            "state-read-failed",
            "cannot verify the installed release",
        ));
    }
    Ok(Some(j))
}

fn reported(j: &Journal) -> bool {
    read_json::<OutcomeRecord>(&state("outcome.json"))
        .is_some_and(|o| o.outcome == Outcome::Updated && o.attempted == j.to && o.running == j.to)
}

fn check_trial(j: &Journal, ready: Option<bool>) -> Result<bool, Refusal> {
    use rustix::time::{ClockId, clock_gettime};
    let _lock = boot_lock()?;
    if trial()?.as_ref() != Some(j) {
        return Ok(false);
    }
    let failure = Path::new(BROKEN_TRIAL);
    if ready == Some(false) {
        if !failure.try_exists().map_err(boot_error)? {
            std::fs::write(failure, b"").map_err(boot_error)?;
        }
        // A late refusal can follow a slow start that already got its tries back.
        if let Some(started) = started_trial()
            && images()?.iter().any(|name| name == TRIAL)
        {
            move_image(TRIAL, &started)?;
        }
        return Ok(false);
    }
    if failure.try_exists().map_err(boot_error)? {
        std::fs::remove_file(failure).map_err(boot_error)?;
    }
    let stable = clock_gettime(ClockId::Boottime).tv_sec >= 300;
    if stable {
        reconcile_trial(true)?;
    }
    if ready.is_none() {
        return Ok(false);
    }
    if !reported(j) {
        write_json(
            &state("outcome.json"),
            &OutcomeRecord {
                outcome: Outcome::Updated,
                at: now(),
                attempted: j.to.clone(),
                running: j.to.clone(),
            },
        )?;
    }
    if !stable {
        return Ok(false);
    }
    if started_trial().is_some()
        && images()?
            .iter()
            .filter(|n| is_main_image(n))
            .map(String::as_str)
            .eq([TRIAL])
    {
        move_image(TRIAL, MAIN)?;
    } else if !confirmed_boot(Path::new(ESP_LINUX)) {
        run("/usr/lib/systemd/systemd-bless-boot", &["good"])?;
    }
    if !confirmed_boot(Path::new(ESP_LINUX)) {
        return Err(refuse(
            "boot-update-failed",
            "the new image is still pending",
        ));
    }
    finish_restart();
    Ok(trial()?.is_none())
}

pub async fn wait_until_healthy() {
    use std::time::Duration;
    loop {
        if let Ok(pending) = trial() {
            let dashboard = dashboard_ready();
            if let Some(j) = pending {
                let ready = if !dashboard && dashboard_failed() {
                    Some(false)
                } else if needs_updater(Path::new(ESP_LINUX), &j) {
                    updater_answers(Duration::from_secs(30)).await
                } else {
                    Some(true)
                };
                let ready = ready.filter(|ok| !ok || dashboard);
                if check_trial(&j, ready).unwrap_or(false) {
                    return;
                }
            } else if dashboard {
                return;
            }
        }
        let uptime = rustix::time::clock_gettime(rustix::time::ClockId::Boottime).tv_sec;
        tokio::time::sleep(Duration::from_secs(if uptime < 60 { 2 } else { 15 })).await;
    }
}

/// `update-status`: what runs, the last check, the restore point and how the last update ended.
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
            "setupUpdate": setup_status(),
            "restartRequired": RESTART_REQUIRED.load(std::sync::atomic::Ordering::Acquire),
            "checking": CHECKING.load(std::sync::atomic::Ordering::SeqCst),
            "installed": installed(),
            "lastCheck": read_json::<LastCheck>(&state("last-check.json")).map(|c| json!({
                "at": c.at,"sizeBytes":c.size_bytes,
                "release": c.channel.as_ref().map(|ch| json!({
                    "channel": ch.channel, "sequence": ch.sequence, "released": ch.released,
                })),
                "summary": c.channel.as_ref().map(|ch| ch.summary.clone()).unwrap_or_default(),
                "changes": c.changes,
                "error": c.error,
            })),
            "restorePoint": if supported { restore_point() } else { None },
            "outcome": read_json::<OutcomeRecord>(&state("outcome.json")),
            "waitsUntil": waits_until(),
            "source": { "url": url, "custom": custom.is_some(), "fingerprint": custom.map(|s| s.fingerprint) },
            "runningFrom": current_subvolume(),
            "kernel": std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|k| k.trim().to_owned()).unwrap_or_default(),
        }))
    }
}

/// Whether a check runs now. A check downloads package databases, which can take longer than a
/// call may wait, so it runs in the background and `update-status` reports it.
static CHECKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `update-check`: asks the channel now, in the background.
pub struct UpdateCheck;

impl Query for UpdateCheck {
    fn name(&self) -> &'static str {
        "update-check"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        if fstype() != "btrfs" {
            return Err(refuse(
                "update-unsupported",
                "this server was installed before updates were possible; reinstall it to get updates (pools on other disks can be imported again)",
            ));
        }
        if params["offline"] == true {
            check_local()?;
            return Ok(json!({"ready":true}));
        }
        use std::sync::atomic::Ordering;
        if CHECKING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            struct Checking;
            impl Drop for Checking {
                fn drop(&mut self) {
                    CHECKING.store(false, Ordering::SeqCst);
                }
            }
            let checking = Checking;
            let setup = params["setup"] == true && installed().is_some();
            *SETUP_DOWNLOAD.lock().unwrap() = setup.then_some(SetupDownload::Checking);
            std::thread::Builder::new()
                .spawn(move || {
                    let _checking = checking;
                    let check = check_now(setup);
                    if setup {
                        let result = download_for_setup(&check);
                        *SETUP_DOWNLOAD.lock().unwrap() = result;
                    }
                })
                .map_err(|e| refuse("check-failed", e.to_string()))?;
        }
        Ok(json!({ "checking": true }))
    }
}

pub trait AppControl: Send + Sync {
    fn running(&self) -> Vec<String>;
    fn stop(&self, id: &str) -> bool;
}

/// `system-update`: `{sequence}`. Installs the release the last check found, then restarts.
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
        check_update_boot()?;
        if params["setup"] == true && setup_status() != Some("ready") {
            return Err(refuse("check-first", "the setup update is not ready"));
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
            "sizeBytes": check.size_bytes,
            "apps": self.0.running(),
            "restart": true,
            "replacesRestorePoint": restore_point().is_some(),
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            let _preparation = if plan["scheduled"] == true {
                let _admission = scheduled_admission()?;
                SCHEDULED_PHASE.store(PREPARING, std::sync::atomic::Ordering::Release);
                Some(ScheduledPreparation)
            } else {
                None
            };
            let updater_worked =
                updater_answers(std::time::Duration::from_secs(15)).await == Some(true);
            tokio::task::spawn_blocking(move || apply(&plan, &*apps, &*progress, updater_worked))
                .await
                .map_err(|e| refuse("internal", e.to_string()))?
        })
    }
}

/// Their disks are on the system disk, where older installations keep them in
/// `@`, so they would be cut off in the restore point. The service stops them
/// all when it ends, and starts none by itself.
fn stop_sandboxes() {
    const SERVICE: &str = "enzimos-sandboxes.service";
    if let Err(e) = run("systemctl", &["stop", SERVICE]) {
        tracing::warn!(%e, "sandboxes did not stop");
    }
}

fn check_update_boot() -> Result<(), Refusal> {
    crate::vms::bootctl::refuse_while_pending()?;
    if state("recovering").try_exists().unwrap_or(true) {
        return Err(refuse("restore-failed", "rollback has not finished"));
    }
    let menu = images()?;
    let pending = read_journal()?.is_some_and(|j| j.phase != Phase::Done);
    let restarting = Path::new(TRIAL_FLAG).try_exists().map_err(boot_error)?;
    if !restarting && pending && started_trial().is_some() {
        return Err(refuse(
            "boot-change-pending",
            "The server is still checking the new version. Try again in a few minutes or roll back in Settings.",
        ));
    }
    if restarting
        || pending
        || (menu.iter().any(|n| n == RESTORE_IMAGE)
            && menu.iter().any(|n| is_main_image(n) && n != MAIN))
    {
        return Err(refuse(
            "boot-change-pending",
            "Wait for the update to finish starting. If it does not finish, restart the server first.",
        ));
    }
    Ok(())
}

/// The normal start is set aside and only the restore point starts.
/// Another update would remove that first.
fn set_aside(images: &[String]) -> bool {
    images.iter().any(|n| n == SUSPENDED_IMAGE)
        && images.iter().any(|n| n == RESTORE_IMAGE)
        && !images
            .iter()
            .any(|n| is_main_image(n) && n != SUSPENDED_IMAGE)
}

fn clear_stages(parent: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(parent) {
        Ok(meta) if meta.is_symlink() => {
            return Err(std::io::Error::other("linked staging folder"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let entries = std::fs::read_dir(parent)?;

    for entry in entries {
        let entry = entry?;
        if entry.file_name().as_encoded_bytes().starts_with(b"staged-")
            && entry.file_type()?.is_dir()
        {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

#[test]
fn retry_removes_only_unfinished_stages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("staged-old")).unwrap();
    std::fs::write(root.join("staged-old/archive"), b"").unwrap();
    let download = root.join("staged-download-abc");
    std::fs::create_dir(&download).unwrap();
    std::fs::write(download.join("old.pkg.tar.zst.part"), b"x").unwrap();
    std::fs::write(root.join("channel.json"), b"").unwrap();
    let link = root.join("redirect");
    std::os::unix::fs::symlink(root, &link).unwrap();
    assert!(clear_stages(&link).is_err());
    assert!(root.join("staged-old").exists());
    clear_stages(root).unwrap();
    assert!(!root.join("staged-old").exists());
    assert!(!download.exists());
    assert!(root.join("channel.json").exists());
}

// A compressed or shared copy can fit even when its nominal size cannot.
// Use the estimate for explaining an actual failure, never to veto an update.
fn space_error(size: u64, available: Option<u64>, failure: Refusal) -> Refusal {
    let Some(free) = available else {
        return failure;
    };
    if size <= free {
        return failure;
    }
    let missing = (size - free).div_ceil(100_000_000) as f64 / 10.0;
    refuse(
        "update-space",
        format!(
            "Free at least {missing:.1} GB on the system disk and try again. You can remove unused models in AI settings. {}",
            failure.1
        ),
    )
}

#[test]
fn update_shortfall_rounds_up_only_after_a_failed_transfer() {
    let failure = || refuse("download", "stopped");
    let short = space_error(718_365_095, Some(500_000_000), failure());
    assert_eq!(short.0, "update-space");
    assert!(short.1.contains("0.3 GB"));
    assert_eq!(space_error(500, Some(500), failure()).0, "download");
}

fn apply(
    plan: &Value,
    apps: &dyn AppControl,
    progress: &(dyn Fn(&str) + Send + Sync),
    updater_worked: bool,
) -> Result<Value, Refusal> {
    check_update_boot()?;
    progress("update-verify");
    let _reserve = crate::system_space::release();
    let wanted = plan["sequence"].as_u64().unwrap_or_default();
    if installed().is_some_and(|i| i.sequence >= wanted) {
        return Err(refuse(
            "up-to-date",
            "this server already runs this release",
        ));
    }
    let dir = state("apply");
    let stages = Path::new(STAGES);
    for parent in [dir.as_path(), stages] {
        if let Err(e) = clear_stages(parent) {
            tracing::warn!(%e, "could not clear abandoned update stages");
        }
    }
    // KeepInstalled retains the running version. Rollback uses @restore
    // and its own boot image, independently of the download cache.
    if let Err(e) = run("pacman", &["-Sc", "--noconfirm"]) {
        tracing::warn!(%e, "could not clean the package cache");
    }
    // A failed download can leave .part files that pacman -Sc skips. Use
    // the same private, boot-cleaned directory scheme as the verified copies.
    std::fs::create_dir_all(stages).map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let downloads = tempfile::Builder::new()
        .prefix("staged-download-")
        .tempdir_in(stages)
        .map_err(|e| refuse("state-write-failed", e.to_string()))?;
    let size = plan["sizeBytes"].as_u64().unwrap_or_default();
    let free = || {
        rustix::fs::statvfs(stages)
            .ok()
            .map(|s| s.f_bavail.saturating_mul(s.f_frsize))
    };
    let channel = fetch_channel(&dir)?;
    if channel.sequence != wanted {
        return Err(refuse(
            "plan-stale",
            "the channel changed; check for updates again",
        ));
    }
    let cached = SETUP_DOWNLOAD.lock().ok().and_then(|mut slot| slot.take());
    if let Some(SetupDownload::Ready(sequence, cache)) = cached
        && sequence == wanted
        && let Ok(files) = std::fs::read_dir(cache.path())
    {
        for file in files.flatten() {
            let _ = std::fs::rename(file.path(), downloads.path().join(file.file_name()));
        }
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
    let before_download = free();
    if let Err(e) = pacman_download(&[
        "-Syuw",
        "--noconfirm",
        "--cachedir",
        &downloads.path().to_string_lossy(),
    ]) {
        restore_includes();
        if e.0 == "download-unavailable" {
            return Err(space_error(size, before_download, e));
        }
        let local = run("pacman", &["-Q"]).ok();
        let sync_dir = Path::new(PACMAN_SYNC_DIR);
        let repo_linux = read_sync_desc(sync_dir, "core", "linux");
        let repo_zfs = read_sync_desc(sync_dir, "enzimos-server", "enzimos-driver-zfs");
        if let Some(ref local) = local {
            classify_repo_kernel_zfs(installed_version(local, "linux"), &repo_linux, &repo_zfs)?;
        }
        return Err(space_error(
            size,
            before_download,
            refuse("update-download-failed", e.1),
        ));
    }
    let sync_dir = Path::new(PACMAN_SYNC_DIR);
    let prepared = (|| -> Result<(StagedTransaction, String, Vec<String>), Refusal> {
        let (planned_with_files, local) = resolve_apply_queries(
            run(
                "pacman",
                &["-Sup", "--noconfirm", "--print-format", "%n %v %l"],
            ),
            run("pacman", &["-Q"]),
        )?;
        let entries = parse_planned_with_files(&planned_with_files)?;
        let planned_nv = entries
            .iter()
            .map(|(n, v, _)| format!("{n} {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = changes(&planned_nv, &local);
        let repo_zfs = read_sync_desc(sync_dir, "enzimos-server", "enzimos-driver-zfs");
        check_kernel_zfs_plan(&diff, &local, &repo_zfs)?;

        // Stage into a fresh private 0700 directory FIRST and compute digests over
        // the staged copies. All kernel/ZFS inspections below read the staged files,
        // so inspection, digest pinning, and installation use the exact same bytes.
        let before_stage = free();
        let staged_tx =
            stage_planned_packages(&planned_with_files, sync_dir, downloads.path(), stages)
                .map_err(|err| space_error(size, before_stage, err))?;
        drop(downloads);

        let kernel_change = diff.iter().find(|c| c.name == "linux");
        let zfs_change = diff.iter().find(|c| c.name == "enzimos-driver-zfs");
        if kernel_change.is_some() || zfs_change.is_some() {
            let _zfs_pkg = zfs_change.ok_or_else(|| {
                refuse(
                    "kernel-zfs-held",
                    "Kernel update held: matching ZFS module is not in transaction",
                )
            })?;
            let zfs_file = staged_tx.staged_path("enzimos-driver-zfs").ok_or_else(|| {
                refuse(
                    "kernel-zfs-held",
                    "Kernel/ZFS update held: driver archive missing from staged transaction",
                )
            })?;
            let (target_kernel_ver, target_kernel_release) = if let Some(k) = kernel_change {
                let kfile = staged_tx.staged_path("linux").ok_or_else(|| {
                    refuse(
                        "kernel-zfs-held",
                        "Kernel update held: linux archive missing from staged transaction",
                    )
                })?;
                let klist = run("tar", &["-tf", &kfile.to_string_lossy()]).map_err(|_| {
                    refuse(
                        "kernel-zfs-held",
                        "Kernel update held: cannot inspect staged linux package",
                    )
                })?;
                let rel = kernel_release_from_tar_listing(&klist).ok_or_else(|| {
                    refuse(
                        "kernel-zfs-held",
                        "Kernel update held: staged linux package has no kernel release",
                    )
                })?;
                (k.to.clone(), rel)
            } else {
                let cur_ver = installed_version(&local, "linux")
                    .ok_or_else(|| {
                        refuse(
                            "kernel-zfs-held",
                            "ZFS driver update held: installed linux version unknown",
                        )
                    })?
                    .to_owned();
                let cur_kernel = tree_kernel()?;
                let cur_rel = kernel_release_from_tar_listing(&cur_kernel).ok_or_else(|| {
                    refuse(
                        "kernel-zfs-held",
                        "ZFS driver update held: installed kernel release unknown",
                    )
                })?;
                (cur_ver, cur_rel)
            };
            verify_zfs_package(
                zfs_file,
                &target_kernel_ver,
                &target_kernel_release,
                Path::new(MODULE_SIGNER_CERT),
            )?;
        }
        let allowed = guard_removals(&staged_tx)?;
        Ok((staged_tx, local, allowed))
    })();
    let (staged_tx, pre_local, allowed) = match prepared {
        Ok(p) => p,
        Err(e) => {
            restore_includes();
            return Err(e);
        }
    };
    let gate = if plan["scheduled"] == true {
        match scheduled_admission() {
            Ok(guard) => Some(guard),
            Err(error) => {
                restore_includes();
                return Err(error);
            }
        }
    } else {
        None
    };
    progress("apps-stop");
    let running = apps.running();
    write_json(&state("apps.json"), &to_start(&running))?;
    for id in &running {
        if !apps.stop(id) {
            tracing::warn!(id, "app did not stop cleanly");
        }
    }
    stop_sandboxes();
    let _ = std::fs::remove_file(state("journal.json"));
    let _ = std::fs::remove_file(state("outcome.json"));
    clear_boot_partition(Path::new("/boot"));
    // The restore point: `@` as it is now, and an image that boots it.
    progress("restore-point");
    {
        let top = Top::mount()?;
        // The old image names the old subvolume by ID. Withdraw it first.
        match std::fs::remove_file(Path::new(ESP_LINUX).join(RESTORE_IMAGE)) {
            Ok(()) => run("sync", &[]).map(|_| ())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(refuse("boot-update-failed", e.to_string())),
        }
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
        // The restore image must still find this tree after it becomes @.
        let id = run(
            "btrfs",
            &[
                "inspect-internal",
                "rootid",
                &top.path(RESTORE).to_string_lossy(),
            ],
        )?;
        let id = id
            .trim()
            .parse()
            .map_err(|_| refuse("restore-failed", "invalid restore subvolume ID"))?;
        build_image(Some(id))?;
        validate_restore(&top)?;
    }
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
            updater_worked,
            at: now(),
            from: from.clone(),
            to: Some(to.clone()),
        },
    )?;
    // From here on the restore point starts, until the new system is in the
    // boot menu. So every end, good or bad, restarts the server.
    let mut failure = Phase::Applying;
    let installed = (|| {
        std::fs::create_dir_all("/run/enzimos-server").ok();
        std::fs::write(TRIAL_FLAG, b"").map_err(|e| refuse("state-write-failed", e.to_string()))?;
        suspend_main()?;
        run("sync", &[])?;
        progress("update-install");
        verify_staged_packages(&staged_tx.pinned, &staged_tx.staged)?;
        // Commit ONLY the verified, digest-pinned staged archive files via `pacman -U`
        // with a private repo-free configuration and dependency checks enabled. Any
        // missing dependency fails closed and can never be pulled from a sync repo.
        if !staged_tx.staged.is_empty() {
            let u_args = pacman_u_args(&staged_tx.closed_conf, &staged_tx.staged);
            let refs: Vec<&str> = u_args.iter().map(String::as_str).collect();
            run("pacman", &refs)?;
        }
        // Verify the installed package set matches the pinned transaction before
        // building the new boot image or recording installed.json.
        let post_local = run("pacman", &["-Q"])?;
        let removed = std::fs::read_to_string(staged_tx.stage_dir.path().join("removed"))
            .map_err(|e| refuse("update-verify-failed", e.to_string()))?;
        verify_installed_matches_pinned(
            &staged_tx.pinned,
            &pre_local,
            &post_local,
            &allowed,
            &removed,
        )
        .inspect_err(|_| failure = Phase::Refused)?;
        progress("boot-update");
        build_image(None)?;
        write_json(&state("installed.json"), &to)?;
        // The next release waits again.
        let _ = std::fs::remove_file(state("storage-wait.json"));
        write_json(
            &state("journal.json"),
            &Journal {
                phase: Phase::Restarting,
                updater_worked,
                at: now(),
                from: from.clone(),
                to: Some(to.clone()),
            },
        )?;
        run("sync", &[])?;
        // Until here a power cut starts the restore point; from here the new
        // system, with three tries.
        run(SECURE_BOOT, &["trial"]).map_err(|e| refuse("boot-update-failed", e.1))
    })();
    if installed.is_err() {
        // The new image may be in the menu already.
        let _ = suspend_main();
        let _ = write_json(
            &state("journal.json"),
            &Journal {
                phase: failure,
                updater_worked,
                at: now(),
                from,
                to: Some(to.clone()),
            },
        );
    }
    if let Err(e) = staged_tx.cleanup() {
        tracing::warn!(%e, "could not clear the update's packages");
    }
    progress("restart");
    restart_update(gate);
    installed.map_err(|e| {
        refuse(
            "update-install-failed",
            format!(
                "{}; restart the server to finish recovery if it does not restart automatically",
                e.1
            ),
        )
    })?;
    Ok(json!({ "sequence": to.sequence, "released": to.released, "restart": true }))
}

/// A disk can take days to be filled or repaired, and a restart in that time
/// can keep a folder closed until the copy ends. Automatic updates wait for it,
/// but no longer than this, so that nothing can keep them away for good.
const STORAGE_PATIENCE: i64 = 3 * 24 * 60 * 60;
/// Every night asks again. After a longer gap the waiting begins anew.
const STORAGE_GAP: i64 = 36 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct StorageWait {
    since: i64,
    last: i64,
}

impl StorageWait {
    fn read() -> Option<Self> {
        read_json(&state("storage-wait.json"))
    }

    fn current(&self, now: i64) -> bool {
        self.since <= self.last && (0..=STORAGE_GAP).contains(&(now - self.last))
    }

    fn again(before: Option<Self>, now: i64) -> Self {
        let since = before.filter(|w| w.current(now)).map_or(now, |w| w.since);
        Self { since, last: now }
    }

    fn over(&self) -> bool {
        self.last - self.since >= STORAGE_PATIENCE
    }
}

/// The last answer of [`storage_allows_update`] while a pool was busy.
static WAITED_ENOUGH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a scheduled update may start as far as the pools are concerned.
/// `copying` is true if an operation is filling or checking a disk.
pub(crate) fn storage_allows_update(copying: bool) -> bool {
    use std::sync::atomic::Ordering::Release;
    let path = state("storage-wait.json");
    WAITED_ENOUGH.store(false, Release);
    if !copying && !crate::storage::smart_pools::maintenance_running() {
        let _ = std::fs::remove_file(path);
        return true;
    }
    let wait = StorageWait::again(StorageWait::read(), now());
    let recorded = write_json(&path, &wait);
    if let Err(e) = &recorded {
        // It would begin anew every night.
        tracing::warn!(%e, "the update doesn't wait for a pool, as that could not be recorded");
    }
    let enough = recorded.is_err() || wait.over();
    WAITED_ENOUGH.store(enough, Release);
    enough
}

/// Until when at the latest a scheduled update waits for the pools.
fn waits_until() -> Option<i64> {
    let wait = StorageWait::read().filter(|w| w.current(now()) && !w.over())?;
    crate::storage::smart_pools::maintenance_running().then_some(wait.since + STORAGE_PATIENCE)
}

#[test]
fn an_update_waits_for_a_copy_but_never_for_good() {
    let night = 24 * 60 * 60;
    let mut wait = StorageWait::again(None, 1_000);
    for _ in 0..3 {
        assert!(!wait.over());
        wait = StorageWait::again(Some(wait), wait.last + night);
    }
    assert!(wait.over());
    // Another copy much later, or a clock that was set back.
    for now in [wait.last + STORAGE_GAP + 1, wait.last - 1] {
        assert_eq!(StorageWait::again(Some(wait), now).since, now);
    }
}

pub(crate) struct ScheduledAdmission {
    _change: tokio::sync::MutexGuard<'static, ()>,
    _jobs: tokio::sync::RwLockWriteGuard<'static, ()>,
}

pub(crate) fn scheduled_admission() -> Result<ScheduledAdmission, Refusal> {
    crate::storage::smart_pools::scrub_pace::waiting(None);
    let busy = |_| refuse("server-busy", "wait for running operations");
    let change = crate::apps::backup::CHANGE.try_lock().map_err(busy)?;
    let jobs = crate::cloud::UPDATE_GATE.try_write().map_err(busy)?;
    if crate::storage::smart_pools::maintenance_running()
        && !WAITED_ENOUGH.load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(refuse("server-busy", "wait for running operations"));
    }
    Ok(ScheduledAdmission {
        _change: change,
        _jobs: jobs,
    })
}

const IDLE: u8 = 0;
const PREPARING: u8 = 1;
const RESTART_QUEUED: u8 = 2;
static SCHEDULED_PHASE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(IDLE);

struct ScheduledPreparation;

impl Drop for ScheduledPreparation {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        let _ =
            SCHEDULED_PHASE.compare_exchange(PREPARING, IDLE, Ordering::AcqRel, Ordering::Acquire);
    }
}

pub(crate) fn scheduled_update_preparing() -> bool {
    SCHEDULED_PHASE.load(std::sync::atomic::Ordering::Acquire) != IDLE
}

/// A queued restart holds admission itself, so shutdown has no backup to drain.
pub fn scheduled_restart_queued() -> bool {
    SCHEDULED_PHASE.load(std::sync::atomic::Ordering::Acquire) == RESTART_QUEUED
}

static RESTART_REQUIRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn restart_needed(journal: &Journal) -> Result<bool, Refusal> {
    Ok(journal.phase != Phase::Done
        && (Path::new(TRIAL_FLAG).try_exists().map_err(boot_error)?
            || (journal.phase == Phase::RollBack && set_aside(&images()?)))
        && mounted_root()? == ROOT)
}

fn restart_update(gate: Option<ScheduledAdmission>) {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    let mut identity = read_journal().ok().flatten();
    if gate.is_some() {
        SCHEDULED_PHASE.store(RESTART_QUEUED, Ordering::Release);
    }
    tokio::spawn(async move {
        // Leave time for the operation to record its outcome.
        tokio::time::sleep(Duration::from_secs(8)).await;
        loop {
            match read_journal() {
                Ok(None) => break,
                Ok(Some(journal)) => {
                    if identity.get_or_insert_with(|| journal.clone()) != &journal {
                        break;
                    }
                    match restart_needed(&journal) {
                        Ok(false) => break,
                        Ok(true) if run("systemctl", &["--no-block", "reboot"]).is_ok() => {
                            crate::power::POWER_TIMER.submitted(true);
                            std::mem::forget(gate);
                            return;
                        }
                        _ => {}
                    }
                }
                Err(_) => {}
            }
            RESTART_REQUIRED.store(true, Ordering::Release);
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        RESTART_REQUIRED.store(false, Ordering::Release);
        if gate.is_some() {
            SCHEDULED_PHASE.store(IDLE, Ordering::Release);
        }
    });
}

/// `system-rollback`: returns to the restore point.
pub struct SystemRollback(pub std::sync::Arc<dyn AppControl>);

impl Provider for SystemRollback {
    fn name(&self) -> &'static str {
        "system-rollback"
    }

    fn plan(&self, _params: &Value) -> Result<Value, Refusal> {
        crate::vms::bootctl::refuse_while_pending()?;
        let point = restore_point()
            .ok_or_else(|| refuse("no-restore-point", "there is no restore point"))?;
        Ok(json!({
            "hasVpnDevices": crate::vpn::Store::system().read().is_ok_and(|vpn| !vpn.peers.is_empty()),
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
                let _lock = boot_lock()?;
                // A VM boot change may have been staged since planning.
                crate::vms::bootctl::refuse_while_pending()?;
                restore_point()
                    .ok_or_else(|| refuse("no-restore-point", "there is no restore point"))?;
                progress("apps-stop");
                let running = apps.running();
                {
                    // The restore point starts these apps once it is the system.
                    let top = Top::mount()?;
                    validate_restore(&top)?;
                    let list = top
                        .path(RESTORE)
                        .join(STATE.trim_start_matches('/'))
                        .join("apps.json");
                    write_json(&list, &to_start(&running))?;
                }
                for id in &running {
                    apps.stop(id);
                }
                stop_sandboxes();
                write_json(
                    &state("journal.json"),
                    &Journal {
                        phase: Phase::RollBack,
                        updater_worked: false,
                        at: now(),
                        from: None,
                        // The release that is left.
                        to: installed(),
                    },
                )?;
                let suspended = suspend_main().and_then(|()| run("sync", &[]));
                progress("restart");
                restart_update(None);
                suspended?;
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

/// A skipped release must never strand a new area on the previous reader.
/// Keep using ordinary Safe until the running system and its rollback target
/// are both known. An installation without a restore image has no such target.
pub(crate) fn striped_safe_ready() -> bool {
    versions_ready(striped_safe_versions)
}

/// Whether this system and the one it would go back to can both finish a disk
/// replacement that was interrupted. Before 26 a copy that a power cut ended just
/// goes on, which can damage the new disk.
pub(crate) fn parity_swap_ready() -> bool {
    versions_ready(parity_swap_versions)
}

fn versions_ready(ready: fn(Option<Installed>, bool, Option<Installed>) -> bool) -> bool {
    if !automation_ready() || pinned_source().2.is_some() {
        return false;
    }
    let Ok(has_image) = Path::new(ESP_LINUX).join(RESTORE_IMAGE).try_exists() else {
        return false;
    };
    let Ok(has_record) = state("restore-point.json").try_exists() else {
        return false;
    };
    let before = restore_point().and_then(|point| point.before);
    ready(installed(), has_image || has_record, before)
}

fn parity_swap_versions(
    current: Option<Installed>,
    rollback: bool,
    before: Option<Installed>,
) -> bool {
    let reads = |v: Installed| v.channel == "alpha" && v.sequence >= 26;
    current.is_some_and(reads) && (!rollback || before.is_some_and(reads))
}

fn striped_safe_versions(
    current: Option<Installed>,
    rollback: bool,
    before: Option<Installed>,
) -> bool {
    current.is_some_and(|v| v.channel == "alpha" && v.sequence >= 18)
        && (!rollback || before.is_some_and(|v| v.channel == "alpha" && v.sequence >= 17))
}

#[test]
fn striped_safe_waits_for_a_compatible_restore_point() {
    let v = |sequence| {
        Some(Installed {
            channel: "alpha".into(),
            sequence,
            released: String::new(),
        })
    };
    assert!(striped_safe_versions(v(18), true, v(17)));
    assert!(striped_safe_versions(v(18), false, None));
    assert!(!striped_safe_versions(v(17), true, v(17)));
    assert!(!striped_safe_versions(v(18), true, v(16)));
    assert!(!striped_safe_versions(v(18), true, None));
    assert!(!striped_safe_versions(None, false, None));
}

#[test]
fn a_disk_swap_waits_until_the_restore_point_can_finish_it() {
    let v = |sequence| {
        Some(Installed {
            channel: "alpha".into(),
            sequence,
            released: String::new(),
        })
    };
    assert!(parity_swap_versions(v(27), true, v(26)));
    assert!(parity_swap_versions(v(26), false, None));
    assert!(!parity_swap_versions(v(26), true, v(25)));
    assert!(!parity_swap_versions(v(26), true, None));
    assert!(!parity_swap_versions(None, false, None));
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
    fn boot_trials_distinguish_exhaustion_recovery_and_blessing() {
        let d = tempfile::tempdir().unwrap();
        let boot = d.path();
        let stable = boot.join("enzimos-server.efi");
        let counted = boot.join("enzimos-server+2-1.efi");
        assert!(!confirmed_boot(boot));
        std::fs::write(&counted, b"trial").unwrap();
        assert!(!confirmed_boot(boot));
        std::fs::write(&stable, b"old").unwrap();
        assert!(!confirmed_boot(boot));
        let mut trial: Journal =
            serde_json::from_value(json!({"phase":"restarting","at":1})).unwrap();
        assert!(!needs_updater(boot, &trial));
        trial.updater_worked = true;
        trial.phase = Phase::Done;
        assert!(needs_updater(boot, &trial));
        std::fs::rename(counted, stable).unwrap();
        assert!(!needs_updater(boot, &trial));
        assert!(confirmed_boot(boot));
        images();
    }

    #[test]
    fn unfinished_images_leave_the_boot_partition() {
        let boot = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(boot.path().join("EFI/Linux")).unwrap();
        let keep = [
            "vmlinuz-linux",
            "other.new",
            "enzimos-server-notes.new",
            "EFI/Linux/enzimos-server-staged.efi",
            "EFI/vmlinuz-linux.new",
            "EFI/Linux/enzimos-server+0-3.efi",
            "EFI/Linux/enzimos-server-restore.efi",
        ];
        let clear = [
            "vmlinuz-linux.new",
            "EFI/enzimos-server-staged.efi",
            "EFI/enzimos-server-staged.efi.new",
            "EFI/Linux/enzimos-server.efi.new",
        ];
        for name in keep.iter().chain(&clear) {
            std::fs::write(boot.path().join(name), b"image").unwrap();
        }
        clear_boot_partition(boot.path());
        assert!(keep.iter().all(|n| boot.path().join(n).exists()));
        assert!(!clear.iter().any(|n| boot.path().join(n).exists()));
    }

    #[test]
    fn another_update_waits_until_the_restore_point_started() {
        let menu = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(set_aside(&menu(&[SUSPENDED_IMAGE, RESTORE_IMAGE])));
        assert!(!set_aside(&menu(&["enzimos-server.efi", RESTORE_IMAGE])));
        // Nothing else starts here, so nothing is lost by trying again.
        assert!(!set_aside(&menu(&[SUSPENDED_IMAGE])));
    }

    #[test]
    fn channels_and_mirrors_require_current_signed_metadata() {
        let old = json!({"url":"https://mirror.invalid/channel","key":"untrusted","fingerprint":"caller-controlled","default":false});
        assert!(UpdateSource.plan(&old).is_err());
        assert!(validate_mirror(&old).is_err());
        assert!(validate_mirror(&json!({"mirror":"","key":"x"})).is_err());
        assert_eq!(validate_mirror(&mirror(&json!({})).unwrap()).unwrap(), "");
        channel_checks();
        {
            let conf = pacman_conf(Some(Path::new("/tmp/db")), "/r", "/a");
            assert!(conf.contains("DBPath = /tmp/db\n"));
            let repo = conf.find("[enzimos-server]").unwrap();
            assert!(
                repo < conf.find("[core]").unwrap(),
                "our repository comes first"
            );
            assert!(
                conf[repo..]
                    .starts_with("[enzimos-server]\nSigLevel = Required DatabaseRequired\n")
            );
        }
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

    fn channel_checks() {
        let mut pinned = channel();
        assert_eq!(
            pinned.pacman_includes().1,
            "Server = https://archive.archlinux.org/repos/2030/03/15/$repo/os/$arch\n\
             Server = https://umea.archive.pkgbuild.com/repos/2030/03/15/$repo/os/$arch\n"
        );
        pinned.arch = "https://mirror.invalid/repos/2030/03/15".into();
        assert_eq!(pinned.pacman_includes().1.lines().count(), 1);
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
    fn kernel_update_is_held_without_matching_signed_zfs_module() {
        let local = "linux 7.3.8.arch1-1\nenzimos-driver-zfs 2.4.5-1\nbash 5.3-1\n";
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
        let ok_desc = parse_sync_desc(
            "%NAME%\nenzimos-driver-zfs\n\n%VERSION%\n2.4.5-2\n\n%DEPENDS%\nlinux=7.3.9.arch1-1\n",
        )
        .unwrap();
        let old_desc = parse_sync_desc(
            "%NAME%\nenzimos-driver-zfs\n\n%VERSION%\n2.4.5-1\n\n%DEPENDS%\nlinux=7.3.8.arch1-1\n",
        )
        .unwrap();
        assert!(
            check_kernel_zfs_plan(&matching, local, &DescLookup::Found(ok_desc.clone())).is_ok()
        );
        assert_eq!(
            check_kernel_zfs_plan(&matching, local, &DescLookup::Found(old_desc.clone()))
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        assert_eq!(
            check_kernel_zfs_plan(&matching[..1], local, &DescLookup::Found(ok_desc.clone()))
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        assert_eq!(
            check_kernel_zfs_plan(&matching, local, &DescLookup::Unreadable)
                .unwrap_err()
                .0,
            "update-verify-failed"
        );
        let driver_only = vec![Change {
            name: "enzimos-driver-zfs".into(),
            from: Some("2.4.5-1".into()),
            to: "2.4.5-2".into(),
        }];
        assert!(check_kernel_zfs_plan(&driver_only, local, &DescLookup::Found(old_desc)).is_ok());
        assert_eq!(
            check_kernel_zfs_plan(&driver_only, local, &DescLookup::Found(ok_desc.clone()))
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        let extra = vec![Change {
            name: "linux-lts".into(),
            from: None,
            to: "6.18.68-2".into(),
        }];
        assert_eq!(
            check_kernel_zfs_plan(&extra, local, &DescLookup::Missing)
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        // Structured sync-db classification holds when core advances linux without a ZFS rebuild,
        // and preserves the underlying error when sync metadata is unreadable/corrupt.
        let repo_linux = parse_sync_desc("%NAME%\nlinux\n\n%VERSION%\n7.3.10.arch1-1\n").unwrap();
        assert_eq!(
            classify_repo_kernel_zfs(
                Some("7.3.9.arch1-1"),
                &DescLookup::Found(repo_linux.clone()),
                &DescLookup::Found(ok_desc.clone())
            )
            .unwrap_err()
            .0,
            "kernel-zfs-held"
        );
        assert!(
            classify_repo_kernel_zfs(
                Some("7.3.9.arch1-1"),
                &DescLookup::Found(repo_linux),
                &DescLookup::Unreadable
            )
            .is_ok()
        );
        let matching_linux =
            parse_sync_desc("%NAME%\nlinux\n\n%VERSION%\n7.3.9.arch1-1\n").unwrap();
        assert!(
            classify_repo_kernel_zfs(
                Some("7.3.8.arch1-1"),
                &DescLookup::Found(matching_linux),
                &DescLookup::Found(ok_desc)
            )
            .is_ok()
        );
    }

    #[test]
    fn failed_apply_queries_and_staged_pinned_install_ignore_post_verify_sync_changes() {
        assert_eq!(
            resolve_apply_queries(Err(refuse("x", "sup failed")), Ok("linux 7.3.9-1\n".into()))
                .unwrap_err()
                .0,
            "update-verify-failed"
        );
        assert_eq!(
            resolve_apply_queries(
                Ok("linux 7.3.9-1 file:///a.pkg.tar.zst\n".into()),
                Err(refuse("x", "q failed"))
            )
            .unwrap_err()
            .0,
            "update-verify-failed"
        );
        let base = PinnedTransaction {
            sync_db_digests: std::collections::BTreeMap::from([("core.db".into(), "aaa".into())]),
            packages: vec![PinnedPackage {
                name: "linux".into(),
                version: "7.3.9.arch1-1".into(),
                filename: "linux-7.3.9.arch1-1-x86_64.pkg.tar.zst".into(),
                sha256: "111".into(),
            }],
        };
        assert!(verify_pinned_transaction(&base, &base).is_ok());
        let mut changed_ver = base.clone();
        changed_ver.packages[0].version = "7.3.10.arch1-1".into();
        assert_eq!(
            verify_pinned_transaction(&base, &changed_ver)
                .unwrap_err()
                .0,
            "update-transaction-changed"
        );

        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sync_dir = dir.path().join("sync");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&sync_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(sync_dir.join("core.db"), b"sync-v1").unwrap();
        std::fs::write(sync_dir.join("enzimos-server.db"), b"srv-v1").unwrap();
        std::fs::write(
            cache_dir.join("linux-7.3.9.arch1-1-x86_64.pkg.tar.zst"),
            b"verified-linux-7.3.9",
        )
        .unwrap();
        std::fs::write(
            cache_dir.join("enzimos-driver-zfs-2.4.5-1-x86_64.pkg.tar.zst"),
            b"verified-zfs-2.4.5",
        )
        .unwrap();
        std::fs::write(
            cache_dir.join("enzimos-driver-zfs-2.4.5-1-x86_64.pkg.tar.zst.sig"),
            b"sig-bytes",
        )
        .unwrap();
        let planned = "linux 7.3.9.arch1-1 file:///cache/linux-7.3.9.arch1-1-x86_64.pkg.tar.zst\n\
                       enzimos-driver-zfs 2.4.5-1 file:///cache/enzimos-driver-zfs-2.4.5-1-x86_64.pkg.tar.zst\n";
        let staged_tx = stage_planned_packages(planned, &sync_dir, &cache_dir, dir.path()).unwrap();
        let mode = std::fs::metadata(staged_tx.stage_dir.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        assert!(
            staged_tx
                .stage_dir
                .path()
                .join("enzimos-driver-zfs-2.4.5-1-x86_64.pkg.tar.zst.sig")
                .is_file()
        );
        let conf_text = std::fs::read_to_string(&staged_tx.closed_conf).unwrap();
        assert!(conf_text.contains("[options]"));
        assert!(!conf_text.contains("[core]"));
        assert!(!conf_text.contains("[extra]"));
        assert!(!conf_text.contains("[enzimos-server]"));

        std::fs::write(sync_dir.join("core.db"), b"sync-v2-different-kernel").unwrap();
        std::fs::write(
            sync_dir.join("enzimos-server.db"),
            b"srv-v2-unverified-driver",
        )
        .unwrap();
        std::fs::write(
            cache_dir.join("enzimos-driver-zfs-2.4.5-1-x86_64.pkg.tar.zst"),
            b"mutated-cache-bytes",
        )
        .unwrap();

        assert!(verify_staged_packages(&staged_tx.pinned, &staged_tx.staged).is_ok());
        let args = pacman_u_args(&staged_tx.closed_conf, &staged_tx.staged);
        assert_eq!(args[0], "--config");
        assert_eq!(args[1], staged_tx.closed_conf.to_string_lossy());
        assert_eq!(args[2], "-U");
        assert_eq!(args[3], "--noconfirm");
        assert!(!args.iter().any(|a| a == "-d" || a == "--nodeps"));
        assert_eq!(args[4], "--ask=4");
        assert_eq!(args.len(), 7);
        assert!(
            args[5..]
                .iter()
                .all(|p| p.starts_with(staged_tx.stage_dir.path().to_str().unwrap()))
        );

        let pre_local = "bash 5.3-1\nlinux 7.3.8.arch1-1\nenzimos-driver-zfs 2.4.5-0\n";
        let post_ok = "bash 5.3-1\nlinux 7.3.9.arch1-1\nenzimos-driver-zfs 2.4.5-1\n";
        assert!(
            verify_installed_matches_pinned(&staged_tx.pinned, pre_local, post_ok, &[], "").is_ok()
        );
        let post_missing = "bash 5.3-1\nlinux 7.3.9.arch1-1\n";
        assert_eq!(
            verify_installed_matches_pinned(&staged_tx.pinned, pre_local, post_missing, &[], "")
                .unwrap_err()
                .0,
            "update-transaction-changed"
        );
        let post_extra =
            "bash 5.3-1\nlinux 7.3.9.arch1-1\nenzimos-driver-zfs 2.4.5-1\nunpinned-dep 1.0-1\n";
        assert_eq!(
            verify_installed_matches_pinned(&staged_tx.pinned, pre_local, post_extra, &[], "")
                .unwrap_err()
                .0,
            "update-transaction-changed"
        );
        let post_unplanned_removal = "linux 7.3.9.arch1-1\nenzimos-driver-zfs 2.4.5-1\n";
        assert_eq!(
            verify_installed_matches_pinned(
                &staged_tx.pinned,
                pre_local,
                post_unplanned_removal,
                &[],
                ""
            )
            .unwrap_err()
            .0,
            "update-transaction-changed"
        );

        let renamed = format!("{pre_local}old-package 1-1\n");
        let allowed = ["old-package".to_owned()];
        let verify = |removed| {
            verify_installed_matches_pinned(&staged_tx.pinned, &renamed, post_ok, &allowed, removed)
        };
        assert!(verify("old-package\n").is_ok());
        assert!(verify("").is_err());
        assert!(verify("old-package\nbash\n").is_err());

        std::fs::write(&staged_tx.staged[0], b"tampered").unwrap();
        assert_eq!(
            verify_staged_packages(&staged_tx.pinned, &staged_tx.staged)
                .unwrap_err()
                .0,
            "update-transaction-changed"
        );
        let stage_path = staged_tx.stage_dir.path().to_path_buf();
        staged_tx.cleanup().unwrap();
        assert!(!stage_path.exists());
    }

    #[test]
    fn zfs_package_verifier_checks_streaming_extract_paths_vermagic_and_cms() {
        let dir = tempfile::tempdir().unwrap();
        let make_cert = |prefix: &str| {
            let key = dir.path().join(format!("{prefix}.key"));
            let cert = dir.path().join(format!("{prefix}.crt"));
            let ok = Command::new("openssl")
                .args([
                    "req",
                    "-x509",
                    "-newkey",
                    "rsa:2048",
                    "-nodes",
                    "-sha256",
                    "-days",
                    "1",
                    "-subj",
                    &format!("/CN={prefix}"),
                    "-keyout",
                    &key.to_string_lossy(),
                    "-out",
                    &cert.to_string_lossy(),
                ])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(ok.success());
            (key, cert)
        };
        let (good_key, good_cert) = make_cert("trusted");
        let (bad_key, bad_cert) = make_cert("untrusted");

        let sign_ko = |vermagic: &str, key: &Path, cert: &Path, pad_bytes: usize| -> Vec<u8> {
            let mut payload = vec![0u8; pad_bytes];
            payload.extend_from_slice(
                format!("\0vermagic={vermagic} SMP preempt mod_unload \0").as_bytes(),
            );
            let mod_path = dir.path().join("tmp.ko");
            std::fs::write(&mod_path, &payload).unwrap();
            let sig = Command::new("openssl")
                .args([
                    "cms",
                    "-sign",
                    "-binary",
                    "-noattr",
                    "-nocerts",
                    "-md",
                    "sha512",
                    "-signer",
                    &cert.to_string_lossy(),
                    "-inkey",
                    &key.to_string_lossy(),
                    "-outform",
                    "DER",
                    "-in",
                    &mod_path.to_string_lossy(),
                ])
                .output()
                .unwrap();
            assert!(sig.status.success());
            let mut out = payload;
            out.extend_from_slice(&sig.stdout);
            let mut hdr = [0u8; 12];
            hdr[2] = 2;
            hdr[8..12].copy_from_slice(&(sig.stdout.len() as u32).to_be_bytes());
            out.extend_from_slice(&hdr);
            out.extend_from_slice(MODULE_SIG_MAGIC);
            out
        };

        let make_pkg = |name: &str,
                        dep_linux: &str,
                        release: &str,
                        modules: &[(&str, Vec<u8>)]|
         -> std::path::PathBuf {
            let root = dir.path().join(name);
            let mod_dir = root.join(format!("usr/lib/modules/{release}/extra"));
            std::fs::create_dir_all(&mod_dir).unwrap();
            std::fs::write(
                root.join(".PKGINFO"),
                format!("depend = linux={dep_linux}\n"),
            )
            .unwrap();
            for (mname, raw) in modules {
                let raw_path = mod_dir.join(mname);
                std::fs::write(&raw_path, raw).unwrap();
                let st = Command::new("zstd")
                    .args(["-q", "-1", "--rm", &raw_path.to_string_lossy()])
                    .status()
                    .unwrap();
                assert!(st.success());
            }
            let pkg_path = dir.path().join(format!("{name}.pkg.tar.zst"));
            let st = Command::new("tar")
                .args([
                    "--zstd",
                    "-cf",
                    &pkg_path.to_string_lossy(),
                    "-C",
                    &root.to_string_lossy(),
                    ".PKGINFO",
                    "usr",
                ])
                .status()
                .unwrap();
            assert!(st.success());
            pkg_path
        };

        let zfs_ok = sign_ko("7.3.9-arch1-1", &good_key, &good_cert, 2 * 1024 * 1024);
        let spl_ok = sign_ko("7.3.9-arch1-1", &good_key, &good_cert, 256 * 1024);
        let good_pkg = make_pkg(
            "good",
            "7.3.9.arch1-1",
            "7.3.9-arch1-1",
            &[("zfs.ko", zfs_ok.clone()), ("spl.ko", spl_ok.clone())],
        );
        assert!(
            verify_zfs_package(&good_pkg, "7.3.9.arch1-1", "7.3.9-arch1-1", &good_cert).is_ok()
        );

        assert_eq!(
            verify_zfs_package(&good_pkg, "7.3.9.arch1-1", "7.3.10-arch1-1", &good_cert)
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        let wrong_vermagic = make_pkg(
            "wrong-vermagic",
            "7.3.9.arch1-1",
            "7.3.9-arch1-1",
            &[
                (
                    "zfs.ko",
                    sign_ko("7.3.8-arch1-1", &good_key, &good_cert, 4096),
                ),
                ("spl.ko", spl_ok.clone()),
            ],
        );
        assert_eq!(
            verify_zfs_package(
                &wrong_vermagic,
                "7.3.9.arch1-1",
                "7.3.9-arch1-1",
                &good_cert
            )
            .unwrap_err()
            .0,
            "kernel-zfs-held"
        );

        let missing_spl = make_pkg(
            "missing-spl",
            "7.3.9.arch1-1",
            "7.3.9-arch1-1",
            &[("zfs.ko", zfs_ok)],
        );
        assert_eq!(
            verify_zfs_package(&missing_spl, "7.3.9.arch1-1", "7.3.9-arch1-1", &good_cert)
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );

        let untrusted = make_pkg(
            "untrusted",
            "7.3.9.arch1-1",
            "7.3.9-arch1-1",
            &[
                (
                    "zfs.ko",
                    sign_ko("7.3.9-arch1-1", &bad_key, &bad_cert, 4096),
                ),
                (
                    "spl.ko",
                    sign_ko("7.3.9-arch1-1", &bad_key, &bad_cert, 4096),
                ),
            ],
        );
        assert_eq!(
            verify_zfs_package(&untrusted, "7.3.9.arch1-1", "7.3.9-arch1-1", &good_cert)
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );

        let sync_dir = dir.path().join("sync-race");
        let cache_dir = dir.path().join("cache-race");
        std::fs::create_dir_all(&sync_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(sync_dir.join("core.db"), b"db").unwrap();
        let pkg_name = "enzimos-driver-zfs-2.4.5-1-x86_64.pkg.tar.zst";
        let cached_zfs = cache_dir.join(pkg_name);
        std::fs::copy(&good_pkg, &cached_zfs).unwrap();
        let planned = format!("enzimos-driver-zfs 2.4.5-1 file:///cache/{pkg_name}\n");
        let staged_tx =
            stage_planned_packages(&planned, &sync_dir, &cache_dir, dir.path()).unwrap();
        std::fs::copy(&untrusted, &cached_zfs).unwrap();
        assert_eq!(
            verify_zfs_package(&cached_zfs, "7.3.9.arch1-1", "7.3.9-arch1-1", &good_cert)
                .unwrap_err()
                .0,
            "kernel-zfs-held"
        );
        let staged_zfs = staged_tx.staged_path("enzimos-driver-zfs").unwrap();
        assert!(
            verify_zfs_package(staged_zfs, "7.3.9.arch1-1", "7.3.9-arch1-1", &good_cert).is_ok()
        );
        assert!(verify_staged_packages(&staged_tx.pinned, &staged_tx.staged).is_ok());
        staged_tx.cleanup().unwrap();

        let staged_bad =
            stage_planned_packages(&planned, &sync_dir, &cache_dir, dir.path()).unwrap();
        assert_eq!(
            verify_zfs_package(
                staged_bad.staged_path("enzimos-driver-zfs").unwrap(),
                "7.3.9.arch1-1",
                "7.3.9-arch1-1",
                &good_cert
            )
            .unwrap_err()
            .0,
            "kernel-zfs-held"
        );
        staged_bad.cleanup().unwrap();
    }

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
    fn a_replaced_system_goes_only_with_empty_systemd_subvolumes() {
        let listing = "ID 256 gen 34 top level 5 path @old-7\n\
            ID 261 gen 40 top level 5 path @sandboxes\n\
            ID 262 gen 16 top level 256 path @old-7/var/lib/portables\n\
            ID 270 gen 41 top level 5 path @\n\
            ID 271 gen 41 top level 5 path @old-70\n";
        let mounts = "30 1 0:27 /@ / rw shared:1 - btrfs /dev/mapper/root rw\n\
            31 30 0:27 /@old-70 /mnt rw shared:2 - btrfs /dev/mapper/root rw\n";
        let check = |listing: &str, mounts: &str, empty: bool| {
            replaced_system("@old-7", listing, mounts, |_| empty)
        };
        assert_eq!(check(listing, mounts, true), Ok(vec![262, 256]));
        assert!(check(listing, mounts, false).is_err());
        let own = format!("{listing}ID 280 gen 41 top level 256 path @old-7/srv/my data\n");
        assert!(
            check(&own, mounts, true)
                .unwrap_err()
                .ends_with("srv/my data")
        );
        for mounted in ["/@old-7", "/@old-7/var/lib/portables"] {
            let mounts =
                format!("{mounts}32 30 0:27 {mounted} /x rw - btrfs /dev/mapper/root rw\n");
            assert!(check(listing, &mounts, true).is_err());
        }
        assert!(check("", mounts, true).is_err());
    }
}
