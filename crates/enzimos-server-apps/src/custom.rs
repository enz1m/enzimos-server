//! The custom-app wire format. Neither YAML nor raw Compose options
//! cross the privilege boundary. Validation also runs on stored revisions.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::path::Path;

/// Refusals the dashboard puts into its own words.
pub mod refusal {
    /// Around the registry.
    pub const REGISTRY: (&str, &str) = ("Confirm access to ", " before review");
    pub const IMAGE_NAME: &str = "Use a public registry, repository and a tag or sha256 digest";
    pub const BASICS: &str = "Check the stack name, pool, storage limit and service count";
    pub const TOO_MANY: &str = "Invalid service name, network combination or field count";
    pub const LIMITS: &str = "check memory, process, CPU and scratch limits";
    pub const SETTINGS: &str = "use explicit arguments and distinct environment names";
    pub const PORT: &str = "invalid, reserved or duplicate published port";
    pub const FOLDER_PATH: &str = "invalid or overlapping mount destinations";
    pub const FOLDER_NAME: &str = "select a share or a unique managed folder for each volume";
    pub const DEVICE: &str = "Use an explicit device path";
    pub const DEPENDENCIES: &str = "Dependencies are missing or circular";
    pub const ADDRESS_CONFIRM: &str =
        "LAN access needs a reserved address, exposure consent and no host publishing";
    pub const FOLDERS_MISSING: &str = "map all declared image volumes before installing: ";
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Stack {
    pub version: u8,
    pub name: String,
    pub pool: String,
    pub data_gib: u32,
    pub services: BTreeMap<String, Service>,
    pub lan: Option<Lan>,
    #[serde(default)]
    pub registries: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lan {
    pub parent: String,
    pub service: String,
    pub address: Ipv4Addr,
    pub reserved: bool,
    pub exposed: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Service {
    pub image: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub mounts: Vec<Mount>,
    #[serde(default)]
    pub ports: Vec<Port>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub privileged: bool,
    #[serde(default)]
    pub host_network: bool,
    #[serde(default)]
    pub host_pid: bool,
    #[serde(default)]
    pub host_ipc: bool,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub root_user: bool,
    pub memory_mib: u32,
    pub pids: u16,
    pub cpus: u8,
    pub scratch_mib: u32,
    /// Left out when on, so apps from before the setting keep their digest.
    #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
    pub read_only_system: bool,
}
fn yes() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Data,
    Share,
    Host,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Mount {
    pub kind: Kind,
    pub source: String,
    pub target: String,
    pub read_only: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Port {
    pub host_ip: Ipv4Addr,
    pub published: u16,
    pub target: u16,
    pub protocol: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub registry: String,
    pub repository: String,
    pub reference: String,
    pub index: String,
    pub manifest: String,
    pub config: String,
    pub entrypoint: Vec<String>,
    pub command: Vec<String>,
    pub volumes: Vec<String>,
    pub health: bool,
    pub env: Vec<String>,
}

pub fn digest(value: &impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("typed app plan"))
    )
}
pub fn name(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
}
fn path(s: &str) -> bool {
    s.len() <= 512
        && s.starts_with('/')
        && s[1..].split('/').all(|c| {
            !matches!(c, "" | "." | "..")
                && c.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
        })
}
fn literal(s: &str) -> bool {
    s.len() <= 4096 && !s.contains(['\0', '\r']) && !s.contains("${") && !s.contains("{{")
}
fn variable(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
pub fn sha(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

pub fn reference(raw: &str) -> Result<(String, String, String), String> {
    let err = || refusal::IMAGE_NAME.to_string();
    if raw.len() > 256 || raw.is_empty() {
        return Err(err());
    }
    let (registry, image) = match raw.split_once('/') {
        Some((host, rest)) if host.contains('.') => (host, rest),
        _ => ("docker.io", raw),
    };
    if registry.len() > 253
        || registry
            .split('.')
            .any(|c| !name(c) || c.contains('_') || c.ends_with('-'))
        || registry.parse::<Ipv4Addr>().is_ok()
    {
        return Err(err());
    }
    let (repo, tag) = if let Some((repo, digest)) = image.split_once('@') {
        if !sha(digest) {
            return Err(err());
        }
        (repo, digest)
    } else {
        let (repo, tag) = image.rsplit_once(':').unwrap_or((image, "latest"));
        if tag.is_empty()
            || tag.len() > 128
            || tag.starts_with(['.', '-'])
            || !tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(err());
        }
        (repo, tag)
    };
    if !repo.split('/').all(|c| {
        !c.is_empty()
            && c.as_bytes()[0].is_ascii_alphanumeric()
            && c.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    }) {
        return Err(err());
    }
    let repo = if registry == "docker.io" && !repo.contains('/') {
        format!("library/{repo}")
    } else {
        repo.into()
    };
    Ok((registry.into(), repo, tag.into()))
}
impl Service {
    pub fn full(&self) -> bool {
        self.privileged
            || self.root_user
            || self.host_network
            || self.host_ipc
            || self.host_pid
            || !self.devices.is_empty()
            || self.mounts.iter().any(|m| m.kind == Kind::Host)
    }
    /// Refuses an image that keeps data in a place without a folder.
    pub fn check_folders(&self, key: &str, image: &Image) -> Result<(), String> {
        let missing = image
            .volumes
            .iter()
            .filter(|d| !self.mounts.iter().any(|m| &m.target == *d))
            .cloned()
            .collect::<Vec<_>>();
        if missing.is_empty() {
            return Ok(());
        }
        Err(format!(
            "{key}: {}{}",
            refusal::FOLDERS_MISSING,
            missing.join(", ")
        ))
    }
}
impl Stack {
    pub fn full(&self) -> bool {
        self.services.values().any(Service::full)
    }
    pub fn order(&self) -> Result<Vec<String>, String> {
        let mut order = Vec::new();
        while order.len() < self.services.len() {
            let Some((key, _)) = self.services.iter().find(|(k, s)| {
                !order.contains(k) && s.depends_on.iter().all(|d| order.contains(&d))
            }) else {
                return Err(refusal::DEPENDENCIES.into());
            };
            order.push(key);
        }
        Ok(order.into_iter().cloned().collect())
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1
            || self.name.trim().is_empty()
            || self.name.len() > 80
            || self.name.chars().any(char::is_control)
            || !name(&self.pool)
            || !(1..=8).contains(&self.services.len())
            || !(1..=4096).contains(&self.data_gib)
            || self.registries.len() > 8
        {
            return Err(refusal::BASICS.into());
        }
        self.order()?;
        if let Some(lan) = &self.lan
            && (!lan.reserved
                || !lan.exposed
                || lan.parent != "enzimos-lan"
                || !self.services.contains_key(&lan.service)
                || !lan.address.is_private()
                || self
                    .services
                    .values()
                    .any(|s| s.host_network || !s.ports.is_empty()))
        {
            return Err(refusal::ADDRESS_CONFIRM.into());
        }
        let mut ports = BTreeSet::new();
        let mut volumes = BTreeSet::new();
        for (key, s) in &self.services {
            if !name(key)
                || s.mounts.len() > 32
                || s.ports.len() > 32
                || s.command.as_ref().is_some_and(|c| c.len() > 128)
                || s.entrypoint.as_ref().is_some_and(|e| e.len() > 128)
                || s.devices.len() > 16
                || s.depends_on.len() > 7
                || s.environment.len() + s.secrets.len() > 64
                || s.host_network && !s.ports.is_empty()
            {
                return Err(refusal::TOO_MANY.into());
            }
            if !(64..=65536).contains(&s.memory_mib)
                || !(16..=4096).contains(&s.pids)
                || !(1..=32).contains(&s.cpus)
                || !(16..=16384).contains(&s.scratch_mib)
            {
                return Err(format!("{key}: {}", refusal::LIMITS));
            }
            let (registry, _, _) = reference(&s.image)?;
            if !matches!(registry.as_str(), "docker.io" | "ghcr.io" | "lscr.io")
                && !self.registries.contains(&registry)
            {
                let (before, after) = refusal::REGISTRY;
                return Err(format!("{before}{registry}{after}"));
            }
            if !s.command.iter().flatten().all(|arg| literal(arg))
                || !s.entrypoint.iter().flatten().all(|arg| literal(arg))
                || !s.environment.iter().all(|(k, v)| variable(k) && literal(v))
                || s.secrets
                    .iter()
                    .any(|k| !variable(k) || s.environment.contains_key(k))
                || s.secrets.iter().collect::<BTreeSet<_>>().len() != s.secrets.len()
            {
                return Err(format!("{key}: {}", refusal::SETTINGS));
            }
            for p in &s.ports {
                if !matches!(p.protocol.as_str(), "tcp" | "udp")
                    || p.target == 0
                    || p.published < 1024
                    || [5353, 8443, 8471].contains(&p.published)
                    || !ports.insert((p.published, &p.protocol))
                {
                    return Err(format!("{key}: {}", refusal::PORT));
                }
            }
            for device in &s.devices {
                if !path(device) || !device.starts_with("/dev/") {
                    return Err(refusal::DEVICE.into());
                }
            }
            let mut targets = vec![
                Path::new("/tmp"),
                Path::new("/proc"),
                Path::new("/sys"),
                Path::new("/dev"),
            ];
            for m in &s.mounts {
                let target = Path::new(&m.target);
                if !path(&m.target)
                    || targets
                        .iter()
                        .any(|t| t.starts_with(target) || target.starts_with(t))
                {
                    return Err(format!("{key}: {}", refusal::FOLDER_PATH));
                }
                targets.push(target);
                let valid = match m.kind {
                    Kind::Host => path(&m.source),
                    Kind::Share => name(&m.source),
                    Kind::Data => name(&m.source) && volumes.insert(&m.source),
                };
                if !valid {
                    return Err(format!("{key}: {}", refusal::FOLDER_NAME));
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn dollar(value: &str) -> String {
    value.replace('$', "$$")
}

/// What a service that runs as root may do in its container beyond what every
/// service may. Many images give their folders to a user of their own with it.
pub const ROOT_CAPABILITIES: [&str; 5] = ["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETGID", "SETUID"];

/// Inputs to the renderer are derived by the supervisor from reviewed
/// handles and immutable image metadata. No other Compose fields survive.
pub struct Bound<'a> {
    pub project: &'a str,
    pub images: &'a BTreeMap<String, Image>,
    pub users: &'a BTreeMap<String, u32>,
    pub paths: &'a BTreeMap<String, Vec<String>>,
    pub secrets: &'a BTreeMap<String, BTreeMap<String, String>>,
    pub network: Option<&'a str>,
    /// The review said what services that run as root may do.
    pub root_capabilities: bool,
}
pub fn render(stack: &Stack, b: &Bound<'_>) -> Result<Value, String> {
    stack.validate()?;
    let mut doc =
        json!({"name":b.project,"services":{},"networks":{"default":{"enable_ipv6":false}}});
    if let Some(net) = b.network {
        doc["networks"]["lan"] = json!({"external":true,"name":net});
    }
    for (key, s) in &stack.services {
        let image = b.images.get(key).ok_or("Missing image")?;
        if !sha(&image.config) || !sha(&image.manifest) {
            return Err("Invalid image digest".into());
        }
        s.check_folders(key, image)?;
        let uid = *b.users.get(key).ok_or("Missing user")?;
        if (uid == 0) != s.root_user {
            return Err("Unreviewed user".into());
        }
        let mut env: BTreeMap<_, _> = s.environment.iter().map(|(k, v)| (k, dollar(v))).collect();
        for k in &s.secrets {
            env.insert(
                k,
                dollar(
                    b.secrets
                        .get(key)
                        .and_then(|v| v.get(k))
                        .ok_or("Missing secret")?,
                ),
            );
        }
        let paths = b.paths.get(key).ok_or("Missing folders")?;
        if paths.len() != s.mounts.len() {
            return Err("Wrong mount count".into());
        }
        let mut volumes = Vec::new();
        for (m, source) in s.mounts.iter().zip(paths) {
            volumes.push(json!({"type":"bind","source":dollar(source),"target":m.target,"read_only":m.read_only,"bind":{"create_host_path":false,"propagation":"rprivate"}}));
        }
        let mut service = json!({
            "image":image.config,"pull_policy":"never","restart":"no","user":format!("{uid}:{uid}"),
            "read_only":s.read_only_system,"tmpfs":[format!("/tmp:rw,nosuid,nodev,size={}m,mode=1777",s.scratch_mib)],
            "mem_limit":format!("{}m",s.memory_mib),"pids_limit":s.pids,"cpus":s.cpus,
            "environment":env,"volumes":volumes,"logging":{"driver":"local","options":{"max-size":"10m","max-file":"3"}},
            "ports":s.ports.iter().map(|p|json!({"target":p.target,"published":p.published.to_string(),"host_ip":p.host_ip,"protocol":p.protocol})).collect::<Vec<_>>(),
        });
        if s.privileged {
            service["privileged"] = json!(true);
        } else {
            service["cap_drop"] = json!(["ALL"]);
            service["security_opt"] = json!(["no-new-privileges:true"]);
            if s.root_user && b.root_capabilities {
                service["cap_add"] = json!(ROOT_CAPABILITIES);
            }
        }
        if let Some(entrypoint) = &s.entrypoint {
            service["entrypoint"] = json!(entrypoint.iter().map(|a| dollar(a)).collect::<Vec<_>>());
        }
        if let Some(command) = &s.command {
            service["command"] = json!(command.iter().map(|a| dollar(a)).collect::<Vec<_>>());
        }
        if s.host_network {
            service["network_mode"] = json!("host");
        }
        if s.host_pid {
            service["pid"] = json!("host");
        }
        if s.host_ipc {
            service["ipc"] = json!("host");
        }
        if !s.devices.is_empty() {
            service["devices"] = json!(s.devices);
        }
        if let Some(lan) = &stack.lan
            && lan.service == *key
        {
            if b.network.is_none() {
                return Err("Missing LAN reservation".into());
            }
            service["networks"] =
                json!({"default":{},"lan":{"ipv4_address":lan.address,"gw_priority":1}});
        }
        doc["services"][key] = service;
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stack() -> Value {
        json!({"version":1,"name":"Site","pool":"tank","dataGib":10,"services":{"web":{
            "image":"nginx:alpine","memoryMib":512,"pids":128,"cpus":1,"scratchMib":256,
            "ports":[{"hostIp":"0.0.0.0","published":8080,"target":80,"protocol":"tcp"}]
        }}})
    }
    #[test]
    fn escalation_is_derived_from_the_entire_stack() {
        for field in [
            "privileged",
            "hostNetwork",
            "hostIpc",
            "hostPid",
            "rootUser",
            "devices",
            "mounts",
        ] {
            let mut raw = stack();
            let web = &mut raw["services"]["web"];
            web["ports"] = json!([]);
            web[field] = match field {
                "devices" => json!(["/dev/dri/renderD128"]),
                "mounts" => {
                    json!([{"kind":"host","source":"/var/run/docker.sock","target":"/run/docker.sock","readOnly":true}])
                }
                _ => json!(true),
            };
            let plan: Stack = serde_json::from_value(raw).unwrap();
            plan.validate().unwrap();
            assert!(plan.full());
        }
    }
    #[test]
    fn reject_hidden_grants_and_dependencies() {
        for (k, v) in [
            (
                "mounts",
                json!([{"kind":"share","source":"../docker","target":"/data","readOnly":false}]),
            ),
            ("command", json!(["${UNREVIEWED}"])),
            ("dependsOn", json!(["web"])),
            ("image", json!("private.example.com/a:tag")),
            ("scratchMib", json!(0)),
            ("environment", json!({"A=B":"bad"})),
        ] {
            let mut raw = stack();
            raw["services"]["web"][k] = v;
            let plan: Stack = serde_json::from_value(raw).unwrap();
            assert!(plan.validate().is_err(), "{k}");
        }
        assert_eq!(
            reference("nginx").unwrap(),
            ("docker.io".into(), "library/nginx".into(), "latest".into())
        );
        assert!(reference("https://docker.io/test").is_err());
    }
    #[test]
    fn generated_policy_cannot_be_widened_by_string_substitution() {
        let mut raw = stack();
        raw["services"]["web"]["secrets"] = json!(["PASSWORD"]);
        let plan: Stack = serde_json::from_value(raw).unwrap();
        let sha = format!("sha256:{}", "a".repeat(64));
        let images=serde_json::from_value(json!({"web":{"registry":"docker.io","repository":"library/nginx","reference":"alpine","index":sha,"manifest":sha,"config":sha,"volumes":[],"entrypoint":[],"command":[],"env":[],"health":false}})).unwrap();
        let b = Bound {
            project: "test",
            images: &images,
            users: &BTreeMap::from([("web".into(), 123456)]),
            paths: &BTreeMap::from([("web".into(), vec![])]),
            secrets: &BTreeMap::from([(
                "web".into(),
                BTreeMap::from([("PASSWORD".into(), "${EXAMPLE}".into())]),
            )]),
            network: None,
            root_capabilities: false,
        };
        let doc = render(&plan, &b).unwrap();
        let web = &doc["services"]["web"];
        assert_eq!(web["restart"], "no");
        assert_eq!(web["read_only"], true);
        assert!(!json!(plan).to_string().contains("readOnlySystem"));
        assert_eq!(web["cap_drop"], json!(["ALL"]));
        assert_eq!(web["environment"]["PASSWORD"], "$${EXAMPLE}");
        assert_eq!(web["pull_policy"], "never");
        assert_eq!(web["user"], "123456:123456");
        assert!(web.get("command").is_none());
        assert!(web.get("entrypoint").is_none());

        let mut writable = plan.clone();
        writable.services.get_mut("web").unwrap().read_only_system = false;
        assert_eq!(
            render(&writable, &b).unwrap()["services"]["web"]["read_only"],
            false
        );
        assert_ne!(digest(&writable), digest(&plan));

        let mut cleared = plan.clone();
        cleared.services.get_mut("web").unwrap().command = Some(vec![]);
        cleared.services.get_mut("web").unwrap().entrypoint = Some(vec![]);
        let cleared_doc = render(&cleared, &b).unwrap();
        assert_eq!(cleared_doc["services"]["web"]["command"], json!([]));
        assert_eq!(cleared_doc["services"]["web"]["entrypoint"], json!([]));
        // Exercise the packaged parser when available, without a daemon.
        if let Some(compose) = std::env::var_os("ENZIMOS_TEST_COMPOSE") {
            use std::io::Write;
            use std::process::{Command, Stdio};
            let mut child = Command::new(compose)
                .env_clear()
                .env("EXAMPLE", "must-not-expand")
                .args([
                    "--project-name",
                    "test",
                    "--file",
                    "-",
                    "config",
                    "--format",
                    "json",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(doc.to_string().as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            let effective: Value = serde_json::from_slice(&output.stdout).unwrap();
            let parsed = &effective["services"]["web"];
            for field in [
                "image",
                "restart",
                "read_only",
                "cap_drop",
                "pull_policy",
                "user",
            ] {
                assert_eq!(parsed[field], web[field], "{field}");
            }
            // Config emits a reusable Compose document and escapes literal dollars again.
            assert_eq!(
                parsed["environment"]["PASSWORD"],
                web["environment"]["PASSWORD"]
            );
        }
    }
}
