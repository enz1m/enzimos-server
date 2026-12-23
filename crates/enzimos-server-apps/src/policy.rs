//! What a template may ask for, checked in the catalogue's CI and again by
//! the server before installing; and what a rendered compose file may
//! contain, checked by the server before running it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::overrides::{AdvancedConfig, MEDIA_FOLDER_ROLES, NetworkModeOverride};
use crate::schema::{Access, App, GpuUse, StorageKind};

/// Capabilities an app may request. Everything else is dropped; nothing
/// that reaches the host (SYS_ADMIN, NET_ADMIN, SYS_MODULE, ...) is listed.
pub const ALLOWED_CAPABILITIES: &[&str] = &[
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "NET_BIND_SERVICE",
    "SETGID",
    "SETUID",
];

pub const CATEGORIES: &[&str] = &[
    "ai",
    "backup",
    "development",
    "documents",
    "files",
    "home",
    "media",
    "monitoring",
    "music",
    "network",
    "passwords",
    "photos",
    "productivity",
    "security",
];

/// Placeholders a template may use in environment values.
const PLACEHOLDERS: &[&str] = &["time_zone", "web_url", "uid", "gid", "ai_url", "ai_token"];

pub(crate) fn valid_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && id.len() <= 32
        && !id.ends_with('-')
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && key.len() <= 32
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// `registry/repository[:tag]@sha256:<64 hex>`, with an explicit registry.
pub fn pinned_image(image: &str) -> bool {
    let Some((name, digest)) = image.split_once("@sha256:") else {
        return false;
    };
    let Some((registry, path)) = name.split_once('/') else {
        return false;
    };
    let path = path.rsplit_once(':').map_or(path, |(p, tag)| {
        if tag.is_empty() || tag.contains('/') {
            ""
        } else {
            p
        }
    });
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (registry.contains('.') || registry.contains(':'))
        && registry
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
        && !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-/".contains(&b))
}

fn clean_path(path: &str, absolute: bool) -> bool {
    path.starts_with('/') == absolute
        && !path.split('/').any(|c| c == ".." || c == ".")
        && !path.contains("//")
        && !path.contains('\0')
        && path.len() <= 256
}

/// Placeholders used in a value, or the unknown one.
fn placeholders(value: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let end = after
            .find("}}")
            .ok_or_else(|| format!("unclosed placeholder in {value:?}"))?;
        let name = &after[..end];
        let known = PLACEHOLDERS.contains(&name)
            || name.strip_prefix("secret:").is_some_and(valid_key)
            || name.strip_prefix("service:").is_some_and(valid_key);
        if !known {
            return Err(format!("unknown placeholder {{{{{name}}}}}"));
        }
        out.push(name.to_owned());
        rest = &after[end + 2..];
    }
    Ok(out)
}

/// Every problem with a template; empty means it passes.
pub fn check(app: &App) -> Vec<String> {
    let mut problems = Vec::new();
    let mut fail = |p: String| problems.push(p);
    if !(1..=crate::catalogue::FORMAT).contains(&app.format) {
        fail(format!("format {} needs a newer server", app.format));
    }
    if !valid_id(&app.id) {
        fail(format!("id {:?}: lowercase letters, digits and -", app.id));
    }
    for (field, value, max) in [
        ("name", &app.name, 40),
        ("version", &app.version, 40),
        ("summary", &app.summary, 80),
        ("description", &app.description, 2000),
        ("license", &app.license, 80),
        ("homepage", &app.homepage, 200),
    ] {
        if value.trim().is_empty() || value.len() > max {
            fail(format!("{field} must be set and at most {max} characters"));
        }
    }
    if !app.homepage.starts_with("https://") {
        fail("homepage must be an https:// address".into());
    }
    if app.categories.is_empty() {
        fail("at least one category".into());
    }
    for category in &app.categories {
        if !CATEGORIES.contains(&category.as_str()) {
            fail(format!("unknown category {category}"));
        }
    }
    if app.services.is_empty() || app.services.len() > 8 {
        fail("one to eight services".into());
    }
    if !(30..=1800).contains(&app.health.timeout_seconds) {
        fail("health timeout between 30 and 1800 seconds".into());
    }
    if let Some(web) = &app.web {
        if !app.services.contains_key(&web.service) {
            fail(format!("web service {} does not exist", web.service));
        }
        if web.port == 0 || !clean_path(&web.path, true) {
            fail("web port and path".into());
        }
    }
    for (key, storage) in &app.storage {
        if !valid_key(key) {
            fail(format!("storage key {key:?}"));
        }
        if storage.kind == StorageKind::Data && storage.access != Access::Rw {
            fail(format!("storage {key}: app data is read-write"));
        }
        if storage.label.trim().is_empty() {
            fail(format!("storage {key} needs a label"));
        }
        if let Some(suggested) = &storage.suggested_share {
            if storage.kind != StorageKind::Share {
                fail(format!(
                    "storage {key}: suggested_share is only valid for share storage"
                ));
            } else if !MEDIA_FOLDER_ROLES.contains(&suggested.as_str()) {
                fail(format!(
                    "storage {key}: unknown suggested_share {suggested:?}"
                ));
            }
        }
    }
    let mut used = BTreeSet::new();
    let mut gpu_used = false;
    let mut coral_used = false;
    let names: BTreeSet<&str> = app.services.keys().map(String::as_str).collect();
    for (name, service) in &app.services {
        if !valid_key(name) {
            fail(format!("service name {name:?}"));
        }
        if !pinned_image(&service.image) {
            fail(format!(
                "service {name}: image must name its registry and be pinned by sha256 digest"
            ));
        }
        for mount in &service.mounts {
            let Some(storage) = app.storage.get(&mount.storage) else {
                fail(format!(
                    "service {name}: mount of undeclared storage {}",
                    mount.storage
                ));
                continue;
            };
            used.insert(mount.storage.clone());
            if storage.access == Access::Ro && !mount.read_only {
                fail(format!(
                    "service {name}: {} is declared read-only but mounted writable",
                    mount.storage
                ));
            }
            if !clean_path(&mount.target, true) || mount.target == "/" {
                fail(format!("service {name}: mount target {:?}", mount.target));
            }
            if !mount.path.is_empty() && !clean_path(&mount.path, false) {
                fail(format!("service {name}: mount path {:?}", mount.path));
            }
        }
        for cap in &service.capabilities {
            if !ALLOWED_CAPABILITIES.contains(&cap.as_str()) {
                fail(format!("service {name}: capability {cap} is not allowed"));
            }
        }
        for target in &service.tmpfs {
            if !clean_path(target, true) {
                fail(format!("service {name}: tmpfs {target:?}"));
            }
        }
        for dependency in &service.depends_on {
            if !names.contains(dependency.as_str()) || dependency == name {
                fail(format!(
                    "service {name}: depends on unknown service {dependency}"
                ));
            }
        }
        for (key, value) in &service.environment {
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                fail(format!("service {name}: environment name {key:?}"));
            }
            match placeholders(value) {
                Ok(found) => {
                    for p in found {
                        if (p == "ai_url" || p == "ai_token") && !app.integrations.ai {
                            fail(format!("service {name}: {{{{{p}}}}} needs integrations.ai"));
                        }
                        if let Some(other) = p.strip_prefix("service:")
                            && !names.contains(other)
                        {
                            fail(format!("service {name}: {{{{{p}}}}} names no service"));
                        }
                    }
                }
                Err(e) => fail(format!("service {name}: {e}")),
            }
        }
        for arg in service.command.iter().flatten() {
            match placeholders(arg) {
                Ok(found) => {
                    for p in found {
                        if (p == "ai_url" || p == "ai_token") && !app.integrations.ai {
                            fail(format!(
                                "service {name} command: {{{{{p}}}}} needs integrations.ai"
                            ));
                        }
                        if let Some(other) = p.strip_prefix("service:")
                            && !names.contains(other)
                        {
                            fail(format!(
                                "service {name} command: {{{{{p}}}}} names no service"
                            ));
                        }
                    }
                }
                Err(e) => fail(format!("service {name} command: {e}")),
            }
        }
        if service.gpu {
            gpu_used = true;
            if app.devices.gpu == GpuUse::None {
                fail(format!(
                    "service {name} wants the GPU, but [devices] gpu is none"
                ));
            }
        }
        if service.coral {
            coral_used = true;
            if app.devices.coral == GpuUse::None {
                fail(format!(
                    "service {name} wants a Coral TPU, but [devices] coral is none"
                ));
            }
        }
        if let Some(shm) = service.shm_mb
            && !(16..=1024).contains(&shm)
        {
            fail(format!(
                "service {name}: shm_mb must be between 16 and 1024"
            ));
        }
        if let Some(health) = &service.healthcheck
            && health.test.first().map(String::as_str) != Some("CMD")
            && health.test.first().map(String::as_str) != Some("CMD-SHELL")
        {
            fail(format!(
                "service {name}: healthcheck test starts with CMD or CMD-SHELL"
            ));
        }
        if service
            .user
            .as_deref()
            .is_some_and(|u| u == "root" || u == "0" || u.starts_with("0:"))
        {
            fail(format!(
                "service {name}: say nothing rather than asking for root explicitly"
            ));
        }
    }
    if app.devices.gpu != GpuUse::None && !gpu_used {
        fail("[devices] gpu is declared, but no service uses it".into());
    }
    if app.devices.coral != GpuUse::None && !coral_used {
        fail("[devices] coral is declared, but no service uses it".into());
    }
    for key in app.storage.keys() {
        if !used.contains(key) {
            fail(format!("storage {key} is declared but never mounted"));
        }
    }
    if let Some(host) = &app.network.host {
        if !names.contains(host.service.as_str()) {
            fail(format!("host network for unknown service {}", host.service));
        }
        if host.reason.trim().len() < 20 {
            fail("host network needs a reason for reviewers".into());
        }
    }
    if let Some(macvlan) = &app.network.macvlan {
        if !names.contains(macvlan.service.as_str()) {
            fail(format!(
                "macvlan network for unknown service {}",
                macvlan.service
            ));
        }
        if macvlan.reason.trim().len() < 20 {
            fail("macvlan network needs a reason for reviewers".into());
        }
        if app
            .network
            .host
            .as_ref()
            .is_some_and(|h| h.service == macvlan.service)
        {
            fail(format!(
                "service {}: cannot declare both host and macvlan networking",
                macvlan.service
            ));
        }
    }
    if let Some(vpn) = &app.network.vpn_tunnel {
        if !names.contains(vpn.service.as_str()) {
            fail(format!("vpn_tunnel for unknown service {}", vpn.service));
        }
        if vpn.reason.trim().len() < 20 {
            fail("vpn_tunnel needs a reason for reviewers".into());
        }
        if app.network.host.is_some() {
            fail(format!(
                "service {}: vpn_tunnel cannot be combined with host networking",
                vpn.service
            ));
        }
    }
    let mut ports = BTreeSet::new();
    if let Some(web) = &app.web {
        ports.insert((web.port, crate::schema::Protocol::Tcp));
    }
    for port in &app.network.lan_ports {
        if !names.contains(port.service.as_str()) {
            fail(format!(
                "LAN port {} of unknown service {}",
                port.port, port.service
            ));
        }
        if port.port == 0 || port.purpose.trim().is_empty() {
            fail(format!("LAN port {}: a port and its purpose", port.port));
        }
        if !ports.insert((port.port, port.protocol)) {
            fail(format!("LAN port {} is listed twice", port.port));
        }
    }
    problems
}

/// Checks a rendered compose file: the last line of defence, run by the
/// server on exactly what it is about to start. `allowed_paths` are the host
/// folders this install may mount.
pub fn check_rendered(app: &App, compose: &Value, allowed_paths: &[String]) -> Vec<String> {
    check_rendered_with_overrides(
        app,
        compose,
        allowed_paths,
        &AdvancedConfig::default(),
        None,
    )
}

/// Checks a rendered compose file taking validated [`AdvancedConfig`] overrides
/// into account while preserving every security boundary.
pub fn check_rendered_with_overrides(
    app: &App,
    compose: &Value,
    allowed_paths: &[String],
    advanced: &AdvancedConfig,
    vpn_container: Option<&str>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(services) = compose["services"].as_object() else {
        return vec!["no services".into()];
    };
    let primary_name = app
        .web
        .as_ref()
        .map(|w| w.service.as_str())
        .or_else(|| app.services.keys().next().map(String::as_str));
    let folder_volumes: std::collections::BTreeMap<_, _> = allowed_paths
        .iter()
        .map(|p| {
            crate::ResolvedMount {
                host_path: p.clone(),
                subpath: None,
                target: String::new(),
                read_only: true,
            }
            .volume()
        })
        .collect();
    for (name, definition) in compose["volumes"].as_object().into_iter().flatten() {
        if folder_volumes.get(name) != Some(definition) {
            problems.push(format!("unexpected volume {name}"));
        }
    }
    for (name, service) in services {
        let Some(declared) = app.services.get(name) else {
            problems.push(format!("{name}: not in the template"));
            continue;
        };
        let is_primary = primary_name == Some(name.as_str());
        let expected_image = if is_primary {
            advanced.image.as_deref().unwrap_or(declared.image.as_str())
        } else {
            declared.image.as_str()
        };
        if service["image"].as_str() != Some(expected_image) {
            problems.push(format!("{name}: image differs from the template"));
        } else if is_primary
            && let Some(override_img) = &advanced.image
            && image_repo(override_img) != image_repo(&declared.image)
        {
            problems.push(format!(
                "{name}: image override must stay in the template repository"
            ));
        }
        if let Some(user_val) = service["user"].as_str() {
            if is_root_user(user_val) {
                problems.push(format!("{name}: root user '{user_val}' is not allowed"));
            }
        } else if is_primary
            && (advanced.image.is_some()
                || advanced.command.is_some()
                || !advanced.extra_args.is_empty())
            && declared.user.is_none()
            && !declared
                .environment
                .values()
                .any(|v| v.contains("{{uid}}") || v.contains("{{gid}}"))
        {
            problems.push(format!(
                "{name}: non-root user is required when overriding image or command"
            ));
        }
        if let Some(env_obj) = service["environment"].as_object() {
            for k in env_obj.keys() {
                if FORBIDDEN_ENV_KEYS.contains(&k.as_str()) && !declared.environment.contains_key(k)
                {
                    problems.push(format!("{name}: forbidden environment variable {k}"));
                }
            }
        }
        if !service["deploy"].is_null() {
            let nvidia_only = is_primary
                && advanced.nvidia_gpu
                && service["deploy"]["resources"]["reservations"]["devices"]
                    .as_array()
                    .is_some_and(|devs| {
                        devs.len() == 1 && devs[0]["driver"].as_str() == Some("nvidia")
                    });
            if !nvidia_only {
                problems.push(format!("{name}: unexpected deploy configuration"));
            }
        }
        for forbidden in [
            "privileged",
            "pid",
            "ipc",
            "userns_mode",
            "cgroup_parent",
            "volumes_from",
            "devices_cgroup_rules",
            "sysctls",
            "build",
        ] {
            if !service[forbidden].is_null() && service[forbidden] != Value::Bool(false) {
                problems.push(format!("{name}: {forbidden} is not allowed"));
            }
        }
        if service["cap_drop"] != serde_json::json!(["ALL"]) {
            problems.push(format!("{name}: must drop every capability"));
        }
        let host = app
            .network
            .host
            .as_ref()
            .is_some_and(|h| &h.service == name);
        let vpn_tunnel = !host
            && app
                .network
                .vpn_tunnel
                .as_ref()
                .is_some_and(|v| &v.service == name);
        for cap in service["cap_add"].as_array().into_iter().flatten() {
            let allowed = cap.as_str().is_some_and(|c| {
                (declared.capabilities.iter().any(|d| d == c) && ALLOWED_CAPABILITIES.contains(&c))
                    || (is_primary
                        && advanced.extra_capabilities.iter().any(|d| d == c)
                        && ALLOWED_CAPABILITIES.contains(&c))
                    || (vpn_tunnel && c == "NET_ADMIN")
            });
            if !allowed {
                problems.push(format!("{name}: capability {cap}"));
            }
        }
        if !service["security_opt"]
            .as_array()
            .is_some_and(|o| o.contains(&Value::from("no-new-privileges:true")))
        {
            problems.push(format!("{name}: no-new-privileges is required"));
        }
        let macvlan = app
            .network
            .macvlan
            .as_ref()
            .is_some_and(|m| &m.service == name);
        let expected_vpn =
            if is_primary && advanced.network_mode == Some(NetworkModeOverride::VpnContainer) {
                vpn_container
                    .filter(|c| c.starts_with("enzimos-app-"))
                    .map(|c| format!("container:{c}"))
            } else {
                None
            };
        match service["network_mode"].as_str() {
            None => {}
            Some("host") if host => {}
            Some(mode) if expected_vpn.as_deref() == Some(mode) => {
                if !service["ports"].is_null() {
                    problems.push(format!(
                        "{name}: ports cannot be published when sharing a VPN container network"
                    ));
                }
            }
            Some(other) => problems.push(format!("{name}: network mode {other}")),
        }
        if let Some(nets) = service["networks"].as_object() {
            for net_key in nets.keys() {
                if net_key == "app" {
                    continue;
                }
                let lan_ok = net_key == "lan"
                    && macvlan
                    && compose["networks"]["lan"]["external"] == Value::Bool(true)
                    && compose["networks"]["lan"]["name"]
                        .as_str()
                        .is_some_and(|n| n.starts_with("enzimos-mac-"));
                if !lan_ok {
                    problems.push(format!("{name}: unexpected network {net_key}"));
                }
            }
        }
        for volume in service["volumes"].as_array().into_iter().flatten() {
            let source = volume["source"].as_str().unwrap_or_default();
            let target = volume["target"].as_str().unwrap_or_default();
            let has_parent = std::path::Path::new(source)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
            let has_raw_dollar = has_unescaped_dollar(source) || has_unescaped_dollar(target);
            let inside = allowed_paths
                .iter()
                .any(|p| source == p || source.starts_with(&format!("{p}/")));
            // Docker keeps a subfolder of a volume inside that volume.
            let subfolder = volume["type"] == "volume"
                && is_primary
                && folder_volumes.contains_key(source)
                && !compose["volumes"][source].is_null()
                && volume["volume"]["subpath"].as_str().is_some_and(|s| {
                    !has_unescaped_dollar(s)
                        && std::path::Path::new(s)
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_)))
                });
            if !(subfolder || volume["type"] == "bind" && inside) || has_parent || has_raw_dollar {
                problems.push(format!("{name}: volume {source}"));
            }
            let target_declared = declared.mounts.iter().any(|m| m.target == target);
            if !target_declared && !valid_target_path(target) {
                problems.push(format!("{name}: volume target {target}"));
            }
        }
        for port in service["ports"].as_array().into_iter().flatten() {
            let published = port["published"]
                .as_str()
                .and_then(|s| s.parse::<u16>().ok())
                .or_else(|| {
                    port["published"]
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                });
            let Some(p) = published else {
                problems.push(format!("{name}: invalid published port {port}"));
                continue;
            };
            if p < 1024 || RESERVED_PORTS.contains(&p) {
                problems.push(format!("{name}: port {p} is privileged or reserved"));
            }
            if let Some(ip) = port["host_ip"].as_str()
                && !matches!(ip, "127.0.0.1" | "0.0.0.0")
            {
                problems.push(format!("{name}: unexpected port host_ip {ip}"));
            }
        }
        for device in service["devices"].as_array().into_iter().flatten() {
            let s = device.as_str().unwrap_or_default();
            if has_unescaped_dollar(s) {
                problems.push(format!("{name}: device {device}"));
                continue;
            }
            let gpu_ok = (declared.gpu
                || (is_primary
                    && advanced
                        .extra_devices
                        .iter()
                        .any(|d| s == format!("{d}:{d}"))))
                && s.starts_with("/dev/dri")
                && !s.contains("..");
            let nvidia_ok = is_primary
                && advanced
                    .extra_devices
                    .iter()
                    .any(|d| s == format!("{d}:{d}"))
                && s.starts_with("/dev/nvidia")
                && !s.contains("..");
            let coral_ok = declared.coral
                && !s.contains("..")
                && (s.starts_with("/dev/apex_")
                    || (s.starts_with("/dev/bus/usb/") && s.matches('/').count() >= 5));
            let tun_ok = vpn_tunnel && s == "/dev/net/tun:/dev/net/tun";
            if !(gpu_ok || nvidia_ok || coral_ok || tun_ok) {
                problems.push(format!("{name}: device {device}"));
            }
        }
    }
    problems
}

/// Ports reserved by the host OS or server.
pub const RESERVED_PORTS: &[u16] = &[22, 53, 80, 139, 443, 445, 2049, 5353, 8443];

/// Environment variable names that may never be overridden by an install form
/// because they affect dynamic linking, process identity, or container tooling.
const FORBIDDEN_ENV_KEYS: &[&str] = &[
    "PATH",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "DOCKER_HOST",
    "HOME",
    "USER",
    "UID",
    "GID",
    "PUID",
    "PGID",
    "AI_TOKEN",
    "AI_URL",
];

fn valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z'))
        && key.len() <= 64
        && bytes.all(|b| matches!(b, b'A'..=b'Z' | b'0'..=b'9' | b'_'))
}

/// Validates administrator-supplied install overrides (port, environment variables,
/// memory cap) against sandbox policy rules so overrides cannot bypass isolation.
pub fn check_install_overrides(
    app: &App,
    web_port: Option<u16>,
    taken_ports: &[u16],
    env_overrides: &BTreeMap<String, String>,
    memory_mb: Option<u64>,
    max_memory_mb: u64,
) -> Result<(), String> {
    if let Some(port) = web_port {
        if port < 1024 {
            return Err(format!("web port {port} must be 1024 or higher"));
        }
        if RESERVED_PORTS.contains(&port) {
            return Err(format!("web port {port} is reserved by the server"));
        }
        if let Some(mapping) = app.network.lan_ports.iter().find(|p| p.port == port) {
            return Err(format!(
                "web port {port} is already mapped to {}",
                mapping.purpose
            ));
        }
        if taken_ports.contains(&port) {
            return Err(format!("web port {port} is already in use by another app"));
        }
    }

    if env_overrides.len() > 32 {
        return Err("at most 32 environment overrides are allowed".into());
    }

    // Collect template-managed keys (secrets, service links, AI credentials) so
    // overrides cannot clobber generated credentials or internal service wiring.
    let mut protected_keys = BTreeSet::new();
    for service in app.services.values() {
        for (k, v) in &service.environment {
            if v.contains("{{secret:") || v.contains("{{service:") || v.contains("{{ai_") {
                protected_keys.insert(k.as_str());
            }
        }
    }

    for (key, value) in env_overrides {
        if !valid_env_key(key) {
            return Err(format!("invalid environment variable name '{key}'"));
        }
        if FORBIDDEN_ENV_KEYS.contains(&key.as_str()) {
            return Err(format!("environment variable '{key}' cannot be overridden"));
        }
        if protected_keys.contains(key.as_str()) {
            return Err(format!(
                "environment variable '{key}' is managed by the app template"
            ));
        }
        if value.len() > 2048 || value.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
            return Err(format!("invalid value for environment variable '{key}'"));
        }
    }

    if let Some(mb) = memory_mb {
        let ceiling = max_memory_mb.max(64);
        if mb < 64 || mb > ceiling {
            return Err(format!(
                "memory limit {mb} MB must be between 64 MB and {ceiling} MB"
            ));
        }
    }

    Ok(())
}

/// Container mount targets that may never be overridden by extra mounts.
const FORBIDDEN_MOUNT_TARGETS: &[&str] = &[
    "/",
    "/proc",
    "/sys",
    "/dev",
    "/etc",
    "/run",
    "/var/run",
    "/var/run/docker.sock",
    "/boot",
    "/root",
];

fn valid_source_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn has_unescaped_dollar(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if bytes.get(i + 1) == Some(&b'$') {
                i += 2;
                continue;
            }
            return true;
        }
        i += 1;
    }
    false
}

fn is_root_user(spec: &str) -> bool {
    spec.split(':').any(|part| {
        let trimmed = part.trim();
        matches!(trimmed, "0" | "root" | "") || trimmed.parse::<i64>().is_ok_and(|n| n == 0)
    })
}

/// Extracts `registry/repository` from an image reference, stripping any `:tag` or `@sha256:...`.
pub fn image_repo(image: &str) -> Option<&str> {
    let without_digest = image.split('@').next()?;
    let last_slash = without_digest.rfind('/')?;
    let after_slash = &without_digest[last_slash + 1..];
    if let Some(colon) = after_slash.rfind(':') {
        Some(&without_digest[..last_slash + 1 + colon])
    } else {
        Some(without_digest)
    }
}

fn valid_subpath(sub: &str) -> bool {
    !sub.is_empty()
        && sub.len() <= 256
        && !sub.starts_with('/')
        && !sub.ends_with('/')
        && !sub
            .bytes()
            .any(|b| b == 0 || b == b'\n' || b == b'\r' || b == b'$')
        && sub
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn valid_target_path(target: &str) -> bool {
    if !target.starts_with('/')
        || target.len() > 256
        || target
            .bytes()
            .any(|b| b == 0 || b == b'\n' || b == b'\r' || b == b':' || b == b'$')
        || target.split('/').any(|seg| seg == "..")
    {
        return false;
    }
    let trimmed = target.trim_end_matches('/');
    !FORBIDDEN_MOUNT_TARGETS
        .iter()
        .any(|f| trimmed == *f || (f != &"/" && trimmed.starts_with(&format!("{f}/"))))
}

fn valid_image_override(image: &str) -> bool {
    if image.is_empty()
        || image.len() > 256
        || image.bytes().any(|b| b.is_ascii_whitespace() || b == 0)
        || image.contains("..")
    {
        return false;
    }
    // Accept either a digest-pinned image or an explicit registry/repo:tag reference.
    if pinned_image(image) {
        return true;
    }
    let Some((repo, tag)) = image.rsplit_once(':') else {
        return false;
    };
    let Some((registry, path)) = repo.split_once('/') else {
        return false;
    };
    !registry.is_empty()
        && (registry.contains('.') || registry.contains(':'))
        && !path.is_empty()
        && !tag.is_empty()
        && tag.len() <= 128
        && path
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'/' | b'_' | b'-' | b'.'))
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn valid_device_override(dev: &str) -> bool {
    if dev.is_empty()
        || dev.len() > 128
        || dev.contains("..")
        || dev
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b == b':' || b == 0)
    {
        return false;
    }
    dev == "/dev/dri"
        || dev.strip_prefix("/dev/dri/").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
        || dev.strip_prefix("/dev/nvidia").is_some_and(|rest| {
            !rest.contains('/') && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn valid_label_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && !key.starts_with("dev.enzim.server.")
        && !key.starts_with("com.docker.")
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Validates every field of [`AdvancedConfig`] against the security policy,
/// returning a clear human-readable refusal explaining why a disallowed
/// setting was rejected.
pub fn check_advanced_config(
    app: &App,
    advanced: &AdvancedConfig,
    taken_ports: &[u16],
    max_memory_mb: u64,
    available_vpn_apps: &[String],
) -> Result<(), String> {
    check_install_overrides(
        app,
        advanced.web_port,
        taken_ports,
        &advanced.env,
        advanced.memory_mb,
        max_memory_mb,
    )?;

    // Network mode checks
    match advanced.network_mode {
        None | Some(NetworkModeOverride::Bridge) => {}
        Some(NetworkModeOverride::Host) => {
            if app.network.host.is_none() {
                return Err(format!(
                    "host networking is not permitted for {} by security policy",
                    app.name
                ));
            }
        }
        Some(NetworkModeOverride::Macvlan) => {
            if app.network.macvlan.is_none() {
                return Err(format!(
                    "macvlan networking is not declared for {} in the catalogue",
                    app.name
                ));
            }
        }
        Some(NetworkModeOverride::VpnContainer) => {
            if app.network.vpn_tunnel.is_some() {
                return Err(format!(
                    "{} is itself a VPN tunnel and cannot route through another VPN container",
                    app.name
                ));
            }
            let Some(vpn) = advanced.vpn_app.as_deref().filter(|s| !s.is_empty()) else {
                return Err("choose an installed VPN tunnel app (such as Gluetun) for VPN container networking".into());
            };
            if !available_vpn_apps.iter().any(|a| a == vpn) {
                return Err(format!(
                    "VPN tunnel app '{vpn}' is not installed or does not provide a VPN tunnel"
                ));
            }
            if !advanced.ports.is_empty() || advanced.web_port.is_some() {
                return Err(
                    "ports cannot be published directly when routing through a VPN container; publish them on the VPN container instead"
                        .into(),
                );
            }
        }
    }

    // Extra / overridden port mappings
    if advanced.ports.len() > 32 {
        return Err("at most 32 custom port mappings are allowed".into());
    }
    let mut seen_host_ports = BTreeSet::new();
    let mut seen_container_ports = BTreeSet::new();
    let effective_web_port = if advanced.network_mode == Some(NetworkModeOverride::VpnContainer) {
        None
    } else {
        advanced
            .web_port
            .or_else(|| app.web.as_ref().map(|w| w.port))
    };
    for p in &advanced.ports {
        if p.host_port < 1024 {
            return Err(format!(
                "host port {} must be 1024 or higher (privileged ports are not permitted)",
                p.host_port
            ));
        }
        if RESERVED_PORTS.contains(&p.host_port) {
            return Err(format!(
                "host port {} is reserved by the server",
                p.host_port
            ));
        }
        if effective_web_port == Some(p.host_port) {
            return Err(format!(
                "host port {} conflicts with the app's web port",
                p.host_port
            ));
        }
        if p.container_port == 0 {
            return Err("container port must be between 1 and 65535".into());
        }
        if taken_ports.contains(&p.host_port) {
            return Err(format!(
                "host port {} is already in use by another app or service",
                p.host_port
            ));
        }
        if !seen_host_ports.insert((p.host_port, p.protocol)) {
            return Err(format!("duplicate host port {}", p.host_port));
        }
        if !seen_container_ports.insert((p.container_port, p.protocol)) {
            return Err(format!("duplicate container port {}", p.container_port));
        }
    }

    // Extra mounts
    if advanced.extra_mounts.len() > 32 {
        return Err("at most 32 extra folder mounts are allowed".into());
    }
    let primary_name = app
        .web
        .as_ref()
        .map(|w| w.service.as_str())
        .or_else(|| app.services.keys().next().map(String::as_str));
    let template_targets: BTreeSet<&str> = primary_name
        .and_then(|n| app.services.get(n))
        .map(|s| s.mounts.iter().map(|m| m.target.as_str()).collect())
        .unwrap_or_default();
    let mut seen_targets = BTreeSet::new();
    for m in &advanced.extra_mounts {
        if !valid_source_name(&m.source) {
            return Err(format!("invalid share or mount source '{}'", m.source));
        }
        if let Some(sub) = &m.subpath
            && !sub.is_empty()
            && !valid_subpath(sub)
        {
            return Err(format!("invalid subfolder path '{sub}'"));
        }
        if !valid_target_path(&m.target) {
            return Err(format!(
                "container mount path '{}' is invalid or points to a protected system path",
                m.target
            ));
        }
        if template_targets.contains(m.target.as_str()) {
            return Err(format!(
                "container mount path '{}' is already used by the app template",
                m.target
            ));
        }
        if !seen_targets.insert(m.target.as_str()) {
            return Err(format!("duplicate container mount path '{}'", m.target));
        }
    }

    // Resources
    if let Some(mc) = advanced.cpu_millicores
        && !(100..=64_000).contains(&mc)
    {
        return Err(format!(
            "CPU limit ({:.2} CPUs) must be between 0.10 and 64.00 CPUs",
            f64::from(mc) / 1000.0
        ));
    }
    if let Some(shm) = advanced.shm_mb
        && !(16..=8192).contains(&shm)
    {
        return Err(format!(
            "shared memory size ({shm} MiB) must be between 16 and 8192 MiB"
        ));
    }
    if let Some(pids) = advanced.pids_limit
        && !(64..=32_768).contains(&pids)
    {
        return Err(format!("PID limit ({pids}) must be between 64 and 32768"));
    }

    // User / Group (PUID / PGID)
    if let Some(uid) = advanced.uid
        && !(100..=65_534).contains(&uid)
    {
        return Err(format!(
            "UID {uid} is not permitted by security policy (must be non-root, 100–65534)"
        ));
    }
    if let Some(gid) = advanced.gid
        && !(100..=65_534).contains(&gid)
    {
        return Err(format!(
            "GID {gid} is not permitted by security policy (must be non-root, 100–65534)"
        ));
    }

    // Devices
    if advanced.extra_devices.len() > 16 {
        return Err("at most 16 extra devices are allowed".into());
    }
    for dev in &advanced.extra_devices {
        if !valid_device_override(dev) {
            return Err(format!(
                "device '{dev}' is not permitted by security policy (only /dev/dri* and /dev/nvidia* GPU nodes are allowed)"
            ));
        }
    }

    // Capabilities
    if advanced.extra_capabilities.len() > 16 {
        return Err("at most 16 extra capabilities are allowed".into());
    }
    for cap in &advanced.extra_capabilities {
        if !ALLOWED_CAPABILITIES.contains(&cap.as_str()) {
            return Err(format!(
                "capability '{cap}' is not permitted by security policy (allowed: {})",
                ALLOWED_CAPABILITIES.join(", ")
            ));
        }
    }

    // Labels
    if advanced.labels.len() > 32 {
        return Err("at most 32 custom labels are allowed".into());
    }
    for (k, v) in &advanced.labels {
        if !valid_label_key(k) {
            return Err(format!(
                "label key '{k}' is invalid or reserved (dev.enzim.server.* and com.docker.* are protected)"
            ));
        }
        if v.len() > 512 || v.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
            return Err(format!("invalid value for label '{k}'"));
        }
    }

    // Healthcheck
    if let Some(hc) = &advanced.healthcheck
        && !hc.disabled
    {
        if let Some(test) = &hc.test {
            if test.is_empty() || test.len() > 16 {
                return Err("healthcheck test must have 1 to 16 arguments".into());
            }
            if !matches!(test[0].as_str(), "CMD" | "CMD-SHELL" | "NONE") {
                return Err("healthcheck test must start with CMD, CMD-SHELL, or NONE".into());
            }
            if test
                .iter()
                .any(|a| a.len() > 512 || a.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r'))
            {
                return Err("healthcheck test contains an invalid argument".into());
            }
        }
        if let Some(i) = hc.interval_seconds
            && !(5..=3600).contains(&i)
        {
            return Err("healthcheck interval must be between 5 and 3600 seconds".into());
        }
        if let Some(t) = hc.timeout_seconds
            && !(1..=300).contains(&t)
        {
            return Err("healthcheck timeout must be between 1 and 300 seconds".into());
        }
        if let Some(r) = hc.retries
            && !(1..=20).contains(&r)
        {
            return Err("healthcheck retries must be between 1 and 20".into());
        }
        if let Some(s) = hc.start_period_seconds
            && s > 600
        {
            return Err("healthcheck start period must be 600 seconds or less".into());
        }
    }

    // Image tag / pin override — must stay in the primary template's own repository.
    if let Some(img) = &advanced.image {
        if !valid_image_override(img) {
            return Err(format!(
                "image '{img}' must include an explicit registry and tag or @sha256 digest (e.g. docker.io/org/app:1.2.3)"
            ));
        }
        let template_img = primary_name
            .and_then(|n| app.services.get(n))
            .map(|s| s.image.as_str());
        if let Some(tpl) = template_img
            && image_repo(img) != image_repo(tpl)
        {
            return Err(format!(
                "image '{img}' must stay in the app's verified repository ({}); only tag or digest overrides are permitted",
                image_repo(tpl).unwrap_or(tpl)
            ));
        }
    }

    // Command & extra_args
    if let Some(cmd) = &advanced.command {
        if cmd.is_empty() || cmd.len() > 32 {
            return Err("custom command must have 1 to 32 arguments".into());
        }
        if cmd
            .iter()
            .any(|a| a.len() > 512 || a.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r'))
        {
            return Err("custom command contains an invalid argument".into());
        }
    }
    if advanced.extra_args.len() > 32 {
        return Err("at most 32 extra command arguments are allowed".into());
    }
    if advanced
        .extra_args
        .iter()
        .any(|a| a.len() > 512 || a.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r'))
    {
        return Err("extra command arguments contain an invalid value".into());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_pinning() {
        let digest = "a".repeat(64);
        for good in [
            format!("docker.io/jellyfin/jellyfin@sha256:{digest}"),
            format!("ghcr.io/immich-app/immich-server:v2.4.1@sha256:{digest}"),
            format!("localhost:5000/test/app@sha256:{digest}"),
        ] {
            assert!(pinned_image(&good), "{good}");
        }
        for bad in [
            "docker.io/jellyfin/jellyfin:latest".to_owned(),
            format!("jellyfin/jellyfin@sha256:{digest}"),
            format!("docker.io/jellyfin/jellyfin@sha256:{}", "a".repeat(63)),
            format!("docker.io/Jellyfin/jellyfin@sha256:{digest}"),
            format!("docker.io/jellyfin/jellyfin@sha512:{digest}"),
        ] {
            assert!(!pinned_image(&bad), "{bad}");
        }
    }

    #[test]
    fn placeholder_names() {
        assert_eq!(
            placeholders("{{time_zone}}x{{secret:db}}").unwrap(),
            ["time_zone", "secret:db"]
        );
        assert!(placeholders("{{home}}").is_err());
        assert!(placeholders("{{secret:../x}}").is_err());
        assert!(placeholders("{{time_zone").is_err());
    }

    #[test]
    fn web_port_cannot_replace_a_lan_mapping() {
        let app = crate::parse(include_str!("../../../catalogue/gitea/app.toml")).unwrap();
        let error = check_install_overrides(&app, Some(2222), &[], &BTreeMap::new(), None, 65536)
            .unwrap_err();
        assert!(error.contains("Git over SSH"));
    }

    #[test]
    fn install_overrides_validation() {
        let app = crate::parse(include_str!("../../../catalogue/immich/app.toml")).unwrap();
        let good_env = BTreeMap::from([
            ("IMMICH_LOG_LEVEL".to_owned(), "log".to_owned()),
            ("TZ".to_owned(), "Europe/Dublin".to_owned()),
        ]);
        assert!(
            check_install_overrides(&app, Some(2285), &[8096], &good_env, Some(4096), 16384)
                .is_ok()
        );

        // Privileged or conflicting port rejected
        assert!(
            check_install_overrides(&app, Some(80), &[], &BTreeMap::new(), None, 16384).is_err()
        );
        for port in [5353, 8443] {
            assert!(
                check_install_overrides(&app, Some(port), &[], &BTreeMap::new(), None, 16384)
                    .is_err()
            );
        }
        assert!(
            check_install_overrides(&app, Some(8096), &[8096], &BTreeMap::new(), None, 16384)
                .is_err()
        );

        // Forbidden or template-managed secret env keys rejected
        let bad_ld = BTreeMap::from([("LD_PRELOAD".to_owned(), "/tmp/x.so".to_owned())]);
        assert!(check_install_overrides(&app, None, &[], &bad_ld, None, 16384).is_err());
        let bad_secret = BTreeMap::from([("DB_PASSWORD".to_owned(), "override".to_owned())]);
        assert!(check_install_overrides(&app, None, &[], &bad_secret, None, 16384).is_err());
        let bad_newline = BTreeMap::from([("LOG_LEVEL".to_owned(), "info\nBAD=1".to_owned())]);
        assert!(check_install_overrides(&app, None, &[], &bad_newline, None, 16384).is_err());

        // Out-of-bounds memory cap rejected
        assert!(
            check_install_overrides(&app, None, &[], &BTreeMap::new(), Some(16), 16384).is_err()
        );
        assert!(
            check_install_overrides(&app, None, &[], &BTreeMap::new(), Some(65536), 16384).is_err()
        );
    }

    #[test]
    fn vpn_tunnel_policy_enforces_isolation() {
        let mut app = crate::parse(include_str!("../../../catalogue/gluetun/app.toml")).unwrap();
        assert!(check(&app).is_empty());

        // Combining vpn_tunnel with host networking is rejected.
        app.network.host = Some(crate::schema::HostNetwork {
            service: "server".into(),
            reason: "Host networking should never be allowed alongside vpn_tunnel".into(),
        });
        assert!(
            check(&app)
                .iter()
                .any(|p| p.contains("vpn_tunnel cannot be combined with host"))
        );
        app.network.host = None;

        // Without vpn_tunnel declared, NET_ADMIN and /dev/net/tun are rejected in rendered compose.
        let install = crate::render::Install {
            project: "enzim-gluetun".into(),
            time_zone: "UTC".into(),
            uid: 20100,
            gid: 961,
            web_port: Some(8000),
            storage: [("data".to_owned(), "/tank/apps/gluetun".to_owned())].into(),
            ..Default::default()
        };
        let compose = crate::render::render(&app, &install).unwrap();
        app.network.vpn_tunnel = None;
        let problems = check_rendered(&app, &compose, &["/tank/apps/gluetun".to_owned()]);
        assert!(problems.iter().any(|p| p.contains("NET_ADMIN")));
        assert!(problems.iter().any(|p| p.contains("/dev/net/tun")));
    }

    #[test]
    fn command_placeholders_are_checked_by_policy() {
        let mut app = crate::parse(include_str!("../../../catalogue/kopia/app.toml")).unwrap();
        app.services
            .get_mut("server")
            .unwrap()
            .command
            .as_mut()
            .unwrap()
            .push("--bad={{unknown_var}}".into());
        assert!(
            check(&app)
                .iter()
                .any(|p| p.contains("command:") && p.contains("unknown_var"))
        );
    }

    #[test]
    fn advanced_config_policy_enforces_security_boundaries() {
        use crate::overrides::{
            ExtraMount, HealthcheckOverride, MountSourceKind, PortBind, PortMapping, RestartPolicy,
        };
        use crate::schema::Protocol;

        let app = crate::parse(include_str!("../../../catalogue/radarr/app.toml")).unwrap();
        let vpn_apps = vec!["gluetun".to_owned()];

        // Valid full advanced config passes.
        let good = AdvancedConfig {
            env: BTreeMap::from([("UMASK".into(), "002".into())]),
            web_port: Some(7879),
            web_loopback: Some(true),
            ports: vec![PortMapping {
                host_port: 9091,
                container_port: 9091,
                protocol: Protocol::Tcp,
                bind: PortBind::Lan,
            }],
            extra_mounts: vec![ExtraMount {
                source_kind: MountSourceKind::Share,
                source: "tv".into(),
                subpath: Some("anime".into()),
                target: "/anime".into(),
                read_only: true,
            }],
            network_mode: Some(NetworkModeOverride::Bridge),
            vpn_app: None,
            memory_mb: Some(2048),
            cpu_millicores: Some(1500),
            shm_mb: Some(256),
            pids_limit: Some(1024),
            restart_policy: Some(RestartPolicy::Always),
            uid: Some(1000),
            gid: Some(1000),
            nvidia_gpu: false,
            extra_devices: vec!["/dev/dri/renderD128".into()],
            extra_capabilities: vec!["NET_BIND_SERVICE".into()],
            labels: BTreeMap::from([("com.example.team".into(), "media".into())]),
            healthcheck: Some(HealthcheckOverride {
                disabled: false,
                test: Some(vec![
                    "CMD".into(),
                    "curl".into(),
                    "-f".into(),
                    "http://127.0.0.1:7878/ping".into(),
                ]),
                interval_seconds: Some(30),
                timeout_seconds: Some(5),
                retries: Some(3),
                start_period_seconds: Some(30),
            }),
            image: Some("lscr.io/linuxserver/radarr:5.15.1".into()),
            command: None,
            extra_args: vec!["--nobrowser".into()],
        };
        assert!(check_advanced_config(&app, &good, &[8080], 16384, &vpn_apps).is_ok());

        // Host networking refused when app doesn't declare it.
        let bad = AdvancedConfig {
            network_mode: Some(NetworkModeOverride::Host),
            ..Default::default()
        };
        let err = check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).unwrap_err();
        assert!(err.contains("host networking is not permitted"), "{err}");

        // VPN container requires installed vpn app and forbids direct ports.
        let mut bad = AdvancedConfig {
            network_mode: Some(NetworkModeOverride::VpnContainer),
            vpn_app: Some("missing-vpn".into()),
            ..Default::default()
        };
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());

        bad.vpn_app = Some("gluetun".into());
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_ok());
        bad.web_port = Some(7878);
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());

        // Root UID/GID refused.
        let bad = AdvancedConfig {
            uid: Some(0),
            ..Default::default()
        };
        let err = check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).unwrap_err();
        assert!(err.contains("non-root"), "{err}");

        // Disallowed capability (SYS_ADMIN) refused with explanation.
        let bad = AdvancedConfig {
            extra_capabilities: vec!["SYS_ADMIN".into()],
            ..Default::default()
        };
        let err = check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).unwrap_err();
        assert!(
            err.contains("SYS_ADMIN") && err.contains("allowed:"),
            "{err}"
        );

        // Disallowed host device and compose interpolation in /dev/dri/<rest> refused.
        for dev in [
            "/dev/sda",
            "/dev/dri/$HOST_VAR",
            "/dev/dri/${VAR:-renderD128}",
        ] {
            let bad = AdvancedConfig {
                extra_devices: vec![dev.into()],
                ..Default::default()
            };
            assert!(
                check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err(),
                "{dev}"
            );
        }

        // Protected container mount target refused.
        let bad = AdvancedConfig {
            extra_mounts: vec![ExtraMount {
                source_kind: MountSourceKind::Share,
                source: "movies".into(),
                subpath: None,
                target: "/etc/passwd".into(),
                read_only: true,
            }],
            ..Default::default()
        };
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());

        // Reserved label prefix refused.
        let bad = AdvancedConfig {
            labels: BTreeMap::from([("dev.enzim.server.app".into(), "spoof".into())]),
            ..Default::default()
        };
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());

        // Unqualified image refused.
        let bad = AdvancedConfig {
            image: Some("radarr:latest".into()),
            ..Default::default()
        };
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());

        // Cross-repository image swap (e.g. alpine) refused.
        let bad = AdvancedConfig {
            image: Some("docker.io/library/alpine:3.20".into()),
            ..Default::default()
        };
        let err = check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).unwrap_err();
        assert!(err.contains("verified repository"), "{err}");

        // Compose interpolation escape `${A:-..}` in subpath and target refused.
        let bad = AdvancedConfig {
            extra_mounts: vec![ExtraMount {
                source_kind: MountSourceKind::Share,
                source: "movies".into(),
                subpath: Some("${A:-..}".into()),
                target: "/movies".into(),
                read_only: true,
            }],
            ..Default::default()
        };
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());

        let bad = AdvancedConfig {
            extra_mounts: vec![ExtraMount {
                source_kind: MountSourceKind::Share,
                source: "movies".into(),
                subpath: None,
                target: "/${X:-etc}".into(),
                read_only: true,
            }],
            ..Default::default()
        };
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());

        // web_port colliding with advanced.ports refused.
        let bad = AdvancedConfig {
            web_port: Some(8085),
            ports: vec![PortMapping {
                host_port: 8085,
                container_port: 9000,
                protocol: Protocol::Tcp,
                bind: PortBind::Lan,
            }],
            ..Default::default()
        };
        assert!(check_advanced_config(&app, &bad, &[], 16384, &vpn_apps).is_err());
    }

    #[test]
    fn rendered_gate_blocks_root_user_trailing_parent_dir_and_bad_deploy() {
        let app = crate::parse(include_str!("../../../catalogue/radarr/app.toml")).unwrap();
        let allowed = vec!["/srv/pools/tank/movies".to_owned()];
        let adv = AdvancedConfig::default();

        // Trailing `/..` volume source rejected
        let compose = serde_json::json!({
            "services": {
                "server": {
                    "image": app.services["server"].image,
                    "cap_drop": ["ALL"],
                    "security_opt": ["no-new-privileges:true"],
                    "user": "0:0",
                    "volumes": [{
                        "type": "bind",
                        "source": "/srv/pools/tank/movies/..",
                        "target": "/movies"
                    }],
                    "ports": [{ "published": "80", "target": 7878, "protocol": "tcp" }],
                    "deploy": { "resources": { "reservations": { "devices": [{ "driver": "other" }] } } }
                }
            }
        });
        let problems = check_rendered_with_overrides(&app, &compose, &allowed, &adv, None);
        assert!(
            problems.iter().any(|p| p.contains("root user")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("volume /srv/pools/tank/movies/..")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("port 80")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("deploy")),
            "{problems:?}"
        );

        // Numeric zero forms ("00", "+0") and unescaped $ in rendered device are rejected.
        for root_spec in ["00:1000", "+0:1000", "1000:+0"] {
            assert!(is_root_user(root_spec), "{root_spec}");
        }
        let dev_compose = serde_json::json!({
            "services": {
                "server": {
                    "image": app.services["server"].image,
                    "cap_drop": ["ALL"],
                    "security_opt": ["no-new-privileges:true"],
                    "devices": ["/dev/dri/$HOST_VAR:/dev/dri/$HOST_VAR"]
                }
            }
        });
        let dev_adv = AdvancedConfig {
            extra_devices: vec!["/dev/dri/$HOST_VAR".into()],
            ..Default::default()
        };
        let dev_problems =
            check_rendered_with_overrides(&app, &dev_compose, &allowed, &dev_adv, None);
        assert!(
            dev_problems.iter().any(|p| p.contains("device")),
            "{dev_problems:?}"
        );
    }

    #[test]
    fn diff_detects_value_only_env_and_timing_only_healthcheck_without_leaking_values() {
        use crate::overrides::HealthcheckOverride;
        let a = AdvancedConfig {
            env: BTreeMap::from([("API_KEY".into(), "secret-1".into())]),
            healthcheck: Some(HealthcheckOverride {
                disabled: false,
                test: None,
                interval_seconds: Some(30),
                timeout_seconds: Some(10),
                retries: Some(3),
                start_period_seconds: Some(20),
            }),
            ..Default::default()
        };
        let b = AdvancedConfig {
            env: BTreeMap::from([("API_KEY".into(), "secret-2".into())]),
            healthcheck: Some(HealthcheckOverride {
                disabled: false,
                test: None,
                interval_seconds: Some(15),
                timeout_seconds: Some(10),
                retries: Some(3),
                start_period_seconds: Some(20),
            }),
            ..Default::default()
        };
        let diff = a.diff(&b);
        let env_d = diff.iter().find(|d| d.field == "env").expect("env diff");
        assert!(!env_d.from.contains("secret-1") && !env_d.to.contains("secret-2"));
        assert!(env_d.to.contains("API_KEY"));
        let hc_d = diff
            .iter()
            .find(|d| d.field == "healthcheck")
            .expect("hc diff");
        assert!(hc_d.from.contains("interval=30s") && hc_d.to.contains("interval=15s"));
    }

    #[test]
    fn healthcheck_test_escapes_dollar_interpolation() {
        use crate::overrides::HealthcheckOverride;
        let app = crate::parse(include_str!("../../../catalogue/radarr/app.toml")).unwrap();
        let install = crate::render::Install {
            project: "enzimos-app-radarr".into(),
            time_zone: "UTC".into(),
            uid: 956,
            gid: 969,
            web_port: Some(7878),
            storage: [
                ("data".into(), "/srv/pools/tank/app-radarr/data".into()),
                ("downloads".into(), "/srv/pools/tank/downloads".into()),
                ("media".into(), "/srv/pools/tank/movies".into()),
            ]
            .into(),
            advanced: AdvancedConfig {
                healthcheck: Some(HealthcheckOverride {
                    disabled: false,
                    test: Some(vec!["CMD-SHELL".into(), "echo $SECRET_ENV".into()]),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let compose = crate::render::render(&app, &install).unwrap();
        assert_eq!(
            compose["services"]["server"]["healthcheck"]["test"][1],
            "echo $$SECRET_ENV"
        );
    }
}
