//! Typed administrator overrides for Docker container settings, shared
//! between install time (`app-install`) and post-install settings
//! (`app-configure`). Every override is validated by [`crate::policy`]
//! before rendering and again on the rendered compose file.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::schema::Protocol;

/// Standard shared media folder roles that apps can suggest for one-click mounting.
pub const MEDIA_FOLDER_ROLES: &[&str] = &["downloads", "movies", "tv", "music", "photos", "media"];

/// Container restart policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    #[default]
    UnlessStopped,
    Always,
    OnFailure,
    No,
}

impl RestartPolicy {
    pub fn as_compose_str(self) -> &'static str {
        match self {
            RestartPolicy::UnlessStopped => "unless-stopped",
            RestartPolicy::Always => "always",
            RestartPolicy::OnFailure => "on-failure",
            RestartPolicy::No => "no",
        }
    }
}

/// Whether a published port listens on the LAN (`0.0.0.0`) or only loopback (`127.0.0.1`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PortBind {
    #[default]
    Lan,
    Loopback,
}

/// An administrator port mapping or override on the primary service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortMapping {
    pub host_port: u16,
    pub container_port: u16,
    #[serde(default = "default_tcp")]
    pub protocol: Protocol,
    #[serde(default)]
    pub bind: PortBind,
}

fn default_tcp() -> Protocol {
    Protocol::Tcp
}

/// Where an extra mounted folder comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MountSourceKind {
    /// A server share (Classic share or Smart Pool folder).
    #[default]
    Share,
    /// A mounted external disk under `/srv/enzimos-mounts/<name>`.
    External,
}

/// An extra folder mapped into the primary service by the administrator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtraMount {
    #[serde(default)]
    pub source_kind: MountSourceKind,
    /// Share name or external mount name.
    pub source: String,
    /// Optional relative subfolder inside the share or external mount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    /// Absolute path inside the container.
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
}

/// A validated, host-resolved extra mount passed to the renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMount {
    /// The share or external mount itself.
    pub host_path: String,
    /// The subfolder to mount instead of all of it. People with access to
    /// the share can replace it with a link at any time, so Docker resolves
    /// it inside `host_path` at every start.
    pub subpath: Option<String>,
    pub target: String,
    pub read_only: bool,
}

impl ResolvedMount {
    /// The Docker volume standing for `host_path`, and its definition. Slave
    /// propagation keeps Docker's unmount away from file systems mounted
    /// inside the share.
    pub fn volume(&self) -> (String, serde_json::Value) {
        use sha2::Digest;
        let hash = format!("{:x}", sha2::Sha256::digest(&self.host_path));
        (
            format!("folder-{}", &hash[..16]),
            serde_json::json!({
                "driver": "local",
                "driver_opts": {
                    "type": "none",
                    "o": "rbind,rslave",
                    "device": crate::custom::dollar(&self.host_path),
                },
            }),
        )
    }
}

/// Network mode choice for the primary service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkModeOverride {
    Bridge,
    Host,
    Macvlan,
    VpnContainer,
}

/// Custom healthcheck configuration for the primary service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HealthcheckOverride {
    #[serde(default)]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_period_seconds: Option<u32>,
}

/// Full set of advanced Docker container overrides for a catalogue app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvancedConfig {
    /// Additional or overridden environment variables for the primary service.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Override host web port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_port: Option<u16>,
    /// Override whether the web port binds to loopback only (`true`) or LAN (`false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_loopback: Option<bool>,
    /// Custom or overridden port mappings on the primary service.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<PortMapping>,
    /// Additional external folders (shares, Smart Pool folders, external disks) mounted into the primary service.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_mounts: Vec<ExtraMount>,
    /// Network mode override (bridge, host where policy allows, macvlan, or VPN container).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_mode: Option<NetworkModeOverride>,
    /// Installed VPN-tunnel app id (e.g. `gluetun`) when `network_mode` is `vpn-container`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vpn_app: Option<String>,
    /// Memory cap override in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    /// CPU limit in millicores (1000 = 1.0 CPU).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_millicores: Option<u32>,
    /// Shared memory (`/dev/shm`) size in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shm_mb: Option<u32>,
    /// Maximum PIDs inside the primary container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pids_limit: Option<u32>,
    /// Restart policy override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_policy: Option<RestartPolicy>,
    /// Custom non-root PUID for file ownership and `{{uid}}` substitution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    /// Custom non-root PGID for shared media group and `{{gid}}` substitution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,
    /// Request NVIDIA GPU reservation (when NVIDIA runtime/devices are available and policy permits).
    #[serde(default, skip_serializing_if = "is_false")]
    pub nvidia_gpu: bool,
    /// Additional device nodes (only policy-allowed devices such as `/dev/dri/*` or `/dev/nvidia*`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_devices: Vec<String>,
    /// Additional Linux capabilities (only those listed in `ALLOWED_CAPABILITIES`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_capabilities: Vec<String>,
    /// Custom Docker labels (cannot override `dev.enzim.server.*` or `com.docker.*`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Custom healthcheck settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthcheck: Option<HealthcheckOverride>,
    /// Custom image tag or digest pin for the primary service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Custom command replacing the template command on the primary service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// Extra arguments appended to the template command (ignored if `command` is set).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl AdvancedConfig {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Returns a copy with all environment variable values stripped so plans,
    /// operation history, and API responses never store or return secret values.
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.env = copy
            .env
            .keys()
            .map(|k| (k.clone(), String::new()))
            .collect();
        copy
    }
}

/// One human-readable field change in an `app-configure` diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigDiff {
    pub field: String,
    pub from: String,
    pub to: String,
}

impl AdvancedConfig {
    /// Computes a concise field-by-field diff between `self` (old) and `next` (new).
    pub fn diff(&self, next: &Self) -> Vec<ConfigDiff> {
        let mut out = Vec::new();
        let mut push = |field: &str, from: String, to: String| {
            if from != to {
                out.push(ConfigDiff {
                    field: field.to_owned(),
                    from,
                    to,
                });
            }
        };
        if self.web_port != next.web_port {
            push(
                "webPort",
                self.web_port
                    .map_or_else(|| "auto".into(), |p| p.to_string()),
                next.web_port
                    .map_or_else(|| "auto".into(), |p| p.to_string()),
            );
        }
        if self.web_loopback != next.web_loopback {
            let fmt = |v: Option<bool>| match v {
                None => "server default".into(),
                Some(true) => "loopback only".into(),
                Some(false) => "LAN exposed".into(),
            };
            push(
                "webLoopback",
                fmt(self.web_loopback),
                fmt(next.web_loopback),
            );
        }
        if self.ports != next.ports {
            let fmt = |ps: &[PortMapping]| {
                if ps.is_empty() {
                    "default".into()
                } else {
                    ps.iter()
                        .map(|p| {
                            format!(
                                "{}:{}->{}/{}",
                                if p.bind == PortBind::Loopback {
                                    "127.0.0.1"
                                } else {
                                    "0.0.0.0"
                                },
                                p.host_port,
                                p.container_port,
                                if p.protocol == Protocol::Udp {
                                    "udp"
                                } else {
                                    "tcp"
                                }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            };
            push("ports", fmt(&self.ports), fmt(&next.ports));
        }
        if self.extra_mounts != next.extra_mounts {
            let fmt = |ms: &[ExtraMount]| {
                if ms.is_empty() {
                    "none".into()
                } else {
                    ms.iter()
                        .map(|m| {
                            let src = match &m.subpath {
                                Some(sub) if !sub.is_empty() => format!("{}/{sub}", m.source),
                                _ => m.source.clone(),
                            };
                            format!(
                                "{src} → {} ({})",
                                m.target,
                                if m.read_only { "ro" } else { "rw" }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            };
            push(
                "extraMounts",
                fmt(&self.extra_mounts),
                fmt(&next.extra_mounts),
            );
        }
        if self.network_mode != next.network_mode || self.vpn_app != next.vpn_app {
            let fmt = |m: Option<NetworkModeOverride>, vpn: Option<&str>| match m {
                None | Some(NetworkModeOverride::Bridge) => "bridge".into(),
                Some(NetworkModeOverride::Host) => "host".into(),
                Some(NetworkModeOverride::Macvlan) => "macvlan".into(),
                Some(NetworkModeOverride::VpnContainer) => {
                    format!("vpn:{}", vpn.unwrap_or("unknown"))
                }
            };
            push(
                "networkMode",
                fmt(self.network_mode, self.vpn_app.as_deref()),
                fmt(next.network_mode, next.vpn_app.as_deref()),
            );
        }
        if self.memory_mb != next.memory_mb {
            push(
                "memoryMb",
                self.memory_mb
                    .map_or_else(|| "default".into(), |m| format!("{m} MiB")),
                next.memory_mb
                    .map_or_else(|| "default".into(), |m| format!("{m} MiB")),
            );
        }
        if self.cpu_millicores != next.cpu_millicores {
            let fmt = |c: Option<u32>| {
                c.map_or_else(
                    || "unlimited".into(),
                    |m| format!("{:.2} CPUs", f64::from(m) / 1000.0),
                )
            };
            push("cpus", fmt(self.cpu_millicores), fmt(next.cpu_millicores));
        }
        if self.shm_mb != next.shm_mb {
            push(
                "shmMb",
                self.shm_mb
                    .map_or_else(|| "default".into(), |m| format!("{m} MiB")),
                next.shm_mb
                    .map_or_else(|| "default".into(), |m| format!("{m} MiB")),
            );
        }
        if self.pids_limit != next.pids_limit {
            push(
                "pidsLimit",
                self.pids_limit
                    .map_or_else(|| "4096".into(), |p| p.to_string()),
                next.pids_limit
                    .map_or_else(|| "4096".into(), |p| p.to_string()),
            );
        }
        if self.restart_policy != next.restart_policy {
            push(
                "restartPolicy",
                self.restart_policy
                    .unwrap_or_default()
                    .as_compose_str()
                    .into(),
                next.restart_policy
                    .unwrap_or_default()
                    .as_compose_str()
                    .into(),
            );
        }
        if self.uid != next.uid || self.gid != next.gid {
            let fmt = |u: Option<u32>, g: Option<u32>| match (u, g) {
                (None, None) => "default (enzimos-apps:enzimos-shares)".into(),
                (u, g) => format!(
                    "{}:{}",
                    u.map_or_else(|| "default".into(), |v| v.to_string()),
                    g.map_or_else(|| "default".into(), |v| v.to_string())
                ),
            };
            push(
                "userGroup",
                fmt(self.uid, self.gid),
                fmt(next.uid, next.gid),
            );
        }
        if self.nvidia_gpu != next.nvidia_gpu {
            push(
                "nvidiaGpu",
                if self.nvidia_gpu { "on" } else { "off" }.into(),
                if next.nvidia_gpu { "on" } else { "off" }.into(),
            );
        }
        if self.extra_devices != next.extra_devices {
            push(
                "extraDevices",
                if self.extra_devices.is_empty() {
                    "none".into()
                } else {
                    self.extra_devices.join(", ")
                },
                if next.extra_devices.is_empty() {
                    "none".into()
                } else {
                    next.extra_devices.join(", ")
                },
            );
        }
        if self.extra_capabilities != next.extra_capabilities {
            push(
                "extraCapabilities",
                if self.extra_capabilities.is_empty() {
                    "default".into()
                } else {
                    self.extra_capabilities.join(", ")
                },
                if next.extra_capabilities.is_empty() {
                    "default".into()
                } else {
                    next.extra_capabilities.join(", ")
                },
            );
        }
        if self.env != next.env {
            let mut changed: Vec<String> = self
                .env
                .keys()
                .chain(next.env.keys())
                .filter(|k| self.env.get(*k) != next.env.get(*k))
                .cloned()
                .collect();
            changed.sort();
            changed.dedup();
            let old_keys = if self.env.is_empty() {
                "none".into()
            } else {
                self.env.keys().cloned().collect::<Vec<_>>().join(", ")
            };
            let new_summary = if next.env.is_empty() {
                "none".into()
            } else if self.env.keys().eq(next.env.keys()) {
                format!("updated: {}", changed.join(", "))
            } else {
                next.env.keys().cloned().collect::<Vec<_>>().join(", ")
            };
            push("env", old_keys, new_summary);
        }
        if self.labels != next.labels {
            let fmt = |l: &BTreeMap<String, String>| {
                if l.is_empty() {
                    "none".into()
                } else {
                    l.iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            };
            push("labels", fmt(&self.labels), fmt(&next.labels));
        }
        if self.healthcheck != next.healthcheck {
            let fmt = |h: Option<&HealthcheckOverride>| match h {
                None => "template default".into(),
                Some(h) if h.disabled => "disabled".into(),
                Some(h) => {
                    let mut parts = Vec::new();
                    if let Some(t) = &h.test {
                        parts.push(t.join(" "));
                    }
                    if let Some(i) = h.interval_seconds {
                        parts.push(format!("interval={i}s"));
                    }
                    if let Some(t) = h.timeout_seconds {
                        parts.push(format!("timeout={t}s"));
                    }
                    if let Some(r) = h.retries {
                        parts.push(format!("retries={r}"));
                    }
                    if let Some(s) = h.start_period_seconds {
                        parts.push(format!("start={s}s"));
                    }
                    if parts.is_empty() {
                        "custom".into()
                    } else {
                        parts.join(", ")
                    }
                }
            };
            push(
                "healthcheck",
                fmt(self.healthcheck.as_ref()),
                fmt(next.healthcheck.as_ref()),
            );
        }
        if self.image != next.image {
            push(
                "image",
                self.image
                    .clone()
                    .unwrap_or_else(|| "template default".into()),
                next.image
                    .clone()
                    .unwrap_or_else(|| "template default".into()),
            );
        }
        if self.command != next.command || self.extra_args != next.extra_args {
            let fmt = |cmd: Option<&Vec<String>>, extra: &[String]| match cmd {
                Some(c) => c.join(" "),
                None if !extra.is_empty() => format!("+ {}", extra.join(" ")),
                None => "template default".into(),
            };
            push(
                "command",
                fmt(self.command.as_ref(), &self.extra_args),
                fmt(next.command.as_ref(), &next.extra_args),
            );
        }
        out
    }
}
