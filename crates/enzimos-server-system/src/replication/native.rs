//! Local names and fixed ZFS operations. Peer-provided paths and argv are
//! never passed to ZFS. Errors deliberately exclude process output.
use super::{
    budget::{GIB, Limits, Space},
    journal::Transfer,
};
use crate::storage::{self, state::StateFiles};
use enzimos_server_protocol::PoolKind;
use serde::{Deserialize, Serialize};
use std::io;
use std::process::{Command, Stdio};
pub type Result<T> = io::Result<T>;
fn invalid() -> io::Error {
    io::Error::other("Replication storage or identity unavailable")
}
fn number(s: &str) -> Result<u64> {
    s.parse().map_err(|_| invalid())
}
fn guid(s: &str) -> Result<u64> {
    number(s).ok().filter(|n| *n != 0).ok_or_else(invalid)
}
fn query(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new("/usr/bin/timeout")
        .env_clear()
        .env("PATH", "/usr/bin")
        .args(["--foreground", "-k", "2", "15", program])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() || out.stdout.len() > 1024 * 1024 {
        return Err(invalid());
    }
    Ok(String::from_utf8(out.stdout)
        .map_err(|_| invalid())?
        .trim()
        .to_owned())
}
fn zfs(args: &[&str]) -> Result<String> {
    query("/usr/bin/zfs", args)
}
pub fn opaque(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}
pub fn source_pool(dataset: &str) -> Result<&str> {
    let (pool, name) = dataset.split_once('/').ok_or_else(invalid)?;
    if !storage::valid_name(pool)
        || !storage::valid_name(name)
        || name == "backups"
        || crate::apps::boundary::reserved(dataset)
    {
        return Err(invalid());
    }
    Ok(pool)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Source {
    pub dataset: String,
    pub pool_guid: u64,
    pub dataset_guid: u64,
    pub raw: bool,
    pub quota: u64,
}
fn pool_info(pool: &str) -> Result<(u64, u64, u64)> {
    if !storage::valid_name(pool)
        || !StateFiles::system()
            .durable_checked()
            .map_err(|_| invalid())?
            .pools
            .iter()
            .any(|p| p.name == pool && p.kind == PoolKind::Zfs)
    {
        return Err(invalid());
    }
    let list = query(
        "/usr/bin/zpool",
        &["list", "-Hp", "-o", "guid,size,free,health", pool],
    )?;
    let fields = list.split_whitespace().collect::<Vec<_>>();
    let [id, size, free, "ONLINE"] = fields.as_slice() else {
        return Err(invalid());
    };
    Ok((guid(id)?, number(size)?, number(free)?))
}
impl Source {
    pub fn inspect(dataset: &str) -> Result<(Self, Space)> {
        let pool = source_pool(dataset)?;
        let (pool_guid, size, free) = pool_info(pool)?;
        let path = format!("{}/{dataset}", storage::POOL_ROOT);
        let state = StateFiles::system();
        let db = state.durable_checked().map_err(|_| invalid())?;
        if !db
            .pools
            .iter()
            .any(|p| p.name == pool && p.datasets.iter().any(|d| d == dataset))
            || db.backups.as_deref() == Some(dataset)
            || !storage::mounted_exactly(&state, dataset, &path)
        {
            return Err(invalid());
        }
        crate::apps::boundary::check_share(&state, std::path::Path::new(&path))
            .map_err(|_| invalid())?;
        let row = zfs(&[
            "list",
            "-Hp",
            "-r",
            "-t",
            "filesystem,volume",
            "-o",
            "name,type,guid,origin,encryption,quota,used,available,usedbysnapshots",
            dataset,
        ])?;
        let fields = row.split_whitespace().collect::<Vec<_>>();
        let [
            name,
            "filesystem",
            id,
            "-",
            encryption,
            quota,
            used,
            avail,
            snapshots,
        ] = fields.as_slice()
        else {
            return Err(invalid());
        };
        if *name != dataset {
            return Err(invalid());
        }
        let raw = match *encryption {
            "off" => false,
            "aes-128-ccm" | "aes-192-ccm" | "aes-256-ccm" | "aes-128-gcm" | "aes-192-gcm"
            | "aes-256-gcm" => true,
            _ => return Err(invalid()),
        };
        let quota = number(quota)?;
        let source = Self {
            dataset: dataset.into(),
            pool_guid,
            dataset_guid: guid(id)?,
            raw,
            quota,
        };
        Ok((
            source,
            Space {
                size,
                free,
                quota,
                used: number(used)?,
                available: number(avail)?,
                snapshots: number(snapshots)?,
            },
        ))
    }
    pub fn check(&self, limits: &Limits, pins: &[Transfer], creating: bool) -> Result<()> {
        let (live, space) = Self::inspect(&self.dataset)?;
        if live != *self {
            return Err(invalid());
        }
        let dates = pins.iter().map(|t| t.created).collect::<Vec<_>>();
        limits
            .check(
                space,
                storage::now().try_into().unwrap_or_default(),
                &dates,
                creating,
            )
            .map_err(|_| io::Error::other("Source retention or free space limit reached"))
    }
    pub fn snapshot(&self, tx: &str) -> Result<String> {
        source_pool(&self.dataset)?;
        if !opaque(tx) {
            return Err(invalid());
        }
        Ok(format!("{}@replica-{tx}", self.dataset))
    }
    pub fn create_pin(&self, tx: &str) -> Result<u64> {
        let name = self.snapshot(tx)?;
        zfs(&["snapshot", "-o", &format!("dev.enzim:transfer={tx}"), &name])?;
        let id = snapshot_guid(&name)?;
        zfs(&["hold", &format!("enzimos-{tx}"), &name])?;
        Ok(id)
    }
    pub fn release(&self, tx: &Transfer) -> Result<()> {
        let name = self.snapshot(&tx.id)?;
        if snapshot_guid(&name)? != tx.end
            || zfs(&[
                "get",
                "-H",
                "-o",
                "value",
                "-s",
                "local",
                "dev.enzim:transfer",
                &name,
            ])? != tx.id
        {
            return Err(invalid());
        }
        let tag = format!("enzimos-{}", tx.id);
        let holds = zfs(&["holds", "-H", &name])?;
        if holds
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some(tag.as_str()))
        {
            zfs(&["release", &tag, &name])?;
        }
        // Never recurse, destroy clones or release foreign holds.
        if snapshot_guid(&name)? != tx.end {
            return Err(invalid());
        }
        zfs(&["destroy", &name])?;
        Ok(())
    }
}
pub fn snapshot_guid(name: &str) -> Result<u64> {
    guid(&zfs(&["get", "-Hp", "-o", "value", "guid", name])?)
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub pool: String,
    pub pool_guid: u64,
    pub target: String,
    pub parent_guid: u64,
    pub quota: u64,
}
const SAFE: [&str; 8] = [
    "canmount=off",
    "mountpoint=none",
    "readonly=on",
    "sharenfs=off",
    "sharesmb=off",
    "exec=off",
    "devices=off",
    "setuid=off",
];
impl Destination {
    pub fn parent(&self) -> Result<String> {
        if !storage::valid_name(&self.pool) || !opaque(&self.target) {
            return Err(invalid());
        }
        Ok(format!("{}/.enzimos-replica-{}", self.pool, self.target))
    }
    pub fn child(&self) -> Result<String> {
        Ok(format!("{}/history", self.parent()?))
    }
    pub fn provision(pool: &str, target: String, quota: u64) -> Result<Self> {
        let (pool_guid, size, free) = pool_info(pool)?;
        if quota < GIB || free.saturating_sub(quota) <= (10 * GIB).max(size / 6) {
            return Err(invalid());
        }
        let mut dest = Self {
            pool: pool.into(),
            pool_guid,
            target,
            parent_guid: 0,
            quota,
        };
        let name = dest.parent()?;
        let size = format!("quota={quota}");
        let mut args = vec!["create", "-o", &size];
        for property in SAFE {
            args.extend(["-o", property]);
        }
        args.push(&name);
        zfs(&args)?;
        dest.parent_guid = snapshot_guid(&name)?;
        dest.verify(false)?;
        Ok(dest)
    }
    pub fn verify(&self, child: bool) -> Result<()> {
        let (pool_guid, size, free) = pool_info(&self.pool)?;
        let parent = self.parent()?;
        if pool_guid != self.pool_guid
            || snapshot_guid(&parent)? != self.parent_guid
            || free <= (10 * GIB).max(size / 6)
            || number(&zfs(&["get", "-Hp", "-o", "value", "quota", &parent])?)? != self.quota
        {
            return Err(invalid());
        }
        let path = if child { self.child()? } else { parent };
        let flags = zfs(&[
            "get",
            "-Hp",
            "-o",
            "property,value",
            "type,canmount,mountpoint,readonly,sharenfs,sharesmb,exec,devices,setuid,mounted",
            &path,
        ])?;
        let actual = flags
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .collect::<std::collections::BTreeMap<_, _>>();
        for required in SAFE.into_iter().chain(["type=filesystem", "mounted=no"]) {
            let (k, v) = required.split_once('=').ok_or_else(invalid)?;
            if actual.get(k).copied() != Some(v) {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_dedicated_leaf_names() {
        assert_eq!(source_pool("tank/photos").unwrap(), "tank");
        for dataset in [
            "tank",
            "tank/../x",
            "tank/app-books",
            "tank/backups",
            "tank/docker",
            "tank/.enzimos-replica-a",
            "tank/photos@auto",
            "-r/foo",
        ] {
            assert!(source_pool(dataset).is_err());
        }
        assert!(!opaque("../../etc"));
        assert!(!opaque(&"A".repeat(32)));
    }
}
