//! The virtual machine of a sandbox: a Firecracker process in a jail, in a
//! systemd unit of its own.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, chown};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{CWD, FileType, Mode, OFlags, fstat, openat};
use serde_json::json;

use crate::command::{Refusal, run};
use crate::link::{self, TAP};
use crate::network::{Interface, Link, Range};
use crate::store::{Record, Settings, path};

const PROGRAMS: &str = "/usr/lib/enzimos-firecracker";
/// On a file system that allows device files, unlike `/run`.
const JAILS: &str = "/var/lib/enzimos-server-sandboxes/jail";
/// One word, because systemd would put `enzimos-sandboxes.slice` inside
/// `enzimos.slice`, where its weight wouldn't count against apps.
pub const SLICE: &str = "enzimos_sandboxes.slice";
const UNIT_PREFIX: &str = "enzimos-sandbox-";
/// Accounts for sandboxes start here, in a range systemd gives to nobody.
const FIRST_UID: u32 = 1_900_000_000;
/// What Firecracker needs beside the machine's own memory.
const OVERHEAD_MIB: u64 = 128;

const KERNEL_ARGUMENTS: &str = "root=/dev/vda rootfstype=squashfs ro \
    init=/usr/lib/enzimos-sandbox/init quiet loglevel=3 panic=1 systemd.show_status=0 \
    i8042.noaux i8042.nomux i8042.dumbkbd console=ttyS0 reboot=k";

pub fn uid(slot: u16) -> u32 {
    FIRST_UID + u32::from(slot)
}

fn unit(id: &str) -> String {
    format!("{UNIT_PREFIX}{id}.service")
}

fn control_group(id: &str) -> PathBuf {
    Path::new("/sys/fs/cgroup").join(SLICE).join(unit(id))
}

fn jail(id: &str) -> PathBuf {
    Path::new(JAILS).join("firecracker").join(id)
}

fn root(id: &str) -> PathBuf {
    jail(id).join("root")
}

/// Whether any process of the sandbox is left.
pub fn alive(id: &str) -> bool {
    control_group(id).exists()
}

/// Limits for all sandboxes together.
///
/// # Errors
///
/// When systemd refuses them.
pub fn limit_all(settings: &Settings) -> Result<(), Refusal> {
    let overhead = OVERHEAD_MIB * settings.max_running as u64;
    let memory = format!("MemoryMax={}M", settings.max_memory_mib + overhead);
    let cpus = format!("CPUQuota={}%", settings.max_cpus * 100);
    run(
        "systemctl",
        &["set-property", "--runtime", SLICE, &memory, &cpus],
    )
    .map(drop)
}

/// Starts the machine. Its network and the rules must be in place.
///
/// # Errors
///
/// When it doesn't start. [`end`] removes what is left.
pub fn start(
    settings: &Settings,
    record: &Record,
    interface: &Interface,
    link: Link,
    slot: u16,
) -> Result<(), Refusal> {
    let id = record.id.as_str();
    let uid = uid(slot);
    let root = root(id);
    remove_jail(id)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;

    let arguments = format!(
        "{KERNEL_ARGUMENTS} sandbox.address={}/{} sandbox.gateway={}",
        link.sandbox,
        Range::LINK_PREFIX,
        link.server
    );
    let drive = |name: &str, read_only: bool| {
        json!({
            "drive_id": name, "path_on_host": format!("/{name}"),
            "is_root_device": false, "is_read_only": read_only,
        })
    };
    let configuration = json!({
        "boot-source": { "kernel_image_path": "/kernel", "boot_args": arguments },
        "drives": [drive("image", true), drive("disk", false)],
        "machine-config": { "vcpu_count": record.cpus, "mem_size_mib": record.memory_mib },
        "network-interfaces": [{
            "iface_id": "network", "guest_mac": "06:00:00:00:00:02", "host_dev_name": TAP,
        }],
        "vsock": { "guest_cid": 3, "uds_path": "/vsock" },
        "entropy": {},
        "balloon": { "amount_mib": 0, "deflate_on_oom": true, "free_page_reporting": true },
    });
    let file = root.join("config.json");
    std::fs::write(&file, configuration.to_string())?;
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o444))?;

    let image = settings.image(&record.image);
    let disk = settings.folder.join(id).join("disk");
    chown(&disk, Some(uid), Some(uid))?;
    let mut binds = Vec::new();
    for (how, source, name) in [
        ("BindReadOnlyPaths", image.join("image.squashfs"), "image"),
        ("BindReadOnlyPaths", image.join("vmlinux"), "kernel"),
        ("BindPaths", disk, "disk"),
    ] {
        let target = root.join(name);
        std::fs::File::create(&target)?;
        binds.push(format!("{how}={}:{}", path(&source), path(&target)));
    }

    let unit = unit(id);
    let memory = format!("MemoryMax={}M", record.memory_mib + OVERHEAD_MIB);
    let namespace = link::namespace(interface);
    let (jailer, firecracker) = (
        format!("{PROGRAMS}/jailer"),
        format!("{PROGRAMS}/firecracker"),
    );
    let uid = uid.to_string();
    let mut args = vec![
        "--quiet",
        "--collect",
        "--service-type=exec",
        "--expand-environment=no",
        "--unit",
        &unit,
        "--slice",
        SLICE,
        "--description",
        "Sandbox for a coding agent",
    ];
    let limits = [
        memory.as_str(),
        "MemorySwapMax=0",
        "TasksMax=32",
        "LimitCORE=0",
        "OOMScoreAdjust=900",
        "OOMPolicy=kill",
        "NoNewPrivileges=yes",
        "PrivatePIDs=yes",
        "PrivateIPC=yes",
        "ProtectHostname=yes",
        "SystemCallArchitectures=native",
        "CapabilityBoundingSet=CAP_SYS_ADMIN CAP_SYS_CHROOT CAP_MKNOD CAP_CHOWN CAP_FOWNER \
         CAP_DAC_OVERRIDE CAP_SETUID CAP_SETGID CAP_SYS_RESOURCE",
        "DevicePolicy=closed",
        "DeviceAllow=/dev/kvm rwm",
        "DeviceAllow=/dev/net/tun rwm",
        "DeviceAllow=/dev/urandom rwm",
        // The jailer makes this file where the server has the device, but nothing opens it.
        "DeviceAllow=/dev/userfaultfd m",
        // The machine's console: whatever it says stays out of the journal.
        "StandardInput=null",
        "StandardOutput=null",
        "StandardError=journal",
        "SuccessExitStatus=SIGKILL",
    ];
    for property in limits.into_iter().chain(binds.iter().map(String::as_str)) {
        args.extend(["--property", property]);
    }
    args.extend([
        "--",
        &jailer,
        "--id",
        id,
        "--exec-file",
        &firecracker,
        "--uid",
        &uid,
        "--gid",
        &uid,
        "--chroot-base-dir",
        JAILS,
        "--netns",
        path(&namespace),
        "--",
        "--config-file",
        "/config.json",
        "--api-sock",
        "/api",
    ]);
    run("systemd-run", &args).map(drop)
}

/// Waits until the machine's SSH service answers.
///
/// # Errors
///
/// `start-failed` when the machine ends or needs longer than `most`.
pub fn wait_until_ready(id: &str, most: Duration) -> Result<(), Refusal> {
    let started = Instant::now();
    while alive(id) && started.elapsed() < most {
        if ssh_answers(id).unwrap_or(false) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(Refusal("start-failed", "the sandbox did not answer".into()))
}

fn ssh_answers(id: &str) -> std::io::Result<bool> {
    let mut stream = connect(id, "vsock")?;
    stream.write_all(b"CONNECT 22\n")?;
    let mut answer = Vec::new();
    let mut part = [0u8; 64];
    while answer.len() < 64 {
        let read = stream.read(&mut part)?;
        if read == 0 {
            break;
        }
        answer.extend(&part[..read]);
        if answer.starts_with(b"OK ") && answer.windows(5).any(|w| w == b"\nSSH-") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Asks the machine to shut down, like pressing its power button.
///
/// # Errors
///
/// When Firecracker doesn't take the request.
pub fn ask_to_stop(id: &str) -> std::io::Result<()> {
    let body = r#"{"action_type":"SendCtrlAltDel"}"#;
    let mut stream = connect(id, "api")?;
    write!(
        stream,
        "PUT /actions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut answer = [0u8; 12];
    stream.read_exact(&mut answer)?;
    if &answer == b"HTTP/1.1 204" {
        return Ok(());
    }
    Err(std::io::Error::other("refused"))
}

/// Connects to a socket in the jail. The folder belongs to the sandbox's
/// account, so the name could be a link to a socket of the server.
fn connect(id: &str, socket: &str) -> std::io::Result<UnixStream> {
    let nowhere_else = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = openat(
        CWD,
        root(id),
        nowhere_else | OFlags::DIRECTORY,
        Mode::empty(),
    )?;
    let socket = openat(&folder, socket, nowhere_else, Mode::empty())?;
    if FileType::from_raw_mode(fstat(&socket)?.st_mode) != FileType::Socket {
        return Err(std::io::Error::other("not a socket"));
    }
    let stream = UnixStream::connect(format!("/proc/self/fd/{}", socket.as_raw_fd()))?;
    let patience = Some(Duration::from_millis(500));
    stream.set_read_timeout(patience)?;
    stream.set_write_timeout(patience)?;
    Ok(stream)
}

/// Ends the machine at once.
///
/// # Errors
///
/// When a process of it is still there after five seconds.
pub fn end(id: &str) -> Result<(), Refusal> {
    let kill = control_group(id).join("cgroup.kill");
    for _ in 0..500 {
        if !alive(id) {
            return remove_jail(id);
        }
        let _ = std::fs::write(&kill, "1");
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(Refusal("stop-failed", format!("sandbox {id} doesn't end")))
}

fn remove_jail(id: &str) -> Result<(), Refusal> {
    match std::fs::remove_dir_all(jail(id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Every sandbox that has a process, or a jail left over.
pub fn remains() -> Vec<String> {
    let names = |path: &Path| -> Vec<String> {
        std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    };
    let mut ids: Vec<String> = names(&Path::new("/sys/fs/cgroup").join(SLICE))
        .iter()
        .filter_map(|n| n.strip_prefix(UNIT_PREFIX)?.strip_suffix(".service"))
        .map(str::to_owned)
        .chain(names(&Path::new(JAILS).join("firecracker")))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}
