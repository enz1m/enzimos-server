//! Shared by the local root console and ServerSystem1. Never serialize
//! this state into an API response or include it in a settings export.
use crate::totp;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub const DIR: &str = "/var/lib/enzimos-server-automation";
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    epoch: u128,
    seed: Option<[u8; 20]>,
    last_step: i64,
    blocked_until: i64,
    failures: u32,
}

impl Authority {
    pub fn enabled(&self) -> bool {
        self.seed.is_some()
    }
    pub fn epoch(&self) -> u128 {
        self.epoch
    }
    fn revoke(&mut self) -> io::Result<()> {
        self.seed = None;
        let mut epoch = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut epoch)?;
        self.epoch = u128::from_le_bytes(epoch);
        Ok(())
    }
    fn verify(&mut self, code: &str, now: i64) -> bool {
        if now < self.blocked_until || now <= 0 {
            return false;
        }
        let Some(seed) = self.seed.as_ref() else {
            return false;
        };
        if let Some(step) = totp::matching_step(seed, code, now)
            && step > self.last_step
        {
            self.last_step = step;
            self.failures = 0;
            self.blocked_until = 0;
            true
        } else {
            self.failures = self.failures.saturating_add(1);
            self.blocked_until = now.saturating_add(1 << self.failures.min(9));
            false
        }
    }
}

fn mounted(info: &str) -> bool {
    let mut system = None;
    let mut grants = None;
    for line in info.lines() {
        let Some((head, tail)) = line.split_once(" - ") else {
            continue;
        };
        let fields: Vec<_> = head.split_whitespace().collect();
        if fields.len() < 6 {
            continue;
        }
        match fields[4] {
            "/" if tail.starts_with("btrfs ") && fields[3] == "/@" => {
                system = tail.split_whitespace().nth(1)
            }
            DIR if tail.starts_with("btrfs ")
                && fields[3] == "/@automation"
                && fields[5].split(',').any(|o| o == "rw") =>
            {
                grants = tail.split_whitespace().nth(1)
            }
            DIR | "/" => return false,
            _ => {}
        }
    }
    system.is_some() && system == grants
}

pub struct Guard {
    _lock: File,
    pub state: Authority,
}
impl Guard {
    pub fn open() -> io::Result<Self> {
        let meta = fs::symlink_metadata(DIR)?;
        if !meta.is_dir()
            || meta.uid() != 0
            || meta.mode() & 0o077 != 0
            || !mounted(&fs::read_to_string("/proc/self/mountinfo")?)
        {
            return Err(io::Error::other("automation storage unavailable"));
        }
        let lock = File::open(DIR)?;
        lock.lock()?;
        let state = match fs::read(Path::new(DIR).join("authority.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| io::Error::other("invalid automation authority"))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Authority::default(),
            Err(e) => return Err(e),
        };
        Ok(Self { _lock: lock, state })
    }
    fn persist(&self) -> io::Result<()> {
        self.write("authority.json", &self.state)
    }
    pub(super) fn write(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        let dir = Path::new(DIR);
        let tmp = dir.join(".automation.tmp");
        let mut f = OpenOptions::new()
            .write(true)
            .truncate(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec(value)?)?;
        f.sync_all()?;
        fs::rename(tmp, dir.join(name))?;
        self._lock.sync_all()
    }
    pub(super) fn audit(
        &self,
        actor: &str,
        event: &str,
        subject: &str,
        result: &str,
    ) -> io::Result<()> {
        let dir = Path::new(DIR);
        let path = dir.join("audit.jsonl");
        if path.metadata().is_ok_and(|m| m.len() >= 1024 * 1024) {
            fs::rename(&path, dir.join("audit.previous"))?;
        }
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        writeln!(
            file,
            "{}",
            serde_json::json!({"time":super::now(),"actor":actor,"action":event,"subject":subject,"result":result})
        )?;
        file.sync_all()?;
        self._lock.sync_all()
    }

    pub fn disable(&mut self) -> io::Result<()> {
        self.state.revoke()?;
        self.persist()?;
        let stopped = std::process::Command::new("/usr/bin/systemctl")
            .args(["stop", "enzimos-fullaccess.slice"])
            .status()?;
        if !stopped.success() {
            return Err(io::Error::other(
                "Access revoked, could not confirm all jobs stopped",
            ));
        }
        self.audit("system", "revoke", "full-access", "off")
    }
    pub fn approve(&mut self, code: &str, now: i64) -> io::Result<bool> {
        let accepted = self.state.verify(code, now);
        self.persist()?;
        Ok(accepted)
    }
}

/// No seed is stored until the local operator has proven possession.
pub struct Enrollment {
    epoch: u128,
    seed: [u8; 20],
}
impl Enrollment {
    pub fn begin(rotate: bool) -> io::Result<Self> {
        let mut guard = Guard::open()?;
        if guard.state.enabled() != rotate {
            return Err(io::Error::other("choose enable when off or rotate when on"));
        }
        guard.disable()?;
        guard.audit(
            "local",
            if rotate { "rotate" } else { "enroll" },
            "full-access",
            "pending",
        )?;
        let mut seed = [0; 20];
        File::open("/dev/urandom")?.read_exact(&mut seed)?;
        Ok(Self {
            epoch: guard.state.epoch,
            seed,
        })
    }
    pub fn uri(&self) -> String {
        format!(
            "otpauth://totp/enzimOS:Root?secret={}&issuer=enzimOS",
            totp::encode_secret(&self.seed)
        )
    }
    pub fn finish(self, code: &str, now: i64) -> io::Result<bool> {
        let mut guard = Guard::open()?;
        if guard.state.epoch != self.epoch || guard.state.enabled() {
            return Ok(false);
        }
        guard.state.seed = Some(self.seed);
        guard.state.last_step = 0;
        let ok = guard.state.verify(code, now);
        if !ok {
            guard.state.seed = None
        }
        guard.audit(
            "local",
            "enroll",
            "full-access",
            if ok { "approved" } else { "refused" },
        )?;
        guard.persist()?;
        Ok(ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_separate_authority_on_system_disk() {
        let info = format!(
            "1 0 0:40 /@ / rw - btrfs /dev/dm-0 rw\n2 1 0:42 /@automation {DIR} rw - btrfs /dev/dm-0 rw"
        );
        assert!(mounted(&info));
        assert!(!mounted(&info.replace("/@automation", "/@")));
        assert!(!mounted(&info.replace("/@ /", "/@restore /")));
        assert!(!mounted(&format!(
            "{info}\n3 1 0:80 / {DIR} rw - tmpfs tmpfs rw"
        )));
        assert!(!mounted(&info.replacen("dm-0", "dm-1", 1)));
        assert!(!mounted(&info.replace("rw -", "ro -")));
    }
    #[test]
    fn replay_and_throttle_survive_reload() {
        let seed = [9; 20];
        let mut a = Authority {
            seed: Some(seed),
            ..Default::default()
        };
        let code = |step| format!("{:06}", totp::code_at(&seed, step));
        assert!(a.verify(&code(100), 3000));
        assert!(!a.verify(&code(100), 3001));
        let mut b: Authority = serde_json::from_slice(&serde_json::to_vec(&a).unwrap()).unwrap();
        assert!(!b.verify(&code(101), 3002));
        assert!(!b.verify(&code(100), 3003));
        assert!(b.verify(&code(101), 3030));
        b.revoke().unwrap();
        assert!(!b.enabled());
        assert!(!b.verify(&code(102), 3060));
    }
}
