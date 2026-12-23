//! Proves that the unit's file system, rights and network are the expected ones
//! before any vendor code runs. It compares with a list of what may be there, so
//! something nobody thought of stops the start instead of going unnoticed.
use std::{collections::BTreeMap, fs};

/// What the unit binds or covers read-only.
const READ_ONLY: &[&str] = &[
    "/",
    "/etc/ca-certificates",
    "/etc/ssl",
    "/lib64",
    "/program",
    "/run/bridge",
    "/root",
    "/run/egress.sock",
    // Empty: they would show serial numbers and the names of pools and volumes.
    "/sys/devices",
    "/sys/firmware",
    "/sys/fs/btrfs",
    "/usr/lib",
];
/// What is left of /sys, read-only. With `ProtectControlGroups=strict`
/// it doesn't show other services, and the rest here is for root only.
const HARDWARE: &[&str] = &[
    "/sys",
    "/sys/fs/bpf",
    "/sys/fs/cgroup",
    "/sys/fs/fuse/connections",
    "/sys/fs/pstore",
    "/sys/kernel/config",
    "/sys/kernel/debug",
    "/sys/kernel/security",
    "/sys/kernel/tracing",
];
/// Mounts systemd makes itself. The files in /dev are the harmless ones of `PrivateDevices=`.
const SYSTEM: &[&str] = &[
    "/dev",
    "/dev/full",
    "/dev/hugepages",
    "/dev/mqueue",
    "/dev/null",
    "/dev/pts",
    "/dev/random",
    "/dev/tty",
    "/dev/urandom",
    "/dev/zero",
    "/proc",
    "/run",
    "/usr/lib/modules",
];
const WRITABLE: &[&str] = &["/dev/shm", "/tmp", "/var/tmp"];

/// Every difference, as text for the log. Empty means the room is right.
pub fn differences(own_folder: &str, user: u32) -> Vec<String> {
    let mut wrong = Vec::new();
    folders(own_folder, &mut wrong);
    match fs::read_to_string("/proc/self/mountinfo") {
        Ok(table) => mounts(&table, own_folder, &mut wrong),
        Err(e) => wrong.push(format!("mounts: {e}")),
    }
    // systemd makes /run writable, but only for root.
    if rustix::fs::access("/run", rustix::fs::Access::WRITE_OK).is_ok() {
        wrong.push("folder /run: writable".into());
    }
    rights(user, &mut wrong);
    match fs::read_to_string("/proc/self/net/dev") {
        Ok(text) => {
            let devices: Vec<_> = text
                .lines()
                .skip(2)
                .filter_map(|l| l.split(':').next())
                .map(str::trim)
                .collect();
            if devices != ["lo"] {
                wrong.push(format!("network: {devices:?}"));
            }
        }
        Err(e) => wrong.push(format!("network: {e}")),
    }
    wrong
}

fn folders(own_folder: &str, wrong: &mut Vec<String>) {
    let mut expected: BTreeMap<String, Vec<&str>> = [
        (
            "/",
            vec![
                "dev", "etc", "lib", "lib64", "proc", "program", "root", "run", "sys", "tmp",
                "usr", "var",
            ],
        ),
        ("/etc", vec!["ca-certificates", "ssl"]),
        ("/usr", vec!["lib"]),
        ("/run", vec!["bridge", "egress.sock"]),
        ("/var", vec!["lib", "tmp"]),
    ]
    .map(|(folder, names)| (folder.to_owned(), names))
    .into();
    let mut above = "/var/lib".to_owned();
    for part in own_folder.trim_start_matches("/var/lib/").split('/') {
        expected.insert(above.clone(), vec![part]);
        above = format!("{above}/{part}");
    }
    for (folder, names) in expected {
        let found = fs::read_dir(&folder).and_then(|entries| {
            let mut found = entries
                .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
                .collect::<std::io::Result<Vec<_>>>()?;
            found.sort();
            Ok(found)
        });
        match found {
            Ok(found) if found == names => {}
            Ok(found) => wrong.push(format!("folder {folder}: {found:?}")),
            Err(e) => wrong.push(format!("folder {folder}: {e}")),
        }
    }
}

fn mounts(table: &str, own_folder: &str, wrong: &mut Vec<String>) {
    let mut missing: Vec<&str> = READ_ONLY
        .iter()
        .chain(WRITABLE)
        .copied()
        .chain([own_folder])
        .collect();
    for line in table.lines() {
        let mut fields = line.split(' ').skip(4);
        let (Some(at), Some(options)) = (fields.next(), fields.next()) else {
            wrong.push("mounts: unreadable".into());
            continue;
        };
        let has = |option| options.split(',').any(|o| o == option);
        missing.retain(|m| *m != at);
        let right = if READ_ONLY.contains(&at) || HARDWARE.contains(&at) {
            has("ro")
        } else if WRITABLE.contains(&at) || at == own_folder {
            has("noexec") && has("nosuid") && has("nodev")
        } else {
            SYSTEM.contains(&at)
        };
        if !right {
            wrong.push(format!("mount {at}: {options}"));
        }
    }
    wrong.extend(missing.iter().map(|m| format!("mount {m}: missing")));
}

fn rights(user: u32, wrong: &mut Vec<String>) {
    let status = match fs::read_to_string("/proc/self/status") {
        Ok(status) => status,
        Err(e) => return wrong.push(format!("status: {e}")),
    };
    let same = format!("{user} {user} {user} {user}");
    let none = "0000000000000000";
    let expected = [
        ("Pid", "1"),
        ("Uid", &same),
        ("Gid", &same),
        ("CapInh", none),
        ("CapPrm", none),
        ("CapEff", none),
        ("CapBnd", none),
        ("CapAmb", none),
        ("NoNewPrivs", "1"),
        ("Seccomp", "2"),
    ];
    let value = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .map(|v| v.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    if user == 0 {
        wrong.push("user: root".into());
    }
    for (name, right) in expected {
        let found = value(name);
        if found.as_deref() != Some(right) {
            wrong.push(format!("{name}: {found:?}"));
        }
    }
    let groups = value("Groups");
    if !groups
        .as_ref()
        .is_some_and(|g| g.is_empty() || *g == user.to_string())
    {
        wrong.push(format!("Groups: {groups:?}"));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_mount_that_is_not_on_the_list_is_a_difference() {
        let own = "/var/lib/enzimos-server-agents/1/codex";
        let line = |at: &str, options: &str| format!("1 1 0:1 / {at} {options} - tmpfs tmpfs rw\n");
        let mut right = String::new();
        for at in super::READ_ONLY {
            right += &line(at, "ro,nosuid");
        }
        for at in super::WRITABLE.iter().chain([&own]) {
            right += &line(at, "rw,nosuid,nodev,noexec");
        }
        let differences = |table: &str| {
            let mut wrong = Vec::new();
            super::mounts(table, own, &mut wrong);
            wrong.len()
        };
        assert_eq!(differences(&right), 0);
        assert_eq!(
            differences(&(right.clone() + &line("/etc/ssl/more", "ro"))),
            1
        );
        assert_eq!(differences(&right.replace("/usr/lib ro", "/usr/lib rw")), 1);
        assert_eq!(
            differences(&right.replace(
                &(own.to_owned() + " rw,nosuid,nodev,noexec"),
                &(own.to_owned() + " rw,nosuid,nodev")
            )),
            1
        );
        assert_eq!(
            differences(&right.replace("/run/egress.sock", "/dev/null")),
            1
        );
    }
}
