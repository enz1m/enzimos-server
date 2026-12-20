//! Only the reviewed input inode and the new, unpublished disk enter the converter.
use super::{guard::library_file, media};
use crate::operation::Refusal;
use enzimos_server_protocol::{VmConfig, VmDiskSource, VmImageFormat};
use enzimos_server_vms::{layout::VmPaths, names::disk_format};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    process::{Command, Stdio},
};

const INSPECT_LIMIT: &str = "30s";
const CONVERT_LIMIT: &str = "2h";
const MAX_INFO: u64 = 1024 * 1024;

// Supervise the outer sandbox. Its PID namespace and --die-with-parent
// also terminate the converter when the supervisor kills the launcher.
fn supervised(limit: &str, program: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/timeout");
    cmd.env_clear().args(["--kill-after=5s", limit, program]);
    cmd
}
fn checked(cmd: &mut Command, phase: &str) -> Result<Vec<u8>, Refusal> {
    let mut child = cmd
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| invalid())?;
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped")
        .take(MAX_INFO + 1)
        .read_to_end(&mut data);
    if read.is_err() || data.len() as u64 > MAX_INFO {
        // Closing the read end stops a writer. Keep the supervisor alive to reap it.
        let _ = child.wait();
        return Err(invalid());
    }
    let status = child.wait().map_err(|_| invalid())?;
    if matches!(status.code(), Some(124 | 137)) || status.code().is_none() {
        return Err(Refusal(
            "vm-create-failed",
            format!("Disk image {phase} timed out."),
        ));
    }
    if !status.success() {
        return Err(invalid());
    }
    Ok(data)
}
fn valid_source(file: &File) -> bool {
    file.metadata().is_ok_and(|m| {
        m.is_file() && m.len() > 0 && m.len() <= enzimos_server_vms::layout::MAX_IMAGE_BYTES
    })
}

fn invalid() -> Refusal {
    Refusal(
        "vm-create-failed",
        "Use a standalone library disk image and a managed disk large enough for its virtual size."
            .into(),
    )
}
fn target(config: &VmConfig) -> Result<(&str, u64, VmImageFormat), Refusal> {
    let disk = config.disks.first().ok_or_else(invalid)?;
    let VmDiskSource::Volume { size_bytes, format } = disk.source else {
        return Err(invalid());
    };
    Ok((&disk.id, size_bytes, format))
}
pub(super) fn plan(name: &Value, config: &VmConfig) -> Result<Value, Refusal> {
    if name.is_null() {
        return Ok(Value::Null);
    }
    let name = name.as_str().ok_or_else(invalid)?;
    target(config)?;
    disk_format(name).ok_or_else(invalid)?;
    let hash = media::meta(name).sha256;
    if hash.len() != 64 {
        return Err(invalid());
    }
    Ok(json!({"name":name,"sha256":hash}))
}
pub(super) fn run(plan: &Value, config: &VmConfig, stage: &VmPaths) -> Result<(), Refusal> {
    let name = plan["name"].as_str().ok_or_else(invalid)?;
    let format = disk_format(name).ok_or_else(invalid)?;
    let (id, capacity, out) = target(config)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(library_file(name))
        .map_err(|_| invalid())?;
    if !valid_source(&file) {
        return Err(invalid());
    }
    let mut sha = Sha256::new();
    std::io::copy(&mut file, &mut sha).map_err(|_| invalid())?;
    if plan["sha256"] != format!("{:x}", sha.finalize()) {
        return Err(Refusal("plan-stale", "The disk image changed.".into()));
    }
    convert(
        &file,
        format,
        &stage.volume_path(id, out),
        match out {
            VmImageFormat::Raw => "raw",
            VmImageFormat::Qcow2 => "qcow2",
        },
        capacity,
    )
}
// Only the unpublished output changes owner. Restore it through the same
// open descriptor on both success and failure, before the VM can be published.
fn with_output(
    path: &str,
    uid: u32,
    run: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
    let file = File::open(path).map_err(|_| invalid())?;
    let old = file.metadata().map_err(|_| invalid())?;
    let mode = |bits| file.set_permissions(std::fs::Permissions::from_mode(bits));
    mode(0o600).map_err(|_| invalid())?;
    let result = fchown(&file, Some(uid), None)
        .map_err(|_| invalid())
        .and_then(|_| run());
    fchown(&file, Some(old.uid()), Some(old.gid()))
        .and_then(|_| mode(old.mode() & 0o7777))
        .map_err(|_| invalid())?;
    result
}

fn convert(file: &File, format: &str, path: &str, out: &str, capacity: u64) -> Result<(), Refusal> {
    // Text extent descriptors can reference other files. Only accept binary sparse VMDKs.
    if format == "vmdk" {
        use std::os::unix::fs::FileExt;
        let mut magic = [0; 4];
        file.read_exact_at(&mut magic, 0).map_err(|_| invalid())?;
        if &magic != b"KDMV" {
            return Err(invalid());
        }
    }

    let user = nix::unistd::User::from_name("enzimos-image")
        .ok()
        .flatten()
        .filter(|u| !u.uid.is_root() && u.gid.as_raw() != 0)
        .ok_or_else(invalid)?;
    let uid = user.uid.to_string();
    let gid = user.gid.to_string();
    let drop_identity = [
        "--",
        "/setpriv",
        "--no-new-privs",
        "--clear-groups",
        "--reuid",
        &uid,
        "--regid",
        &gid,
        "--bounding-set=-all",
        "--inh-caps=-all",
        "--ambient-caps=-all",
        "/qemu-img",
    ];
    let sandbox = |limit| {
        let mut c = supervised(limit, "/usr/bin/bwrap");
        c.stdin(file.try_clone().map_err(|_| invalid())?)
            .env_clear()
            .args([
                "--die-with-parent",
                // The root service must bind the pinned input through a
                // private library directory and open host zvol devices.
                // A new user namespace loses those host permissions before
                // bwrap sets up the mounts. Isolate the other namespaces
                // explicitly and drop every capability before qemu-img.
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-net",
                "--unshare-uts",
                "--unshare-cgroup-try",
                "--new-session",
                "--cap-drop",
                "ALL",
                // Only setpriv needs these, before it drops the bounding
                // set, supplementary groups and root identity.
                "--cap-add",
                "CAP_SETUID",
                "--cap-add",
                "CAP_SETGID",
                "--cap-add",
                "CAP_SETPCAP",
                "--ro-bind",
                "/usr/bin/setpriv",
                "/setpriv",
                "--ro-bind",
                "/usr/lib",
                "/usr/lib",
                // The service umask makes bwrap-created parents private.
                // Let the converter traverse this sandbox-only directory.
                "--chmod",
                "0755",
                "/usr",
                "--symlink",
                "usr/lib",
                "/lib",
                "--ro-bind",
                "/usr/lib64",
                "/lib64",
                "--ro-bind",
                "/usr/bin/qemu-img",
                "/qemu-img",
                "--dev",
                "/dev",
                "--ro-bind-fd",
                "0",
                "/input",
            ]);
        Ok::<_, Refusal>(c)
    };
    let info = checked(
        sandbox(INSPECT_LIMIT)?.args(drop_identity).args([
            "info",
            "-f",
            format,
            "--output=json",
            "/input",
        ]),
        "inspection",
    )?;
    let meta: Value = serde_json::from_slice(&info).map_err(|_| invalid())?;
    if !matches!(meta["virtual-size"].as_u64(),Some(size) if size>0 && size<=capacity)
        || meta.get("backing-filename").is_some()
        || meta.pointer("/format-specific/data/data-file").is_some()
    {
        return Err(invalid());
    }
    let bind = if path.starts_with("/dev/zvol/") {
        "--dev-bind"
    } else {
        "--bind"
    };
    with_output(path, user.uid.as_raw(), || {
        checked(
            sandbox(CONVERT_LIMIT)?
                .args([bind, path, "/output"])
                .args(drop_identity)
                .args([
                    "convert", "-n", "-f", format, "-O", out, "/input", "/output",
                ]),
            "conversion",
        )?;
        Ok(())
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_conversion_restores_output_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let path = tmp.path().to_str().unwrap();
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o640))
            .unwrap();
        let before = tmp.as_file().metadata().unwrap();
        let uid = if before.uid() == 0 {
            65534
        } else {
            before.uid()
        };
        let mut ran = false;
        assert!(
            with_output(path, uid, || {
                let m = tmp.as_file().metadata().unwrap();
                assert_eq!((m.uid(), m.mode() & 0o777), (uid, 0o600));
                ran = true;
                Err(invalid())
            })
            .is_err()
        );
        assert!(ran);
        let after = tmp.as_file().metadata().unwrap();
        assert_eq!(
            (after.uid(), after.gid(), after.mode()),
            (before.uid(), before.gid(), before.mode())
        );
    }
    #[test]
    fn input_size_limit() {
        let file = tempfile::tempfile().unwrap();
        assert!(!valid_source(&file));
        file.set_len(enzimos_server_vms::layout::MAX_IMAGE_BYTES)
            .unwrap();
        assert!(valid_source(&file));
        file.set_len(enzimos_server_vms::layout::MAX_IMAGE_BYTES + 1)
            .unwrap();
        assert!(!valid_source(&file));
    }
    #[test]
    fn subprocess_deadlines() {
        for phase in ["inspection", "conversion"] {
            let err = checked(
                supervised("0.1s", "/bin/sh").args(["-c", "exec /bin/sleep 20"]),
                phase,
            )
            .unwrap_err();
            assert_eq!(err.1, format!("Disk image {phase} timed out."));
        }
        assert!(
            checked(
                supervised("5s", "/bin/sh").args(["-c", "head -c 1048577 /dev/zero"]),
                "inspection"
            )
            .is_err()
        );
    }
    #[test]
    fn standalone_names() {
        for f in [
            "../disk.raw",
            ".image.raw",
            "test.iso",
            "a.qcow2/evil",
            "disk.zip",
        ] {
            assert_eq!(disk_format(f), None)
        }
        assert_eq!(disk_format("haos.img"), Some("raw"));
        assert_eq!(disk_format("disk.VHDX"), Some("vhdx"));
    }
    #[test]
    #[ignore = "requires isolated VM with bubblewrap and qemu-img"]
    fn guest_disk_conversion() {
        let tmp = tempfile::tempdir().unwrap();
        // A service-owned library is inaccessible to namespaced root.
        // Keep the outer temporary directory private to this test.
        let library = tempfile::tempdir_in(tmp.path()).unwrap();
        if nix::unistd::Uid::effective().is_root() {
            std::os::unix::fs::chown(library.path(), Some(65534), Some(65534)).unwrap();
        }
        std::fs::write(tmp.path().join("source"), vec![77; 1048576]).unwrap();
        let q = |a: &[&str]| {
            assert!(
                Command::new("qemu-img")
                    .current_dir(tmp.path())
                    .args(a)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        for format in ["raw", "vmdk", "vhdx", "qcow2"] {
            q(&["convert", "-f", "raw", "-O", format, "source", format]);
            let image = library.path().join(format);
            std::fs::rename(tmp.path().join(format), &image).unwrap();
            let file = File::open(image).unwrap();
            q(&["create", "-f", "qcow2", "dest", "2M"]);
            let dest = tmp.path().join("dest");
            assert!(convert(&file, format, dest.to_str().unwrap(), "qcow2", 512).is_err());
            convert(&file, format, dest.to_str().unwrap(), "qcow2", 2097152).unwrap();
            q(&["convert", "-O", "raw", "dest", "check"]);
            let bytes = std::fs::read(tmp.path().join("check")).unwrap();
            assert_eq!(bytes.len(), 2097152);
            assert!(bytes[..1048576].iter().all(|b| *b == 77));
            assert!(bytes[1048576..].iter().all(|b| *b == 0));
            let raw = tmp.path().join("output.raw");
            File::create(&raw).unwrap().set_len(2097152).unwrap();
            convert(&file, format, raw.to_str().unwrap(), "raw", 2097152).unwrap();
            assert!(std::fs::read(raw).unwrap() == bytes);
        }
        q(&[
            "create", "-f", "qcow2", "-b", "source", "-F", "raw", "linked",
        ]);
        assert!(
            convert(
                &File::open(tmp.path().join("linked")).unwrap(),
                "qcow2",
                tmp.path().join("dest").to_str().unwrap(),
                "qcow2",
                2097152
            )
            .is_err()
        );
    }
}
