//! Every execution gets its own transient service. systemd-run receives
//! only fixed options and server-generated IDs, never script text.
use super::scripts::{Script, id};
use super::{DIR, Guard, Mode, now};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

const PREVIEW: &str = r#"set -eu
source=/srv/pools/media
destination=/srv/pools/backup
mountpoint -q "$source"
mountpoint -q "$destination"
rsync -a --dry-run --itemize-changes -- "$source/" "$destination/""#;
const LIMIT: usize = 128 * 1024;
#[derive(Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub script: String,
    mode: Mode,
    dry_run: bool,
    actor: String,
    digest: String,
    pub(super) trigger: String,
    pub(super) started: i64,
    pub status: String,
    output: String,
    truncated: bool,
}
#[derive(Default, Serialize, Deserialize)]
pub struct History {
    pub runs: Vec<Run>,
}

impl History {
    pub fn load() -> io::Result<Self> {
        match fs::read(Path::new(DIR).join("runs.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| io::Error::other("Run history unavailable")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    pub(super) fn save(&self, g: &Guard) -> io::Result<()> {
        g.write("runs.json", self)
    }
    pub fn active(&self, script: &str) -> bool {
        self.runs
            .iter()
            .any(|r| r.script == script && r.status == "running")
    }
    fn claim(&mut self, script: &Script, actor: &str, trigger: &str) -> io::Result<String> {
        if self.active(&script.id)
            || self.runs.iter().filter(|r| r.status == "running").count() >= 4
        {
            return Err(io::Error::other("An automation job is already running"));
        }
        self.record(script, actor, trigger, "running")
    }

    pub(super) fn record(
        &mut self,
        script: &Script,
        actor: &str,
        trigger: &str,
        status: &str,
    ) -> io::Result<String> {
        let key = id()?;
        self.runs.insert(
            0,
            Run {
                id: key.clone(),
                script: script.id.clone(),
                mode: script.draft.mode.clone(),
                dry_run: script.draft.source == PREVIEW,
                actor: actor.into(),
                digest: script.digest(),
                trigger: trigger.into(),
                started: now(),
                status: status.into(),
                output: String::new(),
                truncated: false,
            },
        );
        let (mut same, mut total) = (0, 0);
        self.runs.retain(|r| {
            total += 1;
            if r.script == script.id {
                same += 1
            }
            r.status == "running" || (total <= 64 && (r.script != script.id || same <= 20))
        });
        Ok(key)
    }
}

fn report() -> io::Result<Vec<u8>> {
    use crate::storage::{POOL_ROOT, state::StateFiles, valid_name};
    let mounts = fs::read_to_string("/proc/self/mountinfo")?;
    let mut disks = vec![];
    let mut unavailable = vec![];
    let mut points = vec![("system".to_owned(), "/".to_owned())];
    let state = StateFiles::system()
        .durable_checked()
        .map_err(|_| io::Error::other("Storage unavailable"))?;
    for pool in state.pools {
        if valid_name(&pool.name) {
            points.push((pool.name.clone(), format!("{POOL_ROOT}/{}", pool.name)))
        }
    }
    for (name, path) in points {
        if mounts
            .lines()
            .any(|l| l.split_whitespace().nth(4) == Some(&path))
            && let Ok(stat) = nix::sys::statvfs::statvfs(path.as_str())
            && stat.blocks() > 0
        {
            let pct = u128::from(stat.blocks().saturating_sub(stat.blocks_free())) * 100
                / u128::from(stat.blocks());
            disks.push(json!({"name":name,"usedPercent":pct}));
        } else {
            unavailable.push(name)
        }
    }
    Ok(serde_json::to_vec(
        &json!({"schema":1,"capturedAt":now(),"disks":disks,"unavailable":unavailable}),
    )?)
}

pub struct Unit {
    pub cmd: Command,
    report: Option<std::path::PathBuf>,
    root: Option<tempfile::TempDir>,
}
impl Drop for Unit {
    fn drop(&mut self) {
        if let Some(path) = &self.report {
            let _ = fs::remove_file(path);
        }
    }
}
fn tz_env(zone: &str) -> String {
    if !zone.is_empty() && zone.len() <= 100 && jiff::tz::db().get(zone).is_ok() {
        format!("TZ={zone}")
    } else {
        "TZ=UTC".into()
    }
}

pub fn unit(key: &str, mode: &Mode, source: Option<&Path>, zone: &str) -> io::Result<Unit> {
    if !crate::operation::valid_id(key) {
        return Err(io::Error::other("Invalid run ID"));
    }
    let pty = source.is_none();
    let mut cmd = Command::new("/usr/bin/systemd-run");
    cmd.env_clear()
        .env("PATH", "/usr/bin")
        .args([
            "--quiet",
            "--collect",
            "--wait",
            "--service-type=exec",
            "--expand-environment=no",
            "--pipe",
        ])
        .arg(format!("--unit=enzimos-job-{key}"))
        .args([
            "-p",
            "KillMode=control-group",
            "-p",
            "TimeoutStopSec=5s",
            "-p",
            "TasksMax=64",
            "-p",
            "MemoryMax=512M",
            "-p",
            "CPUQuota=100%",
            "-p",
            "LimitCORE=0",
            "-p",
            "UMask=0077",
            "-p",
            "BindsTo=enzimos-server-system.service",
            "-p",
            if pty {
                "RuntimeMaxSec=1h"
            } else {
                "RuntimeMaxSec=15min"
            },
        ]);
    if let Some(path) = source {
        cmd.arg("-p").arg(format!(
            "BindReadOnlyPaths={}:/run/enzimos-approved",
            path.display()
        ));
    } else {
        cmd.args([
            "-p",
            "BindsTo=enzimos-server-api.service",
            "-p",
            "After=enzimos-server-api.service",
            // An interactive shell ignores SIGTERM.
            "-p",
            "SendSIGHUP=yes",
        ]);
    }
    let mut unit = Unit {
        cmd,
        report: None,
        root: None,
    };
    if *mode == Mode::Sandbox {
        let file = Path::new(DIR).join(format!("{key}.report"));
        fs::write(&file, report()?)?;
        unit.report = Some(file.clone());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444))?;
        // systemd creates mount points below this empty per-run root.
        // Keep it alive until the transient service exits.
        let root = tempfile::Builder::new()
            .prefix("enzimos-sandbox-")
            .tempdir_in("/run")?;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755))?;
        unit.cmd
            .arg("-p")
            .arg(format!("RootDirectory={}", root.path().display()));
        unit.root = Some(root);
        for property in [
            "DynamicUser=yes",
            "NoNewPrivileges=yes",
            "CapabilityBoundingSet=",
            "PrivateDevices=yes",
            "PrivateNetwork=yes",
            "PrivatePIDs=yes",
            "PrivateIPC=yes",
            "ProtectProc=invisible",
            "ProtectSystem=strict",
            "ProtectHome=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelLogs=yes",
            "ProtectKernelModules=yes",
            "ProtectControlGroups=yes",
            "RestrictNamespaces=yes",
            "RestrictSUIDSGID=yes",
            "RestrictAddressFamilies=~AF_UNIX AF_INET AF_INET6",
            "SystemCallFilter=@system-service",
            "SystemCallFilter=~@privileged @network-io",
            "SystemCallErrorNumber=EPERM",
            "MountAPIVFS=yes",
            "TemporaryFileSystem=/tmp:rw,size=32M,nosuid,nodev",
            "BindReadOnlyPaths=/usr /usr/lib:/lib /usr/lib:/lib64 /usr/bin:/bin",
            "WorkingDirectory=/tmp",
        ] {
            unit.cmd.args(["-p", property]);
        }
        unit.cmd
            .arg("-p")
            .arg(format!("BindReadOnlyPaths={}:/report.json", file.display()));
    } else {
        unit.cmd.arg("--slice=enzimos-fullaccess.slice");
    }
    let tz = tz_env(zone);
    unit.cmd.args([
        "--",
        "/usr/bin/env",
        "-i",
        "PATH=/usr/bin",
        "HISTFILE=/dev/null",
        "TERM=xterm-256color",
        "LANG=C.UTF-8",
        &tz,
        "/usr/bin/bash",
        "--noprofile",
        "--norc",
    ]);
    Ok(unit)
}

fn capture(mut input: impl Read) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    let mut truncated = false;
    while let Ok(n) = input.read(&mut buf) {
        if n == 0 {
            break;
        }
        let keep = n.min(LIMIT - bytes.len());
        bytes.extend_from_slice(&buf[..keep]);
        truncated |= keep < n;
    }
    (bytes, truncated)
}

pub fn start(guard: &Guard, s: &Script, actor: &str, trigger: &str) -> io::Result<String> {
    let mut history = History::load()?;
    let key = history.claim(s, actor, trigger)?;
    // A unit can read one completed immutable revision. The launch pipe
    // carries only a one-byte release token, never shell source.
    let mut staged = tempfile::Builder::new()
        .prefix(".revision-")
        .tempfile_in(DIR)?;
    staged.write_all(s.draft.source.as_bytes())?;
    staged.as_file().sync_all()?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o444))?;
    let staged = staged.into_temp_path();
    let digest = format!("{:x}", Sha256::digest(s.draft.source.as_bytes()));
    let mut unit = unit(&key, &s.draft.mode, Some(&staged), &s.draft.zone)?;
    // No interpreter receives user input before the claim is durable.
    guard.audit(actor, trigger, &s.digest(), "claimed")?;
    history.save(guard)?;
    let child = unit
        .cmd
        .args([
            "-c",
            r#"set -eu
hash=$(/usr/bin/sha256sum /run/enzimos-approved)
[[ ${hash%% *} == "$1" ]]
printf R
read -r -N 1 release
[[ $release == Y ]]
exec /usr/bin/bash --noprofile --norc /run/enzimos-approved </dev/null 2>&1"#,
            "approved-script",
            &digest,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            history.runs[0].status = "launch failed".into();
            history.save(guard)?;
            return Err(e);
        }
    };
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    let run = key.clone();
    let script = s.clone();
    let epoch = guard.state.epoch();
    let scheduled = trigger == "cron";
    std::thread::spawn(move || {
        let mut marker = [0];
        let ready = stdout.read_exact(&mut marker).is_ok() && marker == *b"R";
        let writer = std::thread::spawn(move || {
            let _staged = staged;
            if !ready {
                return Err(io::Error::other("Unit unavailable"));
            }
            let guard = Guard::open()?;
            let mut lib = super::Library::load()?;
            let current = lib.current(&script.id, &script.generation)?;
            if current.digest() != script.digest()
                || (script.draft.mode == Mode::Root
                    && (!guard.state.enabled() || epoch != guard.state.epoch()))
            {
                return Err(io::Error::other("Approval revoked"));
            }
            if (scheduled || script.draft.mode == Mode::Root) && !crate::update::automation_ready()
            {
                return Err(io::Error::other("Recovery pending"));
            }
            let sent = stdin.write_all(b"Y");
            drop(guard);
            sent
        });
        let (bytes, truncated) = capture(stdout);
        let status = child.wait();
        let delivered = matches!(writer.join(), Ok(Ok(())));
        drop(unit);
        if let Ok(g) = Guard::open()
            && let Ok(mut h) = History::load()
            && let Some(row) = h.runs.iter_mut().find(|r| r.id == run)
        {
            row.output = String::from_utf8_lossy(&bytes).into_owned();
            row.truncated = truncated;
            row.status = match status {
                Ok(code) if delivered => format!("exit {}", code.code().unwrap_or(-1)),
                _ => "launch failed".into(),
            };
            let _ = g.audit(&row.actor, &row.trigger, &row.digest, &row.status);
            let _ = h.save(&g);
        }
    });
    Ok(key)
}

fn control(args: &[&str]) -> io::Result<std::process::Output> {
    Command::new("/usr/bin/timeout")
        .args(["--foreground", "-k", "1", "8", "/usr/bin/systemctl"])
        .args(args)
        .output()
}
fn unit_name(key: &str) -> io::Result<String> {
    if !crate::operation::valid_id(key) {
        return Err(io::Error::other("Invalid run ID"));
    }
    Ok(format!("enzimos-job-{key}.service"))
}
pub fn active(key: &str) -> io::Result<bool> {
    Ok(control(&["is-active", "--quiet", &unit_name(key)?])?
        .status
        .success())
}
fn managed() -> io::Result<Vec<String>> {
    let out = control(&[
        "list-units",
        "--all",
        "--plain",
        "--no-legend",
        "--no-pager",
        "enzimos-job-*.service",
    ])?;
    if !out.status.success() {
        return Err(io::Error::other("Cannot enumerate automation units"));
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| {
            line.split_whitespace()
                .next()
                .and_then(|n| n.strip_prefix("enzimos-job-"))
                .and_then(|n| n.strip_suffix(".service"))
                .filter(|id| crate::operation::valid_id(id))
                .map(String::from)
                .ok_or_else(|| io::Error::other("Unknown automation unit"))
        })
        .collect()
}
fn empty(unit: &str) -> io::Result<bool> {
    for slice in ["system.slice", "enzimos.slice/enzimos-fullaccess.slice"] {
        let file = Path::new("/sys/fs/cgroup")
            .join(slice)
            .join(unit)
            .join("cgroup.events");
        match fs::read_to_string(file) {
            Ok(events) if events.lines().any(|l| l == "populated 0") => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Ok(_) => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}
pub fn stop(key: &str) -> io::Result<()> {
    let name = unit_name(key)?;
    let result = control(&["stop", &name])?;
    if (!result.status.success() && managed()?.iter().any(|id| id == key))
        || !empty(&name)?
        || active(key)?
    {
        return Err(io::Error::other("Automation unit has not stopped"));
    }
    Ok(())
}
pub fn stop_orphans() -> io::Result<()> {
    for key in managed()? {
        stop(&key)?;
    }
    Ok(())
}
pub fn stop_root() -> io::Result<()> {
    if !control(&["stop", "enzimos-fullaccess.slice"])?
        .status
        .success()
    {
        return Err(io::Error::other("Could not stop full access"));
    }
    let path = "/sys/fs/cgroup/enzimos.slice/enzimos-fullaccess.slice/cgroup.events";
    match fs::read_to_string(path) {
        Ok(events) if events.lines().any(|l| l == "populated 0") => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(io::Error::other("Full access processes are still stopping")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, tz_env, unit};

    #[test]
    fn drains_excess_without_growing_output() {
        let (bytes, truncated) = super::capture(&vec![42; super::LIMIT + 10][..]);
        assert!(truncated);
        assert_eq!(bytes.len(), super::LIMIT);
    }

    #[test]
    fn sets_tz_from_configured_zone_with_utc_fallback() {
        assert_eq!(tz_env("Europe/Berlin"), "TZ=Europe/Berlin");
        assert_eq!(tz_env("America/New_York"), "TZ=America/New_York");
        assert_eq!(tz_env(""), "TZ=UTC");
        assert_eq!(tz_env("Not/A_Zone"), "TZ=UTC");

        let u = unit("0123456789abcdef0123456789abcdef", &Mode::Root, None, "Europe/Berlin").unwrap();
        let args: Vec<_> = u
            .cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "TZ=Europe/Berlin"), "{args:?}");
    }
}
