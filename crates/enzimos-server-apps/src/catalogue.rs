//! The catalogue: one signed `catalogue.json` target listing every app, and
//! each app's `app.toml` and `icon.svg` as the targets `app-<id>.toml` and
//! `icon-<id>.svg` (TUF's consistent snapshots store each version under its
//! digest). TUF signs
//! and freshens the targets; this module checks that what was fetched is
//! what the catalogue lists.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::schema::{App, Permissions};
use crate::{parse, policy};

/// The catalogue's own target name.
pub const CATALOGUE_TARGET: &str = "catalogue.json";
/// Upper bounds, so a hostile mirror cannot make the server read much.
pub const MAX_CATALOGUE_BYTES: u64 = 512 * 1024;
pub const MAX_APP_BYTES: u64 = 64 * 1024;
pub const MAX_ICON_BYTES: u64 = 64 * 1024;
pub const MAX_APPS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Catalogue {
    pub schema: u32,
    /// Grows with every publication; a smaller one is a rollback.
    pub sequence: u64,
    pub apps: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub categories: Vec<String>,
    pub license: String,
    /// The `app.toml` target and its digest and size.
    pub target: String,
    pub sha256: String,
    pub bytes: u64,
    /// An SVG icon target, if the app has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub permissions: Permissions,
    pub manual_migrations: bool,
}

/// Target names are flat: TUF clients put the digest in front of the whole
/// name under consistent snapshots, so a name with folders would not match
/// where a publisher stores it.
pub fn app_target(id: &str) -> String {
    format!("app-{id}.toml")
}

pub fn icon_target(id: &str) -> String {
    format!("icon-{id}.svg")
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The catalogue entry for one app, after checking it.
pub fn entry(app_toml: &[u8], icon_target: Option<String>) -> Result<(App, Entry), String> {
    let text = std::str::from_utf8(app_toml).map_err(|_| "app.toml is not UTF-8".to_owned())?;
    if app_toml.len() as u64 > MAX_APP_BYTES {
        return Err("app.toml is too large".into());
    }
    let app = parse(text)?;
    let problems = policy::check(&app);
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let sha256 = sha256_hex(app_toml);
    let entry = Entry {
        id: app.id.clone(),
        name: app.name.clone(),
        version: app.version.clone(),
        summary: app.summary.clone(),
        categories: app.categories.clone(),
        license: app.license.clone(),
        target: app_target(&app.id),
        sha256,
        bytes: app_toml.len() as u64,
        icon: icon_target,
        permissions: app.permissions(),
        manual_migrations: app.manual_migrations,
    };
    Ok((app, entry))
}

impl Catalogue {
    /// Checks the catalogue's own consistency.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != 1 {
            return Err(format!("catalogue schema {}", self.schema));
        }
        if self.apps.len() > MAX_APPS {
            return Err("too many apps".into());
        }
        let mut ids: Vec<&str> = self.apps.iter().map(|a| a.id.as_str()).collect();
        ids.sort();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err("an app is listed twice".into());
        }
        for app in &self.apps {
            let icon_ok = app.icon.as_ref().is_none_or(|i| *i == icon_target(&app.id));
            if app.target != app_target(&app.id) || app.bytes > MAX_APP_BYTES || !icon_ok {
                return Err(format!("entry {} is malformed", app.id));
            }
        }
        Ok(())
    }

    /// Checks a newer catalogue against the one held: the sequence never
    /// goes back, and the same sequence means the same catalogue.
    pub fn follows(&self, previous: &Catalogue) -> Result<(), String> {
        if self.sequence < previous.sequence
            || (self.sequence == previous.sequence && self != previous)
        {
            return Err(format!(
                "catalogue {} after {} is a rollback",
                self.sequence, previous.sequence
            ));
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.apps.iter().find(|a| a.id == id)
    }
}

/// Checks a fetched `app.toml` against its catalogue entry and the policy.
pub fn verify(entry: &Entry, app_toml: &[u8]) -> Result<App, String> {
    if app_toml.len() as u64 != entry.bytes || sha256_hex(app_toml) != entry.sha256 {
        return Err(format!("{} does not match the catalogue", entry.id));
    }
    let (app, again) = self::entry(app_toml, entry.icon.clone())?;
    if again != *entry {
        return Err(format!("{} differs from its catalogue entry", entry.id));
    }
    Ok(app)
}
