//! The app catalogue. By default it is the one installed with the server
//! (a package file, so system updates bring new apps and versions). The
//! signed online catalogue is the other source: TUF (through `tough`, as for
//! system updates) checks signatures, expiry and rollback of the metadata;
//! the catalogue's own sequence must not go back either. Either way every
//! `app.toml` must match its catalogue entry and pass the policy.

use std::path::{Path, PathBuf};

use enzimos_server_apps::App;
use enzimos_server_apps::catalogue::{
    self, CATALOGUE_TARGET, Catalogue, Entry, MAX_APP_BYTES, MAX_CATALOGUE_BYTES, MAX_ICON_BYTES,
};
use futures_util::StreamExt;
use tough::{Repository, RepositoryLoader, TargetName};
use url::Url;

use crate::operation::Refusal;
use crate::settings::{self, Source};

/// At most this many screenshots per app, each at most this large.
pub const MAX_SCREENSHOTS: usize = 6;
pub const MAX_SCREENSHOT_BYTES: u64 = 1024 * 1024;

fn refuse(e: impl std::fmt::Display) -> Refusal {
    Refusal("catalogue-unavailable", e.to_string())
}

/// The catalogue client's files.
#[derive(Debug, Clone)]
pub struct Client {
    /// Verified TUF metadata, kept for expiry and rollback checks.
    pub datastore: PathBuf,
    /// The last verified catalogue.
    pub saved: PathBuf,
    pub settings: settings::Apps,
}

impl Client {
    pub fn new(state: &Path, settings: settings::Apps) -> Self {
        Self {
            datastore: state.join("tuf"),
            saved: state.join("catalogue.json"),
            settings,
        }
    }

    fn url(&self, value: &str) -> Result<Url, Refusal> {
        let url = Url::parse(value).map_err(refuse)?;
        let allowed = match url.scheme() {
            "https" => true,
            "http" | "file" => self.settings.lab_http,
            _ => false,
        };
        if !allowed || !url.path().ends_with('/') {
            return Err(refuse(format!(
                "{value}: the catalogue needs an https:// address ending in /"
            )));
        }
        Ok(url)
    }

    async fn load(&self) -> Result<Repository, Refusal> {
        let root = std::fs::read(&self.settings.root)
            .map_err(|e| refuse(format!("{}: {e}", self.settings.root)))?;
        std::fs::create_dir_all(&self.datastore).map_err(refuse)?;
        RepositoryLoader::new(
            &root,
            self.url(&self.settings.metadata_url)?,
            self.url(&self.settings.targets_url)?,
        )
        .datastore(&self.datastore)
        .limits(tough::Limits {
            max_root_updates: 32,
            max_root_size: 1024 * 1024,
            max_targets_size: 4 * 1024 * 1024,
            max_timestamp_size: 64 * 1024,
            max_snapshot_size: 1024 * 1024,
        })
        .load()
        .await
        .map_err(refuse)
    }

    fn local(&self) -> Option<&Path> {
        (self.settings.source == Source::Local).then(|| Path::new(&self.settings.local_dir))
    }

    /// The last verified catalogue, without network access.
    pub fn saved(&self) -> Option<Catalogue> {
        if let Some(dir) = self.local() {
            return local_catalogue(dir).ok();
        }
        let body = std::fs::read(&self.saved).ok()?;
        serde_json::from_slice(&body).ok()
    }

    /// Fetches and verifies the current catalogue, and keeps it.
    pub async fn refresh(&self) -> Result<Catalogue, Refusal> {
        if let Some(dir) = self.local() {
            return local_catalogue(dir);
        }
        let repo = self.load().await?;
        let body = target(&repo, CATALOGUE_TARGET, MAX_CATALOGUE_BYTES).await?;
        let fresh: Catalogue = serde_json::from_slice(&body).map_err(refuse)?;
        fresh.validate().map_err(refuse)?;
        if let Some(previous) = self.saved() {
            fresh.follows(&previous).map_err(refuse)?;
        }
        write(&self.saved, &body)?;
        Ok(fresh)
    }

    /// Fetches one app's template and checks it against its entry.
    pub async fn app(&self, entry: &Entry) -> Result<(App, Vec<u8>), Refusal> {
        if let Some(dir) = self.local() {
            let body = read_bounded(&dir.join(&entry.id).join("app.toml"), MAX_APP_BYTES)?;
            let app = catalogue::verify(entry, &body).map_err(refuse)?;
            return Ok((app, body));
        }
        let repo = self.load().await?;
        let body = target(&repo, &entry.target, MAX_APP_BYTES).await?;
        let app = catalogue::verify(entry, &body).map_err(refuse)?;
        Ok((app, body))
    }

    pub async fn icon(&self, entry: &Entry) -> Result<Vec<u8>, Refusal> {
        let name = entry
            .icon
            .as_ref()
            .ok_or_else(|| Refusal("not-found", "no icon".into()))?;
        if let Some(dir) = self.local() {
            return read_bounded(&dir.join(&entry.id).join("icon.svg"), MAX_ICON_BYTES);
        }
        let repo = self.load().await?;
        target(&repo, name, MAX_ICON_BYTES).await
    }

    /// The app's screenshots, in order. Only the installed catalogue has them.
    pub fn screenshots(&self, entry: &Entry) -> Vec<PathBuf> {
        let Some(dir) = self.local() else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir.join(&entry.id).join("screenshots"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "webp"))
            .collect();
        found.sort();
        found.truncate(MAX_SCREENSHOTS);
        found
    }

    pub fn screenshot(&self, entry: &Entry, index: usize) -> Result<Vec<u8>, Refusal> {
        let path = self
            .screenshots(entry)
            .into_iter()
            .nth(index)
            .ok_or_else(|| Refusal("not-found", "no such screenshot".into()))?;
        read_bounded(&path, MAX_SCREENSHOT_BYTES)
    }
}

/// The installed catalogue: every folder whose `app.toml` names the same id
/// and passes the policy. A broken app is left out (and logged) rather than
/// hiding the others.
pub fn local_catalogue(dir: &Path) -> Result<Catalogue, Refusal> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| refuse(format!("{}: {e}", dir.display())))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    folders.sort();
    let mut apps = Vec::new();
    for folder in folders {
        let id = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let icon = folder
            .join("icon.svg")
            .is_file()
            .then(|| catalogue::icon_target(&id));
        let built = read_bounded(&folder.join("app.toml"), MAX_APP_BYTES)
            .map_err(|e| e.1)
            .and_then(|body| catalogue::entry(&body, icon));
        match built {
            Ok((_, entry)) if entry.id == id => apps.push(entry),
            Ok((_, entry)) => {
                tracing::error!(folder = %id, app = %entry.id, "catalogue folder and app id differ")
            }
            Err(e) => tracing::error!(app = %id, %e, "catalogue app left out"),
        }
    }
    apps.truncate(catalogue::MAX_APPS);
    let catalogue = Catalogue {
        schema: 1,
        sequence: 0,
        apps,
    };
    catalogue.validate().map_err(refuse)?;
    Ok(catalogue)
}

fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, Refusal> {
    let size = std::fs::metadata(path)
        .map_err(|e| Refusal("not-found", format!("{}: {e}", path.display())))?
        .len();
    if size == 0 || size > max {
        return Err(refuse(format!("{} is empty or too large", path.display())));
    }
    std::fs::read(path).map_err(refuse)
}

fn write(path: &Path, body: &[u8]) -> Result<(), Refusal> {
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, body)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(refuse)
}

/// A signed target's bytes, bounded by `max` and by its signed length.
async fn target(repo: &Repository, name: &str, max: u64) -> Result<Vec<u8>, Refusal> {
    let name = TargetName::new(name).map_err(refuse)?;
    let length = repo
        .targets()
        .signed
        .targets
        .get(&name)
        .map(|t| t.length)
        .ok_or_else(|| refuse(format!("{} is not signed", name.raw())))?;
    if length == 0 || length > max {
        return Err(refuse(format!("{} is too large", name.raw())));
    }
    let stream = repo
        .read_target(&name)
        .await
        .map_err(refuse)?
        .ok_or_else(|| refuse("unsigned target"))?;
    futures_util::pin_mut!(stream);
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(refuse)?;
        if (body.len() + chunk.len()) as u64 > length {
            return Err(refuse("target longer than signed"));
        }
        body.extend_from_slice(&chunk);
    }
    if body.len() as u64 != length {
        return Err(refuse("target shorter than signed"));
    }
    Ok(body)
}
