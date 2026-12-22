//! Encrypted datasets of an imported ZFS pool (TrueNAS, Proxmox).
//!
//! A read-only import leaves encrypted datasets locked. Each encryption root
//! is unlocked with its passphrase, or with its key in hex (TrueNAS keeps
//! generated keys and exports them that way), which goes to `zfs load-key`
//! on standard input and is never stored. Loading a key changes nothing on
//! the disks; the unlocked datasets are mounted read-only like the rest of
//! the pool and shared the same way.

use std::io::Write;
use std::process::{Command, Stdio};

use enzimos_server_protocol::{AccessLevel, LockedDataset, ShareAccess};
use serde_json::{Value, json};

use super::state::{ShareConfig, StateFiles};
use super::{run, shares};
use crate::operation::Refusal;

/// Parses `zfs list -H -r -t filesystem -o name,encryptionroot,keystatus,keyformat`:
/// the encryption roots whose keys aren't loaded, with how many encrypted
/// datasets below each.
pub fn parse_locked(listing: &str) -> Vec<LockedDataset> {
    let rows: Vec<Vec<&str>> = listing
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|f| f.len() == 4)
        .collect();
    rows.iter()
        .filter(|f| f[2] == "unavailable" && f[0] == f[1])
        .map(|root| LockedDataset {
            name: root[0].to_owned(),
            key_format: root[3].to_owned(),
            children: rows
                .iter()
                .filter(|f| f[1] == root[0] && f[0] != root[0])
                .count() as u32,
        })
        .collect()
}

/// The pool's locked encryption roots.
pub fn locked(pool: &str) -> Result<Vec<LockedDataset>, Refusal> {
    let listing = run(
        "import-failed",
        "zfs",
        &[
            "list",
            "-H",
            "-r",
            "-t",
            "filesystem",
            "-o",
            "name,encryptionroot,keystatus,keyformat",
            pool,
        ],
    )?;
    Ok(parse_locked(&listing))
}

/// What a key looks like for its format: a hex key is 64 hex digits, a
/// passphrase 8 to 512 bytes (ZFS's own limits).
pub fn plausible(format: &str, secret: &str) -> bool {
    match format {
        "hex" => secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit()),
        "passphrase" => (8..=512).contains(&secret.len()) && !secret.contains('\n'),
        _ => false,
    }
}

/// TrueNAS exports a dataset's generated key as a JSON file mapping dataset
/// names to hex keys; pasted or chosen whole, the dataset's entry is used.
pub fn key_from_file(text: &str, dataset: &str) -> Option<String> {
    let text = text.trim();
    if !text.starts_with('{') {
        return None;
    }
    let keys: std::collections::BTreeMap<String, String> = serde_json::from_str(text).ok()?;
    keys.get(dataset).cloned()
}

fn load_key(dataset: &str, secret: &str) -> Result<(), Refusal> {
    let mut child = Command::new("zfs")
        .args(["load-key", "-L", "prompt", dataset])
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal("command-failed", format!("zfs: {e}")))?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(format!("{secret}\n").as_bytes())
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    let out = child
        .wait_with_output()
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    if out.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&out.stderr);
    if error.contains("Incorrect key") || error.contains("incorrect key") {
        Err(Refusal(
            "passphrase-refused",
            "the passphrase or key does not unlock this dataset".into(),
        ))
    } else {
        Err(Refusal(
            "command-failed",
            format!("zfs load-key: {}", error.trim()),
        ))
    }
}

/// Unlocks one encryption root of an imported pool, mounts what it unlocks
/// and shares its top-level datasets read-only.
pub fn unlock(state: &StateFiles, dataset: &str, secret: &str) -> Result<Value, Refusal> {
    let runtime = state.runtime();
    let active = runtime
        .imports
        .iter()
        .find(|i| i.locked.iter().any(|l| l.name == dataset))
        .cloned()
        .ok_or_else(|| {
            Refusal(
                "not-found",
                format!("{dataset} is not a locked dataset of an import"),
            )
        })?;
    let locked = active
        .locked
        .iter()
        .find(|l| l.name == dataset)
        .cloned()
        .expect("found above");
    let from_file = key_from_file(secret, dataset);
    let secret = from_file.as_deref().unwrap_or(secret);
    if !plausible(&locked.key_format, secret) {
        return Err(Refusal(
            "passphrase-refused",
            match locked.key_format.as_str() {
                "hex" => "this dataset's key is 64 hexadecimal characters".to_owned(),
                "passphrase" => "the passphrase is 8 to 512 characters".to_owned(),
                other => format!("keys in {other} form can't be typed here"),
            },
        ));
    }
    load_key(dataset, secret)?;
    let listing = run(
        "import-failed",
        "zfs",
        &[
            "list",
            "-H",
            "-r",
            "-t",
            "filesystem",
            "-o",
            "name,mountpoint,canmount,keystatus",
            dataset,
        ],
    )?;
    let mut folders = Vec::new();
    for line in listing.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 4
            || f[2] == "off"
            || f[1] == "none"
            || f[1] == "legacy"
            || f[3] != "available"
        {
            continue;
        }
        // Mounted read-only: the pool was imported read-only.
        let _ = run("import-failed", "zfs", &["mount", f[0]]);
        if f[0].matches('/').count() == 1 {
            folders.push((
                f[0].rsplit('/').next().unwrap_or(f[0]).to_owned(),
                f[1].to_owned(),
            ));
        }
    }
    let readers: Vec<ShareAccess> = active
        .readers
        .iter()
        .map(|user| ShareAccess {
            user: user.clone(),
            level: AccessLevel::Read,
        })
        .collect();
    let mut taken: Vec<String> = state
        .durable()
        .shares
        .iter()
        .map(|s| s.name.clone())
        .collect();
    taken.extend(
        runtime
            .imports
            .iter()
            .flat_map(|i| i.shares.iter().map(|s| s.name.clone())),
    );
    let mut added = Vec::new();
    for (folder, path) in folders {
        if let Some(name) = super::import::share_name(&folder, &taken) {
            taken.push(name.clone());
            added.push(ShareConfig {
                name,
                path,
                source: active.id.clone(),
                read_only: true,
                access: readers.clone(),
                groups: vec![],
                nfs: None,
                time_machine: None,
                previous_versions: None,
                recycle_days: 0,
                guest: None,
            });
        }
    }
    let names: Vec<String> = added.iter().map(|s| s.name.clone()).collect();
    let id = active.id.clone();
    state.update_runtime(|r| {
        if let Some(import) = r.imports.iter_mut().find(|i| i.id == id) {
            import.locked.retain(|l| l.name != dataset);
            import.shares.extend(added.clone());
        }
        Ok(())
    })?;
    shares::apply(state)?;
    Ok(json!({ "unlocked": dataset, "shares": names }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_roots_and_what_they_unlock() {
        let listing = "nas\t-\tnone\tnone
nas/media\t-\tnone\tnone
nas/secret\tnas/secret\tunavailable\tpassphrase
nas/vault\tnas/vault\tunavailable\thex
nas/vault/photos\tnas/vault\tunavailable\thex
nas/open\tnas/open\tavailable\tpassphrase
";
        let locked = parse_locked(listing);
        assert_eq!(
            locked,
            [
                LockedDataset {
                    name: "nas/secret".into(),
                    key_format: "passphrase".into(),
                    children: 0
                },
                LockedDataset {
                    name: "nas/vault".into(),
                    key_format: "hex".into(),
                    children: 1
                },
            ]
        );
    }

    #[test]
    fn truenas_key_files_give_the_dataset_s_key() {
        let file = format!(
            "{{\"nas/vault\": \"{}\", \"nas/other\": \"x\"}}\n",
            "ab".repeat(32)
        );
        assert_eq!(key_from_file(&file, "nas/vault"), Some("ab".repeat(32)));
        assert_eq!(key_from_file(&file, "nas/missing"), None);
        assert_eq!(key_from_file("plain passphrase", "nas/vault"), None);
    }

    #[test]
    fn keys_look_like_their_format() {
        assert!(plausible("passphrase", "Secret dataset pass 9"));
        assert!(!plausible("passphrase", "short"));
        assert!(plausible("hex", &"ab".repeat(32)));
        assert!(!plausible("hex", &"zz".repeat(32)));
        assert!(!plausible("raw", "anything at all"));
    }
}
