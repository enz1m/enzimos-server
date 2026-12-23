//! `enzimos-server-installer`: installs enzimOS Server from its installer
//! medium onto one boot disk.
//!
//! It asks for the boot disk, the host name and the network, and nothing
//! else; the first administrator is created later on the dashboard with the
//! setup code the console shows. Every other disk is listed with what it
//! holds and left untouched: the installer reads their labels and never opens
//! them for writing. A disk that holds data is erased only after its serial
//! number is typed. Packages come from the signed repository on the medium.
//!
//! `--answers FILE` (or the QEMU firmware file
//! `opt/enzimos/server-answers`) installs without questions, for tests.

mod plan;

use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use enzimos_server_protocol::StorageDisk;
use plan::{Answers, Eligibility, Network, Plan};
use serde_json::Value;

/// The medium's description, written by the ISO builder.
const MEDIA: &str = "/opt/enzimos-server/media.json";
const MEDIA_KIND: &str = "enzimos-server-media";
const MEDIA_REPO: &str = "/opt/enzimos-server/repo";
const PACMAN_CONF: &str = "/opt/enzimos-server/pacman.conf";
const FW_CFG_ANSWERS: &str = "/sys/firmware/qemu_fw_cfg/by_name/opt/enzimos/server-answers/raw";
const TARGET: &str = "/mnt";
const LOG: &str = "/run/enzimos-server-installer.log";
/// Units the installed server starts.
const UNITS: [&str; 6] = [
    "enzimos-server-tpm-seal.service",
    "NetworkManager.service",
    "enzimos-server-api.service",
    "enzimos-server-console.service",
    "enzimos-server-full-access.service",
    "systemd-timesyncd.service",
];

fn log(line: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(LOG)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn say(line: &str) {
    println!("{line}");
    log(line);
}

/// Runs a program, logging its output; fails on a non-zero exit.
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    run_input(program, args, None)
}

fn run_input(program: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
    log(&format!("$ {program} {}", args.join(" ")));
    let mut child = Command::new(program)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("{program}: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("{program}: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    log(&stdout);
    log(&stderr);
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!(
            "{program} failed: {}",
            stderr.lines().last().unwrap_or("no message")
        ))
    }
}

/// Disk names with anything mounted on them or their partitions.
fn mounted_disks() -> Result<Vec<String>, String> {
    let listing = run(
        "lsblk",
        &["--json", "--tree", "--output", "NAME,MOUNTPOINTS"],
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
    Ok(listing["blockdevices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| any_mount(d))
        .filter_map(|d| d["name"].as_str().map(str::to_owned))
        .collect())
}

fn inventory() -> Result<Vec<(StorageDisk, bool)>, String> {
    let disks = enzimos_server_system::storage::inventory::gather(&Default::default())
        .map_err(|e| e.to_string())?;
    let mounted = mounted_disks()?;
    Ok(disks
        .into_iter()
        .map(|d| {
            let busy = mounted.contains(&d.disk.name);
            (d, busy)
        })
        .collect())
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.0} GB", bytes as f64 / 1e9)
}

fn ask(prompt: &str) -> String {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if matches!(std::io::stdin().lock().read_line(&mut line), Ok(0) | Err(_)) {
        say("\nNo more input; nothing was changed.");
        std::process::exit(1);
    }
    line.trim().to_owned()
}

/// Asks the person, one question at a time.
fn interview(disks: &[(StorageDisk, bool)]) -> Answers {
    say("\nenzimOS Server installer\n");
    say("Choose the boot disk. Only that disk is changed; every other disk is left untouched.\n");
    for (i, (d, mounted)) in disks.iter().enumerate() {
        let note = match plan::eligibility(d, *mounted) {
            Eligibility::Empty => "empty".to_owned(),
            Eligibility::HasData(holds) => format!("holds {holds}"),
            Eligibility::Refused(why) => format!("cannot be used: {why}"),
        };
        say(&format!(
            "  {}. {} {} · {} · serial {} · {note}",
            i + 1,
            d.disk.model,
            gigabytes(d.disk.size_bytes),
            d.disk.name,
            if d.disk.serial.is_empty() {
                "unknown"
            } else {
                &d.disk.serial
            }
        ));
    }
    let disk = loop {
        let n: usize = ask("\nBoot disk number: ").parse().unwrap_or(0);
        if let Some((d, mounted)) = n.checked_sub(1).and_then(|i| disks.get(i)) {
            if let Eligibility::Refused(why) = plan::eligibility(d, *mounted) {
                say(&format!("That disk cannot be used: {why}."));
                continue;
            }
            break d;
        }
        say(&format!("Type a number from 1 to {}.", disks.len()));
    };
    let erase = match plan::eligibility(disk, false) {
        Eligibility::HasData(holds) => {
            say(&format!(
                "\nThis disk holds {holds}. Installing erases it completely."
            ));
            Some(ask("Type the disk's serial number to erase it: "))
        }
        _ => None,
    };
    let hostname = loop {
        let typed = ask("\nServer name [tower]: ");
        match plan::hostname(if typed.is_empty() { "tower" } else { &typed }) {
            Ok(name) => break name,
            Err(e) => say(&e),
        }
    };
    let network = loop {
        let choice = ask("\nNetwork: 1. automatic (recommended)  2. fixed address [1]: ");
        if choice != "2" {
            break Network::Automatic;
        }
        let fixed = Network::Fixed {
            address: ask("Address with prefix, such as 192.168.2.20/24: "),
            gateway: ask("Gateway (router), such as 192.168.2.1: "),
            dns: ask("DNS servers, separated by spaces [the gateway]: ")
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        };
        match plan::check_network(&fixed) {
            Ok(()) => break fixed,
            Err(e) => say(&e),
        }
    };
    Answers {
        disk: disk.by_id.clone(),
        hostname,
        network,
        erase,
        after: None,
    }
}

fn review(plan: &Plan) -> bool {
    say("\nReview");
    say(&format!(
        "  Boot disk: {} {} ({}) — {}",
        plan.model,
        gigabytes(plan.size_bytes),
        plan.serial,
        match &plan.erases {
            Some(holds) => format!("ERASES {holds}"),
            None => "empty".into(),
        }
    ));
    say(&format!("  Server name: {}", plan.hostname));
    say(&format!(
        "  Network: {}",
        match &plan.network {
            Network::Automatic => "automatic".to_owned(),
            Network::Fixed { address, .. } => format!("fixed, {address}"),
        }
    ));
    say("  The computer will start from this disk from now on.");
    for disk in &plan.untouched {
        say(&format!(
            "  Left untouched: {} ({}) — {}",
            disk.model, disk.serial, disk.holds
        ));
    }
    loop {
        match parse_confirm(&ask("\nType INSTALL to begin (or CANCEL to stop): ")) {
            Some(go) => return go,
            None => say("  Please type INSTALL to begin, or CANCEL to stop."),
        }
    }
}

fn parse_confirm(answer: &str) -> Option<bool> {
    let trimmed = answer.trim();
    if trimmed.eq_ignore_ascii_case("install") {
        Some(true)
    } else if trimmed.eq_ignore_ascii_case("cancel")
        || trimmed.eq_ignore_ascii_case("quit")
        || trimmed.eq_ignore_ascii_case("no")
        || trimmed.eq_ignore_ascii_case("n")
    {
        Some(false)
    } else {
        None
    }
}

/// The disk at `plan.by_id` is still the reviewed one and nothing on it is
/// mounted.
fn recheck(plan: &Plan) -> Result<(), String> {
    let resolved = std::fs::canonicalize(&plan.by_id).map_err(|e| e.to_string())?;
    let disks = inventory()?;
    let (disk, mounted) = disks
        .iter()
        .find(|(d, _)| d.by_id == plan.by_id)
        .ok_or("the boot disk is gone")?;
    if resolved != Path::new(&plan.device)
        || disk.disk.serial != plan.serial
        || disk.disk.size_bytes != plan.size_bytes
        || *mounted
    {
        return Err("the boot disk changed since the review".into());
    }
    Ok(())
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

fn install(plan: &Plan, media: &Value) -> Result<(), String> {
    let packages: Vec<&str> = media["packages"]
        .as_array()
        .ok_or("the medium lists no packages")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    say("\nChecking the boot disk again…");
    recheck(plan)?;
    let device = plan.device.as_str();
    say("Partitioning the boot disk…");
    run_input(
        "sfdisk",
        &["--wipe", "always", "--wipe-partitions", "always", device],
        Some(plan::PARTITIONS),
    )?;
    run("udevadm", &["settle"])?;
    let (esp, system) = (plan::partition(device, 1), plan::partition(device, 2));
    run("mkfs.fat", &["-F", "32", "-n", "ESP", &esp])?;
    say("Encrypting the system partition…");
    encrypt(&system)?;
    let root = format!("/dev/mapper/{}", plan::ROOT_MAPPING);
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
        ],
    )?;
    std::fs::create_dir_all(format!("{TARGET}/boot")).map_err(|e| e.to_string())?;
    run(
        "mount",
        &["-o", "umask=0077", &esp, &format!("{TARGET}/boot")],
    )?;
    // The MOK manager lists files in directory order, and FAT keeps a file's
    // place when it is replaced: reserve the first one for the certificate.
    write("/boot/ENROLL_THIS_KEY.cer", "", 0o600)?;
    say("Installing the system (this takes a few minutes)…");
    let mut args = vec!["-C", PACMAN_CONF, TARGET];
    args.extend(&packages);
    run("pacstrap", &args)?;
    // pacstrap copies the medium's keyring; the installed system must not
    // keep trusting the media key for packages from anywhere.
    if let Some(signer) = media["signer"].as_str() {
        run(
            "pacman-key",
            &[
                "--gpgdir",
                &format!("{TARGET}/etc/pacman.d/gnupg"),
                "--delete",
                signer,
            ],
        )?;
    }
    let uuid = |device: &str| {
        run("blkid", &["-s", "UUID", "-o", "value", device]).map(|u| u.trim().to_owned())
    };
    write(
        "/etc/fstab",
        &plan::fstab(&uuid(&root)?, &uuid(&esp)?),
        0o644,
    )?;
    // Initialize exactly once on the new boot disk. No upgrade or
    // service restart is permitted to recreate a missing decision log.
    let intents = format!("{TARGET}{}", plan::INTENTS);
    run("chmod", &["0700", &intents])?;
    let sub = run("btrfs", &["inspect-internal", "rootid", &intents])?;
    let (spec, service, lvm) = plan::storage_config(&uuid(&root)?, sub.trim())?;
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
    say("Setting up updates…");
    set_up_updates()?;
    say("Setting up the server…");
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
    write("/etc/locale.conf", "LANG=C.UTF-8\n", 0o644)?;
    let _ = std::fs::remove_file(format!("{TARGET}/etc/localtime"));
    std::os::unix::fs::symlink("/usr/share/zoneinfo/UTC", format!("{TARGET}/etc/localtime"))
        .map_err(|e| e.to_string())?;
    if let Some(profile) = plan::connection(&plan.network) {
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
    say("Making the disk bootable…");
    make_bootable(plan, &system)?;
    say("Protecting the disk key…");
    let protection = protect(&system)?;
    if let Some(fingerprint) = owner_fingerprint() {
        say(&format!(
            "\nWith Secure Boot on, the first start shows the blue MOK manager. Choose\n\
             \"Enroll key from disk\", pick ENROLL_THIS_KEY.cer on the boot disk, and\n\
             check that its fingerprint is\n  {fingerprint}\nWith Secure Boot off, nothing is needed."
        ));
    }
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
    run("umount", &["-R", TARGET])?;
    run("cryptsetup", &["close", plan::ROOT_MAPPING])?;
    show_recovery_key(&protection);
    Ok(())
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
fn make_bootable(plan: &Plan, system: &str) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let uuid = run("cryptsetup", &["luksUUID", system])?;
    write(
        "/etc/kernel/cmdline",
        &plan::kernel_options(uuid.trim()),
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
    // Firmware that keeps no entry starts the fallback path instead.
    // efibootmgr wants the disk's own node, not a /dev/disk/by-id link.
    let disk = std::fs::canonicalize(&plan.device)
        .map_or_else(|_| plan.device.clone(), |p| p.display().to_string());
    match run(
        "efibootmgr",
        &[
            "--create",
            "--disk",
            &disk,
            "--part",
            "1",
            "--label",
            "enzimOS Server",
            "--loader",
            "\\EFI\\enzimos\\shimx64.efi",
        ],
    ) {
        Ok(entries) => {
            let entry = entries
                .lines()
                .find(|l| l.contains("enzimOS Server"))
                .unwrap_or("none listed");
            say(&format!("Firmware boot entry: {}", entry.trim()));
        }
        // The fallback path still starts the server.
        Err(e) => say(&format!(
            "No firmware boot entry ({e}); the server starts from the fallback path."
        )),
    }
    Ok(())
}

/// The system partition's temporary key, used only while installing: the
/// installer replaces it with a recovery key and the TPM, then wipes it.
const INSTALL_KEY: &str = "/run/enzimos-server-install.key";

fn encrypt(system: &str) -> Result<(), String> {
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
            "enzimos-server",
            "--key-file",
            INSTALL_KEY,
            system,
        ],
    )?;
    run(
        "cryptsetup",
        &[
            "open",
            "--key-file",
            INSTALL_KEY,
            system,
            plan::ROOT_MAPPING,
        ],
    )?;
    Ok(())
}

/// How the disk key is protected once installed.
struct Protection {
    recovery_key: String,
    tpm: bool,
}

/// Adds the recovery key and, with a TPM, a key the TPM releases to this
/// server's own signed kernel images; then wipes the temporary key. The
/// first start binds the TPM key to the boot chain (PCR 7) as well.
fn protect(system: &str) -> Result<Protection, String> {
    // Not through run(): its output is logged, and the log is kept.
    let output = Command::new("systemd-cryptenroll")
        .args(["--unlock-key-file", INSTALL_KEY, "--recovery-key", system])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("systemd-cryptenroll: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let recovery_key = match plan::recovery_key(&text) {
        Some(key) if output.status.success() => key,
        _ => return Err("the recovery key could not be added".into()),
    };
    log("recovery key added");
    let tpm = Path::new("/dev/tpmrm0").exists();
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
    Ok(Protection { recovery_key, tpm })
}

/// The recovery key, once, on screen only: it is never written to the log.
fn show_recovery_key(protection: &Protection) {
    println!(
        "\nThe system partition is encrypted. Its recovery key unlocks it if the TPM can't:\n\n    {}\n",
        protection.recovery_key
    );
    if protection.tpm {
        println!("The TPM unlocks it at every start, as long as the boot chain is unchanged.");
    } else {
        println!("This computer has no TPM: type the recovery key at every start.");
    }
    println!(
        "Write the recovery key down and keep it away from the server. It is not shown again."
    );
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

fn media() -> Result<Value, String> {
    let text = std::fs::read_to_string(MEDIA)
        .map_err(|_| "This is not an enzimOS Server installer medium.".to_owned())?;
    let media: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if media["kind"] != MEDIA_KIND || media["schema"] != 1 {
        return Err("This medium is not an enzimOS Server installer medium.".into());
    }
    Ok(media)
}

fn answers_file(args: &[String]) -> Result<Option<Answers>, String> {
    let path = match args {
        [flag, path] if flag == "--answers" => path.clone(),
        [] if Path::new(FW_CFG_ANSWERS).exists() => FW_CFG_ANSWERS.to_owned(),
        [] => return Ok(None),
        _ => return Err("usage: enzimos-server-installer [--answers FILE]".into()),
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{path}: {e}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = (|| {
        if !effective_root() {
            return Err("The installer must run as root.".to_owned());
        }
        let media = media()?;
        if !Path::new("/sys/firmware/efi").is_dir() {
            return Err(
                "This computer started the installer without UEFI. enzimOS Server needs UEFI; \
                 turn it on in the firmware settings."
                    .into(),
            );
        }
        let (secure, lockdown) = enzimos_server_system::boot::current();
        say(&enzimos_server_system::boot::describe(
            secure,
            lockdown.as_deref(),
        ));
        let unattended = answers_file(&args)?;
        let disks = inventory()?;
        if disks.is_empty() {
            return Err("No disks were found.".into());
        }
        let answers = match &unattended {
            Some(answers) => answers.clone(),
            None => interview(&disks),
        };
        let plan = plan::plan(&disks, &answers)?;
        log(&serde_json::to_string(&plan).unwrap_or_default());
        if unattended.is_none() && !review(&plan) {
            return Err("Nothing was changed.".into());
        }
        install(&plan, &media)?;
        say("\nenzimOS Server is installed.");
        Ok(answers.after)
    })();
    match result {
        Ok(after) => {
            match after.as_deref() {
                Some("poweroff") => {
                    let _ = Command::new("systemctl").arg("poweroff").status();
                }
                Some("reboot") => {
                    let _ = Command::new("systemctl").arg("reboot").status();
                }
                _ => {
                    ask(
                        "Press Enter to restart. Remove the installer medium once the screen goes dark.",
                    );
                    let _ = Command::new("systemctl").arg("reboot").status();
                }
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            say(&format!("\n{message}"));
            say(&format!("The installer's log is {LOG}."));
            if std::io::stdin().is_terminal() {
                say("To start again, run enzimos-server-installer.");
            }
            ExitCode::FAILURE
        }
    }
}

fn effective_root() -> bool {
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
mod confirm_tests {
    use super::parse_confirm;

    #[test]
    fn confirm_accepts_case_insensitive_install_and_retries_other_input() {
        assert_eq!(parse_confirm("INSTALL"), Some(true));
        assert_eq!(parse_confirm("install"), Some(true));
        assert_eq!(parse_confirm("  Install  "), Some(true));
        assert_eq!(parse_confirm("cancel"), Some(false));
        assert_eq!(parse_confirm("NO"), Some(false));
        assert_eq!(parse_confirm("instal"), None);
        assert_eq!(parse_confirm(""), None);
    }
}
