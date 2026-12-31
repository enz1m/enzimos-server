//! Apps: the catalogue as the dashboard shows it, and installed apps.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AppStorage {
    pub key: String,
    /// `share` (the administrator picks one) or `data` (the app's dataset).
    pub kind: String,
    /// `ro` or `rw`.
    pub access: String,
    pub label: String,
    /// Suggested shared media folder role (e.g. `downloads`, `movies`, `tv`, `music`, `photos`, `media`).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_share: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AppPermissions {
    pub storage: Vec<AppStorage>,
    /// `none`, `optional` or `required`.
    pub gpu: String,
    /// Optional Google Coral USB/PCIe TPU passthrough (`optional` or `required`).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coral: Option<String>,
    pub host_network: bool,
    /// Optional dedicated LAN IP via `enzimos-lan` macvlan (without host networking).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macvlan: Option<bool>,
    /// Narrowly reviewed VPN tunnel (`CAP_NET_ADMIN` + `/dev/net/tun`) in its own namespace.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vpn_tunnel: Option<bool>,
    /// Ports reachable from the home network besides the web interface, such as `2284/udp`.
    pub lan_ports: Vec<String>,
    pub capabilities: Vec<String>,
    pub ai: bool,
}

/// An app in the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct CatalogueApp {
    pub id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub categories: Vec<String>,
    pub license: String,
    pub has_icon: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshots: Option<u32>,
    pub manual_migrations: bool,
    /// Browsers and phones keep the app's data too and send newer changes back after a restore.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_copies: Option<bool>,
    pub permissions: AppPermissions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct NewerApp {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AppDetails {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub homepage: String,
    pub permissions: AppPermissions,
    /// The web interface's port inside the app, if it has one.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_port: Option<u16>,
    /// The server has a GPU the app could use.
    pub gpu_available: bool,
    /// The server has a Google Coral USB or PCIe TPU attached.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coral_available: Option<bool>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_data_pools: Option<Vec<String>>,
    /// How many screenshots `/api/v1/apps/{id}/screenshots/{n}` has.
    #[serde(default)]
    pub screenshots: u32,
    /// Primary service's default container image from the template.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_image: Option<String>,
    /// Whether an NVIDIA GPU device is present on the host.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvidia_available: Option<bool>,
    /// Linux capabilities allowed by security policy for advanced overrides.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_capabilities: Option<Vec<String>>,
    /// Installed VPN-tunnel apps (e.g. `gluetun`) available for container network routing.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vpn_apps: Option<Vec<String>>,
    /// Mounted external disks under `/srv/enzimos-mounts` available for extra mounts.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_mounts: Option<Vec<String>>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_mounts: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AppExpansion {
    /// `storage`, `storage-access`, `gpu`, `host-network`, `port`, `capability` or `ai`.
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "kebab-case")]
pub enum AppUpdatePolicy {
    /// Check only when the administrator asks.
    #[default]
    Off,
    /// Post a notification when a newer version is available.
    Notify,
    /// Apply updates automatically when no new permissions or manual migrations
    /// are needed, rolling back if the updated app does not become healthy.
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct InstalledApp {
    pub id: String,
    pub name: String,
    pub version: String,
    /// `running`, `starting`, `unhealthy` or `stopped`.
    pub status: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_first_password: Option<bool>,
    /// It came with an update, so the app may use another one or none.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_password_added: Option<bool>,
    /// Why it is stopped although nobody stopped it: `app-folder-closed`, `app-folder-nobody`,
    /// `app-folder-full` or `mount-away`. It starts again by itself. `app-registry` while an
    /// install waits for the image registry.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    /// Its HTTPS name, `https://SERVER-APP.local/…`.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_port: Option<u16>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_url: Option<String>,
    /// Its pages only work over HTTPS.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_https: Option<bool>,
    pub dataset: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_destroyed: Option<bool>,
    /// The last known name of its deleted pool.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_pool: Option<String>,
    pub gpu: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coral: Option<bool>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_address: Option<String>,
    /// Storage key to the share or folder it uses.
    pub storage: Vec<(String, String)>,
    /// The catalogue's newer version, if any.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// Its next version needs a newer server.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_newer_server: Option<bool>,
    /// It left the catalogue and gets no more updates.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn: Option<bool>,
    /// What the update would newly allow, which needs consent.
    pub update_expansions: Vec<AppExpansion>,
    pub manual_migrations: bool,
    /// Not known to follow the installed version, so never applied automatically.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_by_hand: Option<bool>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_policy: Option<AppUpdatePolicy>,
    pub has_icon: bool,
    /// Current advanced Docker container overrides, if any.
    #[ts(optional, type = "Record<string, unknown>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advanced: Option<serde_json::Value>,
}

/// `GET /api/v1/apps`. A Smart Pool folder that can take the place of a share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AppFolder {
    pub value: String,
    pub name: String,
    /// Absent while the folder is closed.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Who will own the files an app saves there. Absent if nobody can edit
    /// the folder, so that apps can only read it.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct AppsOverview {
    pub catalogue: Vec<CatalogueApp>,
    /// Why there is no catalogue at all.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalogue_problem: Option<String>,
    /// A check for a newer catalogue is running: ask again soon.
    #[serde(default)]
    pub catalogue_checking: bool,
    /// Days since the last good check, once that is worth a note.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalogue_old_days: Option<u32>,
    /// Apps in the catalogue that need a newer server.
    #[serde(default)]
    pub newer_apps: Vec<NewerApp>,
    pub installed: Vec<InstalledApp>,
    #[serde(default)]
    pub smart_folders: Vec<AppFolder>,
    /// Apps' web interfaces are also reachable over plain HTTP on their own
    /// ports from the home network.
    pub plain_web_ports: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_pool: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_pool_away: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_pool: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct CustomWebPort {
    pub host_ip: String,
    pub published: u16,
    pub target: u16,
}

/// `GET /api/v1/apps/running`: an installed app as everyone sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub struct RunningApp {
    pub id: String,
    pub name: String,
    /// `running`, `starting`, `unhealthy` or `stopped`.
    pub status: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_web: Option<CustomWebPort>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    pub has_icon: bool,
}
