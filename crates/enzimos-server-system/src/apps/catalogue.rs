//! The app catalogue. One copy is installed with the server; another is
//! fetched from the signed online catalogue. The one with the higher sequence
//! is shown. TUF (through `tough`, as for system updates) checks the
//! signatures, expiry and rollback of `catalogue.json`, whose digests then
//! cover every template and picture, wherever they come from.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use enzimos_server_apps::App;
use enzimos_server_apps::catalogue::{
    self, CATALOGUE_TARGET, Catalogue, Entry, File, MAX_APP_BYTES, MAX_CATALOGUE_BYTES,
    MAX_ICON_BYTES, MAX_SCREENSHOT_BYTES,
};
use futures_util::StreamExt;
use tough::{DefaultTransport, RepositoryLoader, TargetName, Transport, TransportErrorKind};
use url::Url;

use crate::operation::Refusal;
use crate::settings::{self, Source};

const CHECK_TIMEOUT: Duration = Duration::from_secs(600);
const FILE_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOADS: usize = 6;
/// Apps still offered in an earlier version, with its catalogue's sequence.
const KEPT: &str = "kept.json";

fn refuse(e: impl std::fmt::Display) -> Refusal {
    Refusal("catalogue-unavailable", e.to_string())
}

/// The catalogue client's files.
#[derive(Debug, Clone)]
pub struct Client {
    /// TUF metadata, the last verified online catalogue and its files.
    cache: PathBuf,
    settings: settings::Apps,
}

impl Client {
    pub fn new(state: &Path, settings: settings::Apps) -> Self {
        Self {
            cache: state.join("catalogue"),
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

    fn saved(&self) -> Option<Vec<u8>> {
        std::fs::read(self.cache.join(CATALOGUE_TARGET)).ok()
    }

    /// The newer of the installed and the last verified online catalogue,
    /// without network access.
    ///
    /// # Errors
    ///
    /// Neither can be read.
    pub fn held(&self) -> Result<Catalogue, Refusal> {
        let installed = std::fs::read(Path::new(&self.settings.local_dir).join(CATALOGUE_TARGET))
            .map_err(refuse)
            .and_then(|body| Catalogue::read(&body).map_err(refuse));
        let online = (self.settings.source == Source::Online)
            .then(|| Catalogue::read(&self.saved()?).ok())
            .flatten();
        let mut held = match (installed, online) {
            (Ok(installed), Some(online)) if installed.sequence > online.sequence => installed,
            (_, Some(online)) => online,
            (installed, None) => installed?,
        };
        let kept = self.kept();
        for entry in &mut held.apps {
            if self.local(&entry.template, "toml").is_none()
                && let Some(earlier) = kept.iter().find(|k| k.id == entry.id)
            {
                *entry = earlier.clone();
            }
        }
        held.check_templates(|file| self.local(file, "toml"));
        if !held.unavailable.is_empty() {
            tracing::warn!(apps = ?held.unavailable, "apps without a usable template are hidden");
        }
        Ok(held)
    }

    fn kept(&self) -> Vec<Entry> {
        let read = || -> Option<Vec<(u64, Entry)>> {
            serde_json::from_slice(&std::fs::read(self.cache.join(KEPT)).ok()?).ok()
        };
        read()
            .unwrap_or_default()
            .into_iter()
            .map(|(sequence, entry)| Entry { sequence, ..entry })
            .collect()
    }

    fn cached(&self, name: &str) -> PathBuf {
        self.cache.join("targets").join(name)
    }

    fn local(&self, file: &File, extension: &str) -> Option<Vec<u8>> {
        let name = format!("{}.{extension}", file.sha256);
        [
            Path::new(&self.settings.local_dir)
                .join("targets")
                .join(&name),
            self.cached(&name),
        ]
        .iter()
        .filter(|path| std::fs::metadata(path).is_ok_and(|m| m.len() == file.bytes))
        .filter_map(|path| std::fs::read(path).ok())
        .find(|body| file.matches(body))
    }

    /// Downloads and keeps a file. `None` if the catalogue's server doesn't
    /// have it or has something else under its name.
    async fn download(&self, file: &File, extension: &str) -> Result<Option<Vec<u8>>, Refusal> {
        let name = format!("{}.{extension}", file.sha256);
        let url = self
            .url(&self.settings.targets_url)?
            .join(&name)
            .map_err(refuse)?;
        let read = async {
            let mut stream = DefaultTransport::default().fetch(url).await?;
            let mut body = Vec::new();
            while let Some(chunk) = stream.next().await {
                body.extend_from_slice(&chunk?);
                if body.len() as u64 > file.bytes {
                    break;
                }
            }
            Ok::<_, tough::TransportError>(body)
        };
        let body = match tokio::time::timeout(FILE_TIMEOUT, read)
            .await
            .map_err(refuse)?
        {
            Ok(body) if file.matches(&body) => body,
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == TransportErrorKind::FileNotFound => return Ok(None),
            Err(e) => return Err(refuse(e)),
        };
        self.keep(file, extension, &body)?;
        Ok(Some(body))
    }

    fn keep(&self, file: &File, extension: &str, body: &[u8]) -> Result<(), Refusal> {
        let path = self.cached(&format!("{}.{extension}", file.sha256));
        if std::fs::read(&path).is_ok_and(|kept| file.matches(&kept)) {
            return Ok(());
        }
        std::fs::create_dir_all(self.cache.join("targets")).map_err(refuse)?;
        write(&path, body)
    }

    async fn file(&self, file: &File, extension: &str, max: u64) -> Result<Vec<u8>, Refusal> {
        if file.bytes > max {
            return Err(refuse("the file is too large"));
        }
        if let Some(body) = self.local(file, extension) {
            return Ok(body);
        }
        if self.settings.source == Source::Local {
            return Err(refuse("the installed catalogue is incomplete"));
        }
        self.download(file, extension)
            .await?
            .ok_or_else(|| refuse("the catalogue's file is missing or damaged"))
    }

    /// Fetches the online catalogue, verifies it and keeps it with its
    /// templates and logos. On an error the held one stays, except that an
    /// app whose new template is missing or damaged stays at the version held
    /// so far while the others move on.
    pub async fn check(&self) -> Result<(), Refusal> {
        if self.settings.source == Source::Local {
            return Ok(());
        }
        tokio::time::timeout(CHECK_TIMEOUT, self.fetch())
            .await
            .map_err(|_| refuse("the catalogue took too long"))?
    }

    async fn fetch(&self) -> Result<(), Refusal> {
        let body = self.signed_catalogue().await?;
        let mut fresh = Catalogue::read(&body).map_err(refuse)?;
        if let Some(saved) = self.saved()
            && let Ok(previous) = Catalogue::read(&saved)
            && (fresh.sequence < previous.sequence
                || (fresh.sequence == previous.sequence && body != saved))
        {
            return Err(refuse(format!(
                "catalogue {} after {} is a rollback",
                fresh.sequence, previous.sequence
            )));
        }
        let mut templates = futures_util::stream::iter(fresh.apps.clone())
            .map(|app| async move {
                let body = match self.local(&app.template, "toml") {
                    Some(body) => Some(body),
                    None => self.download(&app.template, "toml").await?,
                };
                Ok::<_, Refusal>((app, body))
            })
            .buffer_unordered(DOWNLOADS);
        let mut missing = Vec::new();
        while let Some(result) = templates.next().await {
            match result? {
                // The installed copy can go with a system update.
                (app, Some(body)) => self.keep(&app.template, "toml", &body)?,
                (app, None) => missing.push(app.id),
            }
        }
        drop(templates);
        let held = self.held().unwrap_or_default();
        let mut kept = Vec::new();
        for id in &missing {
            let earlier = held
                .get(id)
                .and_then(|entry| Some((entry, self.local(&entry.template, "toml")?)));
            let Some((entry, body)) = earlier else {
                return Err(refuse(format!("the template of {id} is missing or damaged")));
            };
            self.keep(&entry.template, "toml", &body)?;
            kept.push(entry.clone());
        }
        for entry in &mut fresh.apps {
            if let Some(earlier) = kept.iter().find(|k| k.id == entry.id) {
                *entry = earlier.clone();
            }
        }
        let mut usable = fresh.clone();
        usable.check_templates(|file| self.local(file, "toml"));
        if usable.apps.is_empty() {
            return Err(refuse("the catalogue has no app this server can use"));
        }
        let icons: Vec<File> = fresh
            .apps
            .iter()
            .filter_map(|app| app.icon.clone())
            .filter(|icon| self.local(icon, "svg").is_none())
            .collect();
        let mut icons = futures_util::stream::iter(icons)
            .map(|icon| async move { self.download(&icon, "svg").await })
            .buffer_unordered(DOWNLOADS);
        while icons.next().await.is_some() {}
        drop(icons);
        let kept: Vec<_> = kept.iter().map(|entry| (entry.sequence, entry)).collect();
        write(
            &self.cache.join(KEPT),
            &serde_json::to_vec(&kept).map_err(refuse)?,
        )?;
        write(&self.cache.join(CATALOGUE_TARGET), &body)?;
        self.forget_unlisted(&fresh);
        if missing.is_empty() {
            Ok(())
        } else {
            Err(refuse(format!(
                "missing or damaged templates, earlier versions stay: {}",
                missing.join(", ")
            )))
        }
    }

    async fn signed_catalogue(&self) -> Result<Vec<u8>, Refusal> {
        let root = std::fs::read(&self.settings.root)
            .map_err(|e| refuse(format!("{}: {e}", self.settings.root)))?;
        let datastore = self.cache.join("tuf");
        std::fs::create_dir_all(&datastore).map_err(refuse)?;
        // A clock that once ran ahead would otherwise block every later check.
        let _ = std::fs::remove_file(datastore.join("latest_known_time.json"));
        let repo = RepositoryLoader::new(
            &root,
            self.url(&self.settings.metadata_url)?,
            self.url(&self.settings.targets_url)?,
        )
        .datastore(&datastore)
        .limits(tough::Limits {
            max_root_updates: 32,
            max_root_size: 1024 * 1024,
            max_targets_size: 1024 * 1024,
            max_timestamp_size: 64 * 1024,
            max_snapshot_size: 1024 * 1024,
        })
        .load()
        .await
        .map_err(refuse)?;
        let name = TargetName::new(CATALOGUE_TARGET).map_err(refuse)?;
        let length = repo
            .targets()
            .signed
            .targets
            .get(&name)
            .map(|t| t.length)
            .ok_or_else(|| refuse("catalogue.json is not signed"))?;
        if length == 0 || length > MAX_CATALOGUE_BYTES {
            return Err(refuse("catalogue.json is empty or too large"));
        }
        let mut stream = repo
            .read_target(&name)
            .await
            .map_err(refuse)?
            .ok_or_else(|| refuse("catalogue.json is not signed"))?;
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(&chunk.map_err(refuse)?);
        }
        Ok(body)
    }

    fn forget_unlisted(&self, catalogue: &Catalogue) {
        let listed: HashSet<&str> = catalogue
            .apps
            .iter()
            .flat_map(|a| {
                std::iter::once(&a.template)
                    .chain(&a.icon)
                    .chain(&a.screenshots)
            })
            .map(|f| f.sha256.as_str())
            .collect();
        for file in std::fs::read_dir(self.cache.join("targets"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = file.file_name();
            let digest = name.to_str().and_then(|n| n.split('.').next());
            if !digest.is_some_and(|d| listed.contains(d)) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }

    /// An app's template, checked against its entry and the policy.
    pub async fn app(&self, entry: &Entry) -> Result<(App, Vec<u8>), Refusal> {
        let body = self.file(&entry.template, "toml", MAX_APP_BYTES).await?;
        let app = catalogue::verify(entry, &body).map_err(refuse)?;
        Ok((app, body))
    }

    pub async fn icon(&self, entry: &Entry) -> Result<Vec<u8>, Refusal> {
        let icon = entry
            .icon
            .as_ref()
            .ok_or_else(|| Refusal("not-found", "no icon".into()))?;
        self.file(icon, "svg", MAX_ICON_BYTES).await
    }

    pub async fn screenshot(&self, entry: &Entry, index: usize) -> Result<Vec<u8>, Refusal> {
        let shot = entry
            .screenshots
            .get(index)
            .ok_or_else(|| Refusal("not-found", "no such screenshot".into()))?;
        self.file(shot, "webp", MAX_SCREENSHOT_BYTES).await
    }
}

fn write(path: &Path, body: &[u8]) -> Result<(), Refusal> {
    let folder = path.parent().ok_or_else(|| refuse("no folder"))?;
    let write = || {
        let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
        std::io::Write::write_all(&mut temporary, body)?;
        temporary.as_file().sync_all()?;
        temporary.persist(path)?;
        Ok::<_, std::io::Error>(())
    };
    write().map_err(refuse)
}
