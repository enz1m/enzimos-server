//! App templates for enzimOS Server.

pub mod catalogue;
pub mod custom;
pub mod overrides;
pub mod policy;
pub mod render;
pub mod schema;

pub use overrides::{
    AdvancedConfig, ConfigDiff, ExtraMount, HealthcheckOverride, MEDIA_FOLDER_ROLES,
    MountSourceKind, NetworkModeOverride, PortBind, PortMapping, ResolvedMount, RestartPolicy,
};
pub use render::{Install, render};
pub use schema::App;

/// Apps whose pages refuse to work over plain HTTP. Kept here because servers
/// reject templates with fields they don't know.
pub fn needs_https(id: &str) -> bool {
    matches!(id, "actual-budget" | "vaultwarden")
}

/// Parses an `app.toml`.
pub fn parse(text: &str) -> Result<App, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}
