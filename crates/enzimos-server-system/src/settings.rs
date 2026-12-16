//! The root service's part of `/etc/enzimos-server/server.toml`.

use serde::Deserialize;

pub const PATH: &str = "/etc/enzimos-server/server.toml";

/// Where the app catalogue comes from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Apps {
    /// The catalogue's TUF root, trusted on first use and rotated through TUF.
    pub root: String,
    pub metadata_url: String,
    pub targets_url: String,
    /// Allows plain-HTTP catalogue addresses, for test laboratories only.
    pub lab_http: bool,
}

impl Default for Apps {
    fn default() -> Self {
        Self {
            root: "/usr/share/enzimos-server/app-catalogue-root.json".into(),
            metadata_url: "https://apps.enzim.dev/server/metadata/".into(),
            targets_url: "https://apps.enzim.dev/server/targets/".into(),
            lab_http: false,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct File {
    #[serde(default)]
    apps: Apps,
}

/// The `[apps]` settings; defaults when the file or the section is missing or
/// unreadable (the problem is logged).
pub fn apps() -> Apps {
    match std::fs::read_to_string(PATH) {
        Ok(text) => toml::from_str::<File>(&text)
            .map(|f| f.apps)
            .unwrap_or_else(|e| {
                tracing::error!(%e, "{PATH} is invalid; using the default app catalogue");
                Apps::default()
            }),
        Err(_) => Apps::default(),
    }
}
