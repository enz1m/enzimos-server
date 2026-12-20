//! What a template may ask for, checked in the catalogue's CI and again by
//! the server before installing; and what a rendered compose file may
//! contain, checked by the server before running it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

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

fn valid_id(id: &str) -> bool {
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
    let mut problems = Vec::new();
    let Some(services) = compose["services"].as_object() else {
        return vec!["no services".into()];
    };
    for (name, service) in services {
        let Some(declared) = app.services.get(name) else {
            problems.push(format!("{name}: not in the template"));
            continue;
        };
        if service["image"].as_str() != Some(declared.image.as_str()) {
            problems.push(format!("{name}: image differs from the template"));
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
        match service["network_mode"].as_str() {
            None => {}
            Some("host") if host => {}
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
            let inside = allowed_paths
                .iter()
                .any(|p| source == p || source.starts_with(&format!("{p}/")));
            if volume["type"] != "bind" || !inside || source.contains("/../") {
                problems.push(format!("{name}: volume {source}"));
            }
        }
        for device in service["devices"].as_array().into_iter().flatten() {
            let s = device.as_str().unwrap_or_default();
            let gpu_ok = declared.gpu && s.starts_with("/dev/dri") && !s.contains("..");
            let coral_ok = declared.coral
                && !s.contains("..")
                && (s.starts_with("/dev/apex_")
                    || (s.starts_with("/dev/bus/usb/") && s.matches('/').count() >= 5));
            let tun_ok = vpn_tunnel && s == "/dev/net/tun:/dev/net/tun";
            if !(gpu_ok || coral_ok || tun_ok) {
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
}
