//! Which network interfaces forward packets, shared with enzimOS Sandboxes.
//!
//! The VPN and the sandboxes can need the same interface. Each says what it
//! needs, and an interface stops forwarding only when nobody needs it.
//!
//! Both programs have this code and change the same file. Whoever changes its
//! path, its format or how it is locked must change both.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error, ErrorKind, Result};
use std::path::PathBuf;

/// Interfaces that forward because of us, and who needs them.
type Held = BTreeMap<String, BTreeSet<String>>;

/// The kernel's switches and the record of who turned them on.
pub struct Forwarding {
    sysctl: PathBuf,
    record: PathBuf,
}

impl Forwarding {
    pub fn system() -> Self {
        Self {
            sysctl: "/proc/sys/net/ipv4".into(),
            record: "/run/enzimos-forwarding.json".into(),
        }
    }

    fn switch(&self, interface: &str) -> Result<PathBuf> {
        if matches!(interface, "" | "." | ".." | "all" | "default") || interface.contains('/') {
            return Err(Error::new(ErrorKind::InvalidInput, "not an interface"));
        }
        Ok(self.sysctl.join("conf").join(interface).join("forwarding"))
    }

    fn held(&self) -> Result<Held> {
        match std::fs::read(&self.record) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Held::new()),
            Err(e) => Err(e),
        }
    }

    /// Whether `owner` turned on forwarding somewhere.
    pub fn holds(&self, owner: &str) -> bool {
        self.held()
            .is_ok_and(|held| held.values().any(|owners| owners.contains(owner)))
    }

    /// Makes `interfaces` all that `owner` needs. An interface that forwards
    /// already is left alone, now and when it is no longer needed.
    pub fn set(&self, owner: &str, interfaces: &[&str]) -> Result<()> {
        let lock = std::fs::File::create(self.record.with_extension("lock"))?;
        lock.lock()?;
        let mut held = self.held()?;
        for interface in interfaces {
            let switch = self.switch(interface)?;
            let ours = held.contains_key(*interface);
            if ours || std::fs::read_to_string(&switch)?.trim() == "0" {
                held.entry((*interface).to_owned())
                    .or_default()
                    .insert(owner.to_owned());
                self.write(&held)?;
                std::fs::write(&switch, "1")?;
            }
        }
        // Once forwarding is on for the whole server, no single interface may be turned off.
        let everywhere = std::fs::read_to_string(self.sysctl.join("ip_forward"))?.trim() != "0";
        let mut unused = Vec::new();
        for (interface, owners) in &mut held {
            if !interfaces.contains(&interface.as_str()) {
                owners.remove(owner);
            }
            if owners.is_empty() {
                unused.push(interface.clone());
            }
        }
        for interface in unused {
            let switch = self.switch(&interface)?;
            if !everywhere && switch.exists() {
                std::fs::write(switch, "0")?;
            }
            held.remove(&interface);
        }
        self.write(&held)
    }

    fn write(&self, held: &Held) -> Result<()> {
        let new = self.record.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(held)?)?;
        std::fs::rename(new, &self.record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interface_forwards_until_nobody_needs_it() {
        let dir = tempfile::tempdir().unwrap();
        let f = Forwarding {
            sysctl: dir.path().into(),
            record: dir.path().join("record.json"),
        };
        for (interface, value) in [("lan0", "0"), ("admin0", "1")] {
            let conf = dir.path().join("conf").join(interface);
            std::fs::create_dir_all(&conf).unwrap();
            std::fs::write(conf.join("forwarding"), value).unwrap();
        }
        std::fs::write(dir.path().join("ip_forward"), "0").unwrap();
        let value = |i: &str| std::fs::read_to_string(f.switch(i).unwrap()).unwrap();

        f.set("vpn", &["lan0", "admin0"]).unwrap();
        f.set("sandboxes", &["lan0"]).unwrap();
        f.set("vpn", &[]).unwrap();
        assert_eq!((value("lan0"), value("admin0")), ("1".into(), "1".into()));
        assert!(!f.holds("vpn") && f.holds("sandboxes"));
        f.set("sandboxes", &[]).unwrap();
        assert_eq!((value("lan0"), value("admin0")), ("0".into(), "1".into()));

        f.set("vpn", &["lan0"]).unwrap();
        std::fs::write(dir.path().join("ip_forward"), "1").unwrap();
        f.set("vpn", &[]).unwrap();
        assert_eq!(value("lan0"), "1");
        assert!(f.set("vpn", &["../../x"]).is_err());
    }
}
