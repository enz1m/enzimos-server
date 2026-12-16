//! `enzimos-server-app-catalog`: checks app templates and publishes the
//! signed app catalogue.
//!
//! The repository and key layout are those of `enzimos-updates init`
//! (TUF; ed25519 keys as PKCS#8 PEM in `KEYS/<role>/*.pem`; two signatures
//! on root and targets), so that tool's `rotate-root` and `serve` work on a
//! catalogue repository too.
//!
//!   check APPS_DIR
//!   init --repository REPO --keys KEYS
//!   publish --apps APPS_DIR --repository REPO --keys KEYS [--days N] [--timestamp-days N]
//!   renew-timestamp --repository REPO --keys KEYS [--days N]
//!
//! `renew-timestamp` needs only the timestamp key, so a daily job can keep a
//! published catalogue fresh while the other keys stay offline.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use enzimos_server_apps::catalogue::{self, CATALOGUE_TARGET, Catalogue, MAX_ICON_BYTES};
use tough::TargetName;
use tough::editor::RepositoryEditor;
use tough::editor::signed::SignedRole;
use tough::key_source::KeySource;
use tough::schema::{KeyHolder, RoleKeys, RoleType, Root, Signed, Timestamp};
use tough::sign::Sign;
use zeroize::Zeroizing;

type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

/// A role key read from its PEM file.
#[derive(Debug)]
struct PemKey(Zeroizing<Vec<u8>>);

#[async_trait::async_trait]
impl KeySource for PemKey {
    async fn as_sign(
        &self,
    ) -> std::result::Result<Box<dyn Sign>, Box<dyn std::error::Error + Send + Sync + 'static>>
    {
        let text = std::str::from_utf8(&self.0)?;
        let body = text
            .strip_prefix("-----BEGIN PRIVATE KEY-----\n")
            .and_then(|s| s.strip_suffix("-----END PRIVATE KEY-----\n"))
            .ok_or("unsupported private key encoding")?;
        let der = Zeroizing::new(STANDARD.decode(body.lines().collect::<String>())?);
        Ok(Box::new(Ed25519KeyPair::from_pkcs8(&der)?))
    }

    async fn write(
        &self,
        _: &str,
        _: &str,
    ) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync + 'static>> {
        Err("signing keys are read-only".into())
    }
}

fn private_dir(path: &Path) -> Result<()> {
    let mode = std::fs::metadata(path)?.permissions().mode();
    if mode & 0o077 != 0 {
        return fail(format!("{} must not be readable by others", path.display()));
    }
    Ok(())
}

fn role_keys(keys: &Path, role: &str) -> Result<Vec<Box<dyn KeySource>>> {
    let dir = keys.join(role);
    private_dir(&dir)?;
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    paths.sort();
    let mut out: Vec<Box<dyn KeySource>> = Vec::new();
    for path in paths
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "pem"))
    {
        private_dir(&path)?;
        out.push(Box::new(PemKey(Zeroizing::new(std::fs::read(&path)?))));
    }
    if out.is_empty() {
        return fail(format!("no {role} keys"));
    }
    Ok(out)
}

fn write_private(path: &Path, body: &[u8]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    std::io::Write::write_all(&mut file, body)?;
    file.sync_all()?;
    Ok(())
}

/// Writes a public file atomically.
fn write_public(path: &Path, body: &[u8]) -> Result<()> {
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, body)?;
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

fn generate(path: &Path) -> Result<tough::schema::key::Key> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| "key generation failed")?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "key generation failed")?;
    let encoded = Zeroizing::new(STANDARD.encode(pkcs8.as_ref()));
    let mut pem = Zeroizing::new(String::from("-----BEGIN PRIVATE KEY-----\n"));
    for line in encoded.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line)?);
        pem.push('\n');
    }
    pem.push_str("-----END PRIVATE KEY-----\n");
    write_private(path, pem.as_bytes())?;
    Ok(<Ed25519KeyPair as Sign>::tuf_key(&pair))
}

fn in_days(days: i64) -> Result<jiff::Timestamp> {
    let now = jiff::Timestamp::now().as_second();
    Ok(jiff::Timestamp::from_second(now + days * 86_400)?)
}

async fn init(repo: &Path, keys: &Path) -> Result<()> {
    if repo.starts_with(keys) || keys.starts_with(repo) {
        return fail("the public repository and the keys must be separate");
    }
    std::fs::create_dir_all(repo.join("metadata"))?;
    std::fs::create_dir_all(repo.join("targets"))?;
    std::fs::create_dir(keys)?;
    std::fs::set_permissions(keys, std::fs::Permissions::from_mode(0o700))?;
    let mut root = Root {
        spec_version: "1.0.31".into(),
        consistent_snapshot: true,
        version: NonZeroU64::MIN,
        expires: in_days(365)?,
        keys: HashMap::new(),
        roles: HashMap::new(),
        _extra: HashMap::new(),
    };
    for (role, name, threshold) in [
        (RoleType::Root, "root", 2u64),
        (RoleType::Targets, "targets", 2),
        (RoleType::Snapshot, "snapshot", 1),
        (RoleType::Timestamp, "timestamp", 1),
    ] {
        let dir = keys.join(name);
        std::fs::create_dir(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let mut ids = Vec::new();
        for index in 0..threshold {
            let key = generate(&dir.join(format!("{index}.pem")))?;
            let id = key.key_id()?;
            ids.push(id.clone());
            root.keys.insert(id, key);
        }
        root.roles.insert(
            role,
            RoleKeys {
                keyids: ids,
                threshold: NonZeroU64::new(threshold).expect("non-zero"),
                _extra: HashMap::new(),
            },
        );
    }
    let signed = SignedRole::new(
        root.clone(),
        &KeyHolder::Root(root.clone()),
        &role_keys(keys, "root")?,
        &SystemRandom::new(),
    )
    .await?;
    write_public(&repo.join("metadata/1.root.json"), signed.buffer())?;
    write_public(&repo.join("metadata/root.json"), signed.buffer())?;
    println!(
        "initialised {}: root and targets need two signatures",
        repo.display()
    );
    Ok(())
}

/// An app directory: `app.toml` and an optional `icon.svg`.
struct Source {
    toml: Vec<u8>,
    icon: Option<Vec<u8>>,
}

fn icon_problems(svg: &[u8]) -> Vec<String> {
    let mut problems = Vec::new();
    let text = String::from_utf8_lossy(svg).to_lowercase();
    if svg.len() as u64 > MAX_ICON_BYTES {
        problems.push("icon.svg is larger than 64 KiB".into());
    }
    if !text.trim_start().starts_with("<svg") && !text.trim_start().starts_with("<?xml") {
        problems.push("icon.svg is not an SVG document".into());
    }
    for bad in [
        "<script",
        "javascript:",
        "<foreignobject",
        "href=\"http",
        "href='http",
    ] {
        if text.contains(bad) {
            problems.push(format!("icon.svg contains {bad}"));
        }
    }
    if text
        .split(|c: char| c.is_whitespace())
        .any(|w| w.starts_with("on") && w.contains('='))
    {
        problems.push("icon.svg has an event handler attribute".into());
    }
    problems
}

/// Reads and checks every app; returns the sources or every problem found.
fn sources(apps: &Path) -> Result<Vec<(String, Source)>> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(apps)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    dirs.retain(|d| d.is_dir());
    dirs.sort();
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for dir in dirs {
        let name = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let toml = match std::fs::read(dir.join("app.toml")) {
            Ok(t) => t,
            Err(e) => {
                problems.push(format!("{name}: app.toml: {e}"));
                continue;
            }
        };
        let icon = std::fs::read(dir.join("icon.svg")).ok();
        match catalogue::entry(&toml, None) {
            Ok((app, _)) if app.id != name => problems.push(format!(
                "{name}: the directory must be named after the id {}",
                app.id
            )),
            Ok(_) => {}
            Err(e) => problems.push(format!("{name}: {e}")),
        }
        if let Some(svg) = &icon {
            problems.extend(
                icon_problems(svg)
                    .into_iter()
                    .map(|p| format!("{name}: {p}")),
            );
        }
        out.push((name, Source { toml, icon }));
    }
    if !problems.is_empty() {
        return fail(problems.join("\n"));
    }
    Ok(out)
}

/// Copies a target into the repository under its consistent-snapshot name
/// and registers it with the editor.
async fn add_target(
    repo: &Path,
    editor: &mut RepositoryEditor,
    name: &str,
    body: &[u8],
) -> Result<()> {
    let staging = repo.join(".staging");
    std::fs::create_dir_all(&staging)?;
    let staged = staging.join("target");
    std::fs::write(&staged, body)?;
    let target = tough::schema::Target::from_path(&staged).await?;
    let sha: String = target
        .hashes
        .sha256
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let target_name = TargetName::new(name)?;
    let path = Path::new(name);
    let parent = repo
        .join("targets")
        .join(path.parent().unwrap_or(Path::new("")));
    std::fs::create_dir_all(&parent)?;
    let destination = parent.join(format!(
        "{sha}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .ok_or("target name")?
    ));
    match std::fs::read(&destination) {
        Ok(existing) if existing != body => {
            return fail(format!("{} exists with other bytes", destination.display()));
        }
        Ok(_) => {}
        Err(_) => write_public(&destination, body)?,
    }
    std::fs::remove_file(&staged)?;
    editor.add_target(target_name, target)?;
    Ok(())
}

async fn publish(
    apps: &Path,
    repo: &Path,
    keys: &Path,
    days: i64,
    timestamp_days: i64,
) -> Result<()> {
    if !(1..=90).contains(&days) || !(1..=days).contains(&timestamp_days) {
        return fail("lifetimes: 1 to 90 days, the timestamp no longer than the rest");
    }
    let sources = sources(apps)?;
    let root: Signed<Root> =
        serde_json::from_slice(&std::fs::read(repo.join("metadata/root.json"))?)?;
    root.signed.verify_role(&root)?;
    // Targets and snapshot count publishes; the timestamp, which a daily job
    // also renews, is numbered by time (see `timestamp_version`).
    let version = match std::fs::read(repo.join("metadata/snapshot.json")) {
        Ok(body) => {
            let old: Signed<tough::schema::Snapshot> = serde_json::from_slice(&body)?;
            root.signed.verify_role(&old)?;
            old.signed.version.get() + 1
        }
        Err(_) => 1,
    };
    let old_timestamp = match std::fs::read(repo.join("metadata/timestamp.json")) {
        Ok(body) => {
            let old: Signed<Timestamp> = serde_json::from_slice(&body)?;
            root.signed.verify_role(&old)?;
            old.signed.version.get()
        }
        Err(_) => 0,
    };
    let mut editor = RepositoryEditor::new(repo.join("metadata/root.json")).await?;
    let mut entries = Vec::new();
    for (name, source) in &sources {
        let icon_target = match &source.icon {
            Some(svg) => {
                let target = catalogue::icon_target(name);
                add_target(repo, &mut editor, &target, svg).await?;
                Some(target)
            }
            None => None,
        };
        let (_, entry) =
            catalogue::entry(&source.toml, icon_target).map_err(|e| format!("{name}: {e}"))?;
        add_target(repo, &mut editor, &entry.target, &source.toml).await?;
        entries.push(entry);
    }
    let catalogue = Catalogue {
        schema: 1,
        sequence: version,
        apps: entries,
    };
    catalogue.validate()?;
    add_target(
        repo,
        &mut editor,
        CATALOGUE_TARGET,
        &serde_json::to_vec(&catalogue)?,
    )
    .await?;
    let version = NonZeroU64::new(version).ok_or("version")?;
    let expires = in_days(days)?;
    editor.targets_version(version)?;
    editor.targets_expires(expires)?;
    editor
        .snapshot_version(version)
        .snapshot_expires(expires)
        .timestamp_version(timestamp_version(old_timestamp)?)
        .timestamp_expires(in_days(timestamp_days)?);
    let mut signing = Vec::new();
    for role in ["targets", "snapshot", "timestamp"] {
        signing.extend(role_keys(keys, role)?);
    }
    let signed = editor.sign(&signing).await?;
    let staging = repo.join(".staging/metadata");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    signed.write(&staging).await?;
    for role in ["targets", "snapshot"] {
        let body = std::fs::read(staging.join(format!("{version}.{role}.json")))?;
        write_public(
            &repo.join("metadata").join(format!("{version}.{role}.json")),
            &body,
        )?;
        write_public(&repo.join("metadata").join(format!("{role}.json")), &body)?;
    }
    write_public(
        &repo.join("metadata/timestamp.json"),
        &std::fs::read(staging.join("timestamp.json"))?,
    )?;
    std::fs::remove_dir_all(repo.join(".staging"))?;
    println!(
        "published catalogue {version} with {} apps",
        catalogue.apps.len()
    );
    Ok(())
}

/// The next timestamp version: the minutes since 1970, or one more than
/// `previous`. Publishing offline and renewing online both move forward,
/// whichever copy of the repository they start from.
fn timestamp_version(previous: u64) -> Result<NonZeroU64> {
    let minutes = jiff::Timestamp::now().as_second().max(0) as u64 / 60;
    Ok(NonZeroU64::new(minutes.max(previous + 1)).ok_or("timestamp version")?)
}

/// Signs a new `timestamp.json` naming the same snapshot, valid for `days`.
async fn renew_timestamp(repo: &Path, keys: &Path, days: i64) -> Result<()> {
    if !(1..=7).contains(&days) {
        return fail("the timestamp lives 1 to 7 days");
    }
    let root: Signed<Root> =
        serde_json::from_slice(&std::fs::read(repo.join("metadata/root.json"))?)?;
    root.signed.verify_role(&root)?;
    let old: Signed<Timestamp> =
        serde_json::from_slice(&std::fs::read(repo.join("metadata/timestamp.json"))?)?;
    root.signed.verify_role(&old)?;
    let snapshot: Signed<tough::schema::Snapshot> =
        serde_json::from_slice(&std::fs::read(repo.join("metadata/snapshot.json"))?)?;
    root.signed.verify_role(&snapshot)?;
    let expires = in_days(days)?;
    if snapshot.signed.expires < expires {
        return fail("the snapshot expires before the new timestamp: publish the catalogue again");
    }
    let mut timestamp = old.signed;
    timestamp.version = timestamp_version(timestamp.version.get())?;
    timestamp.expires = expires;
    let signed = SignedRole::new(
        timestamp,
        &KeyHolder::Root(root.signed),
        &role_keys(keys, "timestamp")?,
        &SystemRandom::new(),
    )
    .await?;
    write_public(&repo.join("metadata/timestamp.json"), signed.buffer())?;
    println!(
        "timestamp {} valid until {}",
        signed.signed().signed.version,
        signed.signed().signed.expires
    );
    Ok(())
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = |name: &str| {
        flag(&args, name)
            .map(PathBuf::from)
            .ok_or_else(|| format!("{name} is required"))
    };
    let result: Result<()> = match args.first().map(String::as_str) {
        Some("check") if args.len() == 2 => {
            sources(Path::new(&args[1])).map(|apps| println!("{} apps pass", apps.len()))
        }
        Some("init") => match (path("--repository"), path("--keys")) {
            (Ok(repo), Ok(keys)) => init(&repo, &keys).await,
            (Err(e), _) | (_, Err(e)) => fail(e),
        },
        Some("publish") => match (path("--apps"), path("--repository"), path("--keys")) {
            (Ok(apps), Ok(repo), Ok(keys)) => {
                let days = flag(&args, "--days")
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(30);
                let timestamp_days = flag(&args, "--timestamp-days")
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(7);
                publish(&apps, &repo, &keys, days, timestamp_days).await
            }
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => fail(e),
        },
        Some("renew-timestamp") => match (path("--repository"), path("--keys")) {
            (Ok(repo), Ok(keys)) => {
                let days = flag(&args, "--days")
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(2);
                renew_timestamp(&repo, &keys, days).await
            }
            (Err(e), _) | (_, Err(e)) => fail(e),
        },
        _ => fail(
            "usage: check APPS | init --repository R --keys K | publish --apps A --repository R --keys K [--days N] [--timestamp-days N] | renew-timestamp --repository R --keys K [--days N]",
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A daily renewal with only the timestamp key keeps the catalogue
    /// loadable by the server's client, with the same targets.
    #[tokio::test]
    async fn a_renewed_timestamp_verifies_against_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let (repo, keys) = (dir.path().join("repo"), dir.path().join("keys"));
        init(&repo, &keys).await.unwrap();
        let apps = dir.path().join("apps");
        std::fs::create_dir_all(apps.join("gallery")).unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../crates/enzimos-server-apps/tests/apps/gallery.toml"),
            apps.join("gallery/app.toml"),
        )
        .unwrap();
        publish(&apps, &repo, &keys, 30, 1).await.unwrap();
        let before = std::fs::read(repo.join("metadata/snapshot.json")).unwrap();
        // Only the timestamp key is at hand.
        let online = dir.path().join("online");
        std::fs::create_dir(&online).unwrap();
        std::fs::set_permissions(&online, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::rename(keys.join("timestamp"), online.join("timestamp")).unwrap();
        let version = |repo: &Path| {
            serde_json::from_slice::<Signed<Timestamp>>(
                &std::fs::read(repo.join("metadata/timestamp.json")).unwrap(),
            )
            .unwrap()
            .signed
            .version
            .get()
        };
        let published = version(&repo);
        renew_timestamp(&repo, &online, 2).await.unwrap();
        assert!(renew_timestamp(&repo, &online, 30).await.is_err());
        assert_eq!(
            std::fs::read(repo.join("metadata/snapshot.json")).unwrap(),
            before
        );
        assert!(version(&repo) > published);
        let url = |p: &str| url::Url::from_directory_path(repo.join(p)).unwrap();
        let loaded = tough::RepositoryLoader::new(
            &std::fs::read(repo.join("metadata/root.json")).unwrap(),
            url("metadata"),
            url("targets"),
        )
        .load()
        .await
        .unwrap();
        assert!(
            loaded
                .targets()
                .signed
                .targets
                .contains_key(&TargetName::new(CATALOGUE_TARGET).unwrap())
        );
    }

    #[test]
    fn icons() {
        assert!(
            icon_problems(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0\"/></svg>")
                .is_empty()
        );
        assert!(!icon_problems(b"<svg><script>alert(1)</script></svg>").is_empty());
        assert!(!icon_problems(b"<svg onload=\"x()\"></svg>").is_empty());
        assert!(
            !icon_problems(b"<svg><image href=\"https://tracker.example/x.png\"/></svg>")
                .is_empty()
        );
        assert!(!icon_problems(b"GIF89a").is_empty());
    }
}
