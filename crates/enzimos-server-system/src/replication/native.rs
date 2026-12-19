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
pub(super) fn zfs(args: &[&str]) -> Result<String> {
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
pub(super) fn pool_info(pool: &str) -> Result<(u64, u64, u64)> {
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
    // A missing snapshot is idempotent only after the parent GUID and a
    // successful complete snapshot listing prove its absence.
    pub fn owned_snapshot(&self, key: &str) -> Result<Option<u64>> {
        let name = self.snapshot(key)?;
        if snapshot_guid(&self.dataset)? != self.dataset_guid {
            return Err(invalid());
        }
        let list = zfs(&[
            "list",
            "-H",
            "-d",
            "1",
            "-t",
            "snapshot",
            "-o",
            "name",
            &self.dataset,
        ])?;
        if !list.lines().any(|n| n == name) {
            return Ok(None);
        }
        if zfs(&[
            "get",
            "-H",
            "-o",
            "value",
            "-s",
            "local",
            "dev.enzim:transfer",
            &name,
        ])? != key
        {
            return Err(invalid());
        }
        snapshot_guid(&name).map(Some)
    }
    pub fn release(&self, tx: &Transfer) -> Result<()> {
        let name = self.snapshot(&tx.id)?;
        let Some(live) = self.owned_snapshot(&tx.id)? else {
            return Ok(());
        };
        if live != tx.end {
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
pub(super) const SAFE: [&str; 8] = [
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
        dest.verify(None)?;
        Ok(dest)
    }
    pub fn verify(&self, child_raw: Option<bool>) -> Result<()> {
        let (pool_guid, size, free) = pool_info(&self.pool)?;
        let parent = self.parent()?;
        if pool_guid != self.pool_guid
            || snapshot_guid(&parent)? != self.parent_guid
            || free <= (10 * GIB).max(size / 6)
            || number(&zfs(&["get", "-Hp", "-o", "value", "quota", &parent])?)? != self.quota
        {
            return Err(invalid());
        }
        let path = if child_raw.is_some() {
            self.child()?
        } else {
            parent
        };
        let flags = zfs(&[
            "get",
            "-Hp",
            "-o",
            "property,value",
            "type,canmount,mountpoint,readonly,sharenfs,sharesmb,exec,devices,setuid,mounted,keylocation",
            &path,
        ])?;
        check_properties(&flags, child_raw)
    }
}
fn check_properties(flags: &str, child_raw: Option<bool>) -> Result<()> {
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
    if let Some(raw) = child_raw {
        let expected = if raw { "prompt" } else { "none" };
        if actual.get("keylocation").copied() != Some(expected) {
            return Err(invalid());
        }
    }
    Ok(())
}
pub(super) fn receive_args(path: &str, raw: bool) -> Vec<String> {
    let mut args = vec!["receive".to_string(), "-u".into(), "-s".into()];
    for p in SAFE {
        args.extend(["-o".into(), p.into()]);
    }
    if raw {
        args.extend(["-o".into(), "keylocation=prompt".into()]);
    }
    args.push(path.into());
    args
}
fn token_fields(decoded: &str, name: &str, tx: &Transfer, raw: bool) -> Result<()> {
    let mut fields = std::collections::BTreeMap::new();
    // OpenZFS 2.4 zstream token uses dump_nvlist: decimal uint64s,
    // single-quoted strings and bare presence flags. Reject extra records.
    for line in decoded.lines().map(str::trim) {
        let (key, value) = match line.split_once(": ") {
            Some(("toname", value)) => (
                "toname",
                value
                    .strip_prefix('\'')
                    .and_then(|v| v.strip_suffix('\''))
                    .ok_or_else(invalid)?,
            ),
            Some((k @ ("object" | "offset" | "bytes" | "toguid" | "fromguid"), v))
                if v.bytes().all(|b| b.is_ascii_digit()) =>
            {
                (k, v)
            }
            None if matches!(line, "rawok" | "compressok" | "largeblockok") => (line, ""),
            _ => return Err(invalid()),
        };
        if fields.insert(key, value).is_some() {
            return Err(invalid());
        }
    }
    let numeric = |key: &str| number(fields.get(key).ok_or_else(invalid)?);
    if fields.get("toname").copied() != Some(name)
        || numeric("toguid")? != tx.end
        || (if fields.contains_key("fromguid") {
            numeric("fromguid")?
        } else {
            0
        }) != tx.base.unwrap_or_default()
        || fields.contains_key("rawok") != raw
        || numeric("object")? == 0
        || numeric("bytes")? == 0
        || numeric("offset")? > i64::MAX as u64
    {
        return Err(invalid());
    }
    Ok(())
}
// zstream allocates the decoded nvlist size in the header before
// decompressing it. Bound both representations before invoking it.
fn bounded_token(token: &str) -> bool {
    if token.len() > 8192 {
        return false;
    }
    let mut parts = token.split('-');
    let (Some("1"), Some(sum), Some(length), Some(payload), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    !payload.is_empty()
        && payload.len().is_multiple_of(2)
        && sum.len() <= 16
        && length.len() <= 16
        && [sum, length, payload]
            .iter()
            .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_hexdigit()))
        && matches!(u64::from_str_radix(length, 16), Ok(1..=65536))
}
pub(super) fn verify_resume(token: &str, name: &str, tx: &Transfer, raw: bool) -> Result<()> {
    if !bounded_token(token) {
        return Err(invalid());
    }
    let decoded = query("/usr/bin/zstream", &["token", token])?;
    token_fields(&decoded, name, tx, raw)
}

impl Destination {
    // All snapshots remain under a reserved, unmounted, receiver-owned
    // namespace. Only the exact transfer's snapshot may be removed.
    pub fn discard(&self, tx: &Transfer, partial: bool, raw: bool) -> Result<()> {
        self.verify(None)?;
        if !opaque(&tx.id) {
            return Err(invalid());
        }
        let parent = self.parent()?;
        let path = self.child()?;
        let list = zfs(&[
            "list",
            "-H",
            "-r",
            "-t",
            "filesystem",
            "-o",
            "name",
            &parent,
        ])?;
        if !list.lines().any(|d| d == path) {
            return Ok(());
        }
        if partial && zfs(&["get", "-H", "-o", "value", "receive_resume_token", &path])? != "-" {
            zfs(&["receive", "-A", &path])?;
            return self.discard(tx, false, raw);
        }
        self.verify(Some(raw))?;
        let snap = format!("{path}@replica-{}", tx.id);
        let all = zfs(&[
            "list", "-H", "-d", "1", "-t", "snapshot", "-o", "name", &path,
        ])?;
        if !all.lines().any(|s| s == snap) {
            return Ok(());
        }
        if snapshot_guid(&snap)? != tx.end
            || zfs(&["get", "-H", "-o", "value", "clones", &snap])? != "-"
        {
            return Err(invalid());
        }
        let tag = format!("enzimos-{}", tx.id);
        if zfs(&["holds", "-H", &snap])?
            .lines()
            .any(|s| s.split_whitespace().nth(1) == Some(tag.as_str()))
        {
            zfs(&["release", &tag, &snap])?;
        }
        if snapshot_guid(&snap)? != tx.end {
            return Err(invalid());
        }
        zfs(&["destroy", &snap])?;
        Ok(())
    }
    pub fn isolate_clone(&self, tx: &Transfer, clone: &str, raw: bool) -> Result<()> {
        if !opaque(clone) || !opaque(&tx.id) {
            return Err(invalid());
        }
        self.verify(Some(raw))?;
        let snap = format!("{}@replica-{}", self.child()?, tx.id);
        if snapshot_guid(&snap)? != tx.end {
            return Err(invalid());
        }
        let name = format!("{}/restore-{clone}", self.parent()?);
        let mut args = vec!["clone"];
        for p in SAFE {
            args.extend(["-o", p]);
        }
        args.extend([snap.as_str(), name.as_str()]);
        zfs(&args)?;
        if zfs(&["get", "-H", "-o", "value", "mounted", &name])? != "no"
            || zfs(&["get", "-H", "-o", "value", "origin", &name])? != snap
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn token_sizes_are_bounded_before_native_decode() {
        assert!(bounded_token("1-abc-100-12ff"));
        for invalid in [
            "1-abc-10001-12ff",
            "1-a-0-12",
            "1-abc-100-12f",
            "1-abc-100-12ff-00",
            "1-a-ff-",
            "1--ff-aa",
            "2-a-f-aa",
            "1-+1-12-aa",
        ] {
            assert!(!bounded_token(invalid));
        }
    }
    #[test]
    fn resume_is_scoped_to_the_pinned_lineage_and_mode() {
        let t = Transfer {
            id: "a".repeat(32),
            generation: "b".repeat(32),
            base: Some(10),
            end: 15,
            created: 9,
        };
        let name = "tank/data@replica-a";
        let decoded = "     fromguid: 10
     toguid: 15
     object: 1
     offset: 0
     bytes: 131072
     toname: 'tank/data@replica-a'
     rawok";
        assert!(token_fields(decoded, name, &t, true).is_ok());
        let plain = decoded.strip_suffix("     rawok").unwrap();
        assert!(token_fields(plain, name, &t, false).is_ok());
        assert!(token_fields(decoded, name, &t, false).is_err());
        assert!(token_fields(decoded, "other/data@replica-a", &t, true).is_err());
        for invalid in [
            decoded.replace(": 15", ": 16"),
            decoded.replace(": 10", ": 11"),
            decoded.replace("'", ""),
            decoded.replace("bytes: 131072", "bytes: 0"),
            format!("{decoded}\ntoguid: 15"),
            format!("{decoded}\nrawok"),
            format!("{decoded}\nsavedok"),
            format!("{decoded}\nembedok"),
            format!("{decoded}\nunknown: 1"),
        ] {
            assert!(token_fields(&invalid, name, &t, true).is_err());
        }
    }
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
    #[test]
    fn raw_receives_pin_and_verify_keylocation() {
        let raw_args = receive_args("tank/.enzimos-replica-a/history", true);
        assert!(
            raw_args
                .windows(2)
                .any(|w| w == ["-o", "keylocation=prompt"])
        );
        let plain_args = receive_args("tank/.enzimos-replica-a/history", false);
        assert!(!plain_args.iter().any(|a| a.starts_with("keylocation=")));

        let base = "type\tfilesystem\ncanmount\toff\nmountpoint\tnone\nreadonly\ton\nsharenfs\toff\nsharesmb\toff\nexec\toff\ndevices\toff\nsetuid\toff\nmounted\tno\n";
        let prompt = format!("{base}keylocation\tprompt\n");
        let none = format!("{base}keylocation\tnone\n");
        let file = format!("{base}keylocation\tfile:///etc/key\n");
        assert!(check_properties(&prompt, Some(true)).is_ok());
        assert!(check_properties(&none, Some(true)).is_err());
        assert!(check_properties(&file, Some(true)).is_err());
        assert!(check_properties(&none, Some(false)).is_ok());
        assert!(check_properties(&prompt, Some(false)).is_err());
        assert!(check_properties(&none, None).is_ok());
    }
}
