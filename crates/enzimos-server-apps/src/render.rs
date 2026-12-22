//! Renders a template and the administrator's choices into a compose file.
//! The result is JSON, which `docker compose` reads like YAML.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::overrides::{AdvancedConfig, NetworkModeOverride, PortBind, ResolvedMount};
use crate::schema::{App, Protocol};

/// Optional attachment to an existing `enzimos-lan` macvlan network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanAttachment {
    /// Docker macvlan network name (`enzimos-mac-*`).
    pub network: String,
    /// Reserved IPv4 address on the LAN subnet.
    pub address: String,
}

/// Everything an install decides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Install {
    /// The compose project name, `enzimos-app-<id>`.
    pub project: String,
    pub time_zone: String,
    /// Where people open the app, for apps that need to know.
    pub web_url: String,
    /// The account and group the app's files belong to on shares.
    pub uid: u32,
    pub gid: u32,
    /// Host folder for each storage key.
    pub storage: BTreeMap<String, String>,
    /// Generated once per install.
    pub secrets: BTreeMap<String, String>,
    /// The administrator granted the GPU, with the render group's id.
    pub gpu: Option<u32>,
    /// Validated host Coral TPU device nodes (`/dev/apex_*` or `/dev/bus/usb/BBB/DDD`).
    pub coral: Vec<String>,
    /// Optional `enzimos-lan` macvlan attachment for local discovery without host networking.
    pub lan: Option<LanAttachment>,
    /// The port on the server where the web interface is published.
    pub web_port: Option<u16>,
    /// The server's AI for apps that use it: an OpenAI-compatible address
    /// and this install's own token.
    pub ai_url: String,
    pub ai_token: String,
    /// The address the web port is published on: every address, or only
    /// loopback when the administrator closed the plain web ports and the
    /// app is reached through its HTTPS name.
    pub web_loopback: bool,
    /// Validated administrator environment overrides applied to the primary service.
    pub env_overrides: BTreeMap<String, String>,
    /// Optional administrator memory cap override (MiB) for the primary service.
    pub memory_mb: Option<u64>,
    /// Validated, host-resolved extra mounts for the primary service.
    pub extra_mounts: Vec<ResolvedMount>,
    /// Resolved Docker container name when routing through a VPN-tunnel app (`container:<name>`).
    pub vpn_container: Option<String>,
    /// Full advanced container overrides applied to the primary service.
    pub advanced: AdvancedConfig,
}

fn app_ai(install: &Install) -> bool {
    !install.ai_url.is_empty()
}

fn substitute(value: &str, install: &Install) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find("}}").ok_or("unclosed placeholder")?;
        let name = &after[..end];
        let replacement = match name {
            "time_zone" => install.time_zone.clone(),
            "web_url" => install.web_url.clone(),
            "ai_url" if app_ai(install) => install.ai_url.clone(),
            "ai_token" if app_ai(install) => install.ai_token.clone(),
            "uid" => install.uid.to_string(),
            "gid" => install.gid.to_string(),
            _ => {
                if let Some(secret) = name.strip_prefix("secret:") {
                    install
                        .secrets
                        .get(secret)
                        .cloned()
                        .ok_or_else(|| format!("no secret {secret}"))?
                } else if let Some(service) = name.strip_prefix("service:") {
                    service.to_owned()
                } else {
                    return Err(format!("unknown placeholder {name}"));
                }
            }
        };
        out.push_str(&replacement);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn seconds(n: u32) -> String {
    format!("{n}s")
}

fn port(target: u16, published: u16, protocol: Protocol, loopback: bool) -> Value {
    let mut port = json!({
        "target": target,
        "published": published.to_string(),
        "protocol": match protocol { Protocol::Tcp => "tcp", Protocol::Udp => "udp" },
    });
    if loopback {
        port["host_ip"] = "127.0.0.1".into();
    }
    port
}

/// The secret holding an app's token for the server's AI.
pub const AI_TOKEN: &str = "ai-token";

/// The secret names a template uses, so an install can generate them.
pub fn secret_names(app: &App) -> Vec<String> {
    let mut names: Vec<String> = app
        .services
        .values()
        .flat_map(|s| s.environment.values().chain(s.command.iter().flatten()))
        .flat_map(|v| {
            v.split("{{secret:")
                .skip(1)
                .filter_map(|r| r.split_once("}}").map(|(n, _)| n.to_owned()))
        })
        .collect();
    if app.integrations.ai {
        names.push(AI_TOKEN.to_owned());
    }
    names.sort();
    names.dedup();
    names
}

/// The compose file for `app` installed as `install`.
pub fn render(app: &App, install: &Install) -> Result<Value, String> {
    let host = app.network.host.as_ref().map(|h| h.service.as_str());
    let macvlan = app.network.macvlan.as_ref().map(|m| m.service.as_str());
    let vpn_tunnel = app.network.vpn_tunnel.as_ref().map(|v| v.service.as_str());
    let mut lan_attached = false;
    let mut services = Map::new();
    let mut folder_volumes = Map::new();
    for (name, service) in &app.services {
        let mut s = Map::new();
        let is_primary = app
            .web
            .as_ref()
            .map(|w| w.service.as_str())
            .or_else(|| app.services.keys().next().map(String::as_str))
            == Some(name.as_str());
        let image = if is_primary {
            install
                .advanced
                .image
                .clone()
                .unwrap_or_else(|| service.image.clone())
        } else {
            service.image.clone()
        };
        s.insert("image".into(), image.into());
        let restart = if is_primary {
            install
                .advanced
                .restart_policy
                .unwrap_or_default()
                .as_compose_str()
        } else {
            "unless-stopped"
        };
        s.insert("restart".into(), restart.into());
        let mut environment = Map::new();
        for (key, value) in &service.environment {
            environment.insert(key.clone(), substitute(value, install)?.into());
        }
        if is_primary {
            for (key, value) in &install.env_overrides {
                environment.insert(key.clone(), crate::custom::dollar(value).into());
            }
            for (key, value) in &install.advanced.env {
                environment.insert(key.clone(), crate::custom::dollar(value).into());
            }
        }
        if !environment.is_empty() {
            s.insert("environment".into(), Value::Object(environment));
        }
        let mut volumes = Vec::new();
        for mount in &service.mounts {
            let base = install
                .storage
                .get(&mount.storage)
                .ok_or_else(|| format!("no folder chosen for {}", mount.storage))?;
            let source = if mount.path.is_empty() {
                base.clone()
            } else {
                format!("{base}/{}", mount.path)
            };
            volumes.push(json!({
                "type": "bind",
                "source": source,
                "target": mount.target,
                "read_only": mount.read_only,
                "bind": { "create_host_path": false },
            }));
        }
        if is_primary {
            for extra in &install.extra_mounts {
                if let Some(subpath) = &extra.subpath {
                    let (name, definition) = extra.volume();
                    volumes.push(json!({
                        "type": "volume",
                        "source": name,
                        "target": crate::custom::dollar(&extra.target),
                        "read_only": extra.read_only,
                        "volume": { "nocopy": true, "subpath": crate::custom::dollar(subpath) },
                    }));
                    folder_volumes.insert(name, definition);
                    continue;
                }
                volumes.push(json!({
                    "type": "bind",
                    "source": crate::custom::dollar(&extra.host_path),
                    "target": crate::custom::dollar(&extra.target),
                    "read_only": extra.read_only,
                    "bind": { "create_host_path": false },
                }));
            }
        }
        if !volumes.is_empty() {
            s.insert("volumes".into(), volumes.into());
        }
        s.insert("cap_drop".into(), json!(["ALL"]));
        let mut caps = service.capabilities.clone();
        if vpn_tunnel == Some(name.as_str())
            && host != Some(name.as_str())
            && !caps.iter().any(|c| c == "NET_ADMIN")
        {
            caps.push("NET_ADMIN".into());
        }
        if is_primary {
            for cap in &install.advanced.extra_capabilities {
                if !caps.iter().any(|c| c == cap) {
                    caps.push(cap.clone());
                }
            }
        }
        if !caps.is_empty() {
            s.insert("cap_add".into(), json!(caps));
        }
        s.insert("security_opt".into(), json!(["no-new-privileges:true"]));
        if service.read_only_root {
            s.insert("read_only".into(), true.into());
        }
        if !service.tmpfs.is_empty() {
            s.insert("tmpfs".into(), json!(service.tmpfs));
        }
        if let Some(user) = &service.user {
            s.insert("user".into(), substitute(user, install)?.into());
        } else if is_primary
            && (install.advanced.uid.is_some()
                || install.advanced.gid.is_some()
                || install.advanced.image.is_some()
                || install.advanced.command.is_some()
                || !install.advanced.extra_args.is_empty())
            && !service
                .environment
                .values()
                .any(|v| v.contains("{{uid}}") || v.contains("{{gid}}"))
        {
            s.insert(
                "user".into(),
                format!("{}:{}", install.uid, install.gid).into(),
            );
        }
        if is_primary && let Some(cmd) = &install.advanced.command {
            let rendered: Vec<String> = cmd.iter().map(|a| crate::custom::dollar(a)).collect();
            s.insert("command".into(), json!(rendered));
        } else if let Some(command) = &service.command {
            let mut rendered = Vec::with_capacity(command.len());
            for arg in command {
                rendered.push(substitute(arg, install)?);
            }
            if is_primary {
                for arg in &install.advanced.extra_args {
                    rendered.push(crate::custom::dollar(arg));
                }
            }
            s.insert("command".into(), json!(rendered));
        } else if is_primary && !install.advanced.extra_args.is_empty() {
            let rendered: Vec<String> = install
                .advanced
                .extra_args
                .iter()
                .map(|a| crate::custom::dollar(a))
                .collect();
            s.insert("command".into(), json!(rendered));
        }
        if let Some(entrypoint) = &service.entrypoint {
            s.insert("entrypoint".into(), json!(entrypoint));
        }
        if !service.depends_on.is_empty() {
            let mut depends = Map::new();
            for dependency in &service.depends_on {
                let healthy = app
                    .services
                    .get(dependency)
                    .is_some_and(|d| d.healthcheck.is_some());
                let condition = if healthy {
                    "service_healthy"
                } else {
                    "service_started"
                };
                depends.insert(dependency.clone(), json!({ "condition": condition }));
            }
            s.insert("depends_on".into(), Value::Object(depends));
        }
        if is_primary && let Some(hc) = &install.advanced.healthcheck {
            if hc.disabled {
                s.insert("healthcheck".into(), json!({ "disable": true }));
            } else {
                let test = hc
                    .test
                    .as_ref()
                    .map(|args| {
                        args.iter()
                            .map(|a| crate::custom::dollar(a))
                            .collect::<Vec<_>>()
                    })
                    .or_else(|| service.healthcheck.as_ref().map(|h| h.test.clone()));
                if let Some(test) = test {
                    let base = service.healthcheck.as_ref();
                    s.insert(
                        "healthcheck".into(),
                        json!({
                            "test": test,
                            "interval": seconds(hc.interval_seconds.unwrap_or_else(|| base.map_or(30, |b| b.interval_seconds))),
                            "timeout": seconds(hc.timeout_seconds.unwrap_or_else(|| base.map_or(10, |b| b.timeout_seconds))),
                            "retries": hc.retries.unwrap_or_else(|| base.map_or(5, |b| b.retries)),
                            "start_period": seconds(hc.start_period_seconds.unwrap_or_else(|| base.map_or(0, |b| b.start_period_seconds))),
                        }),
                    );
                }
            }
        } else if let Some(health) = &service.healthcheck {
            s.insert(
                "healthcheck".into(),
                json!({
                    "test": health.test,
                    "interval": seconds(health.interval_seconds),
                    "timeout": seconds(health.timeout_seconds),
                    "retries": health.retries,
                    "start_period": seconds(health.start_period_seconds),
                }),
            );
        }
        let mut devices = Vec::new();
        if service.gpu
            && let Some(render_gid) = install.gpu
        {
            devices.push(Value::from("/dev/dri:/dev/dri"));
            s.insert("group_add".into(), json!([render_gid.to_string()]));
        }
        if service.coral {
            for dev in &install.coral {
                devices.push(Value::from(format!("{dev}:{dev}")));
            }
        }
        if vpn_tunnel == Some(name.as_str()) && host != Some(name.as_str()) {
            devices.push(Value::from("/dev/net/tun:/dev/net/tun"));
        }
        if is_primary {
            for dev in &install.advanced.extra_devices {
                let escaped = crate::custom::dollar(dev);
                let entry = Value::from(format!("{escaped}:{escaped}"));
                if !devices.contains(&entry) {
                    devices.push(entry);
                }
            }
            if install.advanced.nvidia_gpu {
                s.insert(
                    "deploy".into(),
                    json!({
                        "resources": {
                            "reservations": {
                                "devices": [{
                                    "driver": "nvidia",
                                    "count": "all",
                                    "capabilities": ["gpu"]
                                }]
                            }
                        }
                    }),
                );
            }
        }
        if !devices.is_empty() {
            s.insert("devices".into(), Value::Array(devices));
        }
        let mem = if is_primary {
            install
                .advanced
                .memory_mb
                .or(install.memory_mb)
                .or_else(|| service.memory_mb.map(u64::from))
        } else {
            service.memory_mb.map(u64::from)
        };
        if let Some(mb) = mem {
            s.insert("mem_limit".into(), format!("{mb}m").into());
        }
        if is_primary && let Some(millicores) = install.advanced.cpu_millicores {
            s.insert("cpus".into(), json!(f64::from(millicores) / 1000.0));
        }
        let shm = if is_primary {
            install.advanced.shm_mb.or(service.shm_mb)
        } else {
            service.shm_mb
        };
        if let Some(mb) = shm {
            s.insert("shm_size".into(), format!("{mb}m").into());
        }
        let pids = if is_primary {
            install.advanced.pids_limit.unwrap_or(4096)
        } else {
            4096
        };
        s.insert("pids_limit".into(), pids.into());
        if app.integrations.ai
            && host != Some(name.as_str())
            && service
                .environment
                .values()
                .any(|v| v.contains("{{ai_url}}"))
        {
            // The server's AI endpoint listens on the host, reached through
            // Docker's host gateway.
            s.insert(
                "extra_hosts".into(),
                json!(["host.docker.internal:host-gateway"]),
            );
        }
        s.insert(
            "logging".into(),
            json!({ "driver": "local", "options": { "max-size": "10m", "max-file": "3" } }),
        );
        let mut labels = Map::new();
        labels.insert("dev.enzim.server.app".into(), app.id.clone().into());
        labels.insert(
            "dev.enzim.server.version".into(),
            app.version.clone().into(),
        );
        if is_primary {
            for (k, v) in &install.advanced.labels {
                labels.insert(k.clone(), crate::custom::dollar(v).into());
            }
        }
        s.insert("labels".into(), Value::Object(labels));
        let mut ports = Vec::new();
        let web_loopback = if is_primary {
            install
                .advanced
                .web_loopback
                .unwrap_or(install.web_loopback)
        } else {
            install.web_loopback
        };
        if let (Some(web), Some(published)) = (&app.web, install.web_port)
            && &web.service == name
        {
            ports.push(port(web.port, published, Protocol::Tcp, web_loopback));
        }
        for lan in app.network.lan_ports.iter().filter(|p| &p.service == name) {
            if is_primary
                && let Some(ov) = install
                    .advanced
                    .ports
                    .iter()
                    .find(|p| p.container_port == lan.port && p.protocol == lan.protocol)
            {
                ports.push(port(
                    ov.container_port,
                    ov.host_port,
                    ov.protocol,
                    ov.bind == PortBind::Loopback,
                ));
            } else {
                ports.push(port(lan.port, lan.port, lan.protocol, false));
            }
        }
        if is_primary {
            for extra in &install.advanced.ports {
                let already_lan = app.network.lan_ports.iter().any(|p| {
                    &p.service == name
                        && p.port == extra.container_port
                        && p.protocol == extra.protocol
                });
                if !already_lan {
                    ports.push(port(
                        extra.container_port,
                        extra.host_port,
                        extra.protocol,
                        extra.bind == PortBind::Loopback,
                    ));
                }
            }
        }
        let use_vpn_container = is_primary
            && install.advanced.network_mode == Some(NetworkModeOverride::VpnContainer)
            && install.vpn_container.is_some();
        let use_host = host == Some(name.as_str())
            && (!is_primary || install.advanced.network_mode != Some(NetworkModeOverride::Bridge));
        if use_vpn_container {
            let target = install.vpn_container.as_deref().unwrap_or_default();
            s.insert("network_mode".into(), format!("container:{target}").into());
        } else if use_host {
            // On the host network the app's ports are the host's.
            s.insert("network_mode".into(), "host".into());
        } else if macvlan == Some(name.as_str())
            && let Some(lan) = &install.lan
        {
            lan_attached = true;
            s.insert(
                "networks".into(),
                json!({
                    "app": {},
                    "lan": { "ipv4_address": lan.address, "gw_priority": 1 },
                }),
            );
            if !ports.is_empty() {
                s.insert("ports".into(), ports.into());
            }
        } else {
            s.insert("networks".into(), json!(["app"]));
            if !ports.is_empty() {
                s.insert("ports".into(), ports.into());
            }
        }
        services.insert(name.clone(), Value::Object(s));
    }
    let mut networks = json!({ "app": { "driver": "bridge" } });
    if lan_attached && let Some(lan) = &install.lan {
        networks["lan"] = json!({ "external": true, "name": lan.network });
    }
    let mut compose = json!({
        "name": install.project,
        "services": services,
        "networks": networks,
    });
    if !folder_volumes.is_empty() {
        compose["volumes"] = folder_volumes.into();
    }
    Ok(compose)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitution() {
        let install = Install {
            time_zone: "Europe/Dublin".into(),
            uid: 20100,
            gid: 961,
            secrets: [("db".to_owned(), "s3cret".to_owned())].into(),
            ..Install::default()
        };
        assert_eq!(
            substitute("{{time_zone}}", &install).unwrap(),
            "Europe/Dublin"
        );
        assert_eq!(
            substitute("postgres://u:{{secret:db}}@{{service:db}}/x", &install).unwrap(),
            "postgres://u:s3cret@db/x"
        );
        assert_eq!(
            substitute("{{uid}}:{{gid}}", &install).unwrap(),
            "20100:961"
        );
        assert!(substitute("{{secret:other}}", &install).is_err());
    }

    #[test]
    fn command_secrets_are_substituted() {
        let app = crate::parse(include_str!("../../../catalogue/kopia/app.toml")).unwrap();
        assert_eq!(secret_names(&app), vec!["repo_password", "server_password"]);
        let install = Install {
            project: "enzim-kopia".into(),
            time_zone: "UTC".into(),
            uid: 20100,
            gid: 961,
            web_port: Some(51515),
            storage: [
                ("data".to_owned(), "/tank/apps/kopia/data".to_owned()),
                ("repository".to_owned(), "/tank/apps/kopia/repo".to_owned()),
                ("source".to_owned(), "/tank/shares/docs".to_owned()),
            ]
            .into(),
            secrets: [
                ("repo_password".to_owned(), "r3p0-pass".to_owned()),
                ("server_password".to_owned(), "s3cr3t-pass".to_owned()),
            ]
            .into(),
            ..Install::default()
        };
        let compose = render(&app, &install).unwrap();
        let cmd = compose["services"]["server"]["command"]
            .as_array()
            .expect("command array");
        assert!(
            cmd.iter()
                .any(|v| v.as_str() == Some("--server-password=s3cr3t-pass"))
        );
        assert!(
            !cmd.iter()
                .any(|v| v.as_str().is_some_and(|s| s.contains("{{secret:")))
        );
    }

    #[test]
    fn gluetun_renders_vpn_tunnel_without_host_network() {
        let app = crate::parse(include_str!("../../../catalogue/gluetun/app.toml")).unwrap();
        assert!(crate::policy::check(&app).is_empty());
        let install = Install {
            project: "enzim-gluetun".into(),
            time_zone: "UTC".into(),
            uid: 20100,
            gid: 961,
            web_port: Some(8000),
            storage: [("data".to_owned(), "/tank/apps/gluetun".to_owned())].into(),
            ..Install::default()
        };
        let compose = render(&app, &install).unwrap();
        let server = &compose["services"]["server"];
        assert!(server.get("network_mode").is_none());
        assert_eq!(server["cap_add"], json!(["NET_ADMIN"]));
        assert_eq!(server["devices"], json!(["/dev/net/tun:/dev/net/tun"]));
        assert!(
            crate::policy::check_rendered(&app, &compose, &["/tank/apps/gluetun".to_owned()])
                .is_empty()
        );
    }

    #[test]
    fn advanced_overrides_render_and_pass_policy() {
        use crate::overrides::{
            ExtraMount, HealthcheckOverride, MountSourceKind, PortMapping, RestartPolicy,
        };
        let app = crate::parse(include_str!("../../../catalogue/qbittorrent/app.toml")).unwrap();
        let advanced = AdvancedConfig {
            env: BTreeMap::from([("UMASK".into(), "002".into())]),
            web_port: None,
            web_loopback: None,
            ports: vec![PortMapping {
                host_port: 6889,
                container_port: 6881,
                protocol: Protocol::Tcp,
                bind: PortBind::Lan,
            }],
            extra_mounts: vec![ExtraMount {
                source_kind: MountSourceKind::Share,
                source: "movies".into(),
                subpath: None,
                target: "/movies".into(),
                read_only: false,
            }],
            network_mode: Some(NetworkModeOverride::Bridge),
            vpn_app: None,
            memory_mb: Some(2048),
            cpu_millicores: Some(2000),
            shm_mb: Some(128),
            pids_limit: Some(512),
            restart_policy: Some(RestartPolicy::Always),
            uid: Some(1000),
            gid: Some(1000),
            nvidia_gpu: true,
            extra_devices: vec!["/dev/dri/renderD128".into()],
            extra_capabilities: vec!["NET_BIND_SERVICE".into()],
            labels: BTreeMap::from([("com.example.role".into(), "downloader".into())]),
            healthcheck: Some(HealthcheckOverride {
                disabled: false,
                test: Some(vec!["CMD".into(), "true".into()]),
                interval_seconds: Some(15),
                timeout_seconds: Some(5),
                retries: Some(3),
                start_period_seconds: Some(10),
            }),
            image: Some("lscr.io/linuxserver/qbittorrent:5.0.0".into()),
            command: None,
            extra_args: vec!["--confirm-legal-notice".into()],
        };
        let install = Install {
            project: "enzimos-app-qbittorrent".into(),
            time_zone: "UTC".into(),
            uid: 1000,
            gid: 1000,
            web_port: Some(8080),
            storage: [
                (
                    "data".to_owned(),
                    "/srv/enzimos/tank/app-qbittorrent/data".to_owned(),
                ),
                (
                    "downloads".to_owned(),
                    "/srv/enzimos/tank/downloads".to_owned(),
                ),
            ]
            .into(),
            extra_mounts: vec![ResolvedMount {
                host_path: "/srv/enzimos/tank/movies".into(),
                subpath: Some("kids".into()),
                target: "/movies".into(),
                read_only: false,
            }],
            advanced: advanced.clone(),
            ..Install::default()
        };
        let compose = render(&app, &install).unwrap();
        let server = &compose["services"]["server"];
        assert_eq!(server["image"], "lscr.io/linuxserver/qbittorrent:5.0.0");
        assert_eq!(server["restart"], "always");
        assert_eq!(server["mem_limit"], "2048m");
        assert_eq!(server["cpus"], json!(2.0));
        assert_eq!(server["shm_size"], "128m");
        assert_eq!(server["pids_limit"], json!(512));
        assert_eq!(server["environment"]["UMASK"], "002");
        assert_eq!(server["labels"]["com.example.role"], "downloader");
        assert_eq!(server["command"], json!(["--confirm-legal-notice"]));
        assert!(server["deploy"]["resources"]["reservations"]["devices"].is_array());
        let movies = server["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["target"] == "/movies")
            .unwrap();
        assert_eq!(movies["volume"]["subpath"], "kids");
        let volume = &compose["volumes"][movies["source"].as_str().unwrap()];
        assert_eq!(volume["driver_opts"]["device"], "/srv/enzimos/tank/movies");
        let allowed = vec![
            "/srv/enzimos/tank/app-qbittorrent/data".to_owned(),
            "/srv/enzimos/tank/downloads".to_owned(),
            "/srv/enzimos/tank/movies".to_owned(),
        ];
        assert!(
            crate::policy::check_rendered_with_overrides(&app, &compose, &allowed, &advanced, None)
                .is_empty()
        );

        assert_eq!(
            crate::policy::check_rendered_with_overrides(
                &app,
                &compose,
                &allowed[..2],
                &advanced,
                None
            )
            .len(),
            2
        );

        // VPN container network mode
        let vpn_adv = AdvancedConfig {
            network_mode: Some(NetworkModeOverride::VpnContainer),
            vpn_app: Some("gluetun".into()),
            ..Default::default()
        };
        let vpn_install = Install {
            web_port: None,
            vpn_container: Some("enzimos-app-gluetun-server-1".into()),
            advanced: vpn_adv.clone(),
            ..install
        };
        let vpn_compose = render(&app, &vpn_install).unwrap();
        let vpn_server = &vpn_compose["services"]["server"];
        assert_eq!(
            vpn_server["network_mode"],
            "container:enzimos-app-gluetun-server-1"
        );
        assert!(vpn_server.get("ports").is_none());
        assert!(
            crate::policy::check_rendered_with_overrides(
                &app,
                &vpn_compose,
                &allowed,
                &vpn_adv,
                Some("enzimos-app-gluetun-server-1")
            )
            .is_empty()
        );
    }
}
