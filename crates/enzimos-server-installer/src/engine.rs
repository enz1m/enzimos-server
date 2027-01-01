//! Installs the system: the only code that writes to a disk. It writes to the
//! plan's boot disk and nothing else, after checking that disk once more, and
//! it cleans up after itself so that a failed installation can start again.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use enzimos_server_protocol::DiskRole;
use enzimos_server_system::recovery_key;
use serde::Serialize;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::disk::{Found, Held};
use crate::plan::{self, Plan};
use crate::texts::Text;

/// The medium's description, written by the ISO builder.
const MEDIA: &str = "/opt/enzimos-server/media.json";
const MEDIA_KIND: &str = "enzimos-server-media";
const MEDIA_REPO: &str = "/opt/enzimos-server/repo";
const PACMAN_CONF: &str = "/opt/enzimos-server/pacman.conf";
const TARGET: &str = "/mnt";
const CONSOLE: &str = "/dev/tty1";
pub const LOG: &str = "/run/enzimos-server-installer.log";
/// Held while a disk is written, so that two installers never do it at once.
const LOCK: &str = "/run/enzimos-server-installer.lock";
const UNITS: [&str; 6] = [
    "enzimos-server-tpm-seal.service",
    "NetworkManager.service",
    "enzimos-server-api.service",
    "enzimos-server-console.service",
    "enzimos-server-full-access.service",
    "systemd-timesyncd.service",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    Check,
    Disk,
    Encrypt,
    Copy,
    Settings,
    Boot,
    Protect,
}

impl Step {
    pub const ALL: [Self; 7] = [
        Self::Check,
        Self::Disk,
        Self::Encrypt,
        Self::Copy,
        Self::Settings,
        Self::Boot,
        Self::Protect,
    ];

    pub fn text(self) -> Text {
        Text::new(match self {
            Self::Check => "step-check",
            Self::Disk => "step-disk",
            Self::Encrypt => "step-encrypt",
            Self::Copy => "step-copy",
            Self::Settings => "step-settings",
            Self::Boot => "step-boot",
            Self::Protect => "step-protect",
        })
    }

    fn begins(self) -> u8 {
        match self {
            Self::Check => 0,
            Self::Disk => 1,
            Self::Encrypt => 3,
            Self::Copy => 5,
            Self::Settings => 80,
            Self::Boot => 85,
            Self::Protect => 95,
        }
    }
}

pub struct Installed {
    pub recovery_key: Option<Zeroizing<String>>,
    pub tpm: bool,
    /// Whether Secure Boot is on; `None` if the firmware's answer can't be read.
    pub secure: Option<bool>,
    /// What the blue key screen shows at the first start; with Secure Boot
    /// off there is no such screen.
    pub fingerprint: Option<String>,
    /// What to choose in the firmware's start menu, if it doesn't start the
    /// new system by itself.
    pub start_menu: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub step: Step,
    pub changed: bool,
    pub text: Option<Text>,
    pub detail: String,
    /// The disk already opens with this key.
    pub recovery_key: Option<plan::Secret>,
}

impl Failure {
    /// The disk isn't the reviewed one any more, and nothing was written.
    pub fn disk_changed(&self) -> bool {
        !self.changed
            && self
                .text
                .as_ref()
                .is_some_and(|t| t.key == "problem-disk-changed")
    }
}

pub fn log(line: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(LOG)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    run_input(program, args, None)
}

fn run_input(program: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
    run_lines(program, args, input, &mut |_| {})
}

fn run_lines(
    program: &str,
    args: &[&str],
    input: Option<&str>,
    each: &mut dyn FnMut(&str),
) -> Result<String, String> {
    log(&format!("$ {program} {}", args.join(" ")));
    let failed = |e: std::io::Error| format!("{program}: {e}");
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C.UTF-8")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("{program}: no output"));
    };
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stderr, &mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(text.as_bytes()).map_err(failed)?;
    }
    let mut output = String::new();
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).map_err(failed)? > 0 {
        let text = String::from_utf8_lossy(&line);
        each(text.trim_end());
        output.push_str(&text);
        line.clear();
    }
    let status = child.wait().map_err(failed)?;
    let errors = errors.join().unwrap_or_default();
    log(&output);
    log(&errors);
    if status.success() {
        Ok(output)
    } else {
        Err(format!(
            "{program} failed: {}",
            errors.lines().last().unwrap_or("no message")
        ))
    }
}

struct DiskStatus {
    /// The disk's entry from `lsblk`.
    block: Value,
    busy: bool,
    read_only: bool,
    installer: bool,
    server: bool,
}

// Archiso can detach the source automatically, even on smaller machines.
// Require the live loop itself to use the verified tmpfs file.
fn ram_installer() -> bool {
    const IMAGE: &str = "/run/archiso/copytoram/airootfs.sfs";
    let memory = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb = memory.lines().find_map(|line| {
        line.strip_prefix("MemTotal:")?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    });
    // Firmware and the kernel reserve part of a nominal 8 GiB.
    if kb.unwrap_or_default() < 7 * 1024 * 1024 + 512 * 1024 {
        return false;
    }
    let Ok(source) = run(
        "findmnt",
        &["-nro", "SOURCE", "-M", "/run/archiso/airootfs"],
    ) else {
        return false;
    };
    let Some(device) = source.trim().strip_prefix("/dev/loop") else {
        return false;
    };
    let backing = format!("/sys/block/loop{device}/loop/backing_file");
    if std::fs::read_to_string(backing).unwrap_or_default().trim() != IMAGE
        || !run("findmnt", &["-nro", "FSTYPE", "-T", IMAGE]).is_ok_and(|s| s.trim() == "tmpfs")
    {
        return false;
    }
    let line = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let Some(digest) = line
        .split_whitespace()
        .find_map(|s| s.strip_prefix("enzimos.sfs="))
    else {
        return false;
    };
    digest.len() == 128
        && digest.bytes().all(|b| b.is_ascii_hexdigit())
        && run_input(
            "sha512sum",
            &["-c", "-"],
            Some(&format!("{digest}  {IMAGE}\n")),
        )
        .is_ok()
}

fn disk_status() -> Result<std::collections::BTreeMap<String, DiskStatus>, String> {
    let listing = run(
        "lsblk",
        &[
            "--json",
            "--bytes",
            "--tree",
            "--output",
            "NAME,TYPE,MOUNTPOINTS,RO,START,SIZE,LABEL,FSTYPE,UUID,PTUUID,PARTUUID,PARTLABEL",
        ],
    )?;
    let listing: Value = serde_json::from_str(&listing).map_err(|e| e.to_string())?;
    fn any_mount(entry: &Value) -> bool {
        entry["mountpoints"]
            .as_array()
            .is_some_and(|m| m.iter().any(|p| p.as_str().is_some_and(|p| !p.is_empty())))
            || entry["children"]
                .as_array()
                .is_some_and(|c| c.iter().any(any_mount))
    }
    fn installer(entry: &Value) -> bool {
        (entry["label"] == "ENZIMOS_SRV" && entry["fstype"] == "iso9660")
            || entry["children"]
                .as_array()
                .is_some_and(|c| c.iter().any(installer))
    }
    Ok(listing["blockdevices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let name = d["name"].as_str()?.to_owned();
            Some((
                name,
                DiskStatus {
                    block: d.clone(),
                    busy: any_mount(d),
                    read_only: d["ro"].as_bool().unwrap_or(true),
                    installer: installer(d),
                    server: d["children"]
                        .as_array()
                        .is_some_and(|c| c.iter().any(|part| part["partlabel"] == plan::SERVER)),
                },
            ))
        })
        .collect())
}

static CLEANUP_PENDING: AtomicBool = AtomicBool::new(false);

pub fn inventory() -> Result<Vec<Found>, String> {
    // A helper may have kept the failed install mounted past the first
    // unmount attempt. Retry before deciding which disks are busy.
    if CLEANUP_PENDING.load(Ordering::Relaxed)
        && let Ok(lock) = File::create(LOCK)
        && lock.try_lock().is_ok()
        && let Err(e) = release()
    {
        log(&format!("cleaning up: {e}"));
    }
    let disks = enzimos_server_system::storage::inventory::gather(&Default::default())
        .map_err(|e| e.to_string())?;
    let mut status = disk_status()?;
    Ok(disks
        .into_iter()
        .map(|mut d| {
            let Some(DiskStatus {
                block,
                busy,
                read_only,
                installer,
                server,
            }) = status.remove(&d.disk.name)
            else {
                return Found::new(d, true, &Value::Null);
            };
            if installer && !read_only {
                static VERIFIED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                if busy || d.disk.transport != "usb" || !*VERIFIED.get_or_init(ram_installer) {
                    d.role = DiskRole::InUse {
                        reason: "installer-media".into(),
                    };
                } else if matches!(
                    d.role,
                    DiskRole::Empty | DiskRole::Unknown { .. } | DiskRole::PlainData { .. }
                ) {
                    d.role = DiskRole::PlainData {
                        filesystem: "iso9660".into(),
                        label: "ENZIMOS_SRV".into(),
                    };
                }
            }
            if server
                && matches!(
                    d.role,
                    DiskRole::Unknown { .. } | DiskRole::PlainData { .. }
                )
            {
                d.role = DiskRole::PlainData {
                    filesystem: "btrfs".into(),
                    label: plan::SERVER.into(),
                };
            }
            if read_only && !matches!(d.role, DiskRole::System | DiskRole::InUse { .. }) {
                d.role = DiskRole::InUse {
                    reason: "read-only".into(),
                };
            }
            Found::new(d, busy, &block)
        })
        .collect())
}

/// Opens the disk at `plan.by_id`, if it is still the reviewed one, holds what
/// it held then and nothing on it is mounted.
fn recheck(plan: &Plan) -> Result<Held, String> {
    let held = Held::disk(&plan.by_id)?;
    let disks = inventory()?;
    let found = disks
        .iter()
        .find(|d| d.disk.by_id == plan.by_id)
        .ok_or("the boot disk is gone")?;
    let holds = match plan::eligibility(&found.disk, found.mounted) {
        plan::Eligibility::Empty => None,
        plan::Eligibility::HasData(holds) => {
            if holds.key == "holds-installer" && !ram_installer() {
                return Err("The installer in memory could not be verified.".into());
            }
            Some(holds.english())
        }
        plan::Eligibility::Refused(why) => return Err(why.english()),
    };
    if held.name()? != found.disk.disk.name
        || held.sequence != found.sequence
        || found.seen != plan.seen
        || holds != plan.erases
    {
        return Err("the boot disk changed since the review".into());
    }
    Ok(held)
}

fn release() -> Result<(), String> {
    let closed = close_target();
    CLEANUP_PENDING.store(closed.is_err(), Ordering::Relaxed);
    match std::fs::remove_file(INSTALL_KEY) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            closed.and(Err(format!("{INSTALL_KEY}: {e}")))
        }
        _ => closed,
    }
}

fn close_target() -> Result<(), String> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string())?;
    let on_target = mounts
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .any(|point| point == TARGET || point.starts_with(&format!("{TARGET}/")));
    if on_target {
        // A helper can hold the target a little longer than the command that
        // started it.
        let mut tries = 0;
        while let Err(e) = run("umount", &["-R", TARGET]) {
            tries += 1;
            if tries == 20 {
                return Err(e);
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    if Path::new("/dev/mapper").join(plan::ROOT_MAPPING).exists() {
        run("cryptsetup", &["close", plan::ROOT_MAPPING])?;
    }
    Ok(())
}

pub fn install(
    plan: &Plan,
    media: &Value,
    report: &dyn Fn(Step, u8),
) -> Result<Installed, Failure> {
    let step = std::cell::Cell::new(Step::Check);
    let begin = |next: Step| {
        log(&next.text().english());
        step.set(next);
        report(next, next.begins());
    };
    begin(Step::Check);
    let failure = |text: Option<Text>, detail: String| Failure {
        step: step.get(),
        changed: step.get() != Step::Check,
        text,
        detail,
        recovery_key: None,
    };
    let lock = File::create(LOCK).map_err(|e| failure(None, format!("{LOCK}: {e}")))?;
    if lock.try_lock().is_err() {
        return Err(failure(Some(Text::new("problem-busy")), String::new()));
    }
    release().map_err(|e| failure(None, e))?;
    let disk = recheck(plan).map_err(|e| {
        log(&e);
        failure(Some(Text::new("problem-disk-changed")), e)
    })?;
    let key = std::cell::RefCell::new(None);
    let result = write_system(plan, &disk, media, &begin, report, &key);
    result.map_err(|detail| {
        log(&detail);
        let recovery_key = key.take();
        let text = match step.get() {
            Step::Disk => Some(Text::new("failed-disk")),
            _ if recovery_key.is_some() => Some(Text::new("failed-unfinished")),
            _ => None,
        };
        let failed = Failure {
            recovery_key,
            ..failure(text, detail)
        };
        if let Err(e) = release() {
            log(&format!("cleaning up: {e}"));
        }
        failed
    })
}

/// The number of packages pacman announces, as in `Packages (345) acl-2.3 …`.
fn announced(line: &str) -> Option<usize> {
    let rest = line.strip_prefix("Packages (")?;
    rest.split_once(')')?.0.parse().ok()
}

/// `key` gets the recovery key as soon as the disk opens with it, so that a
/// later failure can still show it.
fn write_system(
    plan: &Plan,
    disk: &Held,
    media: &Value,
    begin: &dyn Fn(Step),
    report: &dyn Fn(Step, u8),
    key: &std::cell::RefCell<Option<plan::Secret>>,
) -> Result<Installed, String> {
    let packages: Vec<&str> = media["packages"]
        .as_array()
        .ok_or("the medium lists no packages")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    begin(Step::Disk);
    run_input(
        "sfdisk",
        &[
            "--wipe",
            "always",
            "--wipe-partitions",
            "always",
            &disk.path()?,
        ],
        Some(plan::PARTITIONS),
    )?;
    run("udevadm", &["settle"])?;
    let (esp, system) = (disk.partition(1)?, disk.partition(2)?);
    run("mkfs.fat", &["-F", "32", "-n", "ESP", &esp.path()?])?;
    let root = if plan.encrypted {
        begin(Step::Encrypt);
        encrypt(&system, plan.passphrase.is_some())?;
        format!("/dev/mapper/{}", plan::ROOT_MAPPING)
    } else {
        system.path()?
    };
    // btrfs, so an update can keep the system as it was (a restore point).
    run("mkfs.btrfs", &["-q", "-f", "-L", "enzimos-server", &root])?;
    run("mount", &[&root, TARGET])?;
    for (name, _) in plan::SUBVOLUMES {
        run(
            "btrfs",
            &["subvolume", "create", &format!("{TARGET}/{name}")],
        )?;
    }
    run("umount", &[TARGET])?;
    for (name, path) in plan::SUBVOLUMES {
        let point = format!("{TARGET}{path}");
        std::fs::create_dir_all(&point).map_err(|e| e.to_string())?;
        run(
            "mount",
            &[
                "-o",
                &format!("compress=zstd:1,subvol={name}"),
                &root,
                &point,
            ],
        )?;
    }
    run(
        "chmod",
        &[
            "0700",
            &format!("{TARGET}/var/lib/enzimos-server-automation"),
            &format!("{TARGET}{}", plan::SANDBOXES),
        ],
    )?;
    std::fs::create_dir_all(format!("{TARGET}/boot")).map_err(|e| e.to_string())?;
    run(
        "mount",
        &["-o", "umask=0077", &esp.path()?, &format!("{TARGET}/boot")],
    )?;
    // The MOK manager lists files in directory order, and FAT keeps a file's
    // place when it is replaced: reserve the first one for the certificate.
    write("/boot/ENROLL_THIS_KEY.cer", "", 0o600)?;
    begin(Step::Copy);
    // -c: packages are read from the medium, not copied to the disk first.
    let mut args = vec!["-c", "-C", PACMAN_CONF, TARGET];
    args.extend(&packages);
    let (mut all, mut done) = (0, 0);
    run_lines("pacstrap", &args, None, &mut |line| {
        if let Some(count) = announced(line) {
            all = count;
        } else if all > 0 && line.starts_with("installing ") {
            done = (done + 1).min(all);
            let (from, to) = (Step::Copy.begins(), Step::Settings.begins());
            report(
                Step::Copy,
                from + (usize::from(to - from) * done / all) as u8,
            );
        }
    })?;
    // pacstrap copies the medium's keyring; the installed system must not
    // keep trusting the media key for packages from anywhere.
    if let Some(signer) = media["signer"].as_str() {
        let deleted = run(
            "pacman-key",
            &[
                "--gpgdir",
                &format!("{TARGET}/etc/pacman.d/gnupg"),
                "--delete",
                signer,
            ],
        );
        // The agent this started would keep the target busy.
        let _ = run(
            "gpgconf",
            &[
                "--homedir",
                &format!("{TARGET}/etc/pacman.d/gnupg"),
                "--kill",
                "all",
            ],
        );
        deleted?;
    }
    write(
        "/etc/fstab",
        &plan::fstab(&tag(&root, "UUID")?, &tag(&esp.path()?, "UUID")?),
        0o644,
    )?;
    // Initialize exactly once on the new boot disk. No upgrade or
    // service restart is permitted to recreate a missing decision log.
    let intents = format!("{TARGET}{}", plan::INTENTS);
    run("chmod", &["0700", &intents])?;
    let sub = run("btrfs", &["inspect-internal", "rootid", &intents])?;
    let (spec, service, lvm) = plan::storage_config(&tag(&root, "UUID")?, sub.trim())?;
    write("/etc/lvm/lvmlocal.conf", &lvm, 0o600)?;
    run(
        "arch-chroot",
        &[
            TARGET,
            "/usr/lib/enzimos-server/enzimos-server-system",
            "--initialize-smart-pools",
            &spec,
        ],
    )?;
    write(
        "/etc/systemd/system/enzimos-server-system.service.d/storage.conf",
        &service,
        0o644,
    )?;
    begin(Step::Settings);
    set_up_updates()?;
    write("/etc/hostname", &format!("{}\n", plan.hostname), 0o644)?;
    write(
        "/etc/hosts",
        &format!(
            "127.0.0.1 localhost\n::1 localhost\n127.0.1.1 {0}.local {0}\n",
            plan.hostname
        ),
        0o644,
    )?;
    write("/etc/issue", "enzimOS Server \\r (\\l)\n\n", 0o644)?;
    write("/etc/vconsole.conf", &plan::vconsole(plan.keyboard), 0o644)?;
    write("/etc/locale.conf", "LANG=C.UTF-8\n", 0o644)?;
    let _ = std::fs::remove_file(format!("{TARGET}/etc/localtime"));
    std::os::unix::fs::symlink(
        format!("/usr/share/zoneinfo/{}", plan.time_zone),
        format!("{TARGET}/etc/localtime"),
    )
    .map_err(|e| e.to_string())?;
    if let plan::Network::Fixed { gateway, .. } = &plan.network
        && let Some(profile) = plan::connection(&plan.network)
    {
        let profile = enzimos_server_system::network::bind_install_profile(profile, gateway);
        write(
            "/etc/NetworkManager/system-connections/enzimos-server.nmconnection",
            &profile,
            0o600,
        )?;
    }
    run("systemd-sysusers", &["--root", TARGET])?;
    run("systemctl", &["--root", TARGET, "preset-all"])?;
    let mut enable = vec!["--root", TARGET, "enable"];
    enable.extend(UNITS);
    run("systemctl", &enable)?;
    run(
        "systemctl",
        &["--root", TARGET, "set-default", "graphical.target"],
    )?;
    begin(Step::Boot);
    make_bootable(plan, &system)?;
    let (recovery_key, tpm) = if plan.encrypted {
        begin(Step::Protect);
        let tpm = protect(&system, plan.passphrase.as_ref(), key)?;
        (key.borrow().clone(), tpm)
    } else {
        (None, false)
    };
    let secure = enzimos_server_system::boot::enforced();
    let fingerprint = (secure != Some(false)).then(owner_fingerprint).flatten();
    let finished = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let receipt = plan::receipt(plan, media, finished);
    write(
        "/var/lib/enzimos-server/install.json",
        &format!(
            "{}\n",
            serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())?
        ),
        0o644,
    )?;
    let _ = std::fs::copy(
        LOG,
        format!("{TARGET}/var/log/enzimos-server-installer.log"),
    );
    run("sync", &[])?;
    let partition = esp.path().and_then(|esp| tag(&esp, "PART_ENTRY_UUID"));
    if let Err(e) = release() {
        log(&format!("The disk stays mounted until the restart: {e}"));
    }
    // Last, so that the computer never prefers an unfinished system.
    let start_menu = (!register(disk, partition)).then(|| plan.start_menu.clone());
    report(
        if plan.encrypted {
            Step::Protect
        } else {
            Step::Boot
        },
        100,
    );
    Ok(Installed {
        recovery_key: recovery_key.map(|key| key.0),
        tpm,
        secure,
        fingerprint,
        start_menu,
    })
}

fn write(path: &str, text: &str, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = format!("{TARGET}{path}");
    if let Some(parent) = Path::new(&path).parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(&path)
        .map_err(|e| format!("{path}: {e}"))?;
    file.write_all(text.as_bytes())
        .map_err(|e| format!("{path}: {e}"))
}

/// Shim, signed for the Microsoft UEFI CA, and its MOK manager: the medium
/// carries the reviewed builds the desktop uses.
const SHIM: [(&str, &str, &str); 2] = [
    (
        "shimx64.efi.signed",
        "shimx64.efi",
        "637d7916c0b0b9cb505612f39e8c47b47894957f15a1e711b22a2ae5bbec286d",
    ),
    (
        "mmx64.efi.signed",
        "mmx64.efi",
        "3480a42892865d356a15759cb2271bfeb009d5687c153896d3983c354cd2d949",
    ),
];
const SHIM_SOURCE: &str = "/opt/enzimos-server/shim";
const SECURE_BOOT: &str = "/usr/lib/enzimos-server/secure-boot";

/// Shim → systemd-boot → one unified kernel image, all signed: shim by the
/// Microsoft UEFI CA, the rest by this server's own owner key. With Secure
/// Boot on, the owner certificate is enrolled in MokList on the first start.
fn make_bootable(plan: &Plan, system: &Held) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let uuid = tag(&system.path()?, "UUID")?;
    write(
        "/etc/kernel/cmdline",
        &plan::kernel_options(&uuid, plan.encrypted),
        0o644,
    )?;
    // Only root may replace what gets signed below.
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(format!("{TARGET}/var/lib/enzimos-server-system/boot"))
        .map_err(|e| e.to_string())?;
    std::fs::copy(
        format!("{TARGET}/usr/share/enzimos-server/linux.preset"),
        format!("{TARGET}/etc/mkinitcpio.d/linux.preset"),
    )
    .map_err(|e| format!("kernel preset: {e}"))?;
    for stale in ["initramfs-linux.img", "initramfs-linux-fallback.img"] {
        let _ = std::fs::remove_file(format!("{TARGET}/boot/{stale}"));
    }
    run(
        "arch-chroot",
        &[TARGET, SECURE_BOOT, "setup", &plan.hostname],
    )?;
    let media_signer = Path::new("/opt/enzimos-server/module-signer.crt");
    if media_signer.exists() {
        use std::os::unix::fs::PermissionsExt;
        let dest = format!("{TARGET}/etc/enzimos-server/secure-boot/module-signer.crt");
        std::fs::copy(media_signer, &dest).map_err(|e| format!("module signer cert: {e}"))?;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o644));
        run(
            "openssl",
            &[
                "x509",
                "-in",
                &dest,
                "-outform",
                "DER",
                "-out",
                &format!("{TARGET}/boot/ENROLL_ZFS_KEY.cer"),
            ],
        )?;
    }
    run("arch-chroot", &[TARGET, "mkinitcpio", "-P"])?;
    for directory in ["EFI/enzimos", "EFI/BOOT"] {
        std::fs::create_dir_all(format!("{TARGET}/boot/{directory}")).map_err(|e| e.to_string())?;
    }
    for (source, name, digest) in SHIM {
        let source = format!("{SHIM_SOURCE}/{source}");
        let sum = run("sha256sum", &[&source])?;
        if sum.split_whitespace().next() != Some(digest) {
            return Err(format!("{source} is not the reviewed build"));
        }
        let bytes = std::fs::read(&source).map_err(|e| format!("{source}: {e}"))?;
        // The fallback path is what firmware starts when it has no entry.
        let fallback = if name == "shimx64.efi" {
            "BOOTX64.EFI"
        } else {
            name
        };
        for target in [
            format!("/boot/EFI/enzimos/{name}"),
            format!("/boot/EFI/BOOT/{fallback}"),
        ] {
            write_bytes(&target, &bytes, 0o644)?;
        }
    }
    run("arch-chroot", &[TARGET, SECURE_BOOT, "loader"])?;
    write("/boot/loader/loader.conf", "timeout 3\neditor no\n", 0o644)?;
    Ok(())
}

/// One value of a file system or partition, read from the device itself.
fn tag(device: &str, name: &str) -> Result<String, String> {
    let value = run("blkid", &["-p", "-s", name, "-o", "value", device])?;
    match value.trim() {
        "" => Err(format!("{device} has no {name}")),
        value => Ok(value.to_owned()),
    }
}

/// Makes the firmware start the new system, whose boot partition has the
/// unique number `partition`. False if it doesn't: full or read-only firmware
/// keeps no entry, and then an older system on another disk would start.
fn register(disk: &Held, partition: Result<String, String>) -> bool {
    let create = |disk: &str| {
        run(
            "efibootmgr",
            &[
                "--create",
                "--disk",
                disk,
                "--part",
                "1",
                "--label",
                "enzimOS Server",
                "--loader",
                "\\EFI\\enzimos\\shimx64.efi",
            ],
        )
    };
    let registered = partition.and_then(|partition| {
        create(&disk.path()?)?;
        let list = run("efibootmgr", &["--verbose"])?;
        if starts_first(&list, &partition) {
            Ok(())
        } else {
            Err("its entry isn't the first one".into())
        }
    });
    if let Err(e) = &registered {
        log(&format!("The firmware doesn't start the new system: {e}"));
    }
    registered.is_ok()
}

/// Whether the first entry of the firmware's list, as `efibootmgr` shows it,
/// starts shim from `partition`.
fn starts_first(list: &str, partition: &str) -> bool {
    let list = list.to_lowercase();
    let first = list
        .lines()
        .find_map(|line| line.strip_prefix("bootorder: "))
        .and_then(|order| order.split(',').next());
    first.is_some_and(|first| {
        list.lines()
            .filter_map(|line| line.strip_prefix(&format!("boot{}* ", first.trim())))
            .any(|entry| {
                entry.contains(&partition.to_lowercase())
                    && entry.contains("\\efi\\enzimos\\shimx64.efi")
            })
    })
}

/// The system partition's temporary key, used only while installing: the
/// installer wipes it after adding the permanent keys.
const INSTALL_KEY: &str = "/run/enzimos-server-install.key";

fn encrypt(system: &Held, manual: bool) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut key = [0u8; 64];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut key))
        .map_err(|e| format!("random key: {e}"))?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(INSTALL_KEY)
        .and_then(|mut f| f.write_all(&key))
        .map_err(|e| format!("{INSTALL_KEY}: {e}"))?;
    run(
        "cryptsetup",
        &[
            "luksFormat",
            "--type",
            "luks2",
            "--batch-mode",
            "--label",
            if manual {
                "Passphrase or recovery key"
            } else {
                "enzimos-server"
            },
            "--key-file",
            INSTALL_KEY,
            &system.path()?,
        ],
    )?;
    run(
        "cryptsetup",
        &[
            "open",
            "--key-file",
            INSTALL_KEY,
            &system.path()?,
            plan::ROOT_MAPPING,
        ],
    )?;
    Ok(())
}

/// Adds the recovery key and, with a TPM, a key the TPM releases to this
/// server's own signed kernel images; then wipes the temporary key. The
/// first start binds the TPM key to the boot chain (PCR 7) as well.
fn protect(
    system: &Held,
    passphrase: Option<&plan::Secret>,
    shown: &std::cell::RefCell<Option<plan::Secret>>,
) -> Result<bool, String> {
    let system = system.path()?;
    let system = system.as_str();
    let recovery_key = recovery_key::generate().map_err(|e| e.1)?;
    let opener = std::fs::read(INSTALL_KEY).map_err(|e| format!("{INSTALL_KEY}: {e}"))?;
    recovery_key::add(system, &recovery_key::Opener::Key(&opener), &recovery_key)
        .map_err(|e| format!("the recovery key could not be added: {}", e.1))?;
    shown.replace(Some(plan::Secret(recovery_key)));
    write(recovery_key::DATES, &recovery_key::made_now(), 0o600)?;
    log("recovery key added");
    if let Some(secret) = passphrase {
        recovery_key::add_passphrase(system, &opener, &secret.0).map_err(|e| e.1)?;
    }
    let tpm = passphrase.is_none() && Path::new("/dev/tpmrm0").exists();
    if tpm {
        let public = format!("{TARGET}/etc/enzimos-server/secure-boot/pcr-public.pem");
        run(
            "systemd-cryptenroll",
            &[
                "--unlock-key-file",
                INSTALL_KEY,
                "--tpm2-device=auto",
                "--tpm2-pcrs=",
                "--tpm2-public-key",
                &public,
                "--tpm2-public-key-pcrs=11",
                system,
            ],
        )?;
        write("/var/lib/enzimos-server-system/tpm-seal-pending", "", 0o600)?;
    }
    run(
        "systemd-cryptenroll",
        &["--unlock-key-file", INSTALL_KEY, "--wipe-slot=0", system],
    )?;
    let _ = std::fs::remove_file(INSTALL_KEY);
    Ok(tpm)
}

/// The owner certificate's SHA-1 fingerprint, as the MOK manager shows it.
fn owner_fingerprint() -> Option<String> {
    let out = run(
        "openssl",
        &[
            "x509",
            "-noout",
            "-fingerprint",
            "-sha1",
            "-in",
            &format!("{TARGET}/etc/enzimos-server/secure-boot/owner.crt"),
        ],
    )
    .ok()?;
    out.trim().split_once('=').map(|(_, f)| f.to_owned())
}

fn write_bytes(path: &str, bytes: &[u8], mode: u32) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = format!("{TARGET}{path}");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(&path)
        .map_err(|e| format!("{path}: {e}"))?;
    file.write_all(bytes).map_err(|e| format!("{path}: {e}"))?;
    file.sync_all().map_err(|e| format!("{path}: {e}"))
}

/// Updates come from the channel the medium was built from, signed with the
/// archive key; pacman trusts that key for the server's own repository.
fn set_up_updates() -> Result<(), String> {
    run(
        "arch-chroot",
        &[TARGET, "pacman-key", "--populate", "enzimos-server"],
    )?;
    write("/etc/pacman.conf", plan::PACMAN_CONF, 0o644)?;
    let channel = format!("{MEDIA_REPO}/channel.json");
    if !Path::new(&channel).exists() {
        // A development medium: no channel until an administrator sets one.
        for include in [
            "/etc/pacman.d/enzimos-server-repository",
            "/etc/pacman.d/enzimos-server-archive",
        ] {
            write(include, "# Set by enzimOS Server updates.\n", 0o644)?;
        }
        return Ok(());
    }
    run(
        "gpgv",
        &[
            "--keyring",
            &format!("{TARGET}/usr/share/enzimos-server/update-keyring.gpg"),
            &format!("{channel}.sig"),
            &channel,
        ],
    )
    .map_err(|_| "the medium's update channel is not signed by the archive key".to_owned())?;
    let text = std::fs::read_to_string(&channel).map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let (repository, archive, installed) = plan::channel_files(&value)?;
    write(
        "/etc/pacman.d/enzimos-server-repository",
        &repository,
        0o644,
    )?;
    write("/etc/pacman.d/enzimos-server-archive", &archive, 0o644)?;
    write(
        "/var/lib/enzimos-server-system/update/installed.json",
        &format!(
            "{}\n",
            serde_json::to_string_pretty(&installed).map_err(|e| e.to_string())?
        ),
        0o644,
    )
}

/// What the medium installs; fails when this is not one.
pub fn media() -> Result<Value, String> {
    let text = std::fs::read_to_string(MEDIA)
        .map_err(|_| "This is not an enzimOS Server installer medium.".to_owned())?;
    let media: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if media["kind"] != MEDIA_KIND || media["schema"] != 1 {
        return Err("This medium is not an enzimOS Server installer medium.".into());
    }
    Ok(media)
}

pub fn power(action: &str) {
    let _ = Command::new("systemctl").arg(action).status();
}

/// The installation's log without the recovery key, should a program ever have printed it.
pub fn log_text(key: Option<&str>) -> String {
    let text = std::fs::read_to_string(LOG).unwrap_or_default();
    match key.filter(|key| !key.is_empty()) {
        Some(key) => text.replace(key, "[recovery key]"),
        None => text,
    }
}

/// Gives the kernel's own text screen a font with accents and Cyrillic, large
/// enough to leave about 80 columns.
pub fn console_font() {
    let size = std::fs::read_to_string("/sys/class/graphics/fb0/virtual_size").unwrap_or_default();
    let mut size = size.trim().split(',').map(|n| n.parse().unwrap_or(0));
    let (wide, high): (u32, u32) = (size.next().unwrap_or(0), size.next().unwrap_or(0));
    let font: &[&str] = match (wide, high) {
        (2560.., 1400..) => &["-d", "latarcyrheb-sun32"],
        (1280.., 720..) => &["latarcyrheb-sun32"],
        _ => &["latarcyrheb-sun16"],
    };
    if let Err(e) = run("setfont", &[&["-C", CONSOLE], font].concat()) {
        log(&e);
    }
}

/// Changes the keyboard of the kernel's own text screen.
pub fn console_keyboard(name: &str) {
    if let Err(e) = run("loadkeys", &["-C", CONSOLE, name]) {
        log(&e);
    }
}

pub fn effective_root() -> bool {
    // The effective user of this process, without a libc dependency.
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .and_then(|l| l.split_whitespace().nth(2).map(|u| u == "0"))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_new_system_in_first_place_counts_as_registered() {
        let list = "BootCurrent: 0001\nTimeout: 3 seconds\nBootOrder: 0003,0001\n\
Boot0001* UEFI OS\tHD(1,GPT,11111111-aaaa)/\\EFI\\BOOT\\BOOTX64.EFI\n\
Boot0003* enzimOS Server\tHD(1,GPT,22222222-bbbb,0x800,0x400000)/\\EFI\\enzimos\\shimx64.efi\n";
        assert!(starts_first(list, "22222222-BBBB"));
        // An older installation with the same name on another disk.
        assert!(!starts_first(list, "33333333-cccc"));
        let second = list.replace("0003,0001", "0001,0003");
        assert!(!starts_first(&second, "22222222-bbbb"));
        assert!(!starts_first("No BootOrder is set\n", "22222222-bbbb"));
    }
}
