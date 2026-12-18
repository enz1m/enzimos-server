//! A saved revision is immutable. New IDs prevent an edit followed by a
//! revert from restoring an older approval, even with identical text.
use super::authority::Guard;
use super::cron::Schedule;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Read};

pub fn id() -> io::Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(data_encoding::HEXLOWER.encode(&bytes))
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Sandbox,
    Root,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub name: String,
    pub source: String,
    pub mode: Mode,
    pub cron: String,
    pub zone: String,
}

impl Draft {
    fn validate(&self) -> io::Result<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 100
            || self.name.chars().any(char::is_control)
            || self.source.trim().is_empty()
            || self.source.len() > 65536
            || self.source.contains('\0')
            || self.zone.len() > 100
            || jiff::tz::db().get(&self.zone).is_err()
            || (!self.cron.is_empty() && Schedule::parse(&self.cron, &self.zone).is_none())
        {
            return Err(io::Error::other(
                "Check the name, script, schedule and time zone",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Script {
    pub id: String,
    pub generation: String,
    pub draft: Draft,
    pub approval: Option<Approval>,
    pub last: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Approval {
    pub actor: String,
    pub digest: String,
    pub epoch: String,
}

impl Script {
    pub fn digest(&self) -> String {
        let bytes = serde_json::to_vec(&(1, &self.id, &self.generation, &self.draft))
            .expect("serializable revision");
        data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
    }
    pub fn armed(&self, guard: &Guard) -> bool {
        self.approval.as_ref().is_some_and(|a| {
            a.digest == self.digest()
                && (self.draft.mode == Mode::Sandbox
                    || (crate::update::automation_ready()
                        && guard.state.enabled()
                        && a.epoch == guard.state.epoch().to_string()))
        })
    }
    pub fn arm(&mut self, actor: &str, epoch: u128, now: i64) -> io::Result<()> {
        let schedule = Schedule::parse(&self.draft.cron, &self.draft.zone)
            .ok_or_else(|| io::Error::other("Set a schedule first"))?;
        self.generation = id()?;
        self.last = schedule.occurrence(now);
        self.approval = Some(Approval {
            actor: actor.to_owned(),
            digest: self.digest(),
            epoch: epoch.to_string(),
        });
        Ok(())
    }
    pub fn due(&self, now: i64) -> Option<String> {
        let minute = Schedule::parse(&self.draft.cron, &self.draft.zone)?.occurrence(now)?;
        self.last
            .as_ref()
            .is_none_or(|last| last < &minute)
            .then_some(minute)
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Library {
    pub scripts: BTreeMap<String, Script>,
}

impl Library {
    pub fn current(&mut self, key: &str, generation: &str) -> io::Result<&mut Script> {
        self.scripts
            .get_mut(key)
            .filter(|s| s.generation == generation && s.id == key)
            .ok_or_else(|| io::Error::other("This script changed. Reload before continuing."))
    }
    pub fn save(&mut self, key: &str, generation: &str, draft: Draft) -> io::Result<String> {
        draft.validate()?;
        let key = if key.is_empty() {
            if self.scripts.len() >= 32 || !generation.is_empty() {
                return Err(io::Error::other("Cannot create this script"));
            }
            id()?
        } else {
            self.current(key, generation)?;
            key.to_owned()
        };
        let row = Script {
            id: key.clone(),
            generation: id()?,
            draft,
            approval: None,
            last: None,
        };
        self.scripts.insert(key.clone(), row);
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_disarms_and_reverting_cannot_reuse_an_old_grant() {
        let draft = Draft {
            name: "report".into(),
            source: "echo hello".into(),
            mode: Mode::Root,
            cron: "* * * * *".into(),
            zone: "UTC".into(),
        };
        let mut library = Library::default();
        let key = library.save("", "", draft.clone()).unwrap();
        let row = library.scripts.get_mut(&key).unwrap();
        row.arm("owner", 1, 3600).unwrap();
        assert_eq!(row.due(3610), None);
        assert!(row.due(3660).is_some());
        let approved = row.generation.clone();
        let old = row.digest();
        library.save(&key, &approved, draft.clone()).unwrap();
        assert!(library.current(&key, &approved).is_err());
        let row = &library.scripts[&key];
        assert_ne!(old, row.digest());
        assert!(row.approval.is_none());
        assert!(library.save(&key, &approved, draft).is_err());
    }
}
