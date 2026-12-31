//! The catalogue: `catalogue.json` lists every app with the digest and size of its template, logo
//! and screenshots. TUF signs `catalogue.json`; the digests in it cover the rest, so a verified
//! catalogue stays usable after its signatures expire.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::schema::{App, Permissions};
use crate::{parse, policy};

/// The catalogue's TUF target name.
pub const CATALOGUE_TARGET: &str = "catalogue.json";
/// The newest template format this server understands. A new template key, value, permission,
/// capability or wider limit raises it, and templates that use it name it in `format`.
pub const FORMAT: u32 = 1;
/// Upper bounds, so a hostile mirror cannot make the server read much.
pub const MAX_CATALOGUE_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_APP_BYTES: u64 = 64 * 1024;
pub const MAX_ICON_BYTES: u64 = 64 * 1024;
pub const MAX_SCREENSHOT_BYTES: u64 = 1024 * 1024;
pub const MAX_SCREENSHOTS: usize = 6;
const MAX_NAME_BYTES: usize = 80;

/// A published file, stored under its digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct File {
    pub sha256: String,
    pub bytes: u64,
}

impl File {
    pub fn of(body: &[u8]) -> Self {
        Self {
            sha256: sha256_hex(body),
            bytes: body.len() as u64,
        }
    }

    pub fn matches(&self, body: &[u8]) -> bool {
        *self == Self::of(body)
    }

    fn valid(&self, max: u64) -> bool {
        (1..=max).contains(&self.bytes)
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub format: u32,
    pub version: String,
    pub summary: String,
    pub categories: Vec<String>,
    pub license: String,
    pub template: File,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<File>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<File>,
    pub permissions: Permissions,
    pub manual_migrations: bool,
    /// Browsers and phones keep the app's data too and send newer changes back after a restore.
    /// It comes from `listing.toml`, because older servers refuse unknown keys in `app.toml`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_copies: bool,
    /// The sequence of the catalogue it was read from.
    #[serde(skip)]
    pub sequence: u64,
}

/// An app that needs a newer server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newer {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalogue {
    /// Grows with every publication; a smaller one is a rollback.
    pub sequence: u64,
    pub apps: Vec<Entry>,
    pub newer: Vec<Newer>,
    pub unavailable: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Published<T> {
    sequence: u64,
    apps: Vec<T>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The catalogue entry for one app, after checking it.
///
/// # Errors
///
/// Every problem with the template, separated by semicolons.
pub fn entry(
    template: &[u8],
    icon: Option<File>,
    screenshots: Vec<File>,
) -> Result<(App, Entry), String> {
    let text = std::str::from_utf8(template).map_err(|_| "app.toml is not UTF-8".to_owned())?;
    if template.len() as u64 > MAX_APP_BYTES {
        return Err("app.toml is too large".into());
    }
    let app = parse(text)?;
    let problems = policy::check(&app);
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let entry = Entry {
        id: app.id.clone(),
        name: app.name.clone(),
        format: app.format,
        version: app.version.clone(),
        summary: app.summary.clone(),
        categories: app.categories.clone(),
        license: app.license.clone(),
        template: File::of(template),
        icon,
        screenshots,
        permissions: app.permissions(),
        manual_migrations: app.manual_migrations,
        local_copies: false,
        sequence: 0,
    };
    Ok((app, entry))
}

/// The bytes of `catalogue.json`.
pub fn publish(sequence: u64, apps: Vec<Entry>) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&Published { sequence, apps })
}

fn read_entry(value: Value) -> Option<Entry> {
    if value["format"].as_u64()? > u64::from(FORMAT) {
        return None;
    }
    let mut entry: Entry = serde_json::from_value(value).ok()?;
    let allowed = |c: &String| policy::ALLOWED_CAPABILITIES.contains(&c.as_str());
    if !entry.template.valid(MAX_APP_BYTES) || !entry.permissions.capabilities.iter().all(allowed) {
        return None;
    }
    entry
        .categories
        .retain(|c| policy::CATEGORIES.contains(&c.as_str()));
    entry.icon = entry.icon.filter(|i| i.valid(MAX_ICON_BYTES));
    entry.screenshots.retain(|s| s.valid(MAX_SCREENSHOT_BYTES));
    entry.screenshots.truncate(MAX_SCREENSHOTS);
    Some(entry)
}

impl Catalogue {
    /// Reads `catalogue.json`. An app this server can't read completely goes
    /// to `newer`, or is left out if it has no usable id and name.
    ///
    /// # Errors
    ///
    /// The body has no `sequence` or no list of `apps`.
    pub fn read(body: &[u8]) -> Result<Self, String> {
        let published: Published<Value> =
            serde_json::from_slice(body).map_err(|e| format!("catalogue.json: {e}"))?;
        let mut catalogue = Self {
            sequence: published.sequence,
            ..Self::default()
        };
        let mut seen = std::collections::BTreeSet::new();
        for value in published.apps {
            let (Some(id), Some(name)) = (value["id"].as_str(), value["name"].as_str()) else {
                continue;
            };
            let named = !name.trim().is_empty() && name.len() <= MAX_NAME_BYTES;
            if !policy::valid_id(id) || !named || !seen.insert(id.to_owned()) {
                continue;
            }
            let newer = Newer {
                id: id.to_owned(),
                name: name.to_owned(),
            };
            match read_entry(value) {
                Some(entry) => catalogue.apps.push(Entry {
                    sequence: catalogue.sequence,
                    ..entry
                }),
                None => catalogue.newer.push(newer),
            }
        }
        Ok(catalogue)
    }

    /// Checks every app's template, which `template` looks up without the
    /// network. An app without its template becomes unavailable, one whose
    /// template this server can't use needs a newer server.
    pub fn check_templates(&mut self, template: impl Fn(&File) -> Option<Vec<u8>>) {
        for entry in std::mem::take(&mut self.apps) {
            match template(&entry.template) {
                Some(body) if verify(&entry, &body).is_ok() => self.apps.push(entry),
                Some(_) => self.newer.push(Newer {
                    id: entry.id,
                    name: entry.name,
                }),
                None => self.unavailable.push(entry.id),
            }
        }
    }

    /// Whether the app is in the catalogue, even if it can't be installed.
    pub fn lists(&self, id: &str) -> bool {
        self.get(id).is_some()
            || self.newer.iter().any(|a| a.id == id)
            || self.unavailable.iter().any(|a| a == id)
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.apps.iter().find(|a| a.id == id)
    }
}

/// Checks a template against its catalogue entry and the policy.
///
/// # Errors
///
/// The template is not the listed one, breaks the policy, or asks for other
/// permissions than its entry shows.
pub fn verify(entry: &Entry, template: &[u8]) -> Result<App, String> {
    if !entry.template.matches(template) {
        return Err(format!("{} does not match the catalogue", entry.id));
    }
    let (app, found) = self::entry(template, None, Vec::new())?;
    let shown = |e: &Entry| {
        (
            e.id.clone(),
            e.version.clone(),
            e.permissions.clone(),
            e.manual_migrations,
        )
    };
    if shown(&found) != shown(entry) {
        return Err(format!("{} differs from its catalogue entry", entry.id));
    }
    Ok(app)
}
