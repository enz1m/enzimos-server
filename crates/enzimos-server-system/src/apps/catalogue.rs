//! Fetching the signed app catalogue. TUF (through `tough`, as for system
//! updates) checks signatures, expiry and rollback of the metadata; the
//! catalogue's own sequence must not go back either, and every fetched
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
use crate::settings;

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

    /// The last verified catalogue, without network access.
    pub fn saved(&self) -> Option<Catalogue> {
        let body = std::fs::read(&self.saved).ok()?;
        serde_json::from_slice(&body).ok()
    }

    /// Fetches and verifies the current catalogue, and keeps it.
    pub async fn refresh(&self) -> Result<Catalogue, Refusal> {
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
        let repo = self.load().await?;
        target(&repo, name, MAX_ICON_BYTES).await
    }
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
