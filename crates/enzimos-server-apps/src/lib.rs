//! App templates for enzimOS Server.
//!
//! An app in the catalogue is one `app.toml`: who it is, what it may use
//! (storage, devices, network, privileges) and its services. The server never
//! runs a compose file from the catalogue. It renders one from the template
//! and the administrator's choices ([`render`]), and both the template
//! ([`policy::check`]) and the rendered result ([`policy::check_rendered`])
//! must pass the policy before anything runs.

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
