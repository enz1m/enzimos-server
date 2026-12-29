//! The `app.toml` format. Unknown keys are errors, so a template cannot
//! carry settings the policy does not know about.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// The template format this app needs, at most [`FORMAT`](crate::catalogue::FORMAT) here.
    #[serde(default = "first_format")]
    pub format: u32,
    /// Lowercase letters, digits and `-`.
    pub id: String,
    pub name: String,
    /// The upstream version people know, such as `10.11.5`.
    pub version: String,
    pub summary: String,
    pub description: String,
    pub categories: Vec<String>,
    /// An SPDX licence expression.
    pub license: String,
    pub homepage: String,
    /// Updates need the administrator's attention (database migrations), so
    /// they are never applied automatically.
    #[serde(default)]
    pub manual_migrations: bool,
    #[serde(default)]
    pub web: Option<Web>,
    /// Storage the app may use, by key.
    #[serde(default)]
    pub storage: BTreeMap<String, Storage>,
    #[serde(default)]
    pub devices: Devices,
    #[serde(default)]
    pub network: Network,
    #[serde(default)]
    pub integrations: Integrations,
    #[serde(default)]
    pub health: Health,
    pub services: BTreeMap<String, Service>,
}

impl App {
    /// Whether the two differ at most in texts about the app. A field that
    /// isn't listed here counts as a difference.
    pub fn differs_only_in_texts(&self, other: &Self) -> bool {
        Self {
            name: other.name.clone(),
            summary: other.summary.clone(),
            description: other.description.clone(),
            categories: other.categories.clone(),
            license: other.license.clone(),
            homepage: other.homepage.clone(),
            ..self.clone()
        } == *other
    }
}

fn first_format() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Web {
    pub service: String,
    pub port: u16,
    /// Where the interface starts, such as `/` or `/web/`.
    #[serde(default = "root_path")]
    pub path: String,
}

fn root_path() -> String {
    "/".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageKind {
    /// A share the administrator picks, such as their photos.
    Share,
    Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Ro,
    Rw,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    pub kind: StorageKind,
    pub access: Access,
    /// What the administrator is asked for, such as "Photos folder".
    pub label: String,
    /// Optional suggested shared folder role (e.g. `downloads`, `movies`, `tv`, `music`, `photos`, `media`)
    /// so the installer can auto-suggest or one-click create the matching shared folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_share: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuUse {
    #[default]
    None,
    Optional,
    Required,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Devices {
    #[serde(default)]
    pub gpu: GpuUse,
    /// Optional Google Coral USB/PCIe TPU passthrough (e.g. Frigate).
    #[serde(default)]
    pub coral: GpuUse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanPort {
    pub service: String,
    pub port: u16,
    pub protocol: Protocol,
    pub purpose: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    /// The host's network instead of the app's own; needs a reason that a reviewer accepted.
    #[serde(default)]
    pub host: Option<HostNetwork>,
    /// Optional dedicated LAN IP on the managed `enzimos-lan` macvlan bridge
    /// for local broadcast/mDNS/SSDP discovery without host networking.
    #[serde(default)]
    pub macvlan: Option<HostNetwork>,
    /// Narrowly reviewed VPN tunnel access (`CAP_NET_ADMIN` + `/dev/net/tun`)
    /// inside the container's own isolated network namespace (never host network).
    #[serde(default)]
    pub vpn_tunnel: Option<HostNetwork>,
    #[serde(default)]
    pub lan_ports: Vec<LanPort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostNetwork {
    pub service: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Integrations {
    /// Uses the server's AI through `{{ai_url}}` with its own `{{ai_token}}`.
    #[serde(default)]
    pub ai: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u32,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            timeout_seconds: default_timeout(),
        }
    }
}

fn default_timeout() -> u32 {
    300
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    /// A key of `[storage]`.
    pub storage: String,
    /// A folder inside the storage; empty for its root.
    #[serde(default)]
    pub path: String,
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Healthcheck {
    pub test: Vec<String>,
    #[serde(default = "thirty")]
    pub interval_seconds: u32,
    #[serde(default = "ten")]
    pub timeout_seconds: u32,
    #[serde(default = "five")]
    pub retries: u32,
    #[serde(default)]
    pub start_period_seconds: u32,
}

fn thirty() -> u32 {
    30
}
fn ten() -> u32 {
    10
}
fn five() -> u32 {
    5
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    /// Pinned by digest: `registry/name[:tag]@sha256:…`.
    pub image: String,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub entrypoint: Option<Vec<String>>,
    /// Values may use `{{time_zone}}`, `{{secret:NAME}}` (generated per
    /// install), `{{web_url}}` and `{{uid}}`/`{{gid}}` (the share owner).
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub mounts: Vec<Mount>,
    /// Linux capabilities beyond none; every one must be on the policy's list.
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub read_only_root: bool,
    /// In-memory folders, such as `/tmp`.
    #[serde(default)]
    pub tmpfs: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub healthcheck: Option<Healthcheck>,
    /// Receives the GPU when the administrator grants it.
    #[serde(default)]
    pub gpu: bool,
    /// Receives detected Coral TPU devices when the administrator grants it.
    #[serde(default)]
    pub coral: bool,
    #[serde(default)]
    pub memory_mb: Option<u32>,
    #[serde(default)]
    pub shm_mb: Option<u32>,
}

/// What an app may use, for review and for spotting expansion on update. Unknown keys are errors:
/// a server must not hide a permission it doesn't know. A new permission is written only for apps
/// that use it, so the others stay readable on older servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Permissions {
    /// `key: kind access` per storage.
    pub storage: BTreeMap<String, (StorageKind, Access)>,
    pub gpu: GpuUse,
    #[serde(default)]
    pub coral: GpuUse,
    pub host_network: bool,
    #[serde(default)]
    pub macvlan: bool,
    #[serde(default)]
    pub vpn_tunnel: bool,
    pub lan_ports: Vec<(u16, Protocol)>,
    pub capabilities: Vec<String>,
    pub ai: bool,
}

impl App {
    pub fn permissions(&self) -> Permissions {
        let mut capabilities: Vec<String> = self
            .services
            .values()
            .flat_map(|s| s.capabilities.iter().cloned())
            .collect();
        capabilities.sort();
        capabilities.dedup();
        let mut lan_ports: Vec<(u16, Protocol)> = self
            .network
            .lan_ports
            .iter()
            .map(|p| (p.port, p.protocol))
            .collect();
        lan_ports.sort();
        Permissions {
            storage: self
                .storage
                .iter()
                .map(|(k, s)| (k.clone(), (s.kind, s.access)))
                .collect(),
            gpu: self.devices.gpu,
            coral: self.devices.coral,
            host_network: self.network.host.is_some(),
            macvlan: self.network.macvlan.is_some(),
            vpn_tunnel: self.network.vpn_tunnel.is_some(),
            lan_ports,
            capabilities,
            ai: self.integrations.ai,
        }
    }
}

impl Permissions {
    /// What `new` may do that `self` could not. Empty means the update needs no new consent.
    pub fn expansions(&self, new: &Permissions) -> Vec<Expansion> {
        let mut out = Vec::new();
        let mut add = |kind: &str, value: String| {
            out.push(Expansion {
                kind: kind.into(),
                value,
            })
        };
        for (key, (kind, access)) in &new.storage {
            match self.storage.get(key) {
                None => add("storage", key.clone()),
                Some((old_kind, old_access)) if old_kind != kind || old_access < access => {
                    add("storage-access", key.clone())
                }
                _ => {}
            }
        }
        if new.gpu > self.gpu {
            add(
                "gpu",
                if new.gpu == GpuUse::Required {
                    "required"
                } else {
                    "optional"
                }
                .into(),
            );
        }
        if new.coral > self.coral {
            add(
                "coral",
                if new.coral == GpuUse::Required {
                    "required"
                } else {
                    "optional"
                }
                .into(),
            );
        }
        if new.host_network && !self.host_network {
            add("host-network", String::new());
        }
        if new.macvlan && !self.macvlan {
            add("macvlan", String::new());
        }
        if new.vpn_tunnel && !self.vpn_tunnel {
            add("vpn-tunnel", String::new());
        }
        for port in &new.lan_ports {
            if !self.lan_ports.contains(port) {
                add(
                    "port",
                    format!(
                        "{}/{}",
                        port.0,
                        if port.1 == Protocol::Udp {
                            "udp"
                        } else {
                            "tcp"
                        }
                    ),
                );
            }
        }
        for cap in &new.capabilities {
            if !self.capabilities.contains(cap) {
                add("capability", cap.clone());
            }
        }
        if new.ai && !self.ai {
            add("ai", String::new());
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expansion {
    /// `storage`, `storage-access`, `gpu`, `host-network`, `port`, `capability` or `ai`.
    pub kind: String,
    /// The storage key, GPU use, `port/protocol` or capability.
    pub value: String,
}
