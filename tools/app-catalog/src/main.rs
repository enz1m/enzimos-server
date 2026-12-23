//! `enzimos-server-app-catalog`: checks app templates and publishes the
//! signed app catalogue.
//!
//! The repository and key layout are those of `enzimos-updates init`
//! (TUF; ed25519 keys as PKCS#8 PEM in `KEYS/<role>/*.pem`; two signatures
//! on root and targets), so that tool's `rotate-root` and `serve` work on a
//! catalogue repository too. `catalogue.json` is the only TUF target; it
//! names the other files in `targets/` by digest.
//!
//!   check APPS_DIR
//!   build --apps APPS_DIR --sequence N --output DIR
//!   init --repository REPO --keys KEYS
//!   publish --apps APPS_DIR --sequence N --repository REPO --keys KEYS [--days N] [--timestamp-days N]
//!   renew-timestamp --repository REPO --keys KEYS [--days N]
//!   expiry --repository REPO
//!   verify --root FILE --metadata URL --targets URL --sequence N
//!
//! `build` writes the unsigned copy that is installed with the server.
//! `renew-timestamp` needs only the timestamp key, so a daily job can keep a
//! published catalogue fresh while the other keys stay offline. `expiry`
//! fails once a signature needs attention. `verify` loads a published
//! catalogue and all its files with the server's own client.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use enzimos_server_apps::catalogue::{
    self, CATALOGUE_TARGET, Catalogue, Entry, File, MAX_ICON_BYTES, MAX_SCREENSHOT_BYTES,
    MAX_SCREENSHOTS,
};
use enzimos_server_system::apps::catalogue::Client;
use enzimos_server_system::settings;
use tough::TargetName;
use tough::editor::RepositoryEditor;
use tough::editor::signed::SignedRole;
use tough::key_source::KeySource;
use tough::schema::{
    KeyHolder, Role, RoleKeys, RoleType, Root, Signed, Snapshot, Targets, Timestamp,
};
use tough::sign::Sign;
use zeroize::Zeroizing;

const DAY: i64 = 86_400;
/// Days a published timestamp and the other roles must have left.
const MIN_TIMESTAMP_DAYS: i64 = 3;
const MIN_ROLE_DAYS: i64 = 14;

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
    Ok(jiff::Timestamp::from_second(now + days * DAY)?)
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

/// The checked apps, and every file they name with its extension.
struct Built {
    apps: Vec<Entry>,
    files: Vec<(File, &'static str, Vec<u8>)>,
}

fn icon_problems(svg: &[u8]) -> Vec<String> {
    let mut problems = Vec::new();
    let text = String::from_utf8_lossy(svg).to_lowercase();
    if svg.len() as u64 > MAX_ICON_BYTES {
        problems.push("icon.svg is larger than 64 KiB".into());
    }
    if !text.trim_start().starts_with('<') || !text.contains("<svg") {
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

fn screenshots(app: &Path, problems: &mut Vec<String>) -> Result<Vec<Vec<u8>>> {
    let dir = app.join("screenshots");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    paths.sort();
    if paths.len() > MAX_SCREENSHOTS {
        problems.push(format!("more than {MAX_SCREENSHOTS} screenshots"));
    }
    let mut out = Vec::new();
    for path in paths {
        let body = std::fs::read(&path)?;
        if body.get(..4) != Some(b"RIFF") || body.get(8..12) != Some(b"WEBP") {
            problems.push(format!("{} is not a WebP image", path.display()));
        }
        if body.len() as u64 > MAX_SCREENSHOT_BYTES {
            problems.push(format!("{} is larger than 1 MiB", path.display()));
        }
        out.push(body);
    }
    Ok(out)
}

/// Reads and checks every app folder, or fails with every problem found.
fn build(apps: &Path) -> Result<Built> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(apps)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    dirs.retain(|d| d.is_dir());
    dirs.sort();
    let mut built = Built {
        apps: Vec::new(),
        files: Vec::new(),
    };
    let mut all_problems = Vec::new();
    for dir in dirs {
        let name = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let toml = match std::fs::read(dir.join("app.toml")) {
            Ok(t) => t,
            Err(e) => {
                all_problems.push(format!("{name}: app.toml: {e}"));
                continue;
            }
        };
        let mut problems = Vec::new();
        let icon = std::fs::read(dir.join("icon.svg")).ok();
        match &icon {
            Some(svg) => problems.extend(icon_problems(svg)),
            None => problems.push("icon.svg is missing".into()),
        }
        let shots = screenshots(&dir, &mut problems)?;
        match catalogue::entry(
            &toml,
            icon.as_deref().map(File::of),
            shots.iter().map(|s| File::of(s)).collect(),
        ) {
            Ok((_, entry)) if entry.id != name => problems.push(format!(
                "the directory must be named after the id {}",
                entry.id
            )),
            Ok((_, entry)) => {
                built.files.push((entry.template.clone(), "toml", toml));
                built.apps.push(entry);
            }
            Err(e) => problems.push(e),
        }
        built
            .files
            .extend(icon.map(|body| (File::of(&body), "svg", body)));
        built.files.extend(
            shots
                .into_iter()
                .map(|body| (File::of(&body), "webp", body)),
        );
        all_problems.extend(problems.into_iter().map(|p| format!("{name}: {p}")));
    }
    if !all_problems.is_empty() {
        return fail(all_problems.join("\n"));
    }
    if built.apps.is_empty() {
        return fail(format!("no apps in {}", apps.display()));
    }
    Ok(built)
}

fn write_files(built: &Built, targets: &Path) -> Result<()> {
    std::fs::create_dir_all(targets)?;
    for (file, extension, body) in &built.files {
        write_public(&targets.join(format!("{}.{extension}", file.sha256)), body)?;
    }
    Ok(())
}

fn build_copy(apps: &Path, sequence: u64, output: &Path) -> Result<()> {
    let built = build(apps)?;
    write_files(&built, &output.join("targets"))?;
    let count = built.apps.len();
    write_public(
        &output.join(CATALOGUE_TARGET),
        &catalogue::publish(sequence, built.apps)?,
    )?;
    println!("catalogue {sequence} with {count} apps");
    Ok(())
}

/// The sequence of the catalogue the repository published last.
fn published_sequence(repo: &Path, root: &Signed<Root>) -> Result<u64> {
    let Ok(body) = std::fs::read(repo.join("metadata/targets.json")) else {
        return Ok(0);
    };
    let old: Signed<Targets> = serde_json::from_slice(&body)?;
    root.signed.verify_role(&old)?;
    let target = old
        .signed
        .targets
        .get(&TargetName::new(CATALOGUE_TARGET)?)
        .ok_or("the published targets name no catalogue")?;
    let sha256: String = target
        .hashes
        .sha256
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let body = std::fs::read(repo.join(format!("targets/{sha256}.{CATALOGUE_TARGET}")))?;
    if catalogue::sha256_hex(&body) != sha256 {
        return fail("the published catalogue.json is damaged");
    }
    Ok(Catalogue::read(&body)?.sequence)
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
    sequence: u64,
    repo: &Path,
    keys: &Path,
    days: i64,
    timestamp_days: i64,
) -> Result<()> {
    if !(1..=90).contains(&days) || !(1..=days).contains(&timestamp_days) {
        return fail("lifetimes: 1 to 90 days, the timestamp no longer than the rest");
    }
    let built = build(apps)?;
    let root: Signed<Root> =
        serde_json::from_slice(&std::fs::read(repo.join("metadata/root.json"))?)?;
    root.signed.verify_role(&root)?;
    let previous = published_sequence(repo, &root)?;
    if sequence <= previous {
        return fail(format!(
            "sequence {sequence} must be higher than the published {previous}"
        ));
    }
    let old_version = match std::fs::read(repo.join("metadata/snapshot.json")) {
        Ok(body) => {
            let old: Signed<Snapshot> = serde_json::from_slice(&body)?;
            root.signed.verify_role(&old)?;
            old.signed.version.get()
        }
        Err(_) => 0,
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
    write_files(&built, &repo.join("targets"))?;
    let count = built.apps.len();
    add_target(
        repo,
        &mut editor,
        CATALOGUE_TARGET,
        &catalogue::publish(sequence, built.apps)?,
    )
    .await?;
    let version = version_now(old_version)?;
    let expires = in_days(days)?;
    editor.targets_version(version)?;
    editor.targets_expires(expires)?;
    editor
        .snapshot_version(version)
        .snapshot_expires(expires)
        .timestamp_version(version_now(old_timestamp)?)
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
    println!("signed catalogue {sequence} with {count} apps");
    Ok(())
}

/// The next version of a role: the seconds since 1970, or one more than
/// `previous`. Publishing offline and renewing online both move forward,
/// whichever copy of the repository they start from, and what an interrupted
/// publish left behind never has the name of a later one.
fn version_now(previous: u64) -> Result<NonZeroU64> {
    let seconds = jiff::Timestamp::now().as_second().max(0) as u64;
    Ok(NonZeroU64::new(seconds.max(previous + 1)).ok_or("timestamp version")?)
}

/// Signs a new `timestamp.json` naming the same snapshot, valid for `days`
/// or as long as the snapshot is.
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
    let snapshot: Signed<Snapshot> =
        serde_json::from_slice(&std::fs::read(repo.join("metadata/snapshot.json"))?)?;
    root.signed.verify_role(&snapshot)?;
    if snapshot.signed.expires <= in_days(0)? {
        return fail("the snapshot has expired: publish the catalogue again");
    }
    let expires = in_days(days)?.min(snapshot.signed.expires);
    let mut timestamp = old.signed;
    timestamp.version = version_now(timestamp.version.get())?;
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

/// Fails if a role in `metadata` isn't signed by its root or expires soon.
fn expiry(metadata: &Path) -> Result<()> {
    fn role<T: Role + serde::de::DeserializeOwned>(
        root: &Signed<Root>,
        metadata: &Path,
        name: &str,
        min_days: i64,
    ) -> Result<()> {
        let signed: Signed<T> =
            serde_json::from_slice(&std::fs::read(metadata.join(format!("{name}.json")))?)?;
        root.signed.verify_role(&signed)?;
        let expires = signed.signed.expires();
        println!("{name} expires {expires}");
        if expires < in_days(min_days)? {
            return fail(format!(
                "{name} has less than {min_days} days left: {expires}"
            ));
        }
        Ok(())
    }
    let root: Signed<Root> = serde_json::from_slice(&std::fs::read(metadata.join("root.json"))?)?;
    role::<Root>(&root, metadata, "root", MIN_ROLE_DAYS)?;
    role::<Targets>(&root, metadata, "targets", MIN_ROLE_DAYS)?;
    role::<Snapshot>(&root, metadata, "snapshot", MIN_ROLE_DAYS)?;
    role::<Timestamp>(&root, metadata, "timestamp", MIN_TIMESTAMP_DAYS)
}

/// Loads a published catalogue as a new server would, with every file.
async fn verify(root: &Path, metadata: &str, targets: &str, sequence: u64) -> Result<()> {
    let state = tempfile::tempdir()?;
    let client = Client::new(
        state.path(),
        settings::Apps {
            source: settings::Source::Online,
            local_dir: state.path().join("none").display().to_string(),
            root: root.display().to_string(),
            metadata_url: metadata.into(),
            targets_url: targets.into(),
            lab_http: !metadata.starts_with("https://"),
        },
    );
    client.check().await.map_err(|e| e.1)?;
    let held = client.held().map_err(|e| e.1)?;
    if held.sequence != sequence {
        return fail(format!(
            "catalogue {} is published, not {sequence}",
            held.sequence
        ));
    }
    if !held.unavailable.is_empty() || !held.newer.is_empty() {
        return fail(format!(
            "unusable apps: {:?} {:?}",
            held.unavailable, held.newer
        ));
    }
    for app in &held.apps {
        let named = |e: enzimos_server_system::operation::Refusal| format!("{}: {}", app.id, e.1);
        client.app(app).await.map_err(named)?;
        client.icon(app).await.map_err(named)?;
        for index in 0..app.screenshots.len() {
            client.screenshot(app, index).await.map_err(named)?;
        }
    }
    println!(
        "catalogue {sequence} with {} apps is published",
        held.apps.len()
    );
    expiry(&state.path().join("catalogue/tuf"))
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
    let sequence = flag(&args, "--sequence")
        .and_then(|n| n.parse::<u64>().ok())
        .ok_or_else(|| "--sequence N is required".to_owned());
    let result: Result<()> = match args.first().map(String::as_str) {
        Some("check") if args.len() == 2 => {
            build(Path::new(&args[1])).map(|built| println!("{} apps pass", built.apps.len()))
        }
        Some("build") => match (path("--apps"), sequence, path("--output")) {
            (Ok(apps), Ok(sequence), Ok(output)) => build_copy(&apps, sequence, &output),
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => fail(e),
        },
        Some("init") => match (path("--repository"), path("--keys")) {
            (Ok(repo), Ok(keys)) => init(&repo, &keys).await,
            (Err(e), _) | (_, Err(e)) => fail(e),
        },
        Some("publish") => match (
            path("--apps"),
            sequence,
            path("--repository"),
            path("--keys"),
        ) {
            (Ok(apps), Ok(sequence), Ok(repo), Ok(keys)) => {
                let days = flag(&args, "--days")
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(90);
                let timestamp_days = flag(&args, "--timestamp-days")
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(7);
                publish(&apps, sequence, &repo, &keys, days, timestamp_days).await
            }
            (Err(e), ..) | (_, Err(e), ..) | (_, _, Err(e), _) | (.., Err(e)) => fail(e),
        },
        Some("renew-timestamp") => match (path("--repository"), path("--keys")) {
            (Ok(repo), Ok(keys)) => {
                let days = flag(&args, "--days")
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(7);
                renew_timestamp(&repo, &keys, days).await
            }
            (Err(e), _) | (_, Err(e)) => fail(e),
        },
        Some("expiry") => match path("--repository") {
            Ok(repo) => expiry(&repo.join("metadata")),
            Err(e) => fail(e),
        },
        Some("verify") => match (
            path("--root"),
            flag(&args, "--metadata"),
            flag(&args, "--targets"),
            sequence,
        ) {
            (Ok(root), Some(metadata), Some(targets), Ok(sequence)) => {
                verify(&root, &metadata, &targets, sequence).await
            }
            _ => fail("verify needs --root, --metadata, --targets and --sequence"),
        },
        _ => fail(
            "usage: check APPS | build --apps A --sequence N --output DIR | init --repository R --keys K | publish --apps A --sequence N --repository R --keys K [--days N] [--timestamp-days N] | renew-timestamp --repository R --keys K [--days N] | expiry --repository R | verify --root FILE --metadata URL --targets URL --sequence N",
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

    #[test]
    fn the_shipped_catalogue_passes() {
        let apps = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalogue");
        assert!(!build(&apps).unwrap().apps.is_empty());
    }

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
        std::fs::write(apps.join("gallery/icon.svg"), "<svg/>").unwrap();
        publish(&apps, 1, &repo, &keys, 30, 1).await.unwrap();
        assert!(publish(&apps, 1, &repo, &keys, 30, 1).await.is_err());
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
        assert!(expiry(&repo.join("metadata")).is_err(), "two days are left");
        renew_timestamp(&repo, &online, 7).await.unwrap();
        expiry(&repo.join("metadata")).unwrap();
        assert!(renew_timestamp(&repo, &online, 30).await.is_err());
        assert_eq!(
            std::fs::read(repo.join("metadata/snapshot.json")).unwrap(),
            before
        );
        assert!(version(&repo) > published);
        let url = |p: &str| url::Url::from_directory_path(repo.join(p)).unwrap();
        let root = repo.join("metadata/root.json");
        let (metadata, targets) = (url("metadata"), url("targets"));
        verify(&root, metadata.as_str(), targets.as_str(), 1)
            .await
            .unwrap();
        let icon = File::of(b"<svg/>").sha256;
        std::fs::remove_file(repo.join(format!("targets/{icon}.svg"))).unwrap();
        assert!(
            verify(&root, metadata.as_str(), targets.as_str(), 1)
                .await
                .is_err()
        );
    }

    fn app(apps: &Path, id: &str, version: &str) {
        let template = include_str!("../../../crates/enzimos-server-apps/tests/apps/gallery.toml")
            .replace("id = \"gallery\"", &format!("id = \"{id}\""))
            .replace("version = \"2.4.1\"", &format!("version = \"{version}\""));
        std::fs::create_dir_all(apps.join(id)).unwrap();
        std::fs::write(apps.join(id).join("app.toml"), template).unwrap();
        std::fs::write(apps.join(id).join("icon.svg"), "<svg/>").unwrap();
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let to = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy(&entry.path(), &to);
            } else {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_server_takes_only_newer_verified_catalogues() {
        let dir = tempfile::tempdir().unwrap();
        let path = |p: &str| dir.path().join(p);
        let url = |p: &str| {
            url::Url::from_directory_path(dir.path().join(p))
                .unwrap()
                .to_string()
        };
        let (apps, repo, keys) = (path("apps"), path("repo"), path("keys"));
        app(&apps, "gallery", "1.0");
        build_copy(&apps, 1, &path("installed")).unwrap();
        init(&repo, &keys).await.unwrap();
        let client = Client::new(
            &path("state"),
            settings::Apps {
                source: settings::Source::Online,
                local_dir: path("installed").display().to_string(),
                root: repo.join("metadata/root.json").display().to_string(),
                metadata_url: url("repo/metadata"),
                targets_url: url("repo/targets"),
                lab_http: true,
            },
        );
        let shown = || {
            let held = client.held().unwrap();
            let apps: Vec<_> = held
                .apps
                .iter()
                .map(|a| format!("{} {}", a.id, a.version))
                .collect();
            (held.sequence, apps.join(", "))
        };
        assert!(client.check().await.is_err(), "nothing is published yet");
        assert_eq!(shown(), (1, "gallery 1.0".into()));

        app(&apps, "gallery", "2.0");
        app(&apps, "notes", "1.0");
        publish(&apps, 2, &repo, &keys, 30, 7).await.unwrap();
        client.check().await.unwrap();
        let second = (2, "gallery 2.0, notes 1.0".to_owned());
        assert_eq!(shown(), second);
        copy(&repo, &path("old"));

        app(&apps, "gallery", "3.0");
        publish(&apps, 3, &repo, &keys, 30, 7).await.unwrap();
        copy(&repo, &path("good"));
        let catalogue = |repo: &Path| {
            std::fs::read_dir(repo.join("targets"))
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.to_string_lossy().ends_with(CATALOGUE_TARGET))
                .collect::<Vec<_>>()
        };
        for file in catalogue(&repo) {
            let body = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, body.replace("3.0", "3.1")).unwrap();
        }
        assert!(client.check().await.is_err(), "tampered");
        assert_eq!(shown(), second);

        let timestamp = repo.join("metadata/timestamp.json");
        let text = std::fs::read_to_string(&timestamp).unwrap();
        let old: Signed<Timestamp> = serde_json::from_str(&text).unwrap();
        let root: Signed<Root> =
            serde_json::from_slice(&std::fs::read(repo.join("metadata/root.json")).unwrap())
                .unwrap();
        copy(&path("good"), &repo);
        let mut expired = old.signed;
        expired.expires = in_days(-1).unwrap();
        let signed = SignedRole::new(
            expired,
            &KeyHolder::Root(root.signed),
            &role_keys(&keys, "timestamp").unwrap(),
            &SystemRandom::new(),
        )
        .await
        .unwrap();
        std::fs::write(&timestamp, signed.buffer()).unwrap();
        assert!(client.check().await.is_err(), "expired");
        assert_eq!(shown(), second);

        copy(&path("good"), &repo);
        let gallery = build(&apps).unwrap().apps[0].template.sha256.clone();
        std::fs::write(repo.join(format!("targets/{gallery}.toml")), "damaged").unwrap();
        assert!(client.check().await.is_err(), "incomplete");
        assert_eq!(
            shown(),
            (3, "gallery 2.0, notes 1.0".into()),
            "only the damaged app stays behind"
        );
        let held = client.held().unwrap();
        assert_eq!(held.get("gallery").unwrap().sequence, 2);
        copy(&path("good"), &repo);
        client.check().await.unwrap();
        assert_eq!(shown(), (3, "gallery 3.0, notes 1.0".into()));

        copy(&path("old"), &repo);
        assert!(client.check().await.is_err(), "older");
        assert_eq!(shown().0, 3);

        copy(&path("good"), &repo);
        app(&apps, "wiki", "1.0");
        publish(&apps, 4, &repo, &keys, 30, 7).await.unwrap();
        let wiki = build(&apps).unwrap().apps[2].template.sha256.clone();
        std::fs::remove_file(repo.join(format!("targets/{wiki}.toml"))).unwrap();
        assert!(client.check().await.is_err(), "a new app without template");
        assert_eq!(shown(), (3, "gallery 3.0, notes 1.0".into()));

        let checked = path("state/catalogue/checked");
        let good: i64 = std::fs::read_to_string(&checked).unwrap().parse().unwrap();
        assert_eq!(client.old_days(good + 13 * 86_400), None);
        assert_eq!(client.old_days(good + 15 * 86_400), Some(15));
    }
}
